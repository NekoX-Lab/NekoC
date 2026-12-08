// 递归函数的块级活跃分析与无帧化改写。
//
// 官方 Kitten N 运行时里，读写脚本变量几乎没有开销（写 < 0.5 µs，读约 0.63 µs），
// 而旧编法为每个递归函数都建一层外壳和列表帧（单次调用约 11 µs，列表读写各 3.5–4.1 µs）。
// 本模块对已编译成积木图的递归函数做精确的反向活跃分析：
// 1. 只读参数保留为过程参数，不进帧；
// 2. 在可重入调用之后不再被读的局部变量（含循环、分支、try 生成的内部局部）放进脚本变量；
// 3. 仅在可重入调用之后仍活跃的局部变量，在该调用点经辅助过程参数在调用前冻结、调用后恢复，
//    避免新建帧列表和列表读写事件；仅在代价更高或存在未覆盖控制流时回退到列表帧。

const COST_FRAME_BASE = 11.0;
const COST_FRAME_EXTRA_SLOT = 0.5;
const COST_LIST_READ = 4.1;
const COST_LIST_WRITE = 3.5;
const COST_PROC_CALL = 1.8;
const COST_SCRIPT_READ = 0.63;
const MAX_SAVED_PARAMS = 10;

const FIXED_INPUT_ORDER = new Map([
  ["math_arithmetic", ["A", "B"]],
  ["math_modulo", ["A", "B"]],
  ["logic_compare", ["A", "B"]],
  ["logic_operation", ["A", "B"]],
  ["text_contain", ["A", "B"]],
  ["random_num", ["A", "B"]],
  ["list_copy", ["list", "target_list"]],
  ["text_select", ["text", "start_index", "end_index"]],
  ["text_split", ["TEXT_TO_SPLIT", "SPLIT_TEXT"]],
  ["controls_if", ["IF0"]],
  ["repeat_forever_until", ["condition"]],
  ["repeat_n_times", ["times"]],
  ["variables_set", ["value"]],
  ["change_variables", ["value"]],
  ["procedures_2_return_value", ["VALUE"]],
]);

const LIST_OP_ORDER = new Map([
  ["list_item", ["list_index"]],
  ["replace_list_item", ["list_index", "list_item_value"]],
  ["list_insert_value", ["list_index", "list_item_value"]],
  ["list_append", ["list_item_value"]],
  ["delete_list_item", ["list_index"]],
]);

const KNOWN_STATEMENT_INPUTS = new Map([
  ["controls_if", new Set(["DO0", "ELSE"])],
  ["warp", new Set(["DO"])],
  ["repeat_n_times", new Set(["DO"])],
  ["repeat_forever", new Set(["DO"])],
  ["repeat_forever_until", new Set(["DO"])],
]);

function setEquals(a, b) {
  if (a.size !== b.size) return false;
  for (const x of a) if (!b.has(x)) return false;
  return true;
}

function unionSets(a, b) {
  const out = new Set(a);
  for (const x of b) out.add(x);
  return out;
}

function getNext(ws, id) {
  for (const [childId, conn] of Object.entries(ws.connections[id] ?? {})) {
    if (conn.type === "next") return childId;
  }
  return null;
}

function getInputs(ws, id) {
  const valueInputs = new Map();
  const statementInputs = new Map();
  for (const [childId, conn] of Object.entries(ws.connections[id] ?? {})) {
    if (conn.type !== "input") continue;
    if (conn.input_type === "statement") statementInputs.set(conn.input_name, childId);
    else valueInputs.set(conn.input_name, childId);
  }
  return { valueInputs, statementInputs };
}

function orderedNumericInputs(valueInputs, prefix) {
  const matched = [];
  for (const [name, childId] of valueInputs) {
    if (!name.startsWith(prefix)) continue;
    const index = Number(name.slice(prefix.length));
    if (!Number.isInteger(index)) return null;
    matched.push([index, childId]);
  }
  if (matched.length !== valueInputs.size) return null;
  matched.sort((a, b) => a[0] - b[0]);
  return matched.map(([, childId]) => childId);
}

/**
 * 对已编译好的过程主工作区及其 kn-proc-choice 辅助过程做反向活跃分析。
 * 返回每个可重入调用点跨越调用时仍需存活的局部变量集合及读写统计。
 */
export function analyzeRecursiveLocals({
  mainWorkspace,
  defId,
  helperWorkspaces,
  locals,
  reentrantProcIds,
  namedVariableBlocks,
  specById,
}) {
  const helperById = new Map(helperWorkspaces.map(h => [h.id, h]));
  const allSpecsById = new Map(specById);
  for (const h of helperWorkspaces) allSpecsById.set(h.id, h);

  const liveAtCall = new Map();
  const seenReads = new Set();
  const seenWrites = new Set();
  let reads = 0;
  let writes = 0;
  let failed = false;

  const fail = () => {
    failed = true;
    return new Set();
  };

  const countRead = (block) => {
    if (!seenReads.has(block)) {
      seenReads.add(block);
      reads++;
    }
  };

  const countWrite = (block) => {
    if (!seenWrites.has(block)) {
      seenWrites.add(block);
      writes++;
    }
  };

  const subtreeHasCall = (ws, rootId) => {
    const stack = [rootId];
    const visited = new Set();
    while (stack.length) {
      const id = stack.pop();
      if (!id || visited.has(id)) continue;
      visited.add(id);
      const block = ws.blocks[id];
      if (!block) continue;
      if (block.type === "procedures_2_callreturn" || block.type === "procedures_2_callnoreturn") {
        const target = block.fields?.NAME;
        if (reentrantProcIds.has(target) || helperById.has(target)) return true;
      }
      for (const [childId, conn] of Object.entries(ws.connections[id] ?? {})) {
        if (conn.type === "input") stack.push(childId);
      }
    }
    return false;
  };

  const orderedValueChildren = (ws, id, block, valueInputs) => {
    if (valueInputs.size === 0) return [];
    if (block.type === "procedures_2_callreturn" || block.type === "procedures_2_callnoreturn") {
      const targetSpec = allSpecsById.get(block.fields?.NAME);
      if (!targetSpec) return null;
      const children = [];
      for (const param of targetSpec.params) {
        if (param.type !== "String") continue;
        if (valueInputs.has(param.id)) children.push(valueInputs.get(param.id));
      }
      if (children.length !== valueInputs.size) return null;
      return children;
    }
    const fixed = FIXED_INPUT_ORDER.get(block.type);
    if (fixed) {
      const children = [];
      for (const name of fixed) {
        if (valueInputs.has(name)) children.push(valueInputs.get(name));
      }
      if (children.length === valueInputs.size) return children;
    }
    const listOpArgs = LIST_OP_ORDER.get(block.type);
    if (listOpArgs) {
      const listId = valueInputs.get("list");
      const listBlock = listId ? ws.blocks[listId] : null;
      // ListRef::Local 在引擎里会先求值下标/新值再访问脚本变量里的列表引用；
      // 表达式列表则先求值列表表达式。两者分开排序以覆盖两种引擎顺序。
      const listIsLocal = listBlock?.type === "variables_get"
        && !namedVariableBlocks.has(listBlock) && locals.has(listBlock.fields?.variable);
      const order = listIsLocal ? [...listOpArgs, "list"] : ["list", ...listOpArgs];
      const children = [];
      for (const name of order) {
        if (valueInputs.has(name)) children.push(valueInputs.get(name));
      }
      if (children.length === valueInputs.size) return children;
    }
    if (block.type === "text_join") {
      const children = orderedNumericInputs(valueInputs, "ADD");
      if (children) return children;
    }
    if (block.type === "temporary_list") {
      const children = orderedNumericInputs(valueInputs, "ITEM");
      if (children) return children;
    }
    if (valueInputs.size === 1) {
      return [...valueInputs.values()];
    }
    // 未显式收录求值顺序的多输入积木：若其输入中含有可重入调用或 choice 过程，保守回退。
    for (const childId of valueInputs.values()) {
      if (subtreeHasCall(ws, childId)) return null;
    }
    return [...valueInputs.values()];
  };

  const recordCall = (ws, block, liveOut, inLoop) => {
    const prev = liveAtCall.get(block);
    if (!prev) {
      liveAtCall.set(block, { ws, block, live: new Set(liveOut), inLoop });
    } else {
      for (const name of liveOut) prev.live.add(name);
      if (inLoop) prev.inLoop = true;
    }
  };

  const analyzeInputs = (ws, id, block, valueInputs, liveOut, loopDepth) => {
    const children = orderedValueChildren(ws, id, block, valueInputs);
    if (!children) return fail();
    let live = liveOut;
    for (let i = children.length - 1; i >= 0; i--) {
      if (failed) return live;
      live = analyzeExpr(ws, children[i], live, loopDepth);
    }
    return live;
  };

  const analyzeHelper = (helperId, liveOut, loopDepth) => {
    const helper = helperById.get(helperId);
    if (!helper) return fail();
    const ws = helper.workspaceData;
    const { statementInputs } = getInputs(ws, helperId);
    const bodyStart = statementInputs.get("STACK");
    if (!bodyStart) return new Set(liveOut);
    return analyzeStmtChain(ws, bodyStart, liveOut, new Set(), liveOut, loopDepth);
  };

  const analyzeExpr = (ws, id, liveOut, loopDepth) => {
    if (failed) return liveOut;
    const block = ws.blocks[id];
    if (!block) return liveOut;
    const { valueInputs, statementInputs } = getInputs(ws, id);
    if (statementInputs.size > 0) return fail();

    if (block.type === "variables_get" && !namedVariableBlocks.has(block)) {
      const name = block.fields?.variable;
      if (locals.has(name)) {
        countRead(block);
        const out = new Set(liveOut);
        out.add(name);
        return out;
      }
      return liveOut;
    }

    if (block.type === "procedures_2_callreturn") {
      const target = block.fields?.NAME;
      if (helperById.has(target)) {
        const beforeBody = analyzeHelper(target, liveOut, loopDepth);
        return analyzeInputs(ws, id, block, valueInputs, beforeBody, loopDepth);
      }
      if (reentrantProcIds.has(target)) {
        recordCall(ws, block, liveOut, loopDepth > 0);
      }
      return analyzeInputs(ws, id, block, valueInputs, liveOut, loopDepth);
    }

    return analyzeInputs(ws, id, block, valueInputs, liveOut, loopDepth);
  };

  const analyzeStmtChain = (ws, firstId, nextOut, breakOut, returnOut, loopDepth) => {
    if (failed || !firstId) return nextOut;
    const stmts = [];
    for (let cur = firstId; cur;) {
      const block = ws.blocks[cur];
      if (!block) break;
      stmts.push(cur);
      if (block.type === "procedures_2_return_value" || block.type === "break") break;
      cur = getNext(ws, cur);
    }

    let live = nextOut;
    for (let i = stmts.length - 1; i >= 0; i--) {
      if (failed) return live;
      const id = stmts[i];
      const block = ws.blocks[id];
      const { valueInputs, statementInputs } = getInputs(ws, id);

      const allowedStmts = KNOWN_STATEMENT_INPUTS.get(block.type);
      if (statementInputs.size > 0) {
        if (!allowedStmts) return fail();
        for (const name of statementInputs.keys()) {
          if (!allowedStmts.has(name)) return fail();
        }
      }

      switch (block.type) {
        case "procedures_2_return_value":
          live = analyzeInputs(ws, id, block, valueInputs, returnOut, loopDepth);
          break;
        case "break":
          live = breakOut;
          break;
        case "variables_set": {
          const name = block.fields?.variable;
          let afterWrite = live;
          if (!namedVariableBlocks.has(block) && locals.has(name)) {
            countWrite(block);
            afterWrite = new Set(live);
            afterWrite.delete(name);
          }
          live = analyzeInputs(ws, id, block, valueInputs, afterWrite, loopDepth);
          break;
        }
        case "change_variables": {
          const name = block.fields?.variable;
          let afterInput = live;
          if (!namedVariableBlocks.has(block) && locals.has(name)) {
            countWrite(block);
            countRead(block);
            afterInput = new Set(live);
            afterInput.add(name);
          }
          live = analyzeInputs(ws, id, block, valueInputs, afterInput, loopDepth);
          break;
        }
        case "controls_if": {
          const do0 = statementInputs.get("DO0");
          const els = statementInputs.get("ELSE");
          const liveDo0 = do0 ? analyzeStmtChain(ws, do0, live, breakOut, returnOut, loopDepth) : live;
          const liveElse = els ? analyzeStmtChain(ws, els, live, breakOut, returnOut, loopDepth) : live;
          const afterIf = unionSets(liveDo0, liveElse);
          const condId = valueInputs.get("IF0");
          live = condId ? analyzeExpr(ws, condId, afterIf, loopDepth) : afterIf;
          break;
        }
        case "warp": {
          const doBody = statementInputs.get("DO");
          live = doBody ? analyzeStmtChain(ws, doBody, live, breakOut, returnOut, loopDepth) : live;
          break;
        }
        case "repeat_n_times": {
          const doBody = statementInputs.get("DO");
          let loopIn = new Set(live);
          const limit = locals.size + 2;
          for (let iter = 0; iter < limit; iter++) {
            const afterDo = unionSets(live, loopIn);
            const beforeDo = doBody
              ? analyzeStmtChain(ws, doBody, afterDo, live, returnOut, loopDepth + 1)
              : afterDo;
            if (failed) return live;
            const nextLoopIn = unionSets(live, beforeDo);
            if (setEquals(nextLoopIn, loopIn)) break;
            loopIn = nextLoopIn;
          }
          const timesId = valueInputs.get("times");
          live = timesId ? analyzeExpr(ws, timesId, loopIn, loopDepth) : loopIn;
          break;
        }
        case "repeat_forever": {
          const doBody = statementInputs.get("DO");
          let loopIn = new Set();
          const limit = locals.size + 2;
          for (let iter = 0; iter < limit; iter++) {
            const beforeDo = doBody
              ? analyzeStmtChain(ws, doBody, loopIn, live, returnOut, loopDepth + 1)
              : loopIn;
            if (failed) return live;
            if (setEquals(beforeDo, loopIn)) break;
            loopIn = beforeDo;
          }
          live = loopIn;
          break;
        }
        case "repeat_forever_until": {
          const doBody = statementInputs.get("DO");
          const condId = valueInputs.get("condition");
          let condIn = condId ? analyzeExpr(ws, condId, live, loopDepth) : new Set(live);
          const limit = locals.size + 2;
          for (let iter = 0; iter < limit; iter++) {
            const beforeDo = doBody
              ? analyzeStmtChain(ws, doBody, condIn, live, returnOut, loopDepth + 1)
              : condIn;
            if (failed) return live;
            const afterCond = unionSets(live, beforeDo);
            const nextCondIn = condId ? analyzeExpr(ws, condId, afterCond, loopDepth) : afterCond;
            if (setEquals(nextCondIn, condIn)) break;
            condIn = nextCondIn;
          }
          live = condIn;
          break;
        }
        case "procedures_2_callnoreturn": {
          const target = block.fields?.NAME;
          if (helperById.has(target)) {
            const beforeBody = analyzeHelper(target, live, loopDepth);
            live = analyzeInputs(ws, id, block, valueInputs, beforeBody, loopDepth);
          } else {
            if (reentrantProcIds.has(target)) {
              recordCall(ws, block, live, loopDepth > 0);
            }
            live = analyzeInputs(ws, id, block, valueInputs, live, loopDepth);
          }
          break;
        }
        default:
          live = analyzeInputs(ws, id, block, valueInputs, live, loopDepth);
          break;
      }
    }
    return live;
  };

  const { statementInputs } = getInputs(mainWorkspace, defId);
  const entry = statementInputs.get("STACK");
  if (entry) {
    analyzeStmtChain(mainWorkspace, entry, new Set(), new Set(), new Set(), 0);
  }
  if (failed) return { ok: false };

  let maxLive = 0;
  for (const info of liveAtCall.values()) {
    if (info.live.size > maxLive) maxLive = info.live.size;
  }
  return { ok: true, liveAtCall, stats: { reads, writes, maxLive } };
}

/**
 * 按官方运行时实测单次代价，对比「列表帧 + 外壳」与「脚本变量 + 调用点参数保存/恢复」。
 */
export function shouldOptimizeRecursiveLocals({ localsCount, stats, liveAtCall }) {
  if (stats.maxLive > MAX_SAVED_PARAMS) return false;
  if (stats.maxLive === 0) return true;

  const oldCost = COST_FRAME_BASE
    + COST_FRAME_EXTRA_SLOT * Math.max(0, localsCount - 1)
    + stats.reads * COST_LIST_READ
    + stats.writes * COST_LIST_WRITE;

  let saveCost = 0;
  for (const { block, live, inLoop } of liveAtCall.values()) {
    if (live.size === 0) continue;
    const isRound = block.type === "procedures_2_callreturn";
    const perCall = COST_PROC_CALL + live.size * COST_SCRIPT_READ + (isRound ? COST_SCRIPT_READ : 0);
    saveCost += (inLoop ? 3 : 1) * perCall;
  }
  const newCost = COST_PROC_CALL + stats.reads * COST_SCRIPT_READ + saveCost;
  return newCost < oldCost;
}

/**
 * 把存在跨调用存活局部的可重入调用点，改写为调用带额外保存参数的辅助过程：
 * 先按原顺序求值实参，再求值需保留的脚本变量；辅助过程内部调用目标过程并恢复脚本变量。
 */
export function rewriteRecursiveCalls({
  compiler,
  fn,
  locals,
  liveAtCall,
  specById,
  procHelpers,
}) {
  const { procedureMutation, procedureDefinitionShadows, procedureCallMutation, procedureCallShadows } = procHelpers;
  let sharedRetVar = null;

  for (const { ws, block, live } of liveAtCall.values()) {
    if (live.size === 0) continue;
    const targetId = block.fields?.NAME;
    const targetSpec = specById.get(targetId);
    if (!targetSpec) continue;

    const isRound = block.type === "procedures_2_callreturn";
    if (isRound && !sharedRetVar) {
      sharedRetVar = `__rec_ret_${++compiler.helperCount}`;
      locals.add(sharedRetVar);
    }

    const helperId = `kn-proc-rec-${++compiler.helperCount}`;
    const origStringParams = targetSpec.params.filter(p => p.type === "String");
    const liveList = [...live];

    const argParams = origStringParams.map((p, index) => ({
      id: `${helperId}-arg-${index}`,
      type: "String",
      name: p.name,
    }));
    const saveParams = liveList.map((name, index) => ({
      id: `${helperId}-save-${index}`,
      type: "String",
      name: `__rec_save_${name.replace(/__nekoc_ts_\d+_/g, "")}`,
      localName: name,
    }));
    const helperSpec = {
      id: helperId,
      name: helperId,
      type: isRound ? "ROUND" : "NORMAL",
      params: [
        { id: `${helperId}-label`, type: "Label", name: helperId },
        ...argParams,
        ...saveParams.map(({ id, type, name }) => ({ id, type, name })),
      ],
    };

    // 1. 构造辅助过程定义：先调用目标过程，再恢复各脚本变量，若为表达式过程则返回暂存返回值。
    const savedBlocks = compiler.blocks;
    const savedConnections = compiler.connections;
    compiler.blocks = {};
    compiler.connections = {};
    try {
      const defId = compiler.addBlockWithId(helperId, {
        type: "procedures_2_defnoreturn",
        parent_id: null,
        fields: { NAME: helperId },
        mutation: procedureMutation(helperSpec.params),
        shadows: {
          PROCEDURES_2_DEFNORETURN_DEFINE: "",
          ...procedureDefinitionShadows(helperSpec.params),
          STACK: "",
        },
        deletable: false,
        editable: false,
      }, fn.sourceNode);
      helperSpec.params.forEach((param, index) => {
        if (param.type !== "String") return;
        const paramId = compiler.addBlockWithId(param.id, {
          type: "procedures_2_stable_parameter",
          parent_id: defId,
          fields: { param_name: param.name },
        }, fn.sourceNode);
        compiler.connectInput(defId, paramId, `PARAMS${index}`, "value");
      });

      const buildTargetCall = (parentId) => {
        const callId = compiler.addBlock({
          type: isRound ? "procedures_2_callreturn" : "procedures_2_callnoreturn",
          parent_id: parentId,
          fields: { NAME: targetSpec.id },
          mutation: procedureCallMutation(targetSpec),
          shadows: {
            NAME: "",
            ...procedureCallShadows(targetSpec.params),
          },
          ...(isRound ? { is_output: true } : {}),
        });
        origStringParams.forEach((origParam, index) => {
          const argParam = argParams[index];
          const pGet = compiler.addBlock({
            type: "procedures_2_parameter",
            parent_id: callId,
            fields: { param_name: argParam.name },
            mutation: `<mutation xmlns="http://www.w3.org/1999/xhtml" id="${argParam.id}"></mutation>`,
            is_output: true,
          });
          compiler.connectInput(callId, pGet, origParam.id, "value");
        });
        return callId;
      };

      const stmts = [];
      if (isRound) {
        const setRet = compiler.addBlock({
          type: "variables_set",
          parent_id: defId,
          fields: { variable: sharedRetVar },
        });
        compiler.connectInput(setRet, buildTargetCall(setRet), "value", "value");
        stmts.push(setRet);
      } else {
        stmts.push(buildTargetCall(defId));
      }

      for (const saveParam of saveParams) {
        const restore = compiler.addBlock({
          type: "variables_set",
          parent_id: defId,
          fields: { variable: saveParam.localName },
        });
        const pGet = compiler.addBlock({
          type: "procedures_2_parameter",
          parent_id: restore,
          fields: { param_name: saveParam.name },
          mutation: `<mutation xmlns="http://www.w3.org/1999/xhtml" id="${saveParam.id}"></mutation>`,
          is_output: true,
        });
        compiler.connectInput(restore, pGet, "value", "value");
        stmts.push(restore);
      }

      if (isRound) {
        const retBlock = compiler.addReturnValueBlock(defId);
        const getRet = compiler.addBlock({
          type: "variables_get",
          parent_id: retBlock,
          fields: { variable: sharedRetVar },
          is_output: true,
        });
        compiler.connectInput(retBlock, getRet, "VALUE", "value");
        stmts.push(retBlock);
      }

      for (let i = 1; i < stmts.length; i++) compiler.connectNext(stmts[i - 1], stmts[i]);
      if (stmts[0]) compiler.connectInput(defId, stmts[0], "STACK", "statement");

      compiler.procedures.push({
        ...helperSpec,
        workspaceData: { blocks: compiler.blocks, connections: compiler.connections, comments: {} },
      });
    } finally {
      compiler.blocks = savedBlocks;
      compiler.connections = savedConnections;
    }

    // 2. 原地改写调用点积木，改调 helperSpec 并追加需保存的局部读取输入。
    const oldConns = ws.connections[block.id] ?? {};
    const newConns = {};
    const oldParamToNew = new Map(origStringParams.map((p, i) => [p.id, argParams[i].id]));
    for (const [childId, conn] of Object.entries(oldConns)) {
      if (conn.type === "input" && oldParamToNew.has(conn.input_name)) {
        newConns[childId] = { ...conn, input_name: oldParamToNew.get(conn.input_name) };
      } else {
        newConns[childId] = conn;
      }
    }
    ws.connections[block.id] = newConns;
    block.fields.NAME = helperSpec.id;
    block.mutation = procedureCallMutation(helperSpec);
    block.shadows = { NAME: "", ...procedureCallShadows(helperSpec.params) };

    const curBlocks = compiler.blocks;
    const curConns = compiler.connections;
    compiler.blocks = ws.blocks;
    compiler.connections = ws.connections;
    try {
      for (const saveParam of saveParams) {
        const getLocal = compiler.addBlock({
          type: "variables_get",
          parent_id: block.id,
          fields: { variable: saveParam.localName },
          is_output: true,
        });
        compiler.connectInput(block.id, getLocal, saveParam.id, "value");
      }
    } finally {
      compiler.blocks = curBlocks;
      compiler.connections = curConns;
    }
  }
}
