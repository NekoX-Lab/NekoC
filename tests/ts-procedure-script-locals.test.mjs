import assert from "node:assert/strict";
import test from "node:test";
import { compileFile } from "../ts/compile-ts.mjs";

const compile = source => compileFile("main.ts", { readFile: name => name.endsWith("main.ts") ? source : undefined });
const blocksOf = procedure => Object.values(procedure.workspaceData.blocks);
const scriptName = block => {
  try { return JSON.parse(block.fields.variable).name; } catch { return undefined; }
};

// 非递归函数的局部变量放进脚本变量：官方运行时里读写脚本变量几乎没有开销，
// 而列表帧每次读写约 4 µs，外加包装过程和选择过程两层调用。
test("非递归多返回函数编译成单个过程，局部变量是脚本变量", () => {
  const report = compile(`let total = 0;
function g(x: number): number { const t = x * 2; if (t < 0) { return 0; } return t; }
onStart(() => { for (let i = 0; i < 10; i++) { total += g(i); } });`);
  assert.ok(!report.procedures.some(p => p.name.endsWith("(implementation)")));
  assert.ok(!report.procedures.some(p => p.id.startsWith("kn-proc-choice-")));
  const g = report.procedures.find(p => p.name === "g");
  assert.ok(g);
  assert.ok(!g.params.some(p => p.name === "__nekocFrame"));
  const blocks = blocksOf(g);
  assert.ok(!blocks.some(b => b.type === "list_item" || b.type === "replace_list_item"));
  const decls = blocks.filter(b => b.type === "script_variables");
  assert.equal(decls.length, 1);
  const reads = blocks.filter(b => b.type === "script_variables_value").map(b => b.fields.TEXT);
  assert.ok(reads.length > 0);
  for (const name of reads) assert.match(name, /^__nekoc_local_g_\d+_/);
  const writes = blocks.filter(b => b.type === "variables_set").map(scriptName).filter(Boolean);
  assert.ok(writes.some(name => reads.includes(name)));
});

test("不同函数的同名局部变量互不重名（调用者和被调者共享同名脚本变量）", () => {
  const report = compile(`let r = 0;
function inner(x: number): number { const t = x + 1; if (t > 5) { return t; } return 0; }
function outer(x: number): number { const t = inner(x) * 2; if (t > 9) { return t; } return 1; }
onStart(() => { r = outer(7); });`);
  const names = p => new Set(blocksOf(report.procedures.find(q => q.name === p))
    .filter(b => b.type === "script_variables_value").map(b => b.fields.TEXT));
  const a = names("inner"), b = names("outer");
  assert.ok(a.size > 0 && b.size > 0);
  for (const name of a) assert.ok(!b.has(name), name);
});

test("递归函数在无跨调用存活局部时不再用列表帧；触发保守回退时仍然用列表帧", () => {
  const noFrame = compile(`let r = 0;
function fib(n: number): number { const m = n - 1; if (n < 2) { return n; } return fib(m) + fib(n - 2); }
onStart(() => { r = fib(10); });`);
  assert.ok(!noFrame.procedures.some(p => p.name.startsWith("fib") && p.params.some(q => q.name === "__nekocFrame")));

  const vars = Array.from({ length: 12 }, (_, i) => `const v${i} = n + ${i};`).join(" ");
  const sum = Array.from({ length: 12 }, (_, i) => `v${i}`).join(" + ");
  const fallback = compile(`let r = 0;
function heavy(n: number): number { ${vars} if (n <= 0) { return 0; } const c = heavy(n - 1); return c + ${sum}; }
onStart(() => { r = heavy(3); });`);
  assert.ok(fallback.procedures.some(p => p.name.startsWith("heavy") && p.params.some(q => q.name === "__nekocFrame")));
});

test("经回调递归的函数也算递归，仍然用列表帧", () => {
  const report = compile(`let r = 0;
function f(n: number): number { if (n === 0) return 0; let total = 0;
  repeatTimes(1, () => { const saved = n; const child = f(n - 1); total = saved + child; }); return total; }
onStart(() => { r = f(4); });`);
  assert.ok(report.procedures.some(p => p.name.startsWith("f") && p.params.some(q => q.name === "__nekocFrame")));
});

test("超过 20 个局部变量时拆成多个声明块并串起来", () => {
  const decls = Array.from({ length: 25 }, (_, i) => `const v${i} = x + ${i};`).join(" ");
  const sum = Array.from({ length: 25 }, (_, i) => `v${i}`).join(" + ");
  const report = compile(`let r = 0;
function many(x: number): number { ${decls} if (x < 0) { return 0; } return ${sum}; }
onStart(() => { r = many(1); });`);
  const many = report.procedures.find(p => p.name === "many");
  const blocks = blocksOf(many);
  const declBlocks = blocks.filter(b => b.type === "script_variables");
  assert.ok(declBlocks.length >= 2);
  const { blocks: byId, connections } = many.workspaceData;
  const chained = declBlocks.filter(b => Object.entries(connections[b.id] ?? {})
    .some(([child, c]) => c.type === "next" && byId[child]?.type === "script_variables")).length;
  assert.equal(chained, declBlocks.length - 1);
});
