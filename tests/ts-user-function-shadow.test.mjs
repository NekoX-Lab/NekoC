import test from "node:test";
import { assertJsLogs } from "./ts-runtime.mjs";

// 用户声明的函数在表达式里也要遮蔽同名内置 API（mod、join 等），否则会被编译成内置积木。
for (const [name, source] of [
  ["floored mod on negative input", "function mod(a: number, m: number): number { return a - Math.floor(a / m) * m; } onStart(() => { console.log(mod(-63, 97)); let x = -18; console.log(mod(x, 97) + 1); });"],
  ["recursive mod procedure", "function mod(a: number, m: number): number { if (a < 0) { return mod(a + m, m); } return a - Math.floor(a / m) * m; } onStart(() => { console.log(mod(-200, 7)); });"],
  ["join with different meaning", "function join(a: number, b: number): number { return a * 100 + b; } onStart(() => { console.log(join(3, 4) + 1); });"],
  ["nested in another function", "function mod(a: number, m: number): number { return a - Math.floor(a / m) * m; } function weight(a: number, b: number): number { return mod(a * 3 - b * 7, 11); } onStart(() => { let s = 0; for (let i = 0; i < 5; i++) s += weight(i, 4); console.log(s); });"],
]) test(`user function shadows builtin: ${name}`, () => assertJsLogs(source));
