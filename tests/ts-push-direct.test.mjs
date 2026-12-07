import assert from "node:assert/strict";
import test from "node:test";
import { compileFile } from "../ts/compile-ts.mjs";

const compile = source => compileFile("main.ts", { readFile: name => name.endsWith("main.ts") ? source : undefined });
const choiceCount = report => report.procedures.filter(p => p.id.startsWith("kn-proc-choice-")).length;
const mainTypes = report => Object.values(report.workspaceData.blocks).map(b => b.type);

// 单参数、参数无副作用时求值顺序不影响结果，push/unshift 直接生成列表积木，
// 不再包一层冻结求值顺序的过程。
test("单个无副作用参数的 push/unshift 直接生成列表积木", () => {
  const report = compile(`let total = 0;
onStart(() => { const a: number[] = []; const s: string[] = [];
  for (let i = 0; i < 3; i++) { a.push(i * 2 + a.length); a.unshift(-i); s.push(\`v\${i}\`); }
  total = a.length + s.length; });`);
  assert.equal(choiceCount(report), 0);
  const types = mainTypes(report);
  assert.equal(types.filter(t => t === "list_append").length, 2);
  assert.equal(types.filter(t => t === "list_insert_value").length, 1);
});

test("参数有调用、多个参数或参数是数组时仍然冻结求值顺序", () => {
  for (const statement of [
    "a.push(f());",
    "a.push(1, a.length);",
    "rows.push(a);",
    "a.push(k++);",
  ]) {
    const report = compile(`let total = 0; let k = 0;
function f(): number { total++; return total; }
onStart(() => { const a: number[] = []; const rows: number[][] = []; ${statement} total = a.length + rows.length; });`);
    assert.ok(choiceCount(report) > 0, statement);
  }
});
