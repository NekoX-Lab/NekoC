import test from "node:test";
import assert from "node:assert/strict";
import { compileFile } from "../ts/compile-ts.mjs";
import { assertJsLogs } from "./ts-runtime.mjs";

const compile = source => compileFile("arrays.ts", {
  readFile: name => name.endsWith("arrays.ts") ? source : undefined,
});
const operations = (report, name) => {
  const workspace = report.procedures.find(p => p.name === name).workspaceData;
  return Object.values(workspace.blocks);
};

test("KN reverse and flat use guarded one-based reads and preserve shallow references", () => {
  const source = `const rows = [[1, 2], [], [3, 4]];
    const a = [1, 2, 3, 4, 5];
    onStart(() => {
      console.log(rows.flat().join("-"));
      const alias = a.reverse(); alias[0] = 7;
      console.log(a.join("-"), alias.join("-"));
      a.reverse(); console.log(alias.join("-"));
    });`;
  const report = compile(source);
  for (const [name, loops] of [["__arr_reverse", 1], ["__arr_flat", 2]]) {
    const body = operations(report, name);
    const count = type => body.filter(b => b.type === type).length;
    assert.equal(count("traverse_number"), loops);
    assert.equal(count("list_length"), loops);
    assert.equal(count("list_item"), 2);
    assert.equal(count("list_copy"), 0);
    assert.equal(count("repeat_forever_until"), 0);
    assert.equal(count("replace_list_item"), name === "__arr_reverse" ? 2 : 0);
    assert.equal(count("list_append"), name === "__arr_flat" ? 1 : 0);
    for (const loop of body.filter(b => b.type === "traverse_number")) {
      assert.equal(body.find(b => b.id === loop.parent_id)?.type, "controls_if");
    }
  }
  assertJsLogs(source);
});

test("KN reverse handles empty, singleton, even and nested arrays without cloning their elements", () => {
  assertJsLogs(`let calls = 0;
    const empty: number[] = [], single = [3], even = [1, 2, 3, 4];
    const leaf = [1, 2]; const rows = [leaf, [3], [4, 5]];
    function get(): number[] { calls++; return even; }
    onStart(() => {
      console.log(empty.reverse().length, single.reverse()[0]);
      const b = get().reverse(); b.push(7);
      console.log(calls, even.length, even[0], even[3], even[4]);
      const flipped = rows.reverse(); flipped[2].push(9);
      console.log(leaf[2], rows[2][2], rows[0][1]);
    });`);
});

test("KN flat guards empty rows, keeps leading zeros and allocates a fresh result", () => {
  assertJsLogs(`const data = [[], ["001", "猫"], [], ["7"], []];
    onStart(() => {
      const a = data.flat(1); a.push("last");
      const b = data.flat();
      console.log(a.join("|"), b.join("|"), data.length, a.length, b.length);
      console.log([[], []].flat().length);
    });`);
});

test("KN flat copies exactly one level and retains nested element identity", () => {
  assertJsLogs(`const leaf = [7]; const data = [[leaf], [], [leaf, [5]]];
    onStart(() => {
      const a = data.flat(); a[0].push(8);
      const b = data.flat(1);
      console.log(a.length, leaf.length, a[1][1], b[0][1], b[2][0]);
    });`);
});

test("KN native array cursors stay local when names collide or another event can run", () => {
  const source = `const rows = [[3], [7]]; const items = [9, 13];
    onStart(() => { items.reverse(); console.log(rows.flat().length, items[0]); });`;
  for (const extra of [
    `onStart(() => { items.push(5); });`,
    `onKey("49", () => { items.reverse(); });`,
    `const label = "__rK"; const other = "__flatJ";`,
    `function rangeValue(n: number) { return n; }`,
  ]) {
    const report = compile(source + extra);
    for (const name of ["__arr_reverse", "__arr_flat"]) {
      const ops = operations(report, name);
      assert.ok(ops.some(b => b.type === "repeat_forever_until"), extra);
      assert.ok(!ops.some(b => b.type === "traverse_number"), extra);
    }
  }
  assertJsLogs(`function __arr_reverse(n: number) { return n + 9; }
    function __arr_flat(n: number) { return n * 3; }
    const a = [1, 2, 3]; const rows = [[1], [7]];
    onStart(() => {
      console.log(__arr_reverse(1), __arr_flat(2), a.reverse()[0], rows.flat()[1]);
    });`);
});
