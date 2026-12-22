import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { compileFile } from "../ts/compile-ts.mjs";

const bin = path.resolve("target/debug", process.platform === "win32" ? "nekoc.exe" : "nekoc");
const compile = (source, options = {}) =>
  compileFile("main.ts", { readFile: name => name.endsWith("main.ts") ? source : undefined }, options);
const blockList = ws => Object.values(ws.blocks);
const blockTypes = ws => blockList(ws).map(b => b.type);
const input = (ws, block, name) => {
  const edge = Object.entries(ws.connections[block.id]).find(([, link]) => link.input_name === name);
  assert.ok(edge, `${block.type}.${name}`);
  return ws.blocks[edge[0]];
};
const scriptName = block => {
  try { return JSON.parse(block.fields.variable).name; } catch { return undefined; }
};

test("KN 整数累加只保留原顺序的增减和各自的右值", () => {
  const report = compile(`let out = 0;
    onStart(() => { warp(() => {
      let s = -3, n = 0;
      for (let i = 9; i >= -1; i -= 2) { s += i; ++n; s -= 2; n++; s -= i; }
      out = s + n;
    }); });`);
  const ws = report.workspaceData;
  const changes = blockList(ws).filter(b => b.type === "change_variables");
  assert.deepEqual(changes.map(b => b.fields.method), ["increase", "increase", "decrease", "increase", "decrease"]);
  assert.deepEqual(changes.map(b => b.fields.variable.split("_").at(-1)), ["s", "n", "s", "n", "s"]);
  for (let i = 1; i < changes.length; i++) {
    assert.equal(ws.connections[changes[i - 1].id][changes[i].id].type, "next");
  }
  assert.deepEqual(changes.map(b => {
    const inputs = Object.entries(ws.connections[b.id]).filter(([, edge]) => edge.type === "input");
    assert.equal(inputs.length, 1);
    const [[id, edge]] = inputs;
    assert.equal(edge.input_name, "value");
    assert.equal(ws.blocks[id].parent_id, b.id);
    return ws.blocks[id].fields.NUM ?? ws.blocks[id].type;
  }), ["traverse_number_value", "1", "2", "1", "traverse_number_value"]);
  assert.equal(blockTypes(ws).filter(t => t === "math_arithmetic").length, 1);
  assert.ok(Object.keys(report.sourceMap).every(id => ws.blocks[id]));
});

test("KN 整数累加保留过程内官方脚本变量描述符", () => {
  const report = compile(`let out = 0;
    function sum() { let s = 0; for (let i = 0; i < 20000; i++) s += i; return s; }
    onStart(() => { out = sum(); });`);
  const blocks = blockList(report.procedures.find(p => p.name === "sum").workspaceData);
  const change = blocks.find(b => b.type === "change_variables");
  const name = blocks.find(b => b.type === "script_variables_param").fields.TEXT;
  assert.deepEqual(JSON.parse(change.fields.variable), { name, type: "NEKO_SCRIPT_VARIABLE_TYPE-957f2554-87af" });
  assert.equal(blocks.find(b => b.type === "variables_set").fields.variable, change.fields.variable);
  assert.equal(blocks.filter(b => b.type === "script_variables_value").length, 1);
});

test("KN 整数累加允许紧邻的 warp 入口，到安全整数上界为止", () => {
  for (const [init, expected] of [["9007199254740990", 1], ["9007199254740991", 0]]) {
    const ws = compile(`onStart(() => {
      let s = ${init}; warp(() => { for (let i = 0; i < 1; i++) s++; });
    });`).workspaceData;
    assert.equal(blockTypes(ws).filter(t => t === "change_variables").length, expected);
  }
});

test("KN 整数累加无法证明每一步安全时保留原表达式", () => {
  for (const [init, body, limit = "4"] of [
    ['"x"', "s += i"], ["0", 's += "x"'], ["true", "s++"], ["NaN", "s++"], ["Infinity", "s -= i"], ["-0", "s++"],
    ["0.5", "s += 1"], ["0", "s += 0.1"], ["0", "s -= -0"], ["0", "s += 0 / 0"],
    ["0", "s += Math.random()"], ["0", "s += s"], ["0", "s += i + 1"], ["0", "s = i + s"],
    ["0", "s++; s = 0.5"], ["0", "if (i > 1) s++"], ["0", "s += i", "getVar('n') as number"],
    ["9007199254740990", "s++; s++; s -= 1", "1"], ["0", "s += i", "1000000000"], ["0", "s++", "4294967296"],
  ]) {
    const source = `onStart(() => { let s = ${init}; for (let i = 0; i < ${limit}; i++) { ${body}; } });`;
    const types = blockTypes(compile(source).workspaceData);
    assert.ok(!types.includes("change_variables"), source);
    if (source.includes('"x"')) assert.ok(types.includes("text_join"));
  }
});

test("KN 整数累加排除全局、非相邻初始化、并发和 Kitten 4", () => {
  const loop = "for (let i = 0; i < 4; i++) s += i;";
  const local = `onStart(() => { let s = 0; ${loop} });`;
  assert.throws(() => compile(`onStart(() => { let s; ${loop} });`), /Uninitialized mutable variables/);
  for (const [source, options] of [
    [`let s = 0; onStart(() => { ${loop} });`],
    [`onStart(() => { let s = 0; s = NaN; ${loop} });`],
    [`onStart(() => { let s = 0; warp(() => { s = 0.5; ${loop} }); });`],
    [`onStart(() => { tell("other", () => { let s = 0; ${loop} }); });`],
    [`let hits = 0; function tick() { hits++; return hits; }
      onStart(() => { let s = 0; for (let i = 0; i < 4; i++) { s++; s += tick(); } });`],
    [local + "onStart(() => {});"], [local + 'onKey("x", () => {});'],
    [local, { target: "kitten4" }],
  ]) assert.ok(!blockTypes(compile(source, options).workspaceData).includes("change_variables"), source);
});

function runVm(source, inspect) {
  const parent = path.resolve(process.env.NEKOC_SEMANTIC_ARTIFACT_DIR ?? "target");
  mkdirSync(parent, { recursive: true });
  const dir = mkdtempSync(path.join(parent, "ts-for-counted-"));
  try {
    const input = path.join(dir, "main.ts");
    const output = path.join(dir, "main.bcmkn");
    writeFileSync(input, source);
    const env = { ...process.env, NEKOC_FRONTEND: path.resolve("ts") };
    const build = spawnSync(bin, ["build", input, "-o", output, "--optimize"], { encoding: "utf8", env });
    assert.equal(build.status, 0, build.stderr);
    if (inspect) inspect(JSON.parse(readFileSync(output, "utf8")));
    const run = spawnSync(bin, ["run", output, "--ticks", "600"], { encoding: "utf8", env });
    assert.equal(run.status, 0, run.stderr);
    return JSON.parse(run.stdout).variables;
  } finally {
    if (!process.env.NEKOC_SEMANTIC_ARTIFACT_DIR) rmSync(dir, { recursive: true, force: true });
  }
}

const vmTest = (name, source, expected) => test(name, { skip: !existsSync(bin) }, () => {
  const vars = runVm(source);
  for (const [k, v] of Object.entries(expected)) {
    assert.deepEqual(vars[`kn-var-${k}`], v, k);
  }
});

function inspectLoop(source, expected, verify) {
  const result = runVm(`let total = 0; onStart(() => { warp(() => { ${source} }); });`, project => {
    const pending = Object.values(project.actors.actorsDict).flatMap(a => a.nekoBlockJsonList);
    const ranges = [];
    const positions = [];
    while (pending.length) {
      const b = pending.pop();
      if (b.type === "traverse_number") ranges.push(["from", "to", "by"].map(k => Number(b.inputs[k].fields.NUM)));
      if (b.type === "list_item") positions.push(b.inputs.list_index);
      if (b.next) pending.push(b.next);
      pending.push(...Object.values(b.statements ?? {}), ...Object.values(b.inputs ?? {}));
    }
    verify(ranges, positions);
  });
  assert.equal(result["kn-var-total"], expected, source);
}

test("KN 计数器吸收所有使用点共有的下标偏移和步长", { skip: !existsSync(bin) }, () => {
  inspectLoop(`const a = [1, 2, 3, 4];
    for (let i = 0; i < 4; i++) total = total * 10 + a[i];`, 1234, (ranges, positions) => {
    assert.deepEqual(ranges, [[1, 4, 1]]);
    assert.deepEqual(positions.map(p => p.type), ["traverse_number_value"]);
  });
  inspectLoop(`const a = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    for (let i = 0; i < 4; i++) total += a[i * 4];`, 28, (ranges, positions) => {
    assert.deepEqual(ranges, [[1, 13, 4]]);
    assert.deepEqual(positions.map(p => p.type), ["traverse_number_value"]);
  });
  inspectLoop(`for (let i = 2; i < 8; i++) {
    if (i * 3 + 2 === 14) continue;
    total += i * 3 + 2;
  }`, 79, ranges => assert.deepEqual(ranges, [[8, 23, 3]]));
});

test("KN 行优先和列优先下标把加一移到外层", { skip: !existsSync(bin) }, () => {
  inspectLoop(`const a = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    for (let row = 0; row < 4; row++) for (let col = 0; col < 4; col++) {
      total += a[row * 4 + col] + a[col * 4 + row];
    }`, 272, (ranges, positions) => {
    assert.equal(ranges.length, 2);
    assert.equal(positions.length, 2);
    for (const pos of positions) {
      assert.equal(pos.type, "math_arithmetic");
      assert.equal(pos.fields.type, "add");
      assert.ok(Object.values(pos.inputs).some(b => b.type === "script_variables_value"));
    }
  });
});

test("KN 下标优化保留裸计数器、分数、超出安全范围的乘积和不同用途", { skip: !existsSync(bin) }, () => {
  for (const [expr, expected] of [
    ["i + (i + 1)", 16],
    ["i * 1.5", 9],
    ["i * 2000000000", 12000000000],
    ["(i + 1) + (i + 2)", 24],
    ["i * 0", 0],
  ]) {
    inspectLoop(`for (let i = 0; i < 4; i++) total += ${expr};`, expected,
      ranges => assert.deepEqual(ranges, [[0, 3, 1]], expr));
  }
});

// 1. 满足条件时生成快路径（traverse_number / repeat_n_times）
test("变量边界与 xs.length 边界的计数 for 循环编成 traverse_number", () => {
  for (const [label, source] of [
    ["局部边界 a..n", `let total = 0; onStart(() => { const a = 1; const n = 10; for (let i = a; i < n; i++) { total += i; } });`],
    ["全局边界（单脚本）", `let total = 0; const n = 10; onStart(() => { for (let i = 0; i < n; i++) { total += i; } });`],
    ["私有数组 xs.length", `let total = 0; onStart(() => { const xs: number[] = [1, 2, 3]; for (let i = 0; i < xs.length; i++) { total += xs[i]; } });`],
    ["相邻元素", `let total = 0; onStart(() => { const xs = [1, 2, 3]; for (let i = 0; i + 1 < xs.length; i++) total += xs[i + 1]; });`],
    ["完整分组", `let total = 0; onStart(() => { const xs = [1, 2, 3]; const k = 2; for (let i = 0; xs.length >= i + k; i += k) total += xs[i + 1]; });`],
    ["倒数 xs.length - 1 >= 0", `let total = 0; onStart(() => { const xs: number[] = [1, 2, 3]; for (let i = xs.length - 1; i >= 0; i--) { total += xs[i]; } });`],
    ["字符串 s.length", `let total = 0; onStart(() => { const s = "abcd"; for (let i = 0; i < s.length; i++) { total += i; } });`],
    ["嵌套循环外层范围变量作起点", `let total = 0; onStart(() => { const n = 5; for (let i = 0; i < n; i++) { for (let j = i + 1; j < n; j++) { total += i + j; } } });`],
  ]) {
    const report = compile(source);
    const types = blockTypes(report.workspaceData);
    assert.ok(types.includes("traverse_number"), `${label} 应生成 traverse_number`);
    assert.ok(types.includes("traverse_number_value"), `${label} 应生成 traverse_number_value`);
    assert.ok(!types.includes("repeat_forever_until"), `${label} 不应回退到 repeat_forever_until`);
  }
});

test("常量步长按实际方向归一化，反向比较保留开闭端点和空区间守卫", () => {
  const { workspaceData: ws } = compile(`const stride = 1 + 1; let sum = 0;
onStart(() => {
  const delta = -(1 + 2);
  for (let i = 0; (8 > i); i += stride) sum += i;
  for (let i = 8; 0 <= i; i += delta) sum += i;
  for (let i = 1; i <= 7; i -= -2) sum += i;
  for (let i = 7; i > 0; i = (-2 + i)) sum += i;
  for (let i = 3; 3 > i; i = i + (2 * stride)) sum += i;
  for (let i = 0; 4 < i; i = i - (+stride)) sum += i;
  for (let i = 0; i < 1; i += 4503599627370495) sum += i;
  for (let i = 9007199254740991; i >= 9007199254740989; i -= 2) sum += i;
});`);
  const loops = blockList(ws).filter(b => b.type === "traverse_number");
  assert.deepEqual(loops.map(loop => {
    const guard = ws.blocks[loop.parent_id];
    assert.equal(guard.type, "controls_if");
    return [input(ws, guard, "IF0").fields.OP, ...["from", "to", "by"].map(key => input(ws, loop, key).fields.NUM)];
  }), [
    ["LT", "0", "7", "2"], ["GTE", "8", "0", "3"], ["LTE", "1", "7", "2"],
    ["GT", "7", "1", "2"], ["LT", "3", "2", "4"], ["GT", "0", "5", "2"],
    ["LT", "0", "0", "4503599627370495"], ["GTE", "9007199254740991", "9007199254740989", "2"],
  ]);
  assert.equal(new Set(loops.map(loop => input(ws, loop, "value").fields.TEXT)).size, loops.length);
  assert.ok(!blockTypes(ws).includes("repeat_forever_until"));
});

test("相邻窗口的偏移和开区间合并成一次减法", () => {
  const { workspaceData: ws } = compile(`onStart(() => {
    const xs = [1, 2, 3];
    for (let i = 0; xs.length > i + 1; i += 2) console.log(i);
  });`);
  const loop = blockList(ws).find(b => b.type === "traverse_number");
  for (const limit of [input(ws, loop, "to"), input(ws, input(ws, ws.blocks[loop.parent_id], "IF0"), "B")]) {
    assert.equal(limit.fields.type, "minus");
    assert.equal(input(ws, limit, "A").type, "list_length");
    assert.equal(input(ws, limit, "B").fields.NUM, "2");
  }
});

test("私有数组按原位下标写回、只读项目列表可缓存长度，跨步写仍保留防空洞检查", () => {
  const { workspaceData: ws } = compile(`let sum = 0; onStart(() => {
    const xs: number[] = [];
    xs.push(1, 2, 3);
    const stride = 2;
    for (let i = 0; xs.length > i; i += stride) xs[i] = xs[i] * 2;
    for (let i = 1; i <= listLength("rows"); i += stride) sum += listItem("rows", "any", i) as number;
    for (let i = listLength("rows") - 1; i >= 1; i += -2) sum += i;
    for (let i = 1; self.list("rows").length() >= i; i += stride) {
      if (listContains("rows", i)) sum += listIndexOf("rows", i);
      console.log(self.list("rows").item("any", i), listLength("rows"));
    }
  });`);
  const types = blockTypes(ws);
  assert.equal(types.filter(t => t === "traverse_number").length, 4);
  assert.ok(!types.includes("repeat_forever_until"));
  const write = blockList(ws).find(b => b.type === "replace_list_item");
  const guard = ws.blocks[write.parent_id];
  assert.equal(guard.type, "controls_if");
  const inBounds = input(ws, input(ws, guard, "IF0"), "B");
  assert.equal(inBounds.fields.OP, "LTE");
  assert.equal(input(ws, inBounds, "B").type, "list_length");
});

test("函数内参数边界在单脚本用 traverse_number，在并发程序用 repeat_n_times + 脚本变量计数器", () => {
  const single = compile(`let total = 0;
function sumTo(n: number): number {
  let s = 0;
  for (let i = 0; i < n; i++) { if (i < 0) return 0; s += i; }
  return s;
}
onStart(() => { total = sumTo(10); });`);
  const singleProc = single.procedures.find(p => p.name === "sumTo");
  assert.ok(singleProc);
  const singleTypes = blockTypes(singleProc.workspaceData);
  assert.ok(singleTypes.includes("traverse_number"));
  assert.ok(!singleTypes.includes("repeat_forever_until"));

  const concurrent = compile(`let total = 0;
function sumTo(n: number): number {
  let s = 0;
  const stride = 2;
  for (let i = 0; n > i; i += stride) { if (i < 0) return 0; s += i; }
  return s;
}
onStart(() => { total += sumTo(10); });
onKey("a", () => { total += sumTo(5); });`);
  const concProc = concurrent.procedures.find(p => p.name === "sumTo");
  assert.ok(concProc);
  const concBlocks = blockList(concProc.workspaceData);
  const concTypes = concBlocks.map(b => b.type);
  assert.ok(concTypes.includes("repeat_n_times"));
  assert.ok(!concTypes.includes("traverse_number"));
  assert.ok(!concTypes.includes("repeat_forever_until"));
  // 计数器 __for_local_N_i 放进脚本变量
  assert.ok(concBlocks.some(b => b.type === "change_variables" && scriptName(b)?.includes("__for_local_")));
});

test("并发倒序循环的常量初值和次数折叠成数字，保留正步长和减法", () => {
  const report = compile(`function walk() {
    for (let i = 4; -5.5 < i; i += -2) { if (i === 0) return; }
  }
  onStart(() => { walk(); });
  onKey("a", () => { walk(); });`);
  const ws = report.procedures.find(p => p.name === "walk").workspaceData;
  const loop = blockList(ws).find(b => b.type === "repeat_n_times");
  const init = input(ws, ws.blocks[loop.parent_id], "DO0");
  const step = input(ws, loop, "DO");
  assert.equal(input(ws, init, "value").fields.NUM, "6");
  assert.equal(input(ws, loop, "times").fields.NUM, "5");
  assert.equal(step.fields.method, "decrease");
  assert.equal(input(ws, step, "value").fields.NUM, "2");
});

test("私有数组循环体内调用外部函数或向其他私有数组 push 仍可优化", () => {
  const report = compile(`let total = 0;
function twice(x: number): number { if (x < 0) return 0; return x * 2; }
onStart(() => {
  const xs: number[] = [1, 2, 3];
  const out: number[] = [];
  for (let i = 0; i < xs.length; i++) { out.push(twice(xs[i])); }
  total = out.length;
});`);
  const types = blockTypes(report.workspaceData);
  assert.ok(types.includes("traverse_number"));
  assert.ok(!types.includes("repeat_forever_until"));
});

// 2. 不安全情况必须回退到 repeat_forever_until
function assertLiveLoop(ws, label) {
  const types = blockTypes(ws);
  assert.ok(types.includes("repeat_forever_until"), `${label} 应回退到 repeat_forever_until`);
  assert.ok(!types.includes("traverse_number"), `${label} 不应生成 traverse_number`);
  assert.ok(!types.includes("repeat_n_times"), `${label} 不应生成 repeat_n_times`);
}

test("项目列表读取被函数或变量遮蔽时不能假定无副作用", () => {
  for (const [name, args] of [
    ["listLength", `"a"`], ["listItem", `"a", "any", i`],
    ["listIndexOf", `"a", i`], ["listContains", `"a", i`],
  ]) {
    const loop = `onStart(() => {
      for (let i = 1; i <= self.list("a").length(); i += 2) console.log(${name}(${args}));
    });`;
    const params = args.split(",").map((_, i) => `p${i}: any`).join(", ");
    for (const binding of [`const ${name} = 0;`, `function ${name}(${params}) { appendList("a", 1); return 1; }`]) {
      assertLiveLoop(compile(binding + loop).workspaceData, binding);
    }
  }
});

test("导入函数的按名写入也会使步长失效", () => {
  const files = {
    "main.ts": `import { update } from "./lib"; const stride = 2;
      onStart(() => { update("stride"); for (let i = 0; 8 > i; i += stride) console.log(i); });`,
    "lib.ts": `export function update(name: string) { changeVar(name, 1); }`,
  };
  const report = compileFile("main.ts", { readFile: file => files[path.basename(file)] });
  assertLiveLoop(report.workspaceData, "导入的 changeVar");
});

test("不安全的计数 for 循环全部回退到 repeat_forever_until", () => {
  const fallbacks = [
    ["写循环变量", `let total = 0; onStart(() => { const n = 5; for (let i = 0; i < n; i++) { i += 1; total += i; } });`],
    ["写边界变量", `let total = 0; onStart(() => { let n = 5; for (let i = 0; i < n; i++) { n -= 1; total += i; } });`],
    ["非整数起点字面量", `let total = 0; onStart(() => { const n = 5; for (let i = 0.5; i < n; i++) { total += i; } });`],
    ["非整数起点变量", `let total = 0; onStart(() => { const a = 0.5; const n = 5; for (let i = a; i < n; i++) { total += i; } });`],
    ["可变步长", `let total = 0; onStart(() => { let s = 2; for (let i = 0; i < 10; i += s) { total += i; s++; } });`],
    ["按名修改常量步长", `const s = 2; onStart(() => { for (let i = 0; i < 10; i += s) setVar("s", 3); });`],
    ["成员 API 写入步长", `const s = 2; onStart(() => { self.changeVar("s", -1); for (let i = 5; i > 0; i -= s) {} });`],
    ["间接名称写入宽度", `const k = 2, key = "k"; onStart(() => { const xs = [1,2,3]; self.setVar(key, 1); for (let i = 0; i + k <= xs.length; i++) {} });`],
    ["内联函数按名写入", `const s = 2; function set(name: string) { self.var(name).set(3); } onStart(() => { set("s"); for (let i = 0; i < 9; i += s) {} });`],
    ["别名步长的来源被写入", `const s = 2; onStart(() => { changeVar("s", 1); const k = s * 2; for (let i = 0; i < 9; i += k) {} });`],
    ["外部事件可更改项目步长", `const s = 2; onStart(() => { for (let i = 0; i < 9; i += s) {} }); onKey("a", () => { changeVar("s", 1); });`],
    ["通过项目变量句柄修改步长", `const s = 2; onStart(() => { self.var("s").change(1); for (let i = 0; i < 10; i += s) {} });`],
    ["调用修改步长", `let s = 1; function bump() { s++; } onStart(() => { for (let i = 0; i < 10; i += s) bump(); });`],
    ["步长有副作用", `let calls = 0; function step() { calls++; return 2; } onStart(() => { for (let i = 0; i < 10; i += step()) {} });`],
    ["起点只求值一次", `let n = 4; function start() { return n--; } onStart(() => { for (let i = start(); 0 <= i; i += -2) {} });`],
    ["偏移每轮求值", `let k = 0; onStart(() => { const xs = [1,2,3]; for (let i = 0; xs.length > i + k++; i += 2) {} });`],
    ["括号不能消除更新式副作用", `let k = 1; onStart(() => { for (let i = 0; i < 9; (i += k++)) {} });`],
    ["循环变量参与步长", `onStart(() => { for (let i = 1; i < 10; i += i) {} });`],
    ["分组宽度可变", `onStart(() => { const xs = [1,2,3]; let k = 1; for (let i = 0; i + k <= xs.length; i++) k++; });`],
    ["分组期间数组变短", `onStart(() => { const xs = [1,2,3]; const k = 2; for (let i = 0; i + k <= xs.length; i += k) xs.pop(); });`],
    ["偏移比较的另一端非数组长度", `onStart(() => { for (let i = 0; i + 1 < 3.5; i++) {} });`],
    ["普通对象的 length 可变", `onStart(() => { const obj = { length: 3.5 }; for (let i = 0; obj.length > i; i += 1 + 1) obj.length = 1; });`],
    ["不能交换减法", `onStart(() => { for (let i = 1; i < 10; i = 2 - i) break; });`],
    ["零步长", `onStart(() => { for (let i = 0; i < 5; i += 2 - 2) break; });`],
    ["负小数步长", `onStart(() => { for (let i = 3; i > 0; i += -0.5) {} });`],
    ["字符串加法", `onStart(() => { for (let i = 0; i < 5; i += (2 as string)) break; });`],
    ["KN 舍入可能改变超大步长", `onStart(() => { for (let i = 0; i < 2; i += 4503599627370497) {} });`],
    ["安全整数范围外的终点", `onStart(() => { for (let i = 0; i < 9007199254740992; i += 2) break; });`],
    ["终点常量别名超界", `const n = 9007199254740992; onStart(() => { const end = n; for (let i = 0; end >= i; i++) break; });`],
    ["负向终点运算超界", `onStart(() => { for (let i = 0; i >= -4503599627370496 * 2; i--) break; });`],
    ["起点运算超界", `onStart(() => { for (let i = 9007199254740991 + 1; i >= 0; i--) break; });`],
    ["常量除零产生无穷", `onStart(() => { for (let i = 0; i < 1 / 0; i++) break; });`],
    ["比较方向不符", `onStart(() => { for (let i = 3; 5 > i; i += -1) break; });`],
    ["复用外部计数器", `let i = 0; onStart(() => { for (i = 5; i > 0; i += -2) {} console.log(i); });`],
    ["闭区间写入可能追加", `onStart(() => { const xs = [1]; for (let i = 0; i <= xs.length; i++) xs[i] = i; });`],
    ["偏移下标可能追加", `onStart(() => { const xs = [1]; for (let i = 0; i < xs.length; i++) xs[i+1] = i; });`],
    ["长度加一不证明原位写", `onStart(() => { const xs = [1]; for (let i = 0; i < xs.length + 1; i++) xs[i] = i; });`],
    ["原位写后仍可能缩短", `onStart(() => { const xs = [1,2]; for (let i = 0; i < xs.length; i++) { xs[i] = i; xs.pop(); } });`],
    ["回调参数是数组别名", `onStart(() => { const xs = [1,2,3]; for (let i = 0; xs.length > i; i += 2) xs.forEach((v, j, a) => { a.pop(); }); });`],
    ["写入右侧缩短数组", `onStart(() => { const xs = [1,2,3]; for (let i = 0; xs.length > i; i += 2) xs[i] = xs.pop() as number; });`],
    ["项目列表越界替换可能追加", `onStart(() => { for (let i = 1; i <= listLength("a"); i++) replaceListItem("a", "any", i + 1, 0); });`],
    ["调用修改项目列表", `function grow() { appendList("a", 1); } onStart(() => { for (let i = 1; i <= listLength("a"); i++) grow(); });`],
    ["同名函数遮蔽列表长度", `let n = 3; function listLength(name: string) { n--; return n; } onStart(() => { for (let i = 1; i <= listLength("a"); i++) {} });`],
    ["同名变量遮蔽边界", `const listLength = 0; onStart(() => { for (let i = 1; i <= listLength("a"); i++) {} });`],
    ["同名函数遮蔽起点", `function listLength(name: string) { return 2.5; } onStart(() => { for (let i = listLength("a"); i > 0; i -= 2) {} });`],
    ["读取的参数内修改列表", `function grow() { appendList("a", 1); return 1; } onStart(() => { for (let i = 1; i <= listLength("a"); i++) console.log(listItem("a", "any", grow())); });`],
    ["句柄替换可能追加", `onStart(() => { for (let i = 1; i <= listLength("a"); i++) self.list("a").replace("any", i + 1, 0); });`],
    ["并发修改项目列表", `onStart(() => { for (let i = 1; i <= listLength("a"); i++) {} }); onKey("a", () => { appendList("a", 1); });`],
    ["并发修改倒序起点", `onStart(() => { for (let i = listLength("a"); i >= 1; i -= 2) {} }); onStart(() => { appendList("a", 1); });`],
    ["倒序起点来自共享数组的局部别名", `const xs = [1,2]; onStart(() => { const a = xs; for (let i = a.length - 1; 0 <= i; i -= 2) {} }); onKey("a", () => { xs.pop(); });`],
    ["等待时消息可修改反向比较的边界", `let n = 5; onMessage("stop", () => { n = 1; }); onStart(() => { for (let i = 0; n > i; i += 1 + 1) { broadcast("stop"); wait(0.1); } });`],
    ["循环体 push 改 xs.length", `let total = 0; onStart(() => { const xs: number[] = [1, 2]; for (let i = 0; i < xs.length; i++) { if (i === 0) xs.push(3); total += xs[i]; } });`],
    ["循环体 pop 改 xs.length", `let total = 0; onStart(() => { const xs: number[] = [1, 2, 3]; for (let i = 0; i < xs.length; i++) { xs.pop(); total += i; } });`],
    ["循环体 splice 改 xs.length", `let total = 0; onStart(() => { const xs: number[] = [1, 2, 3]; for (let i = 0; i < xs.length; i++) { xs.splice(0, 1); total += i; } });`],
    ["循环体 length=0", `let total = 0; onStart(() => { const xs: number[] = [1, 2, 3]; for (let i = 0; i < xs.length; i++) { xs.length = 0; total += i; } });`],
    ["别名 push 改 xs.length", `let total = 0; onStart(() => { const xs: number[] = [1, 2]; const ys = xs; for (let i = 0; i < xs.length; i++) { if (i === 0) ys.push(3); total += xs[i]; } });`],
    ["全局边界循环体内有未知函数调用", `let total = 0; let n = 5; function bump() { n -= 1; } onStart(() => { for (let i = 0; i < n; i++) { bump(); total += i; } });`],
    ["全局数组 length 循环体内有未知函数调用", `let total = 0; const xs: number[] = [1, 2]; function add() { if (xs.length < 3) xs.push(3); } onStart(() => { for (let i = 0; i < xs.length; i++) { add(); total += xs[i]; } });`],
    ["全局边界存在并发 onKey", `let total = 0; let n = 5; onStart(() => { for (let i = 0; i < n; i++) { total += i; } }); onKey("a", () => { n = 0; });`],
    ["全局数组 length 存在并发 onStart", `let total = 0; const xs: number[] = [1, 2, 3]; onStart(() => { for (let i = 0; i < xs.length; i++) { total += xs[i]; } }); onStart(() => { xs.push(4); });`],
    ["全局边界存在顶层可执行语句并发", `let total = 0; let n = 5; n = 3; onStart(() => { for (let i = 0; i < n; i++) { total += i; } });`],
    ["var 声明走通用回退路径", `let total = 0; onStart(() => { const n = 3; for (var i = 0; i < n; i++) { total += i; } });`],
  ];
  for (const [label, source] of fallbacks) assertLiveLoop(compile(source).workspaceData, label);
  // 用 let 声明时块外读不到 i，保持编译期报错
  assert.throws(() => compile(`let total = 0; onStart(() => { const n = 3; for (let i = 0; i < n; i++) { total += i; } total = i; });`), /Unknown identifier: i/);
  assert.throws(() => compile(`let n = 5; onStart(() => { setTimeout(() => { n = 1; }, 10); for (let i = 0; n > i; i += 1 + 1) {} });`), /Timers cannot be combined with native TypeScript loops/);
});

test("函数参数作为起点（可能非整数）或参数数组含未知调用时回退", () => {
  const r1 = compile(`let total = 0;
function fromParam(a: number, n: number): number {
  let s = 0;
  for (let i = a; i < n; i++) { if (i < 0) return 0; s += i; }
  return s;
}
onStart(() => { total = fromParam(0.5, 3); });`);
  const p1 = r1.procedures.find(p => p.name === "fromParam");
  assert.ok(blockTypes(p1.workspaceData).includes("repeat_forever_until"));
  assert.ok(!blockTypes(p1.workspaceData).includes("traverse_number"));

  const r2 = compile(`let total = 0;
function side(): number { return 1; }
function walk(xs: number[]): number {
  let s = 0;
  for (let i = 0; i < xs.length; i++) { if (i < 0) return 0; s += xs[i] + side(); }
  return s;
}
onStart(() => { const a: number[] = [1, 2]; total = walk(a); });`);
  const p2 = r2.procedures.find(p => p.name === "walk");
  assert.ok(blockTypes(p2.workspaceData).includes("repeat_forever_until"));
  assert.ok(!blockTypes(p2.workspaceData).includes("traverse_number"));
});

test("过程实参可能让计数器停滞或重复次数溢出时回退", () => {
  for (const [label, loop, value, extra] of [
    ["不安全整数", "let i = 0; n >= i; i++", "9007199254740992", ""],
    ["闭区间次数超限", "let i = 0; n >= i; i++", "4294967295", `onKey("a", () => { count(2); });`],
    ["小数开区间次数超限", "let i = 0; i < n; i++", "4294967295.5", `onKey("a", () => { count(2); });`],
    ["预加一步超界", "let i = 9007199254740991; i >= n; i -= 3", "9007199254740988", `onKey("a", () => { count(2); });`],
  ]) {
    const report = compile(`function count(n: number) {
      for (${loop}) { if (i > 4) return; }
    }
    onStart(() => { count(${value}); }); ${extra}`);
    assertLiveLoop(report.procedures.find(p => p.name === "count").workspaceData, label);
  }
});

test("Kitten 4 目标保持 repeat_forever_until", () => {
  const report = compile(`let total = 0;
onStart(() => { const n = 5; for (let i = 0; i < n; i++) { total += i; } });`, { target: "kitten4" });
  const types = blockTypes(report.workspaceData);
  assert.ok(types.includes("repeat_forever_until"));
  assert.ok(!types.includes("traverse_number"));
});

// 3. VM 运行结果核对
vmTest("回退路径只算一次起点，continue 执行更新，break 和 throw 跳过更新，并重读遮蔽函数与按名写入", `
let trace = 0, seen = 0, stopped = 0, named = 0, shadowed = 0, probes = 0;
const stride = 2;
function record(mark: number, result: number): number { trace = trace * 10 + mark; return result; }
function listLength(name: string): number { probes++; return 6 - probes; }
onStart(() => {
  for (let i = record(1, 0); record(2, 5) > i; (i += record(3, 2))) {
    if (i === 0) continue;
    seen = seen * 10 + i;
    if (i === 4) break;
  }
  try { for (let i = 0; i < 4; i += record(9, 2)) { if (i === 0) throw 7; } }
  catch (e) { stopped = e as number; }
  for (let i = 0; i < listLength("rows"); i += 2) shadowed = shadowed * 10 + i + 1;
  for (let i = 0; i < 8; i += stride) {
    named = named * 10 + i + 1;
    if (i === 0) self.var("stride").change(1);
  }
});`, { trace: 123232, seen: 24, stopped: 7, probes: 3, shadowed: 13, named: 147 });

vmTest("跨步遍历的顺序、尾项、空区间、原位写回和外部计数器的终值", `
let up = 0, down = 0, empty = 0, values = 0, groups = 0, rows = 0, external = 0, live = 0;
let limit = 8;
function shrink() { limit -= 2; }
onStart(() => {
  const stride = 2;
  for (let i = 1; 6.5 > i; i = stride + i) up = up * 10 + i;
  for (let i = 8; 1.5 <= i; i += -stride) {
    if (i === 4) continue;
    down = down * 10 + i;
  }
  for (let i = 1; 1 < i; i += -stride) empty++;
  for (let i = 2; 1 >= i; i -= -stride) empty++;
  const xs = [1, 2, 3, 4, 5];
  for (let i = 0; i + stride <= xs.length; i += stride) groups = groups * 10 + xs[i + 1];
  for (let i = 0; xs.length > i + 5; i += stride) empty++;
  for (let i = 0; i + 6 <= xs.length; i += stride) empty++;
  for (let i = 0; i < xs.length; i += stride) xs[i] = xs[i] + 1;
  for (let i = 0; i < xs.length; i++) values = values * 10 + xs[i];
  for (let i = 1; i <= listLength("rows"); i += stride) empty++;
  appendList("rows", 3); appendList("rows", 4); appendList("rows", 5);
  for (let i = 1; i <= listLength("rows"); i += stride) rows = rows * 10 + (listItem("rows", "any", i) as number);
  for (external = 5; external > 0; external += -stride) {}
  for (let i = 0; limit > i; i += stride) { shrink(); live += i; }
});`, { up: 135, down: 862, empty: 0, values: 22446, groups: 24, rows: 35, external: -1, live: 2 });

vmTest("KN 整数累加在局部变量提升、反向计数和重复调用后仍与逐步运算一致", `
let total = 0;
function sum() {
  let s = -3, n = 0;
  for (let i = 9; i >= -1; i -= 2) { s += i; ++n; s -= 2; n++; s -= i; }
  return s * 10 + n;
}
onStart(() => {
  let s = 0;
  warp(() => { for (let i = 0; i < 20000; i++) s += i; });
  total = s + sum() + sum();
});`, { total: 199989724 });

vmTest("计数 for 快路径与回退路径的运行结果（0 次、a>n、非整数边界、<=/>/>=、倒数、控制流、嵌套、并发 repeat_n_times）完全一致", `
let zeroN = 0;
let aGtN = 0;
let nanCount = 0;
let fracLt = 0;
let fracLte = 0;
let fracGt = 0;
let fracGte = 0;
let fracStep2 = 0;
let fracFrom = 0;
let lenSum = 0;
let downSum = 0;
let flowTrace = 0;
let nestedSum = 0;
let trySum = 0;
let earlyRet = 0;
let dynMut = 0;
let aliasMut = 0;
let concRepUp = 0;
let concRepDown = 0;
let concRepFrac = 0;
let concRepZero = 0;

function sumUp(n: number): number {
  let s = 0;
  for (let i = 0; i < n; i++) {
    if (i === 1) continue;
    if (i > 100) return -1;
    s += i;
  }
  return s;
}

function sumDownStep2(n: number): number {
  let s = 0;
  const delta = -2;
  for (let i = 5; n < i; i += delta) {
    if (i < -10) return -1;
    s = s * 10 + i;
  }
  return s;
}

function findIndex(xs: number[], target: number): number {
  for (let i = 0; i < xs.length; i++) {
    if (xs[i] === target) return i;
  }
  return -1;
}

onStart(() => {
  // 0 次迭代、a > n、NaN
  const z = 0;
  for (let i = 0; i < z; i++) { zeroN += 1; }
  const start = 5;
  const end = 2;
  for (let i = start; i < end; i++) { aGtN += 1; }
  const nanVal = 0 / 0;
  for (let i = 0; i < nanVal; i++) { nanCount += 1; }

  // 非整数上/下界
  const upFrac = 2.5;
  for (let i = 0; i < upFrac; i++) { fracLt = fracLt * 10 + (i + 1); }     // 0,1,2 -> 123
  for (let i = 0; i <= upFrac; i++) { fracLte = fracLte * 10 + (i + 1); }  // 0,1,2 -> 123
  for (let i = 0; i < upFrac; i += 2) { fracStep2 = fracStep2 * 10 + (i + 1); } // 0,2 -> 13
  const downFrac = 0.5;
  for (let i = 3; i > downFrac; i--) { fracGt = fracGt * 10 + i; }         // 3,2,1 -> 321
  for (let i = 3; i >= downFrac; i--) { fracGte = fracGte * 10 + i; }      // 3,2,1 -> 321

  // 非整数起点（走回退路径）
  const fStart = 0.5;
  for (let i = fStart; i < 3; i++) { fracFrom += i; } // 0.5 + 1.5 + 2.5 = 4.5

  // xs.length 递增与倒数
  const xs: number[] = [10, 20, 30];
  for (let i = 0; i < xs.length; i++) { lenSum += xs[i]; }
  for (let i = xs.length - 1; i >= 0; i--) { downSum = downSum * 100 + xs[i]; }

  // continue / break / 带标签跳转
  const limit = 4;
  outer: for (let i = 0; i < limit; i++) {
    if (i === 1) continue;
    for (let j = 0; j < 3; j++) {
      if (j === 1) continue outer;
      flowTrace = flowTrace * 100 + (i + 1) * 10 + (j + 1);
      if (i === 2) break outer;
    }
  }

  // 嵌套（内层起点依赖外层循环变量）
  const m = 4;
  for (let i = 0; i < m; i++) {
    for (let j = i + 1; j < m; j++) {
      nestedSum += i * 10 + j;
    }
  }

  // try / catch / throw
  try {
    const t = 5;
    for (let i = 0; i < t; i++) {
      if (i === 3) throw 50;
      trySum += i;
    }
    trySum += 1000;
  } catch (e) {
    trySum += e as number;
  }

  // return
  earlyRet = findIndex(xs, 30);

  // 函数内 repeat_n_times 路径（因存在下方 onKey 并发事件）
  concRepUp = sumUp(5);        // 0 + 2 + 3 + 4 = 9
  concRepDown = sumDownStep2(0.5); // 5, 3, 1 -> 531
  concRepFrac = sumUp(2.5);    // 0 + 2 = 2
  concRepZero = sumUp(0) + sumUp(nanVal); // 0

  // 回退路径动态修改
  let d = 5;
  for (let i = 0; i < d; i++) { d -= 1; dynMut += i; } // i=0(d=4),1(3),2(2) -> 3
  const a: number[] = [1, 2];
  const b = a;
  for (let i = 0; i < a.length; i++) { if (i === 0) b.push(3); aliasMut = aliasMut * 10 + a[i]; }
});

onKey("z", () => {});
`, {
  zeroN: 0,
  aGtN: 0,
  nanCount: 0,
  fracLt: 123,
  fracLte: 123,
  fracStep2: 13,
  fracGt: 321,
  fracGte: 321,
  fracFrom: 4.5,
  lenSum: 60,
  downSum: 302010,
  // i=0,j=0 -> 11; i=1 -> skip; i=2,j=0 -> 1131, break outer
  flowTrace: 1131,
  // (0,1)+(0,2)+(0,3)+(1,2)+(1,3)+(2,3) = 1+2+3+12+13+23 = 54
  nestedSum: 54,
  // 0+1+2+50 = 53
  trySum: 53,
  earlyRet: 2,
  concRepUp: 9,
  concRepDown: 531,
  concRepFrac: 2,
  concRepZero: 0,
  dynMut: 3,
  aliasMut: 123,
});
