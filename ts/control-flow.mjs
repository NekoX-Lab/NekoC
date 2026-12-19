import ts from "typescript";
import { jsEquality } from "./js-equality.mjs";

const num = (c, value, parent) => c.addBlock({ type: "math_number", parent_id: parent, fields: { NUM: String(value) }, is_output: true });
const get = (c, variable, parent) => c.addBlock({ type: "variables_get", parent_id: parent, fields: { variable }, is_output: true });
const set = (c, variable, value, parent) => {
  const id = c.addBlock({ type: "variables_set", parent_id: parent, fields: { variable } });
  c.connectInput(id, typeof value === "function" ? value(id) : num(c, value, id), "value", "value");
  return id;
};
const compare = (c, variable, value, parent, OP = "EQ") => {
  const id = c.addBlock({ type: "logic_compare", parent_id: parent, fields: { OP }, is_output: true });
  c.connectInput(id, get(c, variable, id), "A", "value");
  c.connectInput(id, num(c, value, id), "B", "value");
  return id;
};
function combine(c, tests, parent, type = "and") {
  if (tests.length === 1) return tests[0](parent);
  const id = c.addBlock({ type: "logic_operation", parent_id: parent, fields: { type }, is_output: true });
  c.connectInput(id, tests[0](id), "A", "value");
  c.connectInput(id, combine(c, tests.slice(1), id, type), "B", "value");
  return id;
}
function chain(c, ids) {
  ids = ids.filter(Boolean);
  for (let i = 1; i < ids.length; i++) {
    const tail = c.chainTail(ids[i - 1]);
    const block = c.blocks[tail];
    // A NORMAL return ends this path. In particular, loop epilogues must not
    // attach their increment/condition or completion cleanup to this socket.
    // Conditional returns live inside a branch; their enclosing if still has a
    // fallthrough path, and continue guards must still run the loop epilogue.
    if (block?.type === "procedures_2_return_value" && /type="NORMAL"/.test(block.mutation ?? "")) break;
    c.connectNext(tail, ids[i]);
  }
  return ids[0] ?? null;
}
function scope(c, kind, extra = {}) {
  const flag = `__flow_${++c.helperCount}`;
  c.globalVariables.add(flag);
  return { flag, kind, ...extra };
}
const scopes = c => c.flowScopes ??= [];
const flags = c => [...scopes(c).map(s => s.flag), ...c.tryStack.map(s => s.flag)];
function guard(c, parent, compile, continuing = null) {
  const active = flags(c);
  if (!active.length) return compile(parent);
  const id = c.addBlock({ type: "controls_if", parent_id: parent });
  c.connectInput(id, combine(c, active.map(flag => p => compare(c, flag,
    continuing?.flag === flag ? 2 : 0, p, continuing?.flag === flag ? "NEQ" : "EQ")), id), "IF0", "value");
  const first = compile(id);
  if (first) c.connectInput(id, first, "DO0", "statement");
  return id;
}

export function statementList(c, statements, parent) {
  const ids = Array.from(statements, statement => guard(c, parent, p => c.compileStatement(statement, p)));
  for (let i = 1; i < ids.length; i++) {
    if (ts.isVariableStatement(statements[i - 1]) && (ts.isForStatement(statements[i]) || c.blocks[ids[i]]?.type === "warp")
      && c.target.name === "kitten-n" && !c.runtimeInitializers.size && !c.objectHeap) {
      const { hasConcurrentScripts, hasTell } = analyzeProgramConcurrency(c);
      if (!hasConcurrentScripts && !hasTell) lowerIntegerUpdates(c, statements, ids, i);
    }
  }
  return chain(c, ids);
}

// Match the emitted numeric path before procedure locals are rebound to KN
// script variables. This keeps JS string +=, diagnostics and frame lowering
// intact. Require an uninterrupted run of literal local initializers.
function lowerIntegerUpdates(c, statements, ids, index) {
  const child = (id, slot) => c.blocks[Object.entries(c.connections[id] ?? {})
    .find(([, edge]) => (edge.input_name ?? edge.type) === slot)?.[0]];
  const integer = block => {
    const text = block?.type === "math_number" ? block.fields.NUM : null;
    const n = Number(text);
    // Require a canonical numeric field. In particular String(-0) is "0".
    return Number.isSafeInteger(n) && String(n) === text ? n : NaN;
  };
  // A warp executes its body once. Cross only its entry and a pure range
  // guard, never a preceding call or an enclosing loop back edge.
  const head = c.blocks[ids[index]];
  const guard = head?.type === "warp" ? child(head.id, "DO") : head;
  if (guard?.type !== "controls_if") return;
  const check = child(guard.id, "IF0"), loop = child(guard.id, "DO0");
  if (loop?.type !== "traverse_number" || check?.type !== "logic_compare"
    || !Number.isFinite(integer(child(check.id, "A"))) || !Number.isFinite(integer(child(check.id, "B")))) return;
  const from = integer(child(loop.id, "from")), to = integer(child(loop.id, "to"));
  const step = integer(child(loop.id, "by"));
  const peak = Math.max(Math.abs(from), Math.abs(to));
  // Keep counter rounding, the final step and the inclusive span exact.
  if (!(step > 0 && peak + step <= 0xffff_ffff)) return;
  const count = Math.floor(Math.abs(to - from) / step) + 1;
  const counter = child(loop.id, "value");
  if (counter?.type !== "traverse_number_param" || !counter.fields.TEXT.startsWith("__nekoc_ts_")) return;

  // No calls, branches, other writes or RHS reads of mutable values. By the
  // triangle inequality |initial| + count * sum(max |delta|) bounds every
  // prefix, including intermediate values when updates cancel within a turn.
  const changes = [], growth = new Map();
  for (let set = child(loop.id, "DO"); set; set = child(set.id, "next")) {
    if (set.type !== "variables_set" || c.namedVariableBlocks.has(set)) return;
    const name = set.fields.variable;
    const op = child(set.id, "value");
    if (op?.type !== "math_arithmetic" || !["add", "minus"].includes(op.fields.type)) return;
    const old = child(op.id, "A"), rhs = child(op.id, "B");
    if (old?.type !== "variables_get" || old.fields.variable !== name || c.namedVariableBlocks.has(old)) return;
    const delta = rhs?.type === "traverse_number_value" && rhs.fields.TEXT === counter.fields.TEXT
      ? peak : Math.abs(integer(rhs));
    if (!Number.isFinite(delta)) return;
    growth.set(name, (growth.get(name) ?? 0) + count * delta);
    changes.push({ set, op, old, rhs });
  }
  for (let i = index - 1; growth.size && i >= 0 && ts.isVariableStatement(statements[i]); i--) {
    const list = statements[i].declarationList;
    if (!(list.flags & ts.NodeFlags.Let)) return;
    let init = c.blocks[ids[i]];
    for (const d of list.declarations) {
      if (!d.initializer || !ts.isIdentifier(d.name) || init?.type !== "variables_set"
        || init.fields.variable !== d.name.text || !d.name.text.startsWith("__nekoc_ts_")) return;
      const value = integer(child(init.id, "value"));
      if (!Number.isSafeInteger(Math.abs(value) + (growth.get(d.name.text) ?? 0))) return;
      growth.delete(d.name.text);
      init = child(init.id, "next");
    }
    if (init) return;
  }
  if (growth.size) return;
  for (const { set, op, old, rhs } of changes) {
    set.type = "change_variables";
    set.fields.method = op.fields.type === "add" ? "increase" : "decrease";
    delete c.connections[set.id][op.id];
    rhs.parent_id = set.id;
    c.connectInput(set.id, rhs.id, "value", "value");
    for (const { id } of [op, old]) {
      delete c.blocks[id];
      delete c.connections[id];
      delete c.sourceMap[id];
    }
  }
}

export function loopBody(c, statements, parent, epilogue = null) {
  let abrupt = flags(c).length > 0;
  const scan = node => {
    if (ts.isBreakStatement(node) || ts.isContinueStatement(node) || ts.isThrowStatement(node)) abrupt = true;
    ts.forEachChild(node, scan);
  };
  for (const statement of statements) scan(statement);
  // Preserve compact native loops (including benchmark warp batches) when no
  // completion needs to cross the body. No flag reads/writes are then needed.
  if (!abrupt) return chain(c, [c.compileStatementList(statements, parent), epilogue?.(parent)]);
  const current = scope(c, "loop");
  scopes(c).push(current);
  let body;
  try {
    body = c.compileStatementList(statements, parent);
    if (epilogue) body = chain(c, [body, guard(c, parent, epilogue, current)]);
  } finally { scopes(c).pop(); }
  const exit = c.addBlock({ type: "controls_if", parent_id: parent });
  const tests = [p => compare(c, current.flag, 2, p), ...flags(c).map(flag => p => compare(c, flag, 0, p, "NEQ"))];
  c.connectInput(exit, combine(c, tests, exit, "or"), "IF0", "value");
  c.connectInput(exit, c.addBlock({ type: "break", parent_id: exit }), "DO0", "statement");
  return chain(c, [set(c, current.flag, 0, parent), body, exit]);
}

export function jump(c, statement, parent, continuing = false) {
  const active = scopes(c);
  let target;
  if (statement.label) {
    const index = active.findLastIndex(s => s.kind === "label" && s.label === statement.label.text);
    if (index >= 0) {
      target = active[index];
      if (continuing) {
        let node = target.statement;
        while (ts.isLabeledStatement(node)) node = node.statement;
        if (!isLoop(node)) c.unsupported(statement, "continue label must name a loop");
        target = active.slice(index + 1).find(s => s.kind === "loop");
      }
    }
  } else target = active.findLast(s => s.kind === "loop" || (!continuing && s.kind === "switch"));
  if (!target) c.unsupported(statement, continuing ? "continue needs an enclosing loop and a valid label" : "break can only be used inside loops, switches, or a valid labeled statement");
  return set(c, target.flag, continuing ? 1 : 2, parent);
}

export function labeled(c, statement, parent) {
  const current = scope(c, "label", { label: statement.label.text, statement: statement.statement });
  scopes(c).push(current);
  let body;
  try { body = c.compileStatement(statement.statement, parent); }
  finally { scopes(c).pop(); }
  return chain(c, [set(c, current.flag, 0, parent), body]);
}

const isLoop = n => ts.isForStatement(n) || ts.isForOfStatement(n) || ts.isForInStatement(n) || ts.isWhileStatement(n) || ts.isDoStatement(n);

export function switchStatement(c, statement, parent) {
  const current = scope(c, "switch");
  const value = `${current.flag}_value`, selected = `${current.flag}_case`;
  c.globalVariables.add(value);
  c.globalVariables.add(selected);
  const clauses = Array.from(statement.caseBlock.clauses);
  const ids = [set(c, value, p => c.compileExpression(statement.expression, p), parent), set(c, current.flag, 0, parent), set(c, selected, -1, parent)];
  clauses.forEach((clause, index) => {
    if (!ts.isCaseClause(clause)) return;
    // Case expressions after the first match must not be evaluated.
    const check = c.addBlock({ type: "controls_if", parent_id: parent });
    c.connectInput(check, compare(c, selected, -1, check), "IF0", "value");
    const match = c.addBlock({ type: "controls_if", parent_id: check });
    let eq;
    if (c.target.name === "kitten-n") {
      eq = jsEquality(c, ts.factory.createIdentifier(value), clause.expression, match);
    } else {
      eq = c.addBlock({ type: "logic_compare", parent_id: match, fields: { OP: "EQ" }, is_output: true });
      c.connectInput(eq, get(c, value, eq), "A", "value");
      c.connectInput(eq, c.compileExpression(clause.expression, eq), "B", "value");
    }
    c.connectInput(match, eq, "IF0", "value");
    c.connectInput(match, set(c, selected, index, match), "DO0", "statement");
    c.connectInput(check, match, "DO0", "statement");
    ids.push(check);
  });
  const fallback = clauses.findIndex(ts.isDefaultClause);
  if (fallback >= 0) {
    const check = c.addBlock({ type: "controls_if", parent_id: parent });
    c.connectInput(check, compare(c, selected, -1, check), "IF0", "value");
    c.connectInput(check, set(c, selected, fallback, check), "DO0", "statement");
    ids.push(check);
  }
  scopes(c).push(current);
  try {
    clauses.forEach((clause, index) => {
      const check = c.addBlock({ type: "controls_if", parent_id: parent });
      c.connectInput(check, combine(c, [p => compare(c, selected, 0, p, "GTE"), p => compare(c, selected, index, p, "LTE")], check), "IF0", "value");
      const body = c.compileStatementList(clause.statements, check);
      if (body) c.connectInput(check, body, "DO0", "statement");
      ids.push(check);
    });
  } finally { scopes(c).pop(); }
  return chain(c, ids);
}

export function doWhile(c, statement, parent) {
  const id = c.addBlock({ type: "repeat_forever", parent_id: parent });
  const body = c.inLoop(() => loopBody(c, c.statementBodyStatements(statement.statement), id, p => {
    const check = c.addBlock({ type: "controls_if", parent_id: p });
    const not = c.addBlock({ type: "logic_negate", parent_id: check, is_output: true });
    c.connectInput(not, c.compileExpression(statement.expression, not), "logic", "value");
    c.connectInput(check, not, "IF0", "value");
    c.connectInput(check, c.addBlock({ type: "break", parent_id: check }), "DO0", "statement");
    return check;
  }));
  c.connectInput(id, body, "DO", "statement");
  return id;
}

function compileSequence(c, expression, parent) {
  if (!expression) return null;
  while (ts.isParenthesizedExpression(expression)) expression = expression.expression;
  if (ts.isBinaryExpression(expression) && expression.operatorToken.kind === ts.SyntaxKind.CommaToken) {
    return chain(c, [compileSequence(c, expression.left, parent), compileSequence(c, expression.right, parent)]);
  }
  return c.compileStatementExpression(expression, parent);
}

export function forStatement(c, statement, parent) {
  if (c.target.name === "kitten4") {
    if (statement.initializer && ts.isVariableDeclarationList(statement.initializer)
      && !(statement.initializer.flags & ts.NodeFlags.BlockScoped)) {
      c.unsupported(statement.initializer, "Kitten 4 for (var ...) cannot preserve function/global-scoped var bindings; declare the variable outside the loop and use assignment-form for (i = ...; ...; ...)");
    }
    // K4 export has no per-invocation frames yet. Site-unique globals isolate
    // disjoint start scripts, but not overlapping invocations of the same hat.
    // Fail closed rather than introduce shared induction/completion storage.
    for (let owner = parent; owner; owner = c.blocks[owner]?.parent_id) {
      if (["self_listen", "on_keydown", "when"].includes(c.blocks[owner]?.type)) {
        c.unsupported(statement, "A for loop in a reentrant Kitten 4 event needs per-invocation local storage, which the native exporter does not support; move the loop to onStart and communicate through explicit shared variables, or select target kitten-n");
      }
    }
  }
  const decls = statement.initializer && ts.isVariableDeclarationList(statement.initializer) ? statement.initializer.declarations : [];
  for (const declaration of decls) {
    if (ts.isIdentifier(declaration.name) && (c.functionParams?.has(declaration.name.text)
      || c.lookupExpressionBinding(declaration.name.text))) {
      c.unsupported(declaration.name, `Loop variable shadowing a function parameter is not supported: ${declaration.name.text}`);
    }
  }
  const spec = c.target.numberTraversal && decls.length === 1 && (statement.initializer.flags & ts.NodeFlags.BlockScoped)
    ? countedLoop(c, statement) : null;
  if (spec) {
    // KN infers direction from the endpoints. Test the original inequality
    // before entering, so empty ranges stay empty and only the loop needs
    // the rounded, inclusive limit.
    const check = c.addBlock({ type: "controls_if", parent_id: parent });
    const op = spec.down ? "GT" : "LT";
    const condition = c.addBlock({ type: "logic_compare", parent_id: check,
      fields: { OP: spec.exclusiveEnd ? op : `${op}E` }, is_output: true });
    c.connectInput(condition, c.compileExpression(spec.from, condition), "A", "value");
    c.connectInput(condition, c.compileExpression(spec.to, condition), "B", "value");
    c.connectInput(check, condition, "IF0", "value");
    if (spec.useTraverse) {
      c.connectInput(check, c.compileTraverseLoop(statement, spec, check), "DO0", "statement");
      return check;
    }
    // 并发或递归环境改用 repeat_n_times + 局部计数器（__for_local_ 前缀可被提升为脚本变量/帧槽）。
    const counter = `__for_local_${++c.helperCount}_${spec.variable}`;
    c.globalVariables.add(counter);
    const bodyStmt = renameForBody(c, statement.statement, new Map([[spec.variable, counter]]));
    const initCounter = set(c, counter, p => {
      const arith = c.addBlock({ type: "math_arithmetic", parent_id: p,
        fields: { type: spec.down ? "add" : "minus" }, is_output: true });
      c.connectInput(arith, c.compileExpression(spec.from, arith), "A", "value");
      c.connectInput(arith, num(c, spec.step, arith), "B", "value");
      c.foldPureNumber(arith);
      return arith;
    }, check);
    const loop = c.addBlock({ type: "repeat_n_times", parent_id: check });
    c.connectInput(loop, compileRepeatCount(c, spec, loop), "times", "value");
    const step = c.addBlock({ type: "change_variables", parent_id: loop,
      fields: { variable: counter, method: spec.down ? "decrease" : "increase" } });
    c.connectInput(step, num(c, spec.step, step), "value", "value");
    const body = c.inLoop(() => loopBody(c, c.statementBodyStatements(bodyStmt), loop));
    const doFirst = chain(c, [step, body]);
    if (doFirst) c.connectInput(loop, doFirst, "DO", "statement");
    c.connectInput(check, chain(c, [initCounter, loop]), "DO0", "statement");
    return check;
  }
  if (decls.length) {
    // A general for uses writable variables, unlike traversal parameters.
    // Give each declaration site its own storage so disjoint loops and inline
    // statement calls can reuse i without colliding in the flat project table.
    const names = new Map(decls.filter(d => ts.isIdentifier(d.name)).map(d =>
      [d.name.text, `__for_local_${++c.helperCount}_${d.name.text}`]));
    // General block shadowing is not implemented. Reject nested declarations
    // instead of accidentally renaming references across their lexical scope.
    const checkShadowing = node => {
      if ((ts.isVariableDeclaration(node) || ts.isParameter(node)) && ts.isIdentifier(node.name)
        && names.has(node.name.text)) c.unsupported(node.name, `Loop variable shadowing is not supported: ${node.name.text}`);
      ts.forEachChild(node, checkShadowing);
    };
    checkShadowing(statement.statement);
    const transformed = ts.transform(statement, [context => {
      const visit = node => {
        if (ts.isShorthandPropertyAssignment(node) && names.has(node.name.text)) {
          return ts.factory.createPropertyAssignment(node.name, ts.factory.createIdentifier(names.get(node.name.text)));
        }
        const propertyName = node.parent && ((ts.isPropertyAccessExpression(node.parent) && node.parent.name === node)
          || (ts.isPropertyAssignment(node.parent) && node.parent.name === node));
        if (ts.isIdentifier(node) && names.has(node.text) && !propertyName) {
          return ts.setTextRange(ts.setOriginalNode(ts.factory.createIdentifier(names.get(node.text)), node), node);
        }
        const updated = ts.visitEachChild(node, visit, context);
        // Callback helpers are indexed by AST identity during preprocessing.
        // Preserve that registration when renamed loop references rebuild calls.
        if (updated !== node && c.helperCalls.has(node)) c.helperCalls.set(updated, c.helperCalls.get(node));
        return updated;
      };
      return node => ts.visitNode(node, visit);
    }]);
    statement = transformed.transformed[0];
    transformed.dispose();
  }
  let init = null;
  if (statement.initializer) {
    init = ts.isVariableDeclarationList(statement.initializer)
      ? chain(c, Array.from(statement.initializer.declarations, d => c.compileVariableDeclaration(d, parent)))
      : compileSequence(c, statement.initializer, parent);
  }
  const id = c.addBlock({ type: statement.condition ? "repeat_forever_until" : "repeat_forever", parent_id: parent });
  if (statement.condition) {
    const not = c.addBlock({ type: "logic_negate", parent_id: id, is_output: true });
    c.connectInput(not, c.compileExpression(statement.condition, not), "logic", "value");
    c.connectInput(id, not, "condition", "value");
  }
  const body = c.inLoop(() => loopBody(c, c.statementBodyStatements(statement.statement), id,
    statement.incrementor ? p => compileSequence(c, statement.incrementor, p) : null));
  c.connectInput(id, body, "DO", "statement");
  return chain(c, [init, id]);
}

export function throwStatement(c, statement, parent) {
  const context = c.tryStack.at(-1);
  if (!context) c.unsupported(statement, "throw requires a local enclosing try/catch; uncaught and cross-function exceptions are not supported");
  let value = statement.expression;
  if (value && ts.isNewExpression(value) && ts.isIdentifier(value.expression) && /Error$/.test(value.expression.text)) {
    value = value.arguments?.[0] ?? ts.factory.createStringLiteral("");
  }
  return chain(c, [set(c, context.error, p => value ? c.compileExpression(value, p)
    : c.addBlock({ type: "text", parent_id: p, fields: { TEXT: "" }, is_output: true }), parent), set(c, context.flag, 1, parent)]);
}

const LENGTH_MUTATING_METHODS = new Set(["push", "pop", "shift", "unshift", "splice"]);
const ELEMENT_MUTATING_METHODS = new Set(["reverse", "sort", "fill", "copyWithin"]);
const HANDLE_LENGTH_METHODS = new Set(["add", "append", "push", "insert", "delete", "remove", "clear", "pop", "shift", "unshift", "splice", "copyTo"]);
const HANDLE_ELEMENT_METHODS = new Set(["replace", "set"]);
const HANDLE_READ_METHODS = new Set(["get", "item", "length", "indexOf", "contains", "show", "hide"]);
const STANDALONE_LENGTH_FNS = new Set(["appendList", "insertList", "deleteListItem", "copyList", "__listDelete", "__listDeleteLast"]);
const STANDALONE_ELEMENT_FNS = new Set(["replaceListItem"]);
const PROJECT_LIST_READS = new Set(["listItem", "listLength", "listIndexOf", "listContains"]);
const PURE_READ_METHODS = new Set([
  "includes", "indexOf", "lastIndexOf", "slice", "concat", "join", "at",
  "charAt", "charCodeAt", "codePointAt", "substring", "substr", "toLowerCase", "toUpperCase",
  "trim", "trimStart", "trimEnd", "startsWith", "endsWith", "repeat", "padStart", "padEnd",
  "split", "toFixed", "toString", "valueOf",
]);
const ARRAY_CALLBACK_METHODS = new Set([
  "every", "some", "find", "findIndex", "map", "filter", "reduce", "forEach",
]);
const PURE_GLOBAL_FNS = new Set([
  "Number", "String", "Boolean", "parseInt", "parseFloat", "isNaN", "isFinite",
  "join", "rangeValue", "scriptVar", "getVar", "splitText", "tempList",
  "Array.isArray", "Number.isNaN", "Number.isFinite", "Number.isInteger",
  "console.log", "console.warn", "console.error",
]);
const SYNC_CONTROL_WRAPPERS = new Set(["warp", "repeatTimes", "forRange", "repeatForever", "repeatUntil", "ifThen", "ifElse"]);
const EVENT_HATS = new Set(["onStart", "onClick", "onKey", "onMessage", "when", "onBumpActor", "keyButton"]);
const REENTRANT_HATS = new Set(["onClick", "onKey", "onMessage", "when", "onBumpActor", "keyButton", "setTimeout", "setInterval"]);
const LOOP_BLOCK_TYPES = new Set(["repeat_forever", "repeat_n_times", "repeat_forever_until", "traverse_number"]);

function unwrapExpr(node) {
  while (node && (ts.isParenthesizedExpression(node) || ts.isAsExpression(node)
    || ts.isTypeAssertionExpression(node) || ts.isNonNullExpression(node)
    || ts.isSatisfiesExpression(node))) {
    node = node.expression;
  }
  return node;
}

function calleePath(expr) {
  expr = unwrapExpr(expr);
  if (!expr) return null;
  if (ts.isIdentifier(expr)) return expr.text;
  if (ts.isPropertyAccessExpression(expr)) {
    const base = calleePath(expr.expression);
    return base ? `${base}.${expr.name.text}` : null;
  }
  return null;
}

function shadowsBuiltin(c, name) {
  return c.inlineFunctions.has(name) || c.functionProcedures.has(name) || c.globalVariables.has(name)
    || c.functionParams?.has(name) || c.lookupExpressionBinding(name) || c.lookupRangeBinding(name);
}

function isListHandleExpr(c, node) {
  return ts.isCallExpression(node) && calleePath(node.expression) === "self.list"
    && node.arguments.length === 1 && ts.isStringLiteral(node.arguments[0]) && !shadowsBuiltin(c, "self");
}

function isProjectListLength(c, call) {
  if (ts.isIdentifier(call.expression)) {
    return call.expression.text === "listLength" && call.arguments.length === 1
      && ts.isStringLiteral(call.arguments[0]) && !shadowsBuiltin(c, "listLength");
  }
  return ts.isPropertyAccessExpression(call.expression) && isListHandleExpr(c, call.expression.expression)
    && call.expression.name.text === "length" && call.arguments.length === 0;
}

function isPureBuiltinCall(call) {
  const path = calleePath(call.expression);
  if (!path) return false;
  return PURE_GLOBAL_FNS.has(path) || path.startsWith("Math.");
}

function allProgramAsts(c) {
  const roots = new Set();
  if (c.sourceFile) roots.add(c.sourceFile);
  for (const file of c.objectSourceFiles ?? []) if (file) roots.add(file);
  for (const event of c.generatedEvents ?? []) if (event) roots.add(event);
  for (const fn of c.inlineFunctions?.values() ?? []) if (fn?.body) roots.add(fn.body);
  return [...roots];
}

export function analyzeProgramConcurrency(c) {
  if (c._forOfConcurrency) return c._forOfConcurrency;
  let eventCount = 0;
  let reentrant = false;
  let hasClones = false;
  let hasTell = false;
  let spriteCount = 0;
  const seen = new Set();
  const visit = node => {
    if (!node || seen.has(node)) return;
    seen.add(node);
    if (ts.isCallExpression(node)) {
      const path = calleePath(node.expression);
      const leaf = path ? path.split(".").at(-1) : null;
      if (path === "sprite") spriteCount++;
      if (leaf === "clone" || leaf === "createClone") hasClones = true;
      if (leaf === "tell" || leaf === "tellAndWait" || leaf === "syncTell") hasTell = true;
      if (leaf && REENTRANT_HATS.has(leaf)) reentrant = true;
      if (leaf && EVENT_HATS.has(leaf)) eventCount++;
    }
    ts.forEachChild(node, visit);
  };
  for (const root of allProgramAsts(c)) visit(root);
  // 顶层的可执行语句会编成一个隐式开始脚本，与 onStart 同时运行，也要算作一个脚本。
  // screen 回调里只能写 sprite，已由 spriteCount 按并发处理。
  for (const statement of c.sourceFile?.statements ?? []) {
    if (ts.isFunctionDeclaration(statement) || ts.isInterfaceDeclaration(statement)
      || ts.isTypeAliasDeclaration(statement) || ts.isImportDeclaration(statement)
      || ts.isExportDeclaration(statement) || ts.isEmptyStatement(statement)
      || (ts.isVariableStatement(statement) && statement.declarationList.declarations.every(d => !d.initializer
        || (c.initialValues && ts.isIdentifier(d.name) && Object.hasOwn(c.initialValues, d.name.text))
        || ts.isLiteralExpression(unwrapExpr(d.initializer)) || ts.isArrayLiteralExpression(unwrapExpr(d.initializer))
        || [ts.SyntaxKind.TrueKeyword, ts.SyntaxKind.FalseKeyword].includes(unwrapExpr(d.initializer).kind)
        || (ts.isPrefixUnaryExpression(unwrapExpr(d.initializer)) && ts.isNumericLiteral(unwrapExpr(d.initializer).operand))))) continue;
    if (ts.isExpressionStatement(statement) && ts.isCallExpression(unwrapExpr(statement.expression))) {
      const path = calleePath(unwrapExpr(statement.expression).expression);
      if (path && (EVENT_HATS.has(path) || path === "sprite" || path === "screen")) continue;
    }
    eventCount++;
    break;
  }
  const result = {
    hasClones,
    hasTell,
    hasConcurrentScripts: reentrant || hasClones || spriteCount > 0 || eventCount > 1,
  };
  c._forOfConcurrency = result;
  return result;
}

function isFreshArrayCreator(c, node) {
  node = unwrapExpr(node);
  if (!node) return false;
  if (ts.isArrayLiteralExpression(node)) return true;
  if (ts.isNewExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === "Array") return true;
  if (ts.isCallExpression(node)) {
    const path = calleePath(node.expression);
    if (path && ["tempList", "splitText", "Array.from", "Array.of"].includes(path)) return !shadowsBuiltin(c, path.split(".")[0]);
    if (ts.isPropertyAccessExpression(node.expression)
      && ["slice", "concat", "map", "filter"].includes(node.expression.name.text)) return true;
  }
  return false;
}

function isSyncControlCallback(fnNode) {
  const parent = fnNode.parent;
  if (!parent || !ts.isCallExpression(parent) || parent.expression === fnNode) return false;
  const path = calleePath(parent.expression);
  return Boolean(path && SYNC_CONTROL_WRAPPERS.has(path.split(".").at(-1)));
}

function ownerScope(node) {
  for (let cur = node?.parent; cur; cur = cur.parent) {
    if ((ts.isFunctionDeclaration(cur) || ts.isFunctionExpression(cur) || ts.isArrowFunction(cur))
      && !isSyncControlCallback(cur)) return cur;
    if (ts.isSourceFile(cur)) return cur;
  }
  return null;
}

function isNonValueIdentifier(node) {
  const parent = node.parent;
  if (!parent) return false;
  if (ts.isPropertyAccessExpression(parent) && parent.name === node) return true;
  if (ts.isPropertyAssignment(parent) && parent.name === node) return true;
  if (ts.isLabeledStatement(parent) && parent.label === node) return true;
  if ((ts.isBreakStatement(parent) || ts.isContinueStatement(parent)) && parent.label === node) return true;
  if (ts.isTypeNode(parent)) return true;
  return false;
}

function isAssignmentTarget(node) {
  let cur = node;
  while (cur.parent && (ts.isParenthesizedExpression(cur.parent) || ts.isAsExpression(cur.parent)
    || ts.isTypeAssertionExpression(cur.parent) || ts.isNonNullExpression(cur.parent)
    || ts.isSatisfiesExpression(cur.parent))) {
    cur = cur.parent;
  }
  const p = cur.parent;
  if (!p) return false;
  if (ts.isBinaryExpression(p) && p.left === cur
    && p.operatorToken.kind >= ts.SyntaxKind.FirstAssignment && p.operatorToken.kind <= ts.SyntaxKind.LastAssignment) {
    return true;
  }
  if ((ts.isPrefixUnaryExpression(p) || ts.isPostfixUnaryExpression(p))
    && (p.operator === ts.SyntaxKind.PlusPlusToken || p.operator === ts.SyntaxKind.MinusMinusToken)
    && p.operand === cur) {
    return true;
  }
  return false;
}

function isPrivateLocalArray(c, name) {
  if (!/^__nekoc_ts_\d+_/.test(name)) return false;
  if (c.functionParams?.has(name) || c.lookupExpressionBinding(name) || c.lookupRangeBinding(name)) return false;
  c._forOfPrivateCache ??= new Map();
  if (c._forOfPrivateCache.has(name)) return c._forOfPrivateCache.get(name);
  const { declarations, references } = loopBindings(c);
  const decl = declarations.get(name);
  if (!decl || !isFreshArrayCreator(c, decl.initializer) || !isLocalOwnedOnlyHere(c, name)) return false;
  const result = references.get(name).every(ref => {
    let cur = ref;
    while (cur.parent && unwrapExpr(cur.parent) === ref) cur = cur.parent;
    const p = cur.parent;
    if (!p) return false;
    if (ts.isForOfStatement(p) || ts.isElementAccessExpression(p)) return p.expression === cur;
    if (!ts.isPropertyAccessExpression(p) || p.expression !== cur) return false;
    const prop = p.name.text;
    if (prop === "length") return !isAssignmentTarget(p);
    if (!ts.isCallExpression(p.parent) || p.parent.expression !== p) return false;
    if (LENGTH_MUTATING_METHODS.has(prop) || PURE_READ_METHODS.has(prop)) return true;
    if (ARRAY_CALLBACK_METHODS.has(prop)) {
      // The final callback parameter can alias (or leak) the array.
      const params = p.parent.arguments[0]?.parameters;
      return params && params.length < (prop === "reduce" ? 4 : 3);
    }
    return ELEMENT_MUTATING_METHODS.has(prop) && ts.isExpressionStatement(p.parent.parent);
  });
  c._forOfPrivateCache.set(name, result);
  return result;
}

function visitWriteTarget(node, write) {
  node = unwrapExpr(node);
  if (ts.isIdentifier(node)) write(node.text);
  else if (ts.isArrayLiteralExpression(node)) node.elements.forEach(element => visitWriteTarget(element, write));
  else if (ts.isSpreadElement(node)) visitWriteTarget(node.expression, write);
}

function visitVariableWrites(node, write) {
  if (ts.isBinaryExpression(node) && node.operatorToken.kind >= ts.SyntaxKind.FirstAssignment
    && node.operatorToken.kind <= ts.SyntaxKind.LastAssignment) return visitWriteTarget(node.left, write);
  if ((ts.isPrefixUnaryExpression(node) || ts.isPostfixUnaryExpression(node))
    && (node.operator === ts.SyntaxKind.PlusPlusToken || node.operator === ts.SyntaxKind.MinusMinusToken)) {
    return visitWriteTarget(node.operand, write);
  }
  if ((ts.isForOfStatement(node) || ts.isForInStatement(node)) && !ts.isVariableDeclarationList(node.initializer)) {
    return visitWriteTarget(node.initializer, write);
  }
  // DSL writes bypass TS's lexical references and even `const`. A name
  // resolved later (e.g. an inline parameter) may denote any project variable.
  if (!ts.isCallExpression(node)) return;
  const target = node.expression;
  const method = ts.isPropertyAccessExpression(target) ? target.name.text : target.text;
  let arg;
  if (method === "setVar" || method === "changeVar") {
    arg = node.arguments[0];
  } else if ((method === "set" || method === "change") && ts.isPropertyAccessExpression(target)
    && ts.isCallExpression(target.expression) && calleePath(target.expression.expression) === "self.var") {
    arg = target.expression.arguments[0];
  } else return;
  write(arg && ts.isStringLiteral(arg) ? arg.text : null);
}

function writesVariable(root, varName) {
  let written = false;
  const write = name => { if (name === null || name === varName) written = true; };
  const visit = node => {
    if (!node || written) return;
    visitVariableWrites(node, write);
    ts.forEachChild(node, visit);
  };
  visit(root);
  return written;
}

function analyzeLoopBody(c, bodyNode, sourceKind, sourceName, boundedIndex = null) {
  if (sourceKind === "fresh") return { lengthSafe: true, elementsSafe: true };
  let lengthSafe = true;
  let elementsSafe = true;
  const isOtherPrivate = target => {
    target = unwrapExpr(target);
    return Boolean(target && ts.isIdentifier(target) && target.text !== sourceName
      && isPrivateLocalArray(c, target.text));
  };
  const touchesSource = target => {
    target = unwrapExpr(target);
    if (sourceKind === "private") return Boolean(target && ts.isIdentifier(target) && target.text === sourceName);
    return !isOtherPrivate(target);
  };
  const visit = node => {
    if (!node || (!lengthSafe && !elementsSafe)) return;
    if (ts.isDeleteExpression(node)) {
      lengthSafe = false;
      elementsSafe = false;
      return;
    }
    if ((ts.isBinaryExpression(node) && node.operatorToken.kind >= ts.SyntaxKind.FirstAssignment
      && node.operatorToken.kind <= ts.SyntaxKind.LastAssignment)
      || ((ts.isPrefixUnaryExpression(node) || ts.isPostfixUnaryExpression(node))
        && (node.operator === ts.SyntaxKind.PlusPlusToken || node.operator === ts.SyntaxKind.MinusMinusToken))) {
      const lhs = unwrapExpr(ts.isBinaryExpression(node) ? node.left : node.operand);
      if (lhs && ts.isPropertyAccessExpression(lhs) && lhs.name.text === "length" && touchesSource(lhs.expression)) {
        lengthSafe = false;
        elementsSafe = false;
      } else if (lhs && ts.isElementAccessExpression(lhs) && touchesSource(lhs.expression)) {
        const index = unwrapExpr(lhs.argumentExpression);
        if (!boundedIndex || !index || !ts.isIdentifier(index) || index.text !== boundedIndex) lengthSafe = false;
        elementsSafe = false;
      }
    } else if (ts.isCallExpression(node)) {
      if (sourceKind !== "private" && ts.isIdentifier(node.expression) && shadowsBuiltin(c, node.expression.text)) {
        lengthSafe = false;
        elementsSafe = false;
      } else if (isPureBuiltinCall(node) || (sourceKind === "project" && (isListHandleExpr(c, node)
        || (ts.isIdentifier(node.expression) && PROJECT_LIST_READS.has(node.expression.text))))) {
        // Pure built-in; still scan arguments below.
      } else if (ts.isPropertyAccessExpression(node.expression)) {
        const receiver = unwrapExpr(node.expression.expression);
        const method = node.expression.name.text;
        if (isListHandleExpr(c, receiver)) {
          if (HANDLE_LENGTH_METHODS.has(method)) {
            if (sourceKind !== "private") { lengthSafe = false; elementsSafe = false; }
          } else if (HANDLE_ELEMENT_METHODS.has(method)) {
            if (sourceKind !== "private") elementsSafe = false;
          } else if (!HANDLE_READ_METHODS.has(method) && sourceKind !== "private") {
            lengthSafe = false;
            elementsSafe = false;
          }
        } else if (LENGTH_MUTATING_METHODS.has(method)) {
          if (touchesSource(receiver)) { lengthSafe = false; elementsSafe = false; }
        } else if (ELEMENT_MUTATING_METHODS.has(method)) {
          if (touchesSource(receiver)) elementsSafe = false;
          // sort(compareFn) invokes a user callback that could mutate non-private lists.
          if (method === "sort" && node.arguments.length > 0 && sourceKind !== "private") {
            lengthSafe = false;
            elementsSafe = false;
          }
        } else if (!PURE_READ_METHODS.has(method) && sourceKind !== "private") {
          lengthSafe = false;
          elementsSafe = false;
        }
      } else {
        const path = calleePath(node.expression);
        if (path && STANDALONE_LENGTH_FNS.has(path)) {
          if (sourceKind !== "private") { lengthSafe = false; elementsSafe = false; }
        } else if (path && STANDALONE_ELEMENT_FNS.has(path)) {
          if (sourceKind !== "private") elementsSafe = false;
        } else if (!(path && SYNC_CONTROL_WRAPPERS.has(path)) && sourceKind !== "private") {
          lengthSafe = false;
          elementsSafe = false;
        }
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(bodyNode);
  return { lengthSafe, elementsSafe };
}

function insideNestedLoop(c, blockId, loopId) {
  let cur = c.blocks[blockId]?.parent_id;
  while (cur && cur !== loopId) {
    if (LOOP_BLOCK_TYPES.has(c.blocks[cur]?.type)) return true;
    cur = c.blocks[cur]?.parent_id;
  }
  return cur !== loopId;
}

const PURE_BOUND_MATH = new Set([
  "Math.floor", "Math.ceil", "Math.round", "Math.trunc", "Math.abs", "Math.min", "Math.max",
]);
const INT_BOUND_MATH = new Set([
  "Math.floor", "Math.ceil", "Math.round", "Math.trunc", "Math.imul", "Math.clz32",
]);
const INT_BOUND_BINARY_OPS = new Set([
  ts.SyntaxKind.PlusToken, ts.SyntaxKind.MinusToken, ts.SyntaxKind.AsteriskToken,
]);
const BITWISE_BINARY_OPS = new Set([
  ts.SyntaxKind.BarToken, ts.SyntaxKind.AmpersandToken, ts.SyntaxKind.CaretToken,
  ts.SyntaxKind.LessThanLessThanToken, ts.SyntaxKind.GreaterThanGreaterThanToken,
  ts.SyntaxKind.GreaterThanGreaterThanGreaterThanToken,
]);

function renameForBody(c, bodyNode, names) {
  const transformed = ts.transform(bodyNode, [context => {
    const visit = node => {
      if (ts.isShorthandPropertyAssignment(node) && names.has(node.name.text)) {
        return ts.factory.createPropertyAssignment(node.name, ts.factory.createIdentifier(names.get(node.name.text)));
      }
      const propertyName = node.parent && ((ts.isPropertyAccessExpression(node.parent) && node.parent.name === node)
        || (ts.isPropertyAssignment(node.parent) && node.parent.name === node));
      if (ts.isIdentifier(node) && names.has(node.text) && !propertyName) {
        return ts.setTextRange(ts.setOriginalNode(ts.factory.createIdentifier(names.get(node.text)), node), node);
      }
      const updated = ts.visitEachChild(node, visit, context);
      if (updated !== node && c.helperCalls.has(node)) c.helperCalls.set(updated, c.helperCalls.get(node));
      return updated;
    };
    return node => ts.visitNode(node, visit);
  }]);
  const result = transformed.transformed[0];
  transformed.dispose();
  return result;
}

// The lowered AST uses unique names for lexical bindings. Scan all scripts,
// imported functions and generated callbacks once. A write or duplicate
// declaration disqualifies a name even if it precedes the declaration.
function loopBindings(c) {
  if (c._loopBindings) return c._loopBindings;
  const declarations = new Map(), references = new Map(), calls = new Map();
  const invalidate = name => declarations.set(name, null);
  const add = (map, name, node) => {
    if (!map.has(name)) map.set(name, []);
    map.get(name).push(node);
  };
  const seen = new Set();
  const scan = node => {
    if (seen.has(node)) return;
    seen.add(node);
    if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name)) {
      const name = node.name.text;
      declarations.set(name, !declarations.has(name) && node.initializer ? node : null);
    } else if (ts.isParameter(node) && ts.isIdentifier(node.name)) {
      invalidate(node.name.text);
    } else if (ts.isIdentifier(node) && /^__nekoc_ts_\d+_/.test(node.text) && !isNonValueIdentifier(node)
      && !(node.parent && ts.isVariableDeclaration(node.parent) && node.parent.name === node)) {
      add(references, node.text, node);
    } else if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && c.functionProcedures.has(node.expression.text)) {
      add(calls, node.expression.text, node);
    }
    visitVariableWrites(node, invalidate);
    ts.forEachChild(node, scan);
  };
  for (const root of allProgramAsts(c)) scan(root);
  // A dynamic named write prevents all declaration-based proofs.
  if (declarations.has(null)) declarations.clear();
  c._loopBindings = { declarations, references, calls };
  return c._loopBindings;
}

// Only fold exact integer arithmetic. In particular KN's remainder for
// negative operands need not have the same sign as JavaScript's.
export function countedInteger(c, node, variable, values = new Map()) {
  const type = c.expressionType(node);
  if (type && type !== "number") return null;
  node = unwrapExpr(node);
  if (ts.isNumericLiteral(node)) return Number.isSafeInteger(Number(node.text)) ? Number(node.text) : null;
  if (ts.isIdentifier(node)) {
    const name = node.text;
    if (name === variable || c.functionParams?.has(name) || c.lookupExpressionBinding(name)
      || c.lookupRangeBinding(name) || !c.globalVariables.has(name)) return null;
    const decl = loopBindings(c).declarations.get(name);
    const statement = decl?.parent?.parent;
    if (!statement || !ts.isVariableStatement(statement) || !(decl.parent.flags & ts.NodeFlags.Const)) return null;
    const scope = statement.parent;
    // Require an earlier declaration in an enclosing block. A project
    // variable can also be changed by name or by another script.
    if (!scope || decl.end > node.pos || !ts.findAncestor(node, ancestor => ancestor === scope)) return null;
    if (ts.isSourceFile(scope) && (analyzeProgramConcurrency(c).hasConcurrentScripts
      || !Object.hasOwn(c.initialValues, name))) return null;
    if (!values.has(decl)) {
      values.set(decl, null);
      values.set(decl, countedInteger(c, decl.initializer, variable, values));
    }
    return values.get(decl);
  }
  if (ts.isPrefixUnaryExpression(node) && (node.operator === ts.SyntaxKind.MinusToken
    || node.operator === ts.SyntaxKind.PlusToken)) {
    const value = countedInteger(c, node.operand, variable, values);
    if (value !== null) return node.operator === ts.SyntaxKind.MinusToken ? -value : value;
  }
  if (ts.isBinaryExpression(node) && INT_BOUND_BINARY_OPS.has(node.operatorToken.kind)) {
    const a = countedInteger(c, node.left, variable, values);
    const b = countedInteger(c, node.right, variable, values);
    if (a === null || b === null) return null;
    const result = node.operatorToken.kind === ts.SyntaxKind.PlusToken ? a + b
      : node.operatorToken.kind === ts.SyntaxKind.MinusToken ? a - b : a * b;
    return Number.isSafeInteger(result) ? result : null;
  }
  return null;
}

// A number annotation alone cannot exclude infinity or a stalled i++ at 2^53.
// Bound a procedure parameter from its actual arguments, without treating
// an integral sample as a proof that the parameter is an integer start.
function parameterBound(c, name, inspect) {
  const fn = c.currentFunction;
  const index = fn?.params.indexOf(name) ?? -1;
  if (index < 0 || fn.recursive) return null;
  const calls = loopBindings(c).calls.get(fn.name);
  if (!calls) return null;
  let max = 0;
  for (const call of calls) {
    const arg = call.arguments[index] ?? fn.defaults?.[index];
    const bound = arg && inspect(arg);
    if (!bound) return null;
    max = Math.max(max, bound.max);
  }
  return { max, integer: false };
}

// The guard and the range both evaluate each endpoint. Admit only pure
// expressions, tracking an upper bound on their absolute value through
// arithmetic and aliases. Checking literals alone misses e.g. 2^52 * 2.
function countedBound(c, node, variable, values = new Map()) {
  if (c.expressionType(node) === "string") return null;
  node = unwrapExpr(node);
  const inspect = child => countedBound(c, child, variable, values);
  const bound = (max, integer = true) => max <= Number.MAX_SAFE_INTEGER ? { max, integer } : null;
  if (ts.isNumericLiteral(node)) {
    const value = Number(node.text);
    return bound(Math.abs(value), Number.isInteger(value));
  }
  if (ts.isIdentifier(node)) {
    const name = node.text;
    if (name === variable || name === "Infinity") return null;
    if (c.lookupRangeBinding(name)) return c.countedRanges.get(name)?.bound ?? null;
    if (!values.has(name)) {
      values.set(name, null);
      const init = c.lookupExpressionBinding(name) ?? loopBindings(c).declarations.get(name)?.initializer;
      values.set(name, init ? inspect(init) : c.functionParams?.has(name) ? parameterBound(c, name, inspect) : null);
    }
    return values.get(name);
  }
  if (ts.isPrefixUnaryExpression(node)) {
    if (node.operator === ts.SyntaxKind.PlusToken || node.operator === ts.SyntaxKind.MinusToken) return inspect(node.operand);
    if (node.operator === ts.SyntaxKind.TildeToken && inspect(node.operand)) return bound(0xffffffff);
  }
  if (ts.isBinaryExpression(node)) {
    const op = node.operatorToken.kind;
    const a = inspect(node.left), b = inspect(node.right);
    if (!a || !b) return null;
    if (BITWISE_BINARY_OPS.has(op)) return bound(0xffffffff);
    if (INT_BOUND_BINARY_OPS.has(op)) {
      return bound(op === ts.SyntaxKind.AsteriskToken ? a.max * b.max : a.max + b.max, a.integer && b.integer);
    }
    if (op === ts.SyntaxKind.SlashToken || op === ts.SyntaxKind.PercentToken) {
      const divisor = countedInteger(c, node.right, variable);
      if (divisor) return bound(op === ts.SyntaxKind.SlashToken ? a.max / Math.abs(divisor) : b.max, false);
    }
  }
  if (ts.isPropertyAccessExpression(node) && node.name.text === "length") {
    const target = unwrapExpr(node.expression);
    if (!ts.isIdentifier(target) || target.text === variable || c.lookupExpressionBinding(target.text)) return null;
    const array = c.isArrayExpression(target);
    if (!array && !c.isStringExpression(target)) return null;
    if (analyzeProgramConcurrency(c).hasConcurrentScripts && (array ? !isPrivateLocalArray(c, target.text)
      : !c.functionParams?.has(target.text) && !isLocalOwnedOnlyHere(c, target.text))) return null;
    return bound(0xffffffff);
  }
  if (ts.isCallExpression(node)) {
    if (isProjectListLength(c, node)) return analyzeProgramConcurrency(c).hasConcurrentScripts ? null : bound(0xffffffff);
    const path = calleePath(node.expression);
    if (PURE_BOUND_MATH.has(path) && !shadowsBuiltin(c, "Math") && node.arguments.length) {
      const args = node.arguments.map(inspect);
      if (args.some(arg => !arg)) return null;
      return bound(Math.ceil(Math.max(...args.map(arg => arg.max))), INT_BOUND_MATH.has(path) || args.every(arg => arg.integer));
    }
  }
  return null;
}

function countedLoop(c, statement) {
  const spec = c.nativeForLoopSpec(statement);
  if (!spec || writesVariable(statement.statement, spec.variable)) return null;
  const shadows = node => ((ts.isVariableDeclaration(node) || ts.isParameter(node))
    && ts.isIdentifier(node.name) && node.name.text === spec.variable) || ts.forEachChild(node, shadows);
  if (shadows(statement.statement)) return null;
  const from = countedBound(c, spec.from, spec.variable);
  if (!from?.integer) return null;
  const to = countedBound(c, spec.to, spec.variable);
  // Only i < xs.length proves xs[i] cannot append. Do not propagate this
  // proof through arithmetic, aliases, or a non-literal start.
  const index = !spec.down && spec.exclusiveEnd && ts.isNumericLiteral(unwrapExpr(spec.from)) ? spec.variable : null;
  if (!to || !isBoundInvariant(c, spec.to, statement, new Set(), index)) return null;
  const useTraverse = !c.inSprite && !c.currentFunction?.event && (!c.currentFunction
    || (c.currentFunction.scriptLocals && !c.currentFunction.recursive && !analyzeProgramConcurrency(c).hasConcurrentScripts));
  if (!useTraverse) {
    // repeat_n_times starts its counter one step earlier and uses a uint32
    // trip count in the VM. Both the subtraction and the count must fit.
    const distance = from.max + Math.ceil(to.max);
    if (!Number.isSafeInteger(from.max + spec.step) || distance > Number.MAX_SAFE_INTEGER
      || Math.floor((distance - Number(spec.exclusiveEnd)) / spec.step) >= 0xffffffff) return null;
  }
  return { ...spec, useTraverse, integerTo: to.integer, bound: { integer: true, max: Math.max(from.max, to.max) } };
}

function bodyHasOpaqueCall(c, bodyNode) {
  let opaque = false;
  const visit = node => {
    if (!node || opaque) return;
    if (ts.isCallExpression(node)) {
      if (ts.isIdentifier(node.expression) && shadowsBuiltin(c, node.expression.text)) {
        opaque = true;
      } else if (isPureBuiltinCall(node)) {
        // Pure built-in; continue scanning arguments.
      } else if (ts.isPropertyAccessExpression(node.expression)) {
        const receiver = unwrapExpr(node.expression.expression);
        const method = node.expression.name.text;
        if (isListHandleExpr(c, receiver)) {
          if (!HANDLE_READ_METHODS.has(method) && !HANDLE_LENGTH_METHODS.has(method)
            && !HANDLE_ELEMENT_METHODS.has(method)) opaque = true;
        } else if (method === "sort" && node.arguments.length > 0) {
          opaque = true;
        } else if (!PURE_READ_METHODS.has(method) && !LENGTH_MUTATING_METHODS.has(method)
          && !ELEMENT_MUTATING_METHODS.has(method)) {
          opaque = true;
        }
      } else {
        const path = calleePath(node.expression);
        if (!(path && (SYNC_CONTROL_WRAPPERS.has(path) || STANDALONE_LENGTH_FNS.has(path)
          || STANDALONE_ELEMENT_FNS.has(path)))) {
          opaque = true;
        }
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(bodyNode);
  return opaque;
}

function isLocalOwnedOnlyHere(c, name) {
  const { declarations, references } = loopBindings(c);
  const owner = ownerScope(declarations.get(name));
  return owner && !ts.isSourceFile(owner) && references.get(name)?.every(ref => ownerScope(ref) === owner);
}

function isInvariantScalarVar(c, name, statement, visiting = new Set()) {
  if (c.lookupRangeBinding(name)) return true;
  const bound = c.lookupExpressionBinding(name);
  if (bound) {
    if (visiting.has(name)) return false;
    visiting.add(name);
    try { return isBoundInvariant(c, bound, statement, visiting); }
    finally { visiting.delete(name); }
  }
  if (writesVariable(statement.statement, name)) return false;
  if (c.functionParams?.has(name)) return true;
  if (/^__nekoc_ts_\d+_/.test(name)) return isLocalOwnedOnlyHere(c, name);
  const { hasConcurrentScripts } = analyzeProgramConcurrency(c);
  if (hasConcurrentScripts) return false;
  return !bodyHasOpaqueCall(c, statement.statement);
}

function isBoundInvariant(c, expr, statement, visiting = new Set(), boundedIndex = null) {
  expr = unwrapExpr(expr);
  if (!expr) return false;
  if (ts.isNumericLiteral(expr)) return true;
  if (ts.isPrefixUnaryExpression(expr)) return isBoundInvariant(c, expr.operand, statement, visiting);
  if (ts.isBinaryExpression(expr)) {
    return isBoundInvariant(c, expr.left, statement, visiting) && isBoundInvariant(c, expr.right, statement, visiting);
  }
  if (ts.isPropertyAccessExpression(expr) && expr.name.text === "length") {
    const target = unwrapExpr(expr.expression);
    if (!target || !ts.isIdentifier(target)) return false;
    if (c.lookupExpressionBinding(target.text) || c.lookupRangeBinding(target.text)) return false;
    if (writesVariable(statement.statement, target.text)) return false;
    if (c.isArrayExpression(target)) {
      const sourceKind = !c.functionParams?.has(target.text) && isPrivateLocalArray(c, target.text)
        ? "private" : "other";
      if (sourceKind === "other" && analyzeProgramConcurrency(c).hasConcurrentScripts) return false;
      // Never pass the index proof through aliases, arithmetic on length,
      // or an inlined binding. Only this exact private array is in bounds.
      return analyzeLoopBody(c, statement.statement, sourceKind, target.text,
        sourceKind === "private" ? boundedIndex : null).lengthSafe;
    }
    // A plain object's `length` is an arbitrary mutable property.
    return c.isStringExpression(target) && isInvariantScalarVar(c, target.text, statement, visiting);
  }
  if (ts.isCallExpression(expr)) {
    if (isProjectListLength(c, expr)) {
      if (analyzeProgramConcurrency(c).hasConcurrentScripts) return false;
      // KN replace_list_item can append past the end, even when the TS
      // source uses a replacement API. Require read-only list access here.
      const { lengthSafe, elementsSafe } = analyzeLoopBody(c, statement.statement, "project", null);
      return lengthSafe && elementsSafe;
    }
    const path = calleePath(expr.expression);
    if (path && PURE_BOUND_MATH.has(path)) {
      return expr.arguments.every(arg => isBoundInvariant(c, arg, statement, visiting));
    }
    return false;
  }
  if (ts.isIdentifier(expr)) return isInvariantScalarVar(c, expr.text, statement, visiting);
  return false;
}

function compileRepeatCount(c, spec, parent) {
  // 外层 controls_if 已保证 from <= limit（递增）或 from >= limit（递减）且非 NaN。
  // 迭代次数 = floor((limit - from) / step) + 1（递减为 (from - limit)）。
  const addOne = c.addBlock({ type: "math_arithmetic", parent_id: parent, fields: { type: "add" }, is_output: true });
  const buildDiff = p => {
    const diff = c.addBlock({ type: "math_arithmetic", parent_id: p, fields: { type: "minus" }, is_output: true });
    if (spec.down) {
      c.connectInput(diff, c.compileExpression(spec.from, diff), "A", "value");
      c.connectInput(diff, c.compileForLoopLimit(spec, diff), "B", "value");
    } else {
      c.connectInput(diff, c.compileForLoopLimit(spec, diff), "A", "value");
      c.connectInput(diff, c.compileExpression(spec.from, diff), "B", "value");
    }
    c.foldPureNumber(diff);
    return diff;
  };
  if (spec.step === 1) {
    c.connectInput(addOne, buildDiff(addOne), "A", "value");
  } else {
    const floor = c.addBlock({ type: "math_round", parent_id: addOne, fields: { type: "round_down" }, is_output: true });
    const div = c.addBlock({ type: "math_arithmetic", parent_id: floor, fields: { type: "divide" }, is_output: true });
    c.connectInput(div, buildDiff(div), "A", "value");
    c.connectInput(div, num(c, spec.step, div), "B", "value");
    c.foldPureNumber(div);
    c.connectInput(floor, div, "num", "value");
    c.foldPureNumber(floor);
    c.connectInput(addOne, floor, "A", "value");
  }
  c.connectInput(addOne, num(c, 1, addOne), "B", "value");
  c.foldPureNumber(addOne);
  return addOne;
}

export function forOf(c, statement, parent, listName, source) {
  if (statement.awaitModifier) c.unsupported(statement, "for await...of is not supported");
  const decl = ts.isVariableDeclarationList(statement.initializer) ? statement.initializer.declarations[0] : null;
  const binding = decl?.name ?? statement.initializer;
  if (!ts.isIdentifier(binding)) c.unsupported(statement.initializer, "for...of needs a simple loop variable");
  if (listName === null && !c.isArrayExpression(source)) {
    c.unsupported(statement.expression, "for...of requires a known array or project list; strings, generators and other iterables are not supported");
  }
  const variable = binding.text;
  if (c.functionParams?.has(variable) || c.lookupExpressionBinding(variable)
    || c.lookupRangeBinding(variable) || (decl && c.globalVariables.has(variable))) {
    c.unsupported(binding, `Loop variable shadowing is not supported: ${variable}`);
  }
  const rawSource = unwrapExpr(source);
  const sourceIdent = listName === null && ts.isIdentifier(rawSource)
    && !c.lookupExpressionBinding(rawSource.text) && !c.lookupRangeBinding(rawSource.text)
    ? rawSource.text : null;
  const sourceKind = listName === null && ts.isArrayLiteralExpression(rawSource)
    ? "fresh"
    : sourceIdent && !c.functionParams?.has(sourceIdent) && isPrivateLocalArray(c, sourceIdent)
      ? "private"
      : "other";
  const { hasConcurrentScripts } = analyzeProgramConcurrency(c);
  const bodySafety = c.target.numberTraversal && !(sourceKind === "other" && hasConcurrentScripts)
    ? analyzeLoopBody(c, statement.statement, sourceKind, sourceIdent)
    : { lengthSafe: false, elementsSafe: false };

  const name = `__for_of_${++c.helperCount}`;
  const iterable = `${name}_source`, counter = `${name}_index`;
  if (!bodySafety.lengthSafe) {
    c.globalVariables.add(variable);
    c.globalVariables.add(iterable);
    c.globalVariables.add(counter);
    c.arrayVariables.add(iterable);
    const save = listName === null ? set(c, iterable, p => c.compileExpression(source, p), parent) : null;
    const connectList = id => listName !== null ? c.connectListInput(id, "list", listName)
      : c.connectInput(id, get(c, iterable, id), "list", "value");
    const id = c.addBlock({ type: "repeat_forever_until", parent_id: parent });
    const condition = c.addBlock({ type: "logic_compare", parent_id: id, fields: { OP: "GTE" }, is_output: true });
    c.connectInput(condition, get(c, counter, condition), "A", "value");
    const length = c.addBlock({ type: "list_length", parent_id: condition, is_output: true });
    connectList(length);
    c.connectInput(condition, length, "B", "value");
    c.connectInput(id, condition, "condition", "value");
    // List indices are one-based. Increment before loading the current item;
    // continue skips the remaining body, never the iterator advancement.
    const step = c.addBlock({ type: "change_variables", parent_id: id, fields: { variable: counter, method: "increase" } });
    c.connectInput(step, num(c, 1, step), "value", "value");
    const assign = set(c, variable, p => {
      const item = c.addBlock({ type: "list_item", parent_id: p, fields: { item: "any" }, is_output: true });
      connectList(item);
      c.connectInput(item, get(c, counter, item), "list_index", "value");
      return item;
    }, id);
    const body = c.inLoop(() => loopBody(c, c.statementBodyStatements(statement.statement), id));
    c.connectInput(id, chain(c, [step, assign, body]), "DO", "statement");
    return chain(c, [save, set(c, counter, 0, parent), id]);
  }

  // 确认循环期间列表长度不变：
  // - 非重入且非并发执行时用 traverse_number（长度只在入口求值一次，无需计数变量，空列表由外层 > 0 守卫跳过）；
  // - 可能并发或递归执行时改用 repeat_n_times（官方 runtime_data.arbitrary_data 按积木 id 全局共享，
  //   而 repeat_n_times 的次数与脚本变量/调用帧按执行实例隔离）。
  const useTraverse = !c.inSprite && !c.currentFunction?.event
    && (!c.currentFunction || (Boolean(c.currentFunction.scriptLocals) && !c.currentFunction.recursive && !hasConcurrentScripts));
  // 只有局部数组（会被提升为脚本变量）或过程参数才直接读源标识符；
  // 全局数组仍复制到 __for_of_N_source，让中端把迭代源提升成脚本变量（读比全局便宜约 4 倍）。
  const directSource = listName === null && sourceIdent !== null
    && (sourceKind === "private"
      || (Boolean(c.functionParams?.has(sourceIdent)) && !writesVariable(statement.statement, sourceIdent)));
  let save = null;
  if (listName === null && !directSource) {
    c.globalVariables.add(iterable);
    c.arrayVariables.add(iterable);
    save = set(c, iterable, p => c.compileExpression(source, p), parent);
  }
  const connectList = id => listName !== null
    ? c.connectListInput(id, "list", listName)
    : directSource
      ? c.connectInput(id, c.compileExpression(rawSource, id), "list", "value")
      : c.connectInput(id, get(c, iterable, id), "list", "value");

  let loopOuter, loopId, initCounter = null, step = null, getIndex;
  if (useTraverse) {
    const guardIf = c.addBlock({ type: "controls_if", parent_id: parent });
    const nonEmpty = c.addBlock({ type: "logic_compare", parent_id: guardIf, fields: { OP: "GT" }, is_output: true });
    const guardLen = c.addBlock({ type: "list_length", parent_id: nonEmpty, is_output: true });
    connectList(guardLen);
    c.connectInput(nonEmpty, guardLen, "A", "value");
    c.connectInput(nonEmpty, num(c, 0, nonEmpty), "B", "value");
    c.connectInput(guardIf, nonEmpty, "IF0", "value");
    loopId = c.addBlock({
      type: "traverse_number",
      parent_id: guardIf,
      mutation: '<mutation xmlns="http://www.w3.org/1999/xhtml" items="2"></mutation>',
    });
    const paramId = c.addBlock({
      type: "traverse_number_param",
      parent_id: loopId,
      fields: { TEXT: counter },
      is_output: true,
    });
    c.connectInput(loopId, paramId, "value", "value");
    c.connectInput(loopId, num(c, 1, loopId), "from", "value");
    const toLen = c.addBlock({ type: "list_length", parent_id: loopId, is_output: true });
    connectList(toLen);
    c.connectInput(loopId, toLen, "to", "value");
    c.connectInput(loopId, num(c, 1, loopId), "by", "value");
    c.connectInput(guardIf, loopId, "DO0", "statement");
    loopOuter = guardIf;
    getIndex = p => c.addBlock({ type: "traverse_number_value", parent_id: p, fields: { TEXT: counter }, is_output: true });
  } else {
    c.globalVariables.add(counter);
    initCounter = set(c, counter, 0, parent);
    loopId = c.addBlock({ type: "repeat_n_times", parent_id: parent });
    const timesLen = c.addBlock({ type: "list_length", parent_id: loopId, is_output: true });
    connectList(timesLen);
    c.connectInput(loopId, timesLen, "times", "value");
    step = c.addBlock({ type: "change_variables", parent_id: loopId, fields: { variable: counter, method: "increase" } });
    c.connectInput(step, num(c, 1, step), "value", "value");
    loopOuter = loopId;
    getIndex = p => get(c, counter, p);
  }

  const hadGlobal = c.globalVariables.has(variable);
  c.globalVariables.add(variable);
  const beforeBlocks = new Set(Object.keys(c.blocks));
  const beforeProcs = c.procedures.length;
  const body = c.inLoop(() => loopBody(c, c.statementBodyStatements(statement.statement), loopId));

  const reads = [];
  let otherUses = 0;
  for (const [id, block] of Object.entries(c.blocks)) {
    if (beforeBlocks.has(id) || block.fields?.variable !== variable) continue;
    if (block.type === "variables_get" && !c.namedVariableBlocks?.has(block)) reads.push(id);
    else otherUses++;
  }
  for (const proc of c.procedures.slice(beforeProcs)) {
    for (const block of Object.values(proc.workspaceData.blocks)) {
      if (block.fields?.variable === variable) otherUses++;
    }
  }

  const blockScopedDecl = Boolean(decl && (statement.initializer.flags & ts.NodeFlags.BlockScoped));
  let assign = null;
  if (blockScopedDecl && otherUses === 0 && reads.length === 0) {
    if (!hadGlobal) c.globalVariables.delete(variable);
  } else if (blockScopedDecl && otherUses === 0 && reads.length === 1
    && bodySafety.elementsSafe && !insideNestedLoop(c, reads[0], loopId)) {
    const readId = reads[0];
    const block = c.blocks[readId];
    block.type = "list_item";
    block.fields = { item: "any" };
    connectList(readId);
    c.connectInput(readId, getIndex(readId), "list_index", "value");
    if (!hadGlobal) c.globalVariables.delete(variable);
  } else {
    assign = set(c, variable, p => {
      const item = c.addBlock({ type: "list_item", parent_id: p, fields: { item: "any" }, is_output: true });
      connectList(item);
      c.connectInput(item, getIndex(item), "list_index", "value");
      return item;
    }, loopId);
  }

  const doFirst = chain(c, useTraverse ? [assign, body] : [step, assign, body]);
  if (doFirst) c.connectInput(loopId, doFirst, "DO", "statement");
  return chain(c, [save, initCounter, loopOuter]);
}

export function validateFinally(c, statement) {
  if (!statement.finallyBlock) return;
  // A finally must run on every completion. Returns still use the procedure
  // runtime directly, so reject abrupt shapes rather than silently skip it.
  const visit = node => {
    if (ts.isFunctionLike(node)) return;
    if (ts.isReturnStatement(node) || ts.isBreakStatement(node) || ts.isContinueStatement(node) || ts.isThrowStatement(node)) {
      c.unsupported(node, "Abrupt control flow with try/finally is not supported; finally must not be skipped");
    }
    ts.forEachChild(node, visit);
  };
  visit(statement);
}
