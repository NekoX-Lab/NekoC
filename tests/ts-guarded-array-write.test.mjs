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

// 常量下标在编译时就能判定会制造空洞或非法下标，仍然报错。
for (const source of [
  "onStart(() => { const a = [1]; a[3] = 5; });",
  "onStart(() => { const a = [1]; a[-1] = 3; });",
  "onStart(() => { const a = [1]; a[0.5] = 3; });",
  "let k = 0; const c: number[] = [1, 2, 3]; function walk(n: number): number { if (n <= 0) { return 0; } c[k] = c[k] + walk(n - 1); return 1; } onStart(() => { k = c.length - 3; walk(2); });",
]) test(`guarded array write: constant bad index still rejected: ${source}`, () => {
  assert.throws(() => compile(source), error => error instanceof CompileError && error.location?.line > 0);
});
