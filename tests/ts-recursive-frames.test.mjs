import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { compileFile } from "../ts/compile-ts.mjs";

const bin = path.resolve("target/debug", process.platform === "win32" ? "nekoc.exe" : "nekoc");
const compile = (source, options = {}) =>
  compileFile("main.ts", { readFile: name => name.endsWith("main.ts") ? source : undefined }, options);
const blocksOf = proc => Object.values(proc.workspaceData.blocks);
const typesOf = proc => blocksOf(proc).map(b => b.type);

function runVm(source) {
  mkdirSync(path.resolve("target"), { recursive: true });
  const dir = mkdtempSync(path.resolve("target/ts-recursive-frames-"));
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

// 1. 无局部或仅调用前局部：单过程，不建帧、无外壳、无保存辅助过程
test("无跨调用存活局部的递归函数编成单过程（参数直传、死局部入脚本变量）", () => {
  const noLocals = compile(`let r = 0;
function gcd(a: number, b: number): number {
  if (b === 0) return a;
  return gcd(b, a % b);
}
onStart(() => { r = gcd(48, 18); });`);
  assert.equal(noLocals.procedures.length, 1);
  const gcd = noLocals.procedures[0];
  assert.equal(gcd.name, "gcd");
  assert.ok(!gcd.params.some(p => p.name === "__nekocFrame"));
  assert.ok(!typesOf(gcd).includes("script_variables"));
  assert.ok(!typesOf(gcd).includes("temporary_list"));

  const deadLocal = compile(`let r = 0;
function fib(n: number): number {
  const m = n - 1;
  if (n < 2) return n;
  return fib(m) + fib(n - 2);
}
onStart(() => { r = fib(10); });`);
  assert.equal(deadLocal.procedures.length, 1);
  const fib = deadLocal.procedures[0];
  assert.equal(fib.name, "fib");
  assert.ok(!fib.params.some(p => p.name === "__nekocFrame"));
  assert.ok(!typesOf(fib).includes("list_item"));
  assert.ok(!typesOf(fib).includes("replace_list_item"));
  assert.ok(typesOf(fib).includes("script_variables"));
  assert.ok(typesOf(fib).includes("script_variables_value"));
  assert.ok(blocksOf(fib).some(b => b.type === "procedures_2_parameter" && b.fields?.param_name === "n"));
});

// 2. 跨调用存活的局部：在调用点经额外保存参数恢复，不建帧列表；死局部不保存
test("跨调用存活的局部仅在对应调用点经辅助参数保存/恢复，死局部与无存活调用点零额外开销", () => {
  const report = compile(`let r = 0;
function fib2(n: number): number {
  if (n < 2) return n;
  const dead = n * 10;
  const a = fib2(n - 1 + (dead < 0 ? 1 : 0));
  const b = fib2(n - 2);
  return a + b;
}
onStart(() => { r = fib2(8); });`);
  assert.ok(!report.procedures.some(p => p.name.endsWith("(implementation)")));
  assert.ok(!report.procedures.some(p => p.params.some(q => q.name === "__nekocFrame")));
  const recHelpers = report.procedures.filter(p => p.id.startsWith("kn-proc-rec-"));
  // 只有第二次调用 fib2(n - 2) 跨越存活的 a，第一次调用不需要包装过程
  assert.equal(recHelpers.length, 1);
  const savedParamNames = recHelpers[0].params.filter(p => p.type === "String").map(p => p.name);
  assert.equal(savedParamNames.length, 2); // 原参数 n + 保存的 a
  assert.ok(savedParamNames.some(name => name.includes("a")));
  assert.ok(!savedParamNames.some(name => name.includes("dead")));
});

// 3. 互相递归：各自独立脚本变量并在跨对方调用点保存存活局部，无列表帧
test("互相递归函数去掉列表帧，跨互调存活的局部经辅助参数保存", () => {
  const report = compile(`let r = 0;
function left(n: number): number {
  const dead = n + 1;
  const keep = n * 10;
  if (n <= 0) return dead - 1;
  const c = right(n - 1);
  return keep + c;
}
function right(n: number): number {
  if (n <= 0) return 0;
  return left(n - 1) + 1;
}
onStart(() => { r = left(4); });`);
  assert.ok(!report.procedures.some(p => p.params.some(q => q.name === "__nekocFrame")));
  assert.ok(!report.procedures.some(p => p.name.endsWith("(implementation)")));
  const recHelpers = report.procedures.filter(p => p.id.startsWith("kn-proc-rec-"));
  assert.equal(recHelpers.length, 1);
  assert.ok(recHelpers[0].params.some(p => p.name.includes("keep")));
  assert.ok(!recHelpers[0].params.some(p => p.name.includes("dead")));
});

// 4. 递归函数内计数 for / for...of 循环禁用全局 traverse_number，改用 repeat_n_times 并保存循环计数器
test("递归函数内循环不用 traverse_number，循环计数器在递归调用点保存/恢复", () => {
  const report = compile(`let total = 0;
function dfs(n: number) {
  if (n <= 0) return;
  for (let i = 0; i < 2; i++) {
    dfs(n - 1);
    total += n + i;
  }
}
onStart(() => { dfs(3); });`);
  assert.ok(!report.procedures.some(p => p.params.some(q => q.name === "__nekocFrame")));
  const dfs = report.procedures.find(p => p.name === "dfs");
  assert.ok(dfs);
  const types = typesOf(dfs);
  assert.ok(types.includes("repeat_n_times"));
  assert.ok(!types.includes("traverse_number"));
  const recHelpers = report.procedures.filter(p => p.id.startsWith("kn-proc-rec-"));
  assert.equal(recHelpers.length, 1);
  assert.equal(recHelpers[0].type, "NORMAL");
});

// 5. 保守回退：经回调递归、forRange、超过阈值的大量存活局部仍回退到列表帧
test("经回调递归、forRange、以及大量跨调用存活局部保守回退到列表帧", () => {
  const cbRec = compile(`let r = 0;
function f(n: number): number {
  if (n <= 0) return 0;
  let total = 0;
  repeatTimes(1, () => { const saved = n; const child = f(n - 1); total = saved + child; });
  return total;
}
onStart(() => { r = f(3); });`);
  assert.ok(cbRec.procedures.some(p => p.name.startsWith("f") && p.params.some(q => q.name === "__nekocFrame")));

  const vars = Array.from({ length: 12 }, (_, i) => `const v${i} = n + ${i};`).join(" ");
  const sum = Array.from({ length: 12 }, (_, i) => `v${i}`).join(" + ");
  const tooMany = compile(`let r = 0;
function heavy(n: number): number {
  ${vars}
  if (n <= 0) return 0;
  const c = heavy(n - 1);
  return c + ${sum};
}
onStart(() => { r = heavy(3); });`);
  assert.ok(tooMany.procedures.some(p => p.name.startsWith("heavy") && p.params.some(q => q.name === "__nekocFrame")));

  const rangeRec = compile(`let r = 0;
function rangeFn(n: number): number {
  if (n <= 0) return 0;
  let acc = 0;
  forRange("k", 1, 2, 1, () => { acc += rangeFn(n - 1); });
  return acc + n;
}
onStart(() => { r = rangeFn(2); });`);
  assert.ok(rangeRec.procedures.some(p => p.name.startsWith("rangeFn") && p.params.some(q => q.name === "__nekocFrame")));
});

// 6. VM 运行结果核对（与 JS 语义完全一致）
vmTest("多重递归（fib / fib2 / 同表达式多次递归 / 嵌套实参递归 / 实参改写存活局部）结果与 JS 一致", `
let rFib = 0;
let rFib2 = 0;
let rTree = 0;
let rNest = 0;
let rArgMut = 0;

function fib(n: number): number {
  const m = n - 1;
  if (n < 2) return n;
  return fib(m) + fib(n - 2);
}

function fib2(n: number): number {
  if (n < 2) return n;
  const a = fib2(n - 1);
  const b = fib2(n - 2);
  return a + b;
}

function tree(n: number): number {
  if (n <= 0) return 1;
  const saved = n * 10;
  return tree(n - 1) + tree(n - 2) + saved;
}

function nest(n: number): number {
  if (n <= 0) return 0;
  const keep = n;
  return nest(Math.floor(nest(n - 1) / 2)) + keep;
}

function argMut(n: number): number {
  let a = n;
  if (n <= 0) return 0;
  const child = argMut(n - 1 + (true ? a++ : 0) * 0);
  return a + child;
}

onStart(() => {
  rFib = fib(10);      // 55
  rFib2 = fib2(10);    // 55
  rTree = tree(3);     // 75
  rNest = nest(5);     // 9
  rArgMut = argMut(3); // (3+1) + (2+1) + (1+1) + 0 = 9
});
`, {
  rFib: 55,
  rFib2: 55,
  rTree: 75,
  rNest: 9,
  rArgMut: 9,
});

vmTest("互相递归、局部数组与经回调递归的运行结果与 JS 一致", `
let rMutual = 0;
let rCalls = 0;
let rCb = 0;
let rMap = 0;

function left(n: number): number {
  const arr = [n, n * 10];
  const dead = n + 1;
  rCalls += dead - dead + 1;
  if (n <= 0) return 0;
  const c = right(n - 1);
  return arr[0] + arr[1] + c;
}

function right(n: number): number {
  const keep = n * 100;
  rCalls++;
  if (n <= 0) return 0;
  const c = left(n - 1);
  return keep + c;
}

function cbRec(n: number): number {
  if (n <= 0) return 0;
  let total = 0;
  repeatTimes(1, () => {
    const saved = n;
    const child = cbRec(n - 1);
    total = saved + child;
  });
  return total;
}

function walk(n: number): number {
  if (n <= 0) return 0;
  const xs: number[] = [n - 1];
  const ys = xs.map(v => walk(v) + 1);
  return ys[0];
}

onStart(() => {
  // left(3) = 33 + right(2) = 33 + 200 + left(1) = 233 + 11 + right(0) = 244
  rMutual = left(3);
  rCb = cbRec(4);   // 4 + 3 + 2 + 1 = 10
  rMap = walk(4);   // 4
});
`, {
  rMutual: 244,
  rCalls: 4,
  rCb: 10,
  rMap: 4,
});

vmTest("递归中途 return、带 try/catch、带循环（for/while/for...of）及惰性表达式的运行结果与 JS 一致", `
let rEarly = 0;
let rVoid = 0;
let rTry = 0;
let rFor = 0;
let rWhile = 0;
let rForOf = 0;
let rChoice = 0;
let rFallback = 0;

function early(n: number): number {
  const a = n * 2;
  if (n <= 0) return 0;
  if (n === 2) return a + early(n - 1);
  const c = early(n - 1);
  if (n === 3) return a + c + 100;
  return a + c;
}

function voidRec(n: number) {
  if (n <= 0) return;
  for (let i = 0; i < 2; i++) {
    if (n === 1 && i === 1) return;
    voidRec(n - 1);
    rVoid += n * 10 + i;
  }
}

function tryRec(n: number): number {
  const keep = n * 10;
  let res = 0;
  try {
    if (n === 2) throw "boom";
    if (n > 0) {
      const sub = tryRec(n - 1);
      res = keep + sub;
    }
  } catch (e) {
    res = -1000 - n;
  }
  return res;
}

function forRec(n: number): number {
  if (n <= 0) return 1;
  let sum = 0;
  for (let i = 0; i < 2; i++) {
    sum += forRec(n - 1) + i;
  }
  return sum;
}

function whileRec(n: number): number {
  if (n <= 0) return 0;
  let i = 0;
  let sum = 0;
  while (i < 3) {
    i++;
    if (i === 2) {
      sum += whileRec(n - 1);
      continue;
    }
    if (i === 3 && n === 1) break;
    sum += i * 10;
  }
  return sum + i;
}

function forOfRec(n: number): number {
  if (n <= 0) return 0;
  let sum = 0;
  for (const x of [1, 2]) {
    sum += x + forOfRec(n - 1);
  }
  return sum;
}

function choiceRec(n: number): number {
  let saved = n;
  if (n <= 0) return 0;
  const r = n > 1 ? choiceRec(n - 1) : 0;
  return (true ? saved++ : 0) + saved + r;
}

function heavyFallback(n: number): number {
  const v0 = n + 0; const v1 = n + 1; const v2 = n + 2; const v3 = n + 3;
  const v4 = n + 4; const v5 = n + 5; const v6 = n + 6; const v7 = n + 7;
  const v8 = n + 8; const v9 = n + 9; const v10 = n + 10; const v11 = n + 11;
  if (n <= 0) return 0;
  const c = heavyFallback(n - 1);
  return c + v0 + v1 + v2 + v3 + v4 + v5 + v6 + v7 + v8 + v9 + v10 + v11;
}

onStart(() => {
  // early(4): e(0)=0, e(1)=2, e(2)=4+2=6, e(3)=6+6+100=112, e(4)=8+112=120
  rEarly = early(4);
  voidRec(2);
  // voidRec(2): i=0 -> voidRec(1) [i=0 -> rVoid+=10; i=1 -> return], rVoid+=20;
  //             i=1 -> voidRec(1) [rVoid+=10], rVoid+=21 => 10+20+10+21 = 61
  // tryRec(3): tryRec(2) throws & catches -> -1002; tryRec(3) must restore __thrown=0 and NOT enter catch -> 30 + (-1002) = -972
  rTry = tryRec(3);
  // forRec(0)=1; forRec(1)=(1+0)+(1+1)=3; forRec(2)=(3+0)+(3+1)=7
  rFor = forRec(2);
  // whileRec(0)=0; whileRec(1): i=1->sum=10; i=2->sum=10+0=10; i=3->break; ret 10+3=13
  // whileRec(2): i=1->sum=10; i=2->sum=10+13=23; i=3->sum=23+30=53; ret 53+3=56
  rWhile = whileRec(2);
  // forOfRec(0)=0; forOfRec(1)=1+0 + 2+0 = 3; forOfRec(2)=1+3 + 2+3 = 9
  rForOf = forOfRec(2);
  // choiceRec(1): saved=1, r=0, (1)+2+0=3; choiceRec(2): saved=2, r=3, (2)+3+3=8
  rChoice = choiceRec(2);
  // heavyFallback(2): n=1 -> 12*1+66=78; n=2 -> 78 + 12*2+66 = 168
  rFallback = heavyFallback(2);
});
`, {
  rEarly: 120,
  rVoid: 61,
  rTry: -972,
  rFor: 7,
  rWhile: 56,
  rForOf: 9,
  rChoice: 8,
  rFallback: 168,
});

