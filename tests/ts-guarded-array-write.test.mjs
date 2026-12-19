import test from "node:test";
import assert from "node:assert/strict";
import { assertJsLogs } from "./ts-runtime.mjs";
import { compileFile, CompileError } from "../ts/compile-ts.mjs";

const compile = source => compileFile("guarded.ts", { readFile: () => source });

// 证明不了下标范围的 `xs[i] = v` 编译成运行时判断：范围内替换，等于长度时追加。
for (const [name, source] of [
  ["push-built array indexed in loop", "onStart(() => { const xs: number[] = []; for (let i = 0; i < 4; i++) xs.push(i); for (let i = 0; i < xs.length; i++) xs[i] = xs[i] * 10 + i; console.log(xs.join(',')); });"],
  ["write at length appends", "onStart(() => { const xs: number[] = [1, 2]; xs[xs.length] = 3; xs[xs.length] = 4; console.log(xs.join(',')); });"],
  ["empty array filled by index", "onStart(() => { const ws: string[] = []; ws[0] = 'a'; ws[1] = 'b'; ws[0] = 'c'; console.log(ws.join('')); });"],
  ["write after pop", "onStart(() => { const a = [1]; a.pop(); a[0] = 3; console.log(a.join(',')); });"],
  ["write inside callback with pop", "onStart(() => { const a = [10]; [1, 2].forEach(x => { a[0] = x; a.pop(); }); console.log(a.length); });"],
  ["index from function call evaluated once", "let calls = 0; function k(): number { calls++; return 1; } onStart(() => { const a = [5, 6]; a[k()] = 9; console.log(a.join(',')); console.log(calls); });"],
  ["index evaluated before value", "let order = ''; function i(): number { order += 'i'; return 0; } function v(): number { order += 'v'; return 7; } onStart(() => { const a = [1]; a[i()] = v(); console.log(order); console.log(a[0]); });"],
  ["parameter index survives recursion in value", "const cells: number[] = [1, 2, 3, 4, 5]; function walk(n: number): number { if (n <= 0) { return cells[0]; } cells[n] = cells[n] + walk(n - 1); return cells[n] % 13; } onStart(() => { console.log(walk(4)); console.log(cells.join(',')); });"],
  ["push return value", "onStart(() => { const xs: number[] = [1]; const n: number = xs.push(5); const m: number = n + xs.push(n * 2); console.log(n); console.log(m); console.log(xs.join(',')); });"],
]) test(`guarded array write: ${name}`, () => assertJsLogs(source));

test("guarded array write: unprovable index no longer rejected", () => {
  assert.doesNotThrow(() => compile("onStart(() => { const a = [10, 20]; for (let i = 0; i < 2; i++) { i += 5; a[i] = 1; } });"));
});

const blocks = source => Object.values(compile(source).workspaceData.blocks);

test("KN replaces and appends with one guarded write and one length read", () => {
  const body = blocks(`let i = 0; const a = [1]; onStart(() => { i++; a[i] = 2; });`);
  assert.equal(body.filter(b => b.type === "list_length").length, 1);
  assert.equal(body.filter(b => b.type === "replace_list_item").length, 1);
  assert.ok(body.some(b => b.type === "logic_compare" && b.fields.OP === "LTE"));
  assert.ok(!body.some(b => b.type === "list_append"));
});

test("a dense zero-based fill can replace or extend a list without guards", () => {
  const source = `const a = [11, 12]; onStart(() => {
    for (let i = 0; i < 6; i++) { a[i] = i * 3; }
    a[a.length] = 18;
    console.log(a.join(","));
  });`;
  const body = blocks(source);
  assert.ok(body.some(b => b.type === "traverse_number"));
  assert.ok(body.some(b => b.type === "replace_list_item"));
  assert.ok(body.some(b => b.type === "list_append"));
  assert.ok(!body.some(b => b.type === "list_length" || b.type === "math_round"));
  assertJsLogs(source);
});

test("keep the hole check if a loop skips a slot or another script can shrink the list", () => {
  for (const [loop, extra] of [
    ["for (let i = 0; i < 6; i += 2) a[i] = i;", ""],
    ["for (let i = 1; i < 6; i++) a[i] = i;", ""],
    ["for (let i = 0; i < 6; i++) { if (i > 0) a[i] = i; }", ""],
    ["for (let i = 0; i < 6; i++) a[i] = i;", "onStart(() => { a.pop(); });"],
  ]) {
    const body = blocks(`const a: number[] = []; onStart(() => { ${loop} }); ${extra}`);
    assert.ok(body.some(b => b.type === "list_length"), loop + extra);
  }
});

test("freeze the index and evaluate the RHS even on invalid writes", () => {
  assertJsLogs(`let calls = 0; const a = [1, 2];
    function value(): number { calls++; return 9; }
    function store(i: number) { a[i] = value(); }
    onStart(() => { store(-1); store(0.2); store(Number("NaN")); console.log(calls); console.log(a.join(",")); });`);
  assertJsLogs(`const a = [1, 2];
    function grow(): number { a.push(3); return 4; }
    onStart(() => { a[a.length] = grow(); console.log(a.join(",")); });`);
});

test("compound updates in a procedure keep their receiver, index and old value local", () => {
  const source = `const a = [12, 7]; let calls = 0;
    function change(n: number): number { a[0] -= n; calls++; return a[0]; }
    onStart(() => { console.log(change(2)); console.log(change(5)); console.log(calls); });`;
  const procedure = compile(source).procedures.find(p => p.name === "change");
  const fields = Object.values(procedure.workspaceData.blocks).map(b => b.fields?.TEXT ?? "");
  for (const part of ["Target", "Index", "Old"]) {
    assert.ok(fields.some(name => name.includes(`__nekoc_ts_array${part}`)), part);
  }
  assertJsLogs(source);
});

// 常量下标在编译时就能判定会制造空洞或非法下标，仍然报错。
for (const source of [
  "onStart(() => { const a = [1]; a[3] = 5; });",
  "onStart(() => { const a = [1]; a[-1] = 3; });",
  "onStart(() => { const a = [1]; a[0.5] = 3; });",
  "let k = 0; const c: number[] = [1, 2, 3]; function walk(n: number): number { if (n <= 0) { return 0; } c[k] = c[k] + walk(n - 1); return 1; } onStart(() => { k = c.length - 3; walk(2); });",
]) test(`guarded array write: constant bad index still rejected: ${source}`, () => {
  assert.throws(() => compile(source), error => error instanceof CompileError && error.location?.line > 0);
});
