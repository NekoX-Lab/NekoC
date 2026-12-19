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

function runVm(source) {
  const root = path.resolve(process.env.NEKOC_SEMANTIC_ARTIFACT_DIR ?? "target");
  mkdirSync(root, { recursive: true });
  const dir = mkdtempSync(path.join(root, "ts-for-counted-"));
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
    if (!process.env.NEKOC_SEMANTIC_ARTIFACT_DIR) rmSync(dir, { recursive: true, force: true });
  }
}

const vmTest = (name, source, expected) => test(name, { skip: !existsSync(bin) }, () => {
  const vars = runVm(source);
  for (const [k, v] of Object.entries(expected)) {
    assert.deepEqual(vars[`kn-var-${k}`], v, k);
  }
});

// 1. 满足条件时生成快路径（traverse_number / repeat_n_times）
test("变量边界与 xs.length 边界的计数 for 循环编成 traverse_number", () => {
  for (const [label, source] of [
    ["局部边界 a..n", `let total = 0; onStart(() => { const a = 1; const n = 10; for (let i = a; i < n; i++) { total += i; } });`],
    ["全局边界（单脚本）", `let total = 0; const n = 10; onStart(() => { for (let i = 0; i < n; i++) { total += i; } });`],
    ["私有数组 xs.length", `let total = 0; onStart(() => { const xs: number[] = [1, 2, 3]; for (let i = 0; i < xs.length; i++) { total += xs[i]; } });`],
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
  for (let i = 0; i < n; i++) { if (i < 0) return 0; s += i; }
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
test("不安全的计数 for 循环全部回退到 repeat_forever_until", () => {
  const fallbacks = [
    ["写循环变量", `let total = 0; onStart(() => { const n = 5; for (let i = 0; i < n; i++) { i += 1; total += i; } });`],
    ["写边界变量", `let total = 0; onStart(() => { let n = 5; for (let i = 0; i < n; i++) { n -= 1; total += i; } });`],
    ["非整数起点字面量", `let total = 0; onStart(() => { const n = 5; for (let i = 0.5; i < n; i++) { total += i; } });`],
    ["非整数起点变量", `let total = 0; onStart(() => { const a = 0.5; const n = 5; for (let i = a; i < n; i++) { total += i; } });`],
    ["非常量步长", `let total = 0; onStart(() => { const s = 2; for (let i = 0; i < 10; i += s) { total += i; } });`],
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
  for (const [label, source] of fallbacks) {
    const report = compile(source);
    const types = blockTypes(report.workspaceData);
    assert.ok(types.includes("repeat_forever_until"), `${label} 应回退到 repeat_forever_until`);
    assert.ok(!types.includes("traverse_number"), `${label} 不应生成 traverse_number`);
    assert.ok(!types.includes("repeat_n_times"), `${label} 不应生成 repeat_n_times`);
  }
  // 用 let 声明时块外读不到 i，保持编译期报错
  assert.throws(() => compile(`let total = 0; onStart(() => { const n = 3; for (let i = 0; i < n; i++) { total += i; } total = i; });`), /Unknown identifier: i/);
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

test("Kitten 4 目标保持 repeat_forever_until", () => {
  const report = compile(`let total = 0;
onStart(() => { const n = 5; for (let i = 0; i < n; i++) { total += i; } });`, { target: "kitten4" });
  const types = blockTypes(report.workspaceData);
  assert.ok(types.includes("repeat_forever_until"));
  assert.ok(!types.includes("traverse_number"));
});

// 3. VM 运行结果核对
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
  for (let i = 5; i > n; i -= 2) {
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
