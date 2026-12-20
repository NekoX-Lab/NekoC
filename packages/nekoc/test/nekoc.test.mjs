import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";
import vm from "node:vm";
import ts from "typescript";
import { compile, check, createPlayer, importProject, validate } from "../index.mjs";
import { decodeFrame } from "../frame.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const outputDir = path.join(root, "target/wasm-tests");
fs.mkdirSync(outputDir, { recursive: true });
function cargoResult(args) {
  const wrapper = process.env.NEKOC_CARGO_WRAPPER;
  return spawnSync(wrapper ? "bash" : "cargo", wrapper ? [wrapper, ...args] : args, { cwd: root, encoding: "utf8", env: {
    ...process.env, CARGO_PROFILE_DEV_DEBUG: "0", CARGO_PROFILE_TEST_DEBUG: "0", CARGO_INCREMENTAL: "0",
  } });
}
function cargo(args) {
  const result = cargoResult(args);
  assert.equal(result.status, 0, result.stderr);
  return result.stdout;
}

test("cloud resources in memory use the same template and source diagnostics as the CLI", () => {
  const entry = "/app/main.ts";
  const source = `const history = cloud.list<string>("history");
const stars = cloud.variable("stars", 3, {requireBinding:true});
onStart(() => { stars.add(2); history.push("☁"); console.log(stars.get(), history.get(1)); });`;
  const files = { [entry]: source };
  const missing = check(entry, { files });
  assert.equal(missing.ok, false);
  const binding = missing.diagnostics.find(d => d.code === "NEKOC_CLOUD");
  assert.equal(binding.line, 2);
  assert.equal(binding.column, 15);
  assert.equal(binding.snippet, source.split("\n")[1]);
  assert.throws(() => compile(entry, { files }), /missing cvId/);
  const template = JSON.parse(fs.readFileSync(path.join(root, "samples/kitten-n-0.27.4.bcmkn"), "utf8"));
  template.variables.variablesDict.s = {
    name:"stars", id:"s", value:0, type:"public", isGlobal:true, cvId:"memory-fixture",
  };
  const { bcmkn, report } = compile(entry, { files, template });
  assert.equal(bcmkn.variables.variablesDict.s.cvId, "memory-fixture");
  assert.equal(report.cloudData.length, 2);
  const result = check(entry, { files, template });
  assert.equal(result.ok, true);
  assert.deepEqual(result.diagnostics.map(d => d.code), ["cloud_unbound"]);
  const player = createPlayer(bcmkn);
  try {
    const logs = [];
    for (let n = 0; n < 30; n++) logs.push(...decodeFrame(player.handle({ dt: 1 / 60, budget_ms: 16 })).logs);
    assert.deepEqual(logs, ["5 ☁"]);
  } finally { player.free(); }
});

test("memory files, relative imports and standard-library type checking", () => {
  const files = {
    "/main.ts": 'import { double } from "./lib"; onStart(() => { console.log(double(21)); });',
    "/lib/index.ts": "export function double(n: number): number { return n * 2; }",
  };
  assert.deepEqual(check("/main.ts", { files }), { ok: true, diagnostics: [] });
  assert.equal(check("main.ts", { files: new Map(Object.entries(files)) }).ok, true);
  const { bcmkn } = compile("/main.ts", { files });
  assert.equal(validate(bcmkn).ok, true);
  const player = createPlayer(importProject(bcmkn).project);
  try {
    assert.equal(JSON.parse(player.ready()).ready, true);
    const logs = [];
    for (let n = 0; n < 30; n++) logs.push(...decodeFrame(player.handle({ dt: 1 / 60, budget_ms: 16 })).logs);
    assert.deepEqual(logs, ["42"]);
    assert.equal(typeof player.handle({ debug_snapshot: true }), "string");
    assert.throws(() => player.handle("{"));
  } finally { player.free(); }
  const bad = check("/bad.ts", { files: { "/bad.ts": 'const n: number = "bad"; onStart(() => console.log(n));' } });
  assert.equal(bad.ok, false);
  assert.ok(bad.diagnostics.some((d) => d.code === "TS2322"));
  assert.equal(check("/missing.ts", { files: {} }).ok, false);
  assert.throws(() => player.ready(), /freed/);
  player.free(); // idempotent wrapper disposal
});

test("sourceMap module identities match across relocated WASM memory roots", () => {
  const artifacts = [];
  for (const root of ["/workspace/alice", "/机器 B/deeper/project"]) {
    const entry = `${root}/src/main.ts`;
    const { bcmkn } = compile(entry, { files: {
      [entry]: 'import { left } from "../left/util";\nimport { right } from "../right/util";\nonStart(() => { left(); right(); setStyle(99); });',
      [`${root}/left/util.ts`]: 'export function left() {\n  setStyle(97);\n}',
      [`${root}/right/util.ts`]: 'export function right() {\n\n  setStyle(98);\n}',
    } });
    assert.deepEqual([...new Set(Object.values(bcmkn.sourceMap).map(l => l.file))].sort(),
      ["../left/util.ts", "../right/util.ts", "main.ts"]);
    assert.ok(Object.values(bcmkn.sourceMap).some(l => l.file === "../left/util.ts" && l.line === 2 && l.column === 3));
    assert.ok(Object.values(bcmkn.sourceMap).some(l => l.file === "../right/util.ts" && l.line === 3 && l.column === 3));
    artifacts.push(bcmkn);
  }
  assert.deepEqual(artifacts[0], artifacts[1]);
});

test("packaged class origins preserve runtime identities and r3 diagnostic JSON", () => {
  const artifacts = [];
  const library = 'class Base { base = 0; }\nclass A extends Base {\n  x = 1;\n  bad(n = (\n    selectText("😀", 1, 1)\n  )) { return n; }\n}\nexport function helper() {\n  const a = new A();\n  console.log(a.bad());\n}';
  for (const root of ["/workspace/alice", "/机器 B/deeper/project"]) {
    const entry = `${root}/main.ts`, lib = `${root}/lib.ts`;
    const files = { [entry]: 'import { helper } from "./lib";\nonStart(() => { helper(); });', [lib]: library };
    const { bcmkn } = compile(entry, { files });
    const locations = [];
    const visit = value => {
      if (!value || typeof value !== "object") return;
      if (value.type === "text_select") locations.push(bcmkn.sourceMap[value.id]);
      Object.values(value).forEach(visit);
    };
    visit(bcmkn);
    assert.ok(locations.length);
    for (const location of locations) assert.deepEqual(location, { file: "lib.ts", line: 5, column: 5 });
    artifacts.push(bcmkn);
    const broken = { ...files, [lib]: library.replace('selectText("😀", 1, 1)', 'missingApi()') };
    const result = check(entry, { files: broken, types: false });
    assert.equal(result.ok, false);
    assert.equal(result.diagnostics.length, 1);
    const [diagnostic] = result.diagnostics;
    assert.deepEqual(Object.keys(diagnostic).sort(), ["severity", "source", "code", "message", "file", "line", "column", "snippet", "suggestion"].sort());
    assert.equal(diagnostic.file, lib);
    assert.equal(diagnostic.line, 5);
    assert.equal(diagnostic.column, 5);
    assert.equal(diagnostic.snippet, '    missingApi()');
    assert.ok(diagnostic.suggestion.length > 10);
    assert.throws(() => compile(entry, { files: broken }), error => {
      assert.deepEqual(error.diagnostics, result.diagnostics);
      return true;
    });
  }
  assert.deepEqual(artifacts[0], artifacts[1]);
});

test("share-player objects compile and execute through the packaged memory frontend", () => {
  const source = fs.readFileSync(path.join(root, "tests/fixtures/ts-share-objects.ts"), "utf8");
  const { bcmkn } = compile("/objects.ts", { files: { "/objects.ts": source } });
  const visit = value => {
    if (!value || typeof value !== "object") return;
    if (typeof value.type === "string") assert.ok(!value.type.startsWith("_object_"));
    Object.values(value).forEach(visit);
  };
  visit(bcmkn);
  const player = createPlayer(importProject(bcmkn).project);
  const logs = [];
  try {
    for (let n = 0; n < 120; n++) logs.push(...decodeFrame(player.handle({ dt: 1 / 60, budget_ms: 100 })).logs);
  } finally { player.free(); }
  assert.equal(logs.length, 54);
  const oracle = [];
  vm.runInNewContext(ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.None },
  }).outputText, { console: { log: value => oracle.push(String(value)) } }, { timeout: 10_000 });
  assert.deepEqual(logs, oracle);
  const invalid = check("/dynamic.ts", { files: { "/dynamic.ts": 'let key = "x"; const o = {x: 1}; console.log(o[key]);' } });
  assert.equal(invalid.ok, false);
  assert.ok(invalid.diagnostics.some(d => /Dynamic object keys/.test(d.message)));
});

test("reviewed object string, boolean and array-method semantics survive WASM packaging", () => {
  const source = fs.readFileSync(path.join(root, "tests/fixtures/knobject-review-valid.ts"), "utf8");
  const player = createPlayer(importProject(compile("/review.ts", {files: {"/review.ts": source}}).bcmkn).project);
  const logs = [];
  try {
    for (let n = 0; n < 120; n++) logs.push(...decodeFrame(player.handle({dt: 1 / 60, budget_ms: 100})).logs);
  } finally { player.free(); }
  assert.deepEqual(logs, ["a2", "a3", "a4", "a5", "true", "true", "true", "1"]);
  for (const source of [
    `function f(n:number){const box={x:n};wait(.05);console.log(box.x);}onStart(()=>f(1));onStart(()=>f(2));`,
    `const a=[{x:7}];const b:unknown[]=a;console.log(String(b[0]));`,
    `const a=1 as unknown as {x:number};const real={x:7};console.log(a.x);`,
  ]) {
    const result = check("/rejected.ts", {files: {"/rejected.ts": source}});
    assert.equal(result.ok, false);
    assert.ok(result.diagnostics.some(d => /local state|shape/.test(d.message)));
  }
});

for (const name of ["variables", "custom_procedures", "control_flow"]) {
  test(`wasm/native exact project and player log parity: ${name}`, () => {
    const input = `samples/${name}.ts`;
    const source = fs.readFileSync(path.join(root, input), "utf8");
    const { bcmkn } = compile(`/${input}`, { files: { [`/${input}`]: source } });
    assert.ok(Object.keys(bcmkn.sourceMap).length > 0);
    assert.deepEqual([...new Set(Object.values(bcmkn.sourceMap).map(l => l.file))], [`${name}.ts`]);
    const nativeOutput = path.join(outputDir, `${name}.native.bcmkn`);
    const wasmOutput = path.join(outputDir, `${name}.wasm.bcmkn`);
    fs.writeFileSync(wasmOutput, JSON.stringify(bcmkn));
    cargo(["run", "--quiet", "--bin", "nekoc", "--", "compile-ts-bcmkn", input, "--template", "samples/kitten-n-0.27.4.bcmkn", "--out", nativeOutput]);
    assert.deepEqual(bcmkn, JSON.parse(fs.readFileSync(nativeOutput, "utf8")));
    const nativeLogs = cargo(["run", "--quiet", "--example", "headless_player", "--", nativeOutput, "30"])
      .trim().split(/\r?\n/).filter(Boolean).map((line) => line.replace(/^\[\d+\] /, ""));
    const player = createPlayer(importProject(bcmkn).project);
    const logs = [];
    try {
      for (let n = 0; n < 30; n++) logs.push(...decodeFrame(player.handle({ dt: 1 / 60, budget_ms: 16 })).logs);
    } finally { player.free(); }
    assert.deepEqual(logs, nativeLogs);
  });
}

test("check matches nekoc check --json, including project diagnostics", () => {
  const cases = {
    "stage_demo.nk.ts": fs.readFileSync(path.join(root, "samples/stage_demo.nk.ts"), "utf8"),
    "typed.ts": 'onStart(() => {\n  const n: number = "x";\n  say(n);\n});\n',
    "compat.ts": "onStart(() => {\n  const m = new Map();\n});\n",
  };
  const shape = d => ({ severity: d.severity, source: d.source, code: d.code, line: d.line, column: d.column });
  for (const [name, source] of Object.entries(cases)) {
    const file = path.join(outputDir, name);
    fs.writeFileSync(file, source);
    const native = cargoResult(["run", "--quiet", "--bin", "nekoc", "--", "check", "--json", file]);
    const expected = JSON.parse(native.stdout);
    const actual = check(`/${name}`, { files: { [`/${name}`]: source } });
    assert.equal(actual.ok, expected.ok, name);
    assert.deepEqual(actual.diagnostics.map(shape), expected.diagnostics.map(shape), name);
  }
});
