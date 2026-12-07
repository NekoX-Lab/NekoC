import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { compileFile } from "../ts/compile-ts.mjs";

const bin = path.resolve("target/debug", process.platform === "win32" ? "nekoc.exe" : "nekoc");
const compile = (source, options = {}) =>
  compileFile("main.ts", { readFile: name => name.endsWith("main.ts") ? source : undefined }, options);
const blocksOf = ws => Object.values(ws.blocks);
const typesOf = ws => blocksOf(ws).map(b => b.type);

function runVm(source) {
  mkdirSync(path.resolve("target"), { recursive: true });
  const dir = mkdtempSync(path.resolve("target/ts-inline-policy-"));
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

// 规则 1：带参数且有局部变量的语句函数编成 scriptLocals 过程，避免 kn-proc-choice 里局部变量落成全局变量
test("带参数且有局部变量的语句函数编成单过程 scriptLocals", () => {
  const report = compile(`let total = 0;
function addTwice(x: number) { const t = x * 2; total += t + t; }
onStart(() => { for (let i = 0; i < 5; i++) { addTwice(i); } });`);
  assert.ok(!report.procedures.some(p => p.id.startsWith("kn-proc-choice-")));
  assert.ok(!report.procedures.some(p => p.name.endsWith("(implementation)")));
  const proc = report.procedures.find(p => p.name.includes("addTwice"));
  assert.ok(proc);
  const types = typesOf(proc.workspaceData);
  assert.ok(types.includes("script_variables"));
  assert.ok(types.includes("script_variables_value"));
});

// 规则 2：无局部变量、单次读且纯实参的语句函数直接代入，不生成 kn-proc-choice
test("单次读纯实参的语句函数直接代入，不生成 evaluatedStatement 过程；副作用或被改写时仍冻结", () => {
  const direct = compile(`let total = 0;
function add(x: number) { total += x * 2; }
onStart(() => { for (let i = 0; i < 5; i++) { add(i); } });`);
  assert.equal(direct.procedures.length, 0);

  const mutated = compile(`let total = 0; let k = 1;
function bump(x: number) { k = 99; total += x; }
onStart(() => { bump(k); });`);
  assert.ok(mutated.procedures.some(p => p.id.startsWith("kn-proc-choice-")));

  const multiRead = compile(`let total = 0; let k = 1;
function add2(x: number) { total += x + x; }
onStart(() => { add2(k); });`);
  assert.ok(multiRead.procedures.some(p => p.id.startsWith("kn-proc-choice-")));

  // 函数体里的循环每轮都会让出，其他脚本可能在让出期间改写实参里的全局变量，必须先冻结。
  const yielding = compile(`let total = 0; let g = 1; let flag = 0;
function f(v: number) { while (flag < 5) { flag += 1; } total = v; }
onStart(() => { f(g); });
onStart(() => { g = 100; });`);
  assert.ok(yielding.procedures.some(p => p.id.startsWith("kn-proc-choice-")));
});

vmTest("计数 for 循环改名后的循环体里内联直接代入不崩溃", `
let total = 0; let n = 4;
function add(x: number) { total += x * 2; }
onStart(() => { for (let i = 0; i < n; i++) { add(i + 1); } });
onStart(() => { n = 4; });
`, { total: 20 });

vmTest("内联语句函数体内的循环让出时，实参仍按调用时的值", `
let total = 0; let g = 1; let flag = 0;
function f(v: number) { while (flag < 5) { flag += 1; } total = v; }
onStart(() => { f(g); });
onStart(() => { g = 100; });
`, { total: 1, g: 100 });

// 规则 3：表达式函数多次读参数且实参含列表读取时冻结一次，廉价实参保持直接内联
test("表达式函数多次读含列表读取的实参时冻结一次，廉价实参直接内联", () => {
  const cheap = compile(`let total = 0;
function f(x: number): number { return x * x + x; }
onStart(() => { for (let i = 0; i < 5; i++) { total += f(i); } });`);
  assert.equal(cheap.procedures.length, 0);

  const expensive = compile(`let total = 0;
const a: number[] = [1, 3, 5];
function f(x: number): number { return x * x + x; }
onStart(() => { for (let i = 0; i < 5; i++) { total += f(a[1]); } });`);
  assert.ok(expensive.procedures.some(p => p.id.startsWith("kn-proc-choice-")));
  const allBlocks = [expensive.workspaceData, ...expensive.procedures.map(p => p.workspaceData)]
    .flatMap(blocksOf);
  assert.equal(allBlocks.filter(b => b.type === "list_item").length, 1);
});

// 规则 4：非递归数组/字符串辅助函数与未捕获的 __cb* 改用 scriptLocals；递归或被嵌套回调捕获时保留帧列表
test("非递归数组辅助函数（map/reduce/includes）及未捕获回调改用 scriptLocals，不再建帧列表", () => {
  const report = compile(`let total = 0;
onStart(() => {
  const a: number[] = [1, 2, 3, 4];
  const b = a.map(x => x * 2);
  const s = b.reduce((acc, x) => acc + x, 0);
  if (b.includes(4)) total = s;
});`);
  assert.ok(!report.procedures.some(p => p.name.endsWith("(implementation)")));
  assert.ok(!report.procedures.some(p => p.params.some(q => q.name === "__nekocFrame")));
  const mapProc = report.procedures.find(p => /^__map\d+$/.test(p.name));
  const reduceProc = report.procedures.find(p => /^__reduce\d+$/.test(p.name));
  const incProc = report.procedures.find(p => p.name === "__arr_includes");
  assert.ok(mapProc && reduceProc && incProc);
  assert.ok(typesOf(mapProc.workspaceData).includes("script_variables"));
  assert.ok(typesOf(reduceProc.workspaceData).includes("script_variables"));
  assert.ok(typesOf(incProc.workspaceData).includes("script_variables"));
});

test("递归经回调重入与嵌套回调捕获外层局部时仍保留帧列表", () => {
  const rec = compile(`let total = 0;
function walk(n: number): number {
  if (n <= 0) return 0;
  const xs: number[] = [n - 1];
  const ys = xs.map(v => walk(v) + 1);
  return ys[0];
}
onStart(() => { total = walk(3); });`);
  assert.ok(rec.procedures.some(p => p.name.startsWith("walk") && p.params.some(q => q.name === "__nekocFrame")));
  assert.ok(rec.procedures.some(p => /^__map\d+/.test(p.name) && p.params.some(q => q.name === "__nekocFrame")));

  const captured = compile(`let total = 0;
onStart(() => {
  const a: number[] = [1, 2];
  const b: number[] = [10, 20];
  const rows = a.map(x => {
    const base = x * 100;
    return b.reduce((acc, y) => acc + base + y, 0);
  });
  total = rows[0] + rows[1];
});`);
  // 外层 __cb 被内层回调捕获了局部 base，外层 __cb 必须保留帧列表。
  assert.ok(captured.procedures.some(p => /^__cb\d+/.test(p.name) && p.params.some(q => q.name === "__nekocFrame")));
});

// VM 语义核对
vmTest("内联策略调整与数组辅助函数 scriptLocals 的运行结果与 JS 一致", `
let stmtLocal = 0;
let stmtDirect = 0;
let stmtFreeze = 0;
let exprList = 0;
let mapReduce = 0;
let nestedMap = 0;
let nestedCapture = 0;
let recCallback = 0;
let incFound = 0;
let k = 5;

function addTwice(x: number) {
  const t = x * 2;
  stmtLocal += t + t;
}

function addDirect(x: number) {
  stmtDirect += x * 3;
}

function mutateThenUse(x: number) {
  k = 100;
  stmtFreeze += x;
}

function poly(x: number): number {
  return x * x + x;
}

function walk(n: number): number {
  if (n <= 0) return 0;
  const xs: number[] = [n - 1];
  const ys = xs.map(v => walk(v) + 1);
  return ys[0];
}

onStart(() => {
  for (let i = 1; i <= 4; i++) {
    addTwice(i);   // 4 * (1+2+3+4) = 40
    addDirect(i);  // 3 * (1+2+3+4) = 30
  }
  mutateThenUse(k); // 必须读到修改前的 k=5

  const a: number[] = [2, 3, 4];
  exprList = poly(a[1]); // 3*3 + 3 = 12

  const doubled = a.map(x => x * 2); // [4, 6, 8]
  mapReduce = doubled.reduce((acc, x) => acc + x, 0); // 18
  if (doubled.includes(6) && !doubled.includes(5)) incFound = 1;

  // 嵌套数组回调（不同调用点各自独立 helper 名）
  const sums = [1, 2].map(x => [10, 20].reduce((acc, y) => acc + y, x));
  nestedMap = sums[0] + sums[1]; // (1+10+20) + (2+10+20) = 31 + 32 = 63

  // 嵌套回调捕获外层回调局部变量
  const cap = [1, 2].map(x => {
    const base = x * 100;
    return [10, 20].reduce((acc, y) => acc + base + y, 0);
  });
  nestedCapture = cap[0] + cap[1]; // (110+120) + (210+220) = 230 + 430 = 660

  // 经回调递归
  recCallback = walk(4); // 1 + 1 + 1 + 1 = 4
});
`, {
  stmtLocal: 40,
  stmtDirect: 30,
  stmtFreeze: 5,
  exprList: 12,
  mapReduce: 18,
  incFound: 1,
  nestedMap: 63,
  nestedCapture: 660,
  recCallback: 4,
});
