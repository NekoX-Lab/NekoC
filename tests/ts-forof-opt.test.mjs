import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { compileFile } from "../ts/compile-ts.mjs";

const bin = path.resolve("target/debug", process.platform === "win32" ? "nekoc.exe" : "nekoc");
const compile = (source, options = {}) =>
  compileFile("main.ts", { readFile: name => name.endsWith("main.ts") ? source : undefined }, options);
const blockList = ws => Object.values(ws.blocks);
const blockTypes = ws => blockList(ws).map(b => b.type);
const scriptName = block => {
  try { return JSON.parse(block.fields.variable).name; } catch { return undefined; }
};

function runVm(source) {
  mkdirSync(path.resolve("target"), { recursive: true });
  const dir = mkdtempSync(path.resolve("target/ts-forof-opt-"));
  try {
    const input = path.join(dir, "main.ts");
    const output = path.join(dir, "main.bcmkn");
    writeFileSync(input, source);
    const env = { ...process.env, NEKOC_FRONTEND: path.resolve("ts") };
    const build = spawnSync(bin, ["build", input, "-o", output, "--optimize"], { encoding: "utf8", env });
    assert.equal(build.status, 0, build.stderr);
    const run = spawnSync(bin, ["run", output, "--ticks", "600"], { encoding: "utf8", env });
    assert.equal(run.status, 0, run.stderr);
    return JSON.parse(run.stdout).variables;
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const vmTest = (name, source, expected) => test(name, { skip: !existsSync(bin) }, () => {
  const vars = runVm(source);
  for (const [k, v] of Object.entries(expected)) {
    assert.deepEqual(vars[`kn-var-${k}`], v, k);
  }
});

// 1. 满足条件时生成 traverse_number + 嵌入 list_item / 省略多余变量
test("私有局部数组上的单次读 for...of 编成 traverse_number 并直接嵌入 list_item", () => {
  const report = compile(`let total = 0;
onStart(() => {
  const a: number[] = [];
  for (let i = 0; i < 4; i++) { a.push(i); }
  for (const x of a) { total += x; }
});`);
  const blocks = blockList(report.workspaceData);
  const types = blocks.map(b => b.type);
  assert.ok(types.includes("traverse_number"));
  assert.ok(types.includes("traverse_number_value"));
  assert.ok(!types.includes("repeat_forever_until"));
  // 私有局部数组不复制到 __for_of_N_source，单次读也不生成循环变量赋值。
  const vars = blocks.map(b => b.fields?.variable).filter(Boolean);
  assert.ok(!vars.some(v => v.startsWith("__for_of_")));
  assert.ok(!vars.some(v => v.endsWith("_x")));
  assert.equal(types.filter(t => t === "list_item").length, 1);
});

test("循环变量读多次时保留变量并在非递归函数里放进脚本变量", () => {
  const report = compile(`let total = 0;
function sumDouble(a: number[]): number {
  let s = 0;
  for (const x of a) { s += x + x; }
  return s;
}
onStart(() => {
  const arr: number[] = [1, 2, 3];
  total = sumDouble(arr);
});`);
  const proc = report.procedures.find(p => p.name === "sumDouble");
  assert.ok(proc);
  const blocks = blockList(proc.workspaceData);
  const types = blocks.map(b => b.type);
  assert.ok(types.includes("traverse_number"));
  assert.ok(!types.includes("repeat_forever_until"));
  // 参数直接读 procedures_2_parameter，不额外建 __for_of_N_source。
  assert.ok(blocks.some(b => b.type === "procedures_2_parameter" && b.fields?.param_name === "a"));
  assert.ok(!blocks.some(b => b.type === "script_variables_value" && b.fields?.TEXT?.includes("__for_of_")));
  // x 读了两次，保留为脚本变量（写 1 次、读 2 次）。
  const xWrites = blocks.filter(b => b.type === "variables_set" && scriptName(b)?.endsWith("_x"));
  const xReads = blocks.filter(b => b.type === "script_variables_value" && b.fields?.TEXT?.endsWith("_x"));
  assert.equal(xWrites.length, 1);
  assert.equal(xReads.length, 2);
});

test("循环变量完全未读时省略 list_item 读取", () => {
  const report = compile(`let count = 0;
onStart(() => {
  const a: number[] = [1, 2, 3];
  for (const x of a) { count += 1; }
});`);
  const types = blockTypes(report.workspaceData);
  assert.ok(types.includes("traverse_number"));
  assert.ok(!types.includes("list_item"));
});

test("私有局部数组在循环内调用外部函数或向其他私有数组 push 仍可优化", () => {
  const report = compile(`let total = 0;
function double(n: number): number { if (n < 0) return 0; return n * 2; }
onStart(() => {
  const a: number[] = [1, 2, 3];
  const out: number[] = [];
  for (const x of a) { out.push(double(x)); }
  for (const y of out) { total += y; }
});`);
  const types = blockTypes(report.workspaceData);
  assert.equal(types.filter(t => t === "traverse_number").length, 2);
  assert.ok(!types.includes("repeat_forever_until"));
});

test("数组字面量和字符串字面量即使存在并发脚本也能优化", () => {
  const report = compile(`let total = 0;
let textOut = "";
onStart(() => {
  for (const x of [1, 2, 3]) { total += x; }
  for (const ch of "ab") { textOut += ch; }
});
onKey("a", () => { total += 100; });`);
  const types = blockTypes(report.workspaceData);
  assert.equal(types.filter(t => t === "traverse_number").length, 2);
  assert.ok(!types.includes("repeat_forever_until"));
});

test("并发程序里函数内遍历私有局部数组改用 repeat_n_times 避开全局 traverse_number 状态", () => {
  const report = compile(`let total = 0;
function localSum(): number {
  const a: number[] = [1, 2, 3];
  let s = 0;
  for (const x of a) { if (x < 0) return 0; s += x; }
  return s;
}
onStart(() => { total += localSum(); });
onKey("a", () => { total += localSum(); });`);
  const proc = report.procedures.find(p => p.name === "localSum");
  assert.ok(proc);
  const types = blockTypes(proc.workspaceData);
  assert.ok(types.includes("repeat_n_times"));
  assert.ok(!types.includes("traverse_number"));
  assert.ok(!types.includes("repeat_forever_until"));
});

test("仅反转私有数组时不改变长度仍用 traverse_number，但保留循环变量不嵌入 list_item", () => {
  const report = compile(`let total = 0;
onStart(() => {
  const a: number[] = [1, 2, 3];
  for (const x of a) { a.reverse(); total += x; }
});`);
  const blocks = blockList(report.workspaceData);
  assert.ok(blocks.some(b => b.type === "traverse_number"));
  assert.ok(!blocks.some(b => b.type === "repeat_forever_until"));
  // 必须先将 x 读入变量，再执行 a.reverse()。
  assert.ok(blocks.some(b => b.type === "variables_set" && b.fields?.variable?.endsWith("_x")));
});

// 2. 不安全情况必须全部回退到 repeat_forever_until
test("循环体内修改列表长度、别名修改、函数调用或并发修改全局列表时回退到旧编法", () => {
  const fallbacks = [
    ["push", `let total = 0; onStart(() => { const a: number[] = [1, 2]; for (const x of a) { if (x < 2) a.push(3); total += x; } });`],
    ["pop", `let total = 0; onStart(() => { const a: number[] = [1, 2, 3]; for (const x of a) { a.pop(); total += x; } });`],
    ["shift", `let total = 0; onStart(() => { const a: number[] = [1, 2, 3]; for (const x of a) { a.shift(); total += x; } });`],
    ["unshift", `let total = 0; onStart(() => { const a: number[] = [1, 2]; for (const x of a) { if (a.length < 4) a.unshift(0); total += x; } });`],
    ["splice", `let total = 0; onStart(() => { const a: number[] = [1, 2, 3]; for (const x of a) { a.splice(0, 1); total += x; } });`],
    ["length=0", `let total = 0; onStart(() => { const a: number[] = [1, 2, 3]; for (const x of a) { a.length = 0; total += x; } });`],
    ["直接别名 push", `let total = 0; onStart(() => { const a: number[] = [1, 2]; const b = a; for (const x of a) { if (x === 1) b.push(3); total += x; } });`],
    ["嵌套数组别名 push", `let total = 0; onStart(() => { const a: number[] = [1, 2]; const rows: number[][] = []; rows.push(a); for (const x of a) { if (x === 1) rows[0].push(3); total += x; } });`],
    ["全局数组内有函数调用", `let total = 0; const a: number[] = [1, 2]; function touch() { if (a.length < 3) a.push(3); } onStart(() => { for (const x of a) { touch(); total += x; } });`],
    ["全局数组存在并发脚本 onKey", `let total = 0; const a: number[] = [1, 2, 3]; onStart(() => { for (const x of a) { total += x; } }); onKey("a", () => { a.push(4); });`],
    ["全局数组存在两个 onStart", `let total = 0; const a: number[] = [1, 2, 3]; onStart(() => { for (const x of a) { total += x; } }); onStart(() => { a.push(4); });`],
    ["顶层语句与 onStart 并发", `let total = 0; const a: number[] = [1, 2, 3]; onStart(() => { a.push(4); }); for (const x of a) { total += x; }`],
    ["self.list 内 append", `let total = 0; onStart(() => { for (const x of self.list("L")) { if (total < 1) self.list("L").append(1); total += x as number; } });`],
    ["self.list 存在并发脚本", `let total = 0; onStart(() => { for (const x of self.list("L")) { total += x as number; } }); onMessage("m", () => { appendList("L", 1); });`],
  ];
  for (const [label, source] of fallbacks) {
    const report = compile(source);
    const types = blockTypes(report.workspaceData);
    assert.ok(types.includes("repeat_forever_until"), `${label} 应回退到 repeat_forever_until`);
    assert.ok(!types.includes("traverse_number"), `${label} 不应生成 traverse_number`);
    assert.ok(!types.includes("repeat_n_times"), `${label} 不应生成 repeat_n_times`);
  }
});

test("函数参数列表在循环体内有未知函数调用时回退到旧编法", () => {
  const report = compile(`let total = 0;
function helper(): number { return 1; }
function walk(a: number[]): number {
  let s = 0;
  for (const x of a) { if (x < 0) return 0; s += x + helper(); }
  return s;
}
onStart(() => { const a: number[] = [1, 2]; total = walk(a); });`);
  const proc = report.procedures.find(p => p.name === "walk");
  assert.ok(proc);
  const types = blockTypes(proc.workspaceData);
  assert.ok(types.includes("repeat_forever_until"));
  assert.ok(!types.includes("traverse_number"));
  assert.ok(!types.includes("repeat_n_times"));
});

test("Kitten 4 目标保持原有 repeat_forever_until", () => {
  const report = compile(`let total = 0;
onStart(() => {
  for (const x of self.list("L")) { total += x as number; }
});`, { target: "kitten4" });
  const types = blockTypes(report.workspaceData);
  assert.ok(types.includes("repeat_forever_until"));
  assert.ok(!types.includes("traverse_number"));
});

// 3. 运行结果核对（与 JS 语义逐项一致）
vmTest("优化路径与回退路径的运行结果（空列表、控制流、嵌套、别名、重赋值、反转）完全正确", `
let emptyCount = 0;
let sumDirect = 0;
let sumDouble = 0;
let sumFn = 0;
let flowTrace = 0;
let nestedSum = 0;
let tryResult = 0;
let lastKeep = 42;
let lastValue = 0;
let revSum = 0;
let reassignSum = 0;
let pushSum = 0;
let aliasPushSum = 0;
let popSum = 0;
let clearSum = 0;
let earlyRet = 0;

function sumInFn(arr: number[]): number {
  let s = 0;
  for (const x of arr) {
    if (x < 0) return -1;
    s += x;
  }
  return s;
}

function findFirstOver(arr: number[], limit: number): number {
  for (const x of arr) {
    if (x > limit) return x;
  }
  return -1;
}

onStart(() => {
  // 空列表：0 次迭代，且赋值式循环不覆盖原值
  const empty: number[] = [];
  for (const x of empty) { emptyCount += 1 + x; }
  for (lastKeep of empty) {}
  for (lastValue of [10, 20, 30]) {}

  // 私有局部数组单次读 & 多次读
  const nums: number[] = [1, 2, 3, 4];
  for (const x of nums) { sumDirect += x; }
  for (const x of nums) { sumDouble += x + x; }
  sumFn = sumInFn(nums);
  earlyRet = findFirstOver(nums, 2);

  // continue / break / labeled break & continue
  outer: for (const x of [1, 2, 3, 4]) {
    if (x === 2) continue;
    for (const y of [10, 20, 30]) {
      if (y === 20) continue outer;
      flowTrace = flowTrace * 100 + x * 10 + y / 10;
      if (x === 3) break outer;
    }
  }

  // 嵌套遍历同一列表（外层 x 不可嵌入内层）
  for (const x of [1, 2, 3]) {
    for (const y of [1, 2, 3]) {
      nestedSum += x * 10 + y;
    }
  }

  // try / catch / throw
  try {
    for (const x of [1, 2, 3, 4]) {
      if (x === 3) throw 99;
      tryResult += x;
    }
    tryResult += 1000;
  } catch (e) {
    tryResult += e as number;
  }

  // reverse() 改元素但不改长度：x 必须在 reverse() 之前读取
  const rev: number[] = [10, 20, 30];
  for (const x of rev) {
    rev.reverse();
    revSum = revSum * 100 + x;
  }

  // 重赋值循环源变量不影响正在遍历的原数组
  let re = [5, 6, 7];
  for (const x of re) {
    re = [100];
    reassignSum += x;
  }

  // 回退路径：循环中 push / 别名 push / pop / length=0 必须按 JS 每轮重读长度
  const p: number[] = [1, 2];
  for (const x of p) {
    if (x === 1) p.push(3);
    pushSum = pushSum * 10 + x;
  }

  const a1: number[] = [1, 2];
  const alias = a1;
  for (const x of a1) {
    if (x === 1) alias.push(4);
    aliasPushSum = aliasPushSum * 10 + x;
  }

  const q: number[] = [1, 2, 3, 4];
  for (const x of q) {
    q.pop();
    popSum = popSum * 10 + x;
  }

  const cl: number[] = [7, 8, 9];
  for (const x of cl) {
    cl.length = 0;
    clearSum += x;
  }
});
`, {
  emptyCount: 0,
  lastKeep: 42,
  lastValue: 30,
  sumDirect: 10,
  sumDouble: 20,
  sumFn: 10,
  earlyRet: 3,
  // x=1, y=10 -> 11; y=20 -> continue outer; x=2 -> continue; x=3, y=10 -> 1131, break outer
  flowTrace: 1131,
  // Σ_{x=1..3} Σ_{y=1..3} (10x + y) = 3*(60) + 3*(6) = 198
  nestedSum: 198,
  // 1 + 2 + 99 = 102
  tryResult: 102,
  // iter1: x=10, rev=[30,20,10]; iter2: x=20, rev=[10,20,30]; iter3: x=30 -> 102030
  revSum: 102030,
  reassignSum: 18,
  pushSum: 123,
  aliasPushSum: 124,
  popSum: 12,
  clearSum: 7,
});
