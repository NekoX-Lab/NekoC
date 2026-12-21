import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { compileFile, CompileError } from "../ts/compile-ts.mjs";
import { assertJsLogs } from "./ts-runtime.mjs";

const compile = source => compileFile("main.ts", { readFile: name => name.endsWith("main.ts") ? source : undefined });
const ofType = (ws, type) => Object.values(ws.blocks).filter(b => b.type === type);
function input(ws, block, name) {
  const entry = Object.entries(ws.connections[block.id] ?? {}).find(([, edge]) => edge.input_name === name);
  assert.ok(entry, `${block.type}.${name}`);
  return ws.blocks[entry[0]];
}
function walk(report, method) {
  const p = report.procedures.find(p => new RegExp(`^__${method}\\d+$`).test(p.name));
  assert.ok(p, method);
  return p.workspaceData;
}

const simple = `onStart(() => {
  const a = [1, 2, 3, 4];
  const doubled = a.map(x => x * 2);
  const kept = doubled.filter(x => x % 4 === 0);
  const sum = kept.reduce((s, x) => s + x, 0);
  console.log(doubled[0], kept.length, sum, a.some(x => x > 4), a.every(x => x > 0));
});`;

test("KN simple walks use one guarded 1-based traversal with no per-item calls", () => {
  const report = compile(simple);
  assert.ok(!report.procedures.some(p => /^__cb\d+|^kn-proc-choice-/.test(p.name)));
  for (const method of ["map", "filter", "reduce", "some", "every"]) {
    const ws = walk(report, method);
    const [loop] = ofType(ws, "traverse_number");
    assert.equal(ws.blocks[loop.parent_id].type, "controls_if");
    assert.equal(input(ws, loop, "from").fields.NUM, "1");
    assert.equal(input(ws, loop, "by").fields.NUM, "1");
    assert.equal(ofType(ws, "list_length").length, 1);
    assert.equal(ofType(ws, "list_item").length, 1);
    const pos = input(ws, ofType(ws, "list_item")[0], "list_index");
    assert.equal(pos.type, "traverse_number_value");
    assert.equal(pos.fields.TEXT, input(ws, loop, "value").fields.TEXT);
    assert.ok(!Object.values(ws.blocks).some(b => b.type.startsWith("procedures_2_call")
      || b.type.startsWith("repeat_") || b.type === "change_variables"));
    if (method === "map" || method === "filter") assert.equal(ofType(ws, "list_append").length, 1);
  }
  assertJsLogs(simple);
});

test("KN uses a local cursor and live length guards when another script can run", () => {
  const source = `${simple} onStart(() => {});`;
  const report = compile(source);
  for (const method of ["map", "filter", "reduce", "some", "every"]) {
    const ws = walk(report, method);
    assert.equal(ofType(ws, "traverse_number").length, 0);
    assert.equal(ofType(ws, "repeat_n_times").length, 1);
    assert.equal(ofType(ws, "list_length").length, 2);
    assert.equal(input(ws, ofType(ws, "list_item")[0], "list_index").type, "script_variables_value");
  }
  assertJsLogs(source);
});

test("walk cursors avoid explicit range names, including through a const binding", () => {
  const report = compile(`const label = "__i1";
    onStart(() => { forRange(label, 4, 6, 1, () => {
      console.log([10, 20].map(x => x + 1)[0], rangeValue(label));
    }); });`);
  const outer = ofType(report.workspaceData, "traverse_number_param")[0];
  const inner = ofType(walk(report, "map"), "traverse_number_param")[0];
  assert.notEqual(inner.fields.TEXT, outer.fields.TEXT);
});

test("walks convert the index only when needed and share repeated reads", () => {
  for (const [callback, subtractions] of [
    ["(x, i) => x * x", 0],
    ["(x, i, a) => a[i]", 0],
    ["(x, i) => x + i * i", 1],
    ["(x, i) => { return x - i; }", 2],
  ]) {
    const ws = walk(compile(`onStart(() => { const a = [3, 4]; console.log(a.map(${callback})[1]); });`), "map");
    assert.equal(ofType(ws, "list_item").length, 1, callback);
    assert.equal(ofType(ws, "math_arithmetic").filter(b => b.fields.type === "minus").length, subtractions, callback);
  }
  assertJsLogs(`onStart(() => {
    const a = [3, 5, 7];
    console.log(a.map((x, i) => x * x + i * i).join(), a.map((x, i, xs) => xs[i]).join());
    console.log(a.filter((x, i) => i !== 1).join(), a.some((x, i) => i === 2), a.every((x, i) => x > i));
    console.log(a.filter(x => x > 3 && x < 7).join(), a.some((x, i, xs) => i > 0 && xs[i - 1] < x));
    console.log(a.reduce((s, x, i, xs) => s + x * i + xs.length, 10));
    console.log([3, 5, 7].reduce((s, x, i) => s + x * i));
    console.log(["02", "a"].map(x => x + x).join(), ["x", "y"].reduce((s, x) => s + x, "0"));
  });`);
});

test("index-only expressions use the JS cursor without loading a discarded item", () => {
  const source = `onStart(() => {
    const a = [8, 6, 4];
    const indexes = a.map((_, i) => i);
    console.log(indexes.join(), a.some((_, i) => i === 1), a.every((_, i) => i < 3));
    console.log([9, 10, 11].reduce((s, _, i) => s * 10 + i));
  });`;
  const report = compile(source);
  for (const method of ["map", "some", "every", "reduce"]) {
    const ws = walk(report, method);
    const [loop] = ofType(ws, "traverse_number");
    const seededByFirst = method === "reduce";
    assert.equal(input(ws, loop, "from").fields.NUM, seededByFirst ? "1" : "0");
    assert.equal(ofType(ws, "list_item").length, seededByFirst ? 1 : 0);
    if (method === "map") assert.equal(input(ws, ofType(ws, "list_append")[0], "list_item_value").type, "traverse_number_value");
  }
  assertJsLogs(source);
});

test("a finite callback index avoids the NaN equality helper without weakening comparisons of elements", () => {
  const source = `onStart(() => {
    const a = [0, 1, 2, 0 / 0];
    console.log(a.every((x, i) => x === i), a.some((x, i) => x !== i));
    console.log(a.filter((x, i, xs) => x === xs[i]).length);
  });`;
  const report = compile(source);
  for (const method of ["some", "every"]) {
    const ws = walk(report, method);
    assert.equal(ofType(ws, "procedures_2_callreturn").length, 0);
    assert.equal(ofType(ws, "math_arithmetic").filter(b => b.fields.type === "minus").length, 1);
  }
  assertJsLogs(source);
});

test("boolean and reference results keep a round reporter, unused index arguments cost no subtraction", () => {
  const source = `onStart(() => {
    const a = [1, 2, 3];
    const flags = a.map((x, unused, arr) => x === arr.length);
    console.log(flags[0], flags[2], a.map(x => [x, x + 1])[2][1]);
  });`;
  const report = compile(source);
  for (const p of report.procedures.filter(p => /^__map\d+$/.test(p.name))) {
    const ws = p.workspaceData;
    assert.equal(input(ws, ofType(ws, "list_append")[0], "list_item_value").type, "procedures_2_callreturn");
    assert.equal(ofType(ws, "math_arithmetic").filter(b => b.fields.type === "minus").length, 0);
  }
  assertJsLogs(source);
});

test("empty walks and a singleton unseeded reduce never invoke a callback", () => {
  const source = `let calls = 0;
    onStart(() => {
      const a: number[] = [];
      console.log(a.map(x => x + 1).length, a.filter(x => x > 0).length, a.reduce((s, x) => s + x, 42));
      console.log(a.some(x => true), a.every(x => false));
      console.log([17].reduce((s, x) => { calls++; return s + x; }), calls);
    });`;
  const unseeded = compile(source).procedures.find(p => /^__reduce\d+$/.test(p.name) && p.params.length === 2);
  const ws = unseeded.workspaceData;
  assert.equal(input(ws, ofType(ws, "traverse_number")[0], "from").fields.NUM, "2");
  assertJsLogs(source);
});

test("receiver and seed run once in order, growth is bounded and later replacements stay visible", () => {
  assertJsLogs(`let trace = "";
    let current = [1, 2];
    function receiver(): number[] { trace += "r"; return current; }
    function seed(): number { trace += "s"; current.push(3); current = [99]; return 10; }
    onStart(() => {
      const alias = current;
      const sum = receiver().reduce((s, x, i, a) => {
        trace += i;
        if (i === 0) { a[1] = 7; a.push(4); }
        return s + x;
      }, seed());
      console.log(trace, sum, alias.join(), current.join());
      const mapped = alias.map((x, i, a) => {
        if (i === 0) { a[1] = 8; a.push(5); }
        return x + i;
      });
      console.log(mapped.join(), alias.join());
    });`);
});

test("filter saves the original item, mutations skip removed positions and predicates stop early", () => {
  const source = `let trace = "";
    onStart(() => {
      const a = [1, 2, 3, 4];
      const alias = a;
      const kept = a.filter((x, i) => { trace += i; alias.shift(); return true; });
      console.log(kept.join(), a.join(), trace);
      const b = [2, 3, 4];
      console.log(b.reduce((s, x, i, arr) => { arr.length = 0; trace += i; return s + x; }, 10), trace);
      console.log([1, 2, 3].some((x, i, arr) => { arr.push(4); trace += i; return x === 2; }), trace);
      console.log([4, 5, 6].every((x, i) => { trace += i; return x < 5; }), trace);
      console.log([7, 8].some((x, i, arr) => { arr.pop(); trace += i; return false; }), trace);
      console.log([9, 10].every((x, i, arr) => { arr.length = 0; trace += i; return true; }), trace);
    });`;
  const ws = walk(compile(source), "filter");
  assert.equal(ofType(ws, "list_length").length, 2);
  assert.equal(ofType(ws, "list_item").length, 1);
  assert.equal(ofType(ws, "procedures_2_callreturn").length, 1);
  assert.equal(ofType(ws, "procedures_2_callnoreturn").length, 0);
  assertJsLogs(source);
});

test("recursive re-entry keeps the outer cursor and output, nested lists retain identity", () => {
  const source = `function tree(n: number): number {
      if (n <= 0) return 1;
      const branches = [n, n + 1].map((x, i) => tree(x - i - 1) + i);
      return branches.reduce((s, x) => s + x, 0);
    }
    function fold(n: number): number {
      if (n <= 0) return 1;
      return [n, n].reduce((s, x, i) => s * 10 + fold(x - 1) + i, 0);
    }
    onStart(() => {
      const row = [1];
      const rows = [row, row].filter(x => x.length > 0).map(x => x);
      rows[1].push(2);
      console.log(row.join(), rows[0].join(), tree(4), fold(3));
    });`;
  const frame = compile(source).procedures.find(p => /^__map\d+ \(implementation\)$/.test(p.name));
  assert.ok(frame.params.some(p => p.name === "__nekocFrame"));
  assert.equal(ofType(frame.workspaceData, "traverse_number").length, 0);
  assertJsLogs(source);
});

test("re-entry through a named DSL procedure preserves callback locals as well as the cursor", () => {
  const source = `let depth = 0;
    function collect(): number {
      const out = [1, 2].map(x => {
        const before = depth * 10 + x;
        if (depth === 0) { depth = 1; callProc("again"); depth = 0; }
        return before;
      });
      return out[0] * 100 + out[1];
    }
    defineProc("again", [], () => { console.log(collect()); });
    onStart(() => { console.log(collect()); });`;
  // The ordinary JS log harness only supplies onStart. Use the array DSL
  // oracle to execute defineProc/callProc and compare both build modes.
  const root = path.resolve(process.env.NEKOC_SEMANTIC_ARTIFACT_DIR ?? "target");
  mkdirSync(root, { recursive: true });
  const dir = mkdtempSync(path.join(root, "ts-array-walk-"));
  try {
    const input = path.join(dir, "reentry.ts");
    writeFileSync(input, source);
    const expected = JSON.parse(execFileSync(process.execPath, ["tests/tsarrayfix-oracle.mjs", input], { encoding: "utf8" }));
    const bin = path.resolve("target/debug", process.platform === "win32" ? "nekoc.exe" : "nekoc");
    const env = { ...process.env, NEKOC_FRONTEND: path.resolve("ts") };
    for (const optimize of [false, true]) {
      const output = path.join(dir, optimize ? "opt.bcmkn" : "plain.bcmkn");
      execFileSync(bin, ["build", input, "-o", output, ...(optimize ? ["--optimize"] : [])], { env });
      const snap = JSON.parse(execFileSync(bin, ["run", output, "--ticks", "120"], { env, encoding: "utf8" }));
      assert.deepEqual(snap.logs, expected);
    }
  } finally {
    if (!process.env.NEKOC_SEMANTIC_ARTIFACT_DIR) rmSync(dir, { recursive: true, force: true });
  }
});

test("walks preserve sparse, shrink, yielding and unseeded reduce diagnostics", () => {
  for (const [source, pattern] of [
    ["[1,,3].map(x => x);", /Unsupported expression|sparse/],
    ["const a = [1, 2]; const b = a; a.map(x => { b.pop(); return x; });", /may not shrink/],
    ["[1].map(x => { wait(0.1); return x; });", /cannot yield/],
    ["const a: number[] = []; a.reduce((s, x) => s + x);", /statically nonempty/],
    ["const a = [1]; a.pop(); a.reduce((s, x) => s + x);", /stays nonempty/],
  ]) {
    assert.throws(() => compile(`onStart(() => { ${source} });`),
      e => e instanceof CompileError && e.location?.line > 0 && pattern.test(e.message), source);
  }
});
