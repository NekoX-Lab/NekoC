import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { compileFile } from "../ts/compile-ts.mjs";
import { frontendFiles } from "../tools/package-release.mjs";

const bin = path.resolve("target/debug", process.platform === "win32" ? "nekoc.exe" : "nekoc");
const env = { ...process.env, NEKOC_FRONTEND: path.resolve("ts") };
const read = file => JSON.parse(readFileSync(file, "utf8"));
const compile = (source, target = "kitten-n") => {
  const entry = path.resolve("cloud-test.ts");
  return compileFile(entry, { readFile: file => file === entry ? source : undefined }, { target });
};

function fixture(t, source) {
  const parent = path.resolve(process.env.NEKOC_SEMANTIC_ARTIFACT_DIR ?? "target");
  mkdirSync(parent, { recursive: true });
  const dir = mkdtempSync(path.join(parent, "ts-cloud-"));
  if (!process.env.NEKOC_SEMANTIC_ARTIFACT_DIR) t.after(() => rmSync(dir, { recursive: true, force: true }));
  const save = (name, text) => {
    const file = path.join(dir, name);
    writeFileSync(file, typeof text === "string" ? text : JSON.stringify(text));
    return file;
  };
  const entry = save("main.ts", source);
  const cli = (args, status = 0) => {
    const r = spawnSync(bin, args, { env, encoding: "utf8", maxBuffer: 8 * 1024 * 1024 });
    assert.ifError(r.error);
    assert.equal(r.status, status, `${args.join(" ")}\n${r.stdout}\n${r.stderr}`);
    return r.stdout;
  };
  const build = (name, ...args) => {
    const out = path.join(dir, name);
    const k4 = name.endsWith(".bcm");
    cli([k4 ? "compile-ts-kitten4" : "build", entry, "--out", out, ...args]);
    return { out, project: read(out) };
  };
  const run = (out, ...args) => JSON.parse(cli(["run", out, "--ticks", "240", ...args]));
  return { dir, entry, save, cli, build, run };
}

function blocks(project) {
  const pending = [project.actors.actorsDict, project.scenes.scenesDict, project.procedures.proceduresDict]
    .flatMap(collection => Object.values(collection).flatMap(owner => owner.nekoBlockJsonList ?? []));
  const result = [];
  while (pending.length) {
    const block = pending.pop();
    result.push(block);
    if (block.next) pending.push(block.next);
    pending.push(...Object.values(block.inputs ?? {}), ...Object.values(block.statements ?? {}));
  }
  return result;
}

test("cloud declarations are erased, typed, target-specific and packaged", () => {
  assert.ok(frontendFiles.includes("cloud-data.mjs"));
  const source = `const score = cloud.variable("score", 7);
    const inventory = cloud.list<number>("items");
    function double(score: number) { return score + score; }
    onStart(() => { inventory.push(double(3)); inventory.push(score.get()); });`;
  const kn = compile(source), k4 = compile(source, "kitten4");
  assert.deepEqual(kn.initialValues, {});
  assert.deepEqual(kn.cloudData.map(v => [v.name, v.type, v.value]), [["score", "public", 7], ["items", "public", ""]]);
  assert.deepEqual(k4.cloudData.map(v => [v.name, v.type, v.value]), [["score", "public", 7], ["items", "public_list", []]]);
  // An observable argument cannot be duplicated by inlining. This needs a
  // reporter procedure on KN, which the K4 exporter cannot emit.
  const once = source.replace("double(3)", "double(score.get())");
  assert.throws(() => compile(once, "kitten4"), /new custom procedures/i);
  assert.ok(JSON.stringify(compile(once)).includes("procedures_2_callreturn"));
  assert.equal(compile(`const cloud = {variable: 4}; onStart(() => { console.log(cloud.variable); });`).cloudData, undefined);
  assert.equal(compile(`const a = cloud.variable("s", 1); const m = new Map<string,number>();
    onStart(() => { m.set("s", a.get()); a.set(m.get("s") ?? 0); });`).cloudData[0].name, "s");
});

test("cloud lowering preserves user source locations and timer checks", () => {
  const line = `onStart(() => { n.set(n.get() + 1); feed.push("ok"); });`;
  const declarations = `const n = cloud.variable("n", 2);\nconst feed = cloud.list("messages");\n`;
  const source = declarations + line;
  const report = compile(source);
  assert.ok(Object.values(report.sourceMap).length > 0);
  for (const pos of Object.values(report.sourceMap)) {
    assert.ok(pos.line <= 3 && pos.column <= source.split("\n")[pos.line - 1].length);
  }
  assert.throws(() => compile(source.replace("feed.push", "unsupportedCall")),
    e => e.location.line === 3 && e.location.column === line.indexOf("feed.push") + 1);
  assert.doesNotThrow(() => compile(`${declarations}onStart(() => { setTimeout(() => { feed.push("ok"); }, 20); });`));
  assert.throws(() => compile(`${declarations}onStart(() => { while (n.get()) n.add(-1); setTimeout(() => { feed.clear(); }, 20); });`),
    /timers cannot be combined/i);
});

test("list initializers infer a mutable primitive type and unrelated bindings remain in scope", t => {
  const f = fixture(t, `const items = cloud.localList("bag", ["a"]);
    const amounts = cloud.localList("totals", [1, 2]);
    const note = cloud.list("feed");
    const info = {length:3};
    function twice(getVar: number) { return getVar + getVar; }
    onStart(() => { items.push("b"); amounts.push(3); note.push("ok");
      console.log(items.get(2), amounts.get(3), note.get(1), twice(info.length)); });`);
  assert.equal(JSON.parse(f.cli(["check", f.entry, "--json"])).ok, true);
  assert.deepEqual(f.run(f.build("inferred.bcmkn").out).logs, ["b 3 ok 6"]);
  f.save("main.ts", `const cloud = {variable:4}; onStart(() => { console.log(cloud.variable); });`);
  assert.deepEqual(JSON.parse(f.cli(["check", f.entry, "--json"])), {ok:true,diagnostics:[]});
  assert.throws(() => compile(`const feed = cloud.list("items"); function getVar() { return ""; }
    onStart(() => { feed.push("a"); });`), /builtin getVar/);
});

test("invalid bindings and unsupported calls fail before block generation", () => {
  for (const [source, pattern, target] of [
    ["let a = cloud.variable('x', 1);", /top-level const/],
    ["function f() { const a = cloud.variable('x', 1); }", /top-level const/],
    ["const a = cloud.variable('x', 1); const b = a;", /cannot be reassigned/],
    ["const a = cloud.variable('x', 1); const b = cloud.variable('x', 2);", /Duplicate/],
    ["const a = cloud.variable('x', 1); let x = 8;", /conflicting/],
    ["const a = cloud.variable('x', 1); a.add(1,2);", /expects 1/],
    ["const a = cloud.variable('x', 1); a.set(false);", /must be a number/],
    ["const a = cloud.variable('x', 1); let s = 'x'; a.set(s);", /must be a number/],
    ["const a = cloud.variable('x', 1); const b = cloud.localList('y', ['a']); a.set(b.get(1));", /must be a number/],
    ["const a = cloud.list('x'); a.show();", /Unsupported show/],
    ["const a = cloud.variable('x', 'n'); a.add(1);", /Unsupported add/],
    ["const a = cloud.variable('x', 1, {cvId:'invented'});", /requireBinding/],
    ["const a = cloud.variable('x', Math.random());", /constant/],
    ["const a = cloud.variable('', 3);", /constant name/],
    ["const a = cloud.localList('x', [1,'2']);", /one cloud value type/],
    ["const a = cloud.list('x', {shards: 0});", /shards/],
    ["const a = cloud.list('x', {shards: 10}); const b = cloud.variable('y',0);", /at most 10/],
    ["const a = cloud.list('x', {shards: 2}); const b = cloud.variable('x#2',0);", /Duplicate/],
    ["const a = cloud.localList('x');", /Kitten N/, "kitten4"],
    ["const a = cloud.list('x', {shards: 2});", /shards/, "kitten4"],
    ["const a = cloud.list('x'); a.tryPush('no');", /Unsupported tryPush/, "kitten4"],
    ["const a = cloud.variable('x',0); a.set(1); function setVar() {}", /builtin setVar/],
    [`const a = cloud.variable('x','${"😀".repeat(65)}');`, /128 UTF-16/],
  ]) {
    assert.throws(() => compile(source, target), e => e.code === "NEKOC_CLOUD" &&
      e.location?.line === 1 && pattern.test(e.message), source);
  }
});

test("KN template bindings survive sprite registration, retain editor metadata and never reset on start", t => {
  const f = fixture(t, `const points = cloud.variable("总分", 10, {requireBinding:true});
    const personal = cloud.privateVariable("金币", 1);
    const items = cloud.localList<string>("背包", ["seed"]);
    let done = 0;
    sprite("Cat", {}, self => { self.onStart(() => {
      points.add(2); personal.set(points.get() + 3);
      items.push("tail"); items.insert(2,"middle"); items.set(1,"head"); items.delete(3);
      console.log(personal.get(), items.length(), items.get(1), items.indexOf("middle"), items.contains("head"));
      done = 1;
    }); });`);
  const missing = JSON.parse(f.cli(["check", f.entry, "--json"], 1));
  assert.equal(missing.ok, false);
  assert.equal(missing.diagnostics[0].code, "NEKOC_CLOUD");
  assert.equal(missing.diagnostics[0].line, 1);
  assert.match(missing.diagnostics[0].message, /cvId/);
  const template = read("samples/kitten-n-0.27.4.bcmkn");
  const dict = template.variables.variablesDict;
  dict.scoreId = { id: "scoreId", name: "总分", type: "public", value: 0, isGlobal: true,
    cvId: "fixture-binding", visible: false, position: { x: 41, y: 9 }, extra: "keep" };
  dict.inventoryId = { id: "inventoryId", name: "背包", type: "private_list", value: ["old"], isGlobal: true };
  const file = f.save("template.json", template);
  const check = JSON.parse(f.cli(["check", f.entry, "--json", "--template", file]));
  assert.deepEqual(check, { ok: true, diagnostics: [] });
  for (const optimize of [false, true]) {
    const { project, out } = f.build(`template-${optimize}.bcmkn`, "--template", file, ...(optimize ? ["--optimize"] : []));
    const data = project.variables.variablesDict;
    assert.equal(data.scoreId.cvId, "fixture-binding");
    assert.equal(data.scoreId.value, 10);
    assert.equal(data.scoreId.extra, "keep");
    assert.equal(data.scoreId.position.x, 41);
    assert.deepEqual(data.inventoryId.value, ["seed"]);
    assert.equal(data.inventoryId.type, "private_list");
    assert.equal(Object.values(data).filter(v => v.name === "背包").length, 1);
    const accesses = blocks(project).filter(b => b.fields?.variable === "scoreId");
    assert.equal(accesses.filter(b => b.type === "change_variables").length, 1);
    assert.equal(accesses.filter(b => b.type === "variables_set").length, 0);
    assert.deepEqual(f.run(out).logs, ["15 2 head 2 true"]);
  }
  dict.scoreId.type = "any";
  assert.match(f.cli(["check", f.entry, "--json", "--template", f.save("wrong.json", template)], 1), /different type/);
  dict.scoreId.type = "public";
  delete dict.scoreId.isGlobal;
  dict.scoreId.currentEntityId = "actor";
  assert.match(f.cli(["check", f.entry, "--json", "--template", f.save("local.json", template)], 1), /scope/);
});

test("a shared list requires a distinct, saved public binding for every shard", t => {
  const f = fixture(t, `const chat = cloud.list<string>("消息", {shards:2, requireBinding:true});
    onStart(() => { chat.push("到"); });`);
  const template = read("samples/kitten-n-0.27.4.bcmkn");
  const dict = template.variables.variablesDict;
  dict.left = {id:"left", name:"消息", type:"public", value:"0", cvId:34, isGlobal:true};
  const check = (status) => JSON.parse(f.cli(["check", f.entry, "--json",
    "--template", f.save("binding.json", template)], status));
  assert.match(check(1).diagnostics[0].message, /消息#2.*missing cvId/);
  dict.right = {...dict.left, id:"right", name:"消息#2", cvId:"34"};
  assert.match(check(1).diagnostics[0].message, /duplicate cvId/);
  dict.right.cvId = 35;
  assert.deepEqual(check(0), {ok:true, diagnostics:[]});
  const {project, out} = f.build("bound.bcmkn", "--template", path.join(f.dir, "binding.json"), "--optimize");
  assert.deepEqual([project.variables.variablesDict.left.cvId, project.variables.variablesDict.right.cvId], [34, 35]);
  assert.equal(f.run(out).variables.left, "101到");
});

test("KN optimized cloud accesses stay live in consecutive statements and warp loops", t => {
  const f = fixture(t, `const n = cloud.variable("count", 2); let total = 0; let done = 0;
    onStart(() => { n.set(3); n.set(4); warp(() => {
      for (let i=0; i<8; i++) { total += n.get() + n.get(); n.add(1); }
    }); console.log(n.get(),total); done = 1; });`);
  const diagnostic = JSON.parse(f.cli(["check", f.entry, "--json"]));
  assert.equal(diagnostic.ok, true);
  assert.equal(diagnostic.diagnostics[0].code, "cloud_unbound");
  const { project, out } = f.build("live.bcmkn", "--optimize");
  assert.ok(!("cvId" in project.variables.variablesDict["kn-var-count"]));
  const kinds = blocks(project).filter(b => b.fields?.variable === "kn-var-count").map(b => b.type);
  assert.equal(kinds.filter(k => k === "variables_set").length, 2);
  assert.equal(kinds.filter(k => k === "variables_get").length, 3);
  assert.equal(kinds.filter(k => k === "change_variables").length, 1);
  assert.deepEqual(f.run(out).logs, ["12 120"]);
});

test("template-only cloud getters and setters retain observable accesses by name and ID", t => {
  const f = fixture(t, `let sum = 0; let done = 0;
    onStart(() => { setVar("score", 5); setVar("s123", 6); warp(() => {
      for (let i=0; i<4; i++) sum += (getVar("score") as number) + (getVar("s123") as number);
    }); done = 1; });`);
  const template = read("samples/kitten-n-0.27.4.bcmkn");
  template.variables.variablesDict.s123 = {
    id:"s123", name:"score", type:"public", isGlobal:true, value:0, cvId:"template-only",
  };
  const file = f.save("template.json", template);
  const out = path.join(f.dir, "existing.bcmkn");
  const response = JSON.parse(f.cli(["compile-ts-bcmkn", f.entry, "--template", file, "--optimize", "--json", "--out", out]));
  assert.equal(response.result.unboundCloud, undefined);
  const project = read(out);
  const types = blocks(project).filter(b => b.fields?.variable === "s123").map(b => b.type);
  assert.equal(types.filter(op => op === "variables_set").length, 2);
  assert.equal(types.filter(op => op === "variables_get").length, 2);
  assert.equal(f.run(out).variables["kn-var-sum"], 48);
});

test("CLI commands identify unbound resources and guard existing outputs", t => {
  const f = fixture(t, `const visits = cloud.variable("visits", 0);
    const mine = cloud.privateVariable("mine", 0);
    const feed = cloud.list<number>("feed");
    onStart(() => { visits.add(1); feed.push(visits.get()); });`);
  for (const command of ["build", "compile-ts-bcmkn", "compile-ts-kitten4"]) {
    const k4 = command === "compile-ts-kitten4";
    const out = path.join(f.dir, command + (k4 ? ".bcm" : ".bcmkn"));
    const args = [command, f.entry, "--out", out, "--json"];
    if (command === "compile-ts-bcmkn") args.push("--template", "samples/kitten-n-0.27.4.bcmkn");
    const result = JSON.parse(f.cli(args)).result;
    assert.deepEqual(result.unboundCloud.sort(), k4 ? ["feed","mine","visits"] : ["feed","visits"]);
    const source = readFileSync(f.entry, "utf8");
    const bytes = readFileSync(out);
    f.save("main.ts", source.replace('"visits", 0', '"visits", 0, {requireBinding:true}'));
    const error = JSON.parse(f.cli(args, 1)).error;
    assert.equal(error.kind, "cloud_binding");
    assert.deepEqual(readFileSync(out), bytes);
    f.save("main.ts", source);
  }
});

test("KN shared list capacity, record boundaries and partial-write prevention", t => {
  const long = "a".repeat(123) + "😀";
  const f = fixture(t, `const messages = cloud.list<string>("chat", {shards: 2});
    let done = 0;
    onStart(() => {
      messages.push(${JSON.stringify(long)});
      messages.push("007"); messages.push(""); messages.push("x,🍜|z");
      console.log(messages.length(), messages.get(2), messages.get(3) === "", messages.contains("x,🍜|z"));
      console.log(messages.tryPush(${JSON.stringify(long)}), messages.trySet(2, ${JSON.stringify(long)}));
      console.log(messages.get(1) === ${JSON.stringify(long)}, messages.get(2), messages.indexOf("x,🍜|z"));
      messages.delete(1); messages.insert(2,"A"); messages.set(1,"B");
      console.log(messages.get(1),messages.get(2),messages.get(4),messages.length());
      done = 1;
    });`);
  for (const optimize of [false, true]) {
    const { project, out } = f.build(`shards-${optimize}.bcmkn`, ...(optimize ? ["--optimize"] : []));
    const data = Object.values(project.variables.variablesDict).filter(v => v.type === "public");
    assert.deepEqual(data.map(v => v.name), ["chat", "chat#2"]);
    assert.ok(!Object.values(project.variables.variablesDict).some(v => v.type === "public_list"));
    const result = f.run(out);
    assert.deepEqual(result.logs, ["4 007 true true", "false false", "true 007 4", "B A x,🍜|z 4"]);
    assert.equal(result.variables[data[1].id], "");
    assert.ok(data.every(v => result.variables[v.id].length <= 128));
  }
});

test("KN shared lists reject malformed shards, allow explicit recovery, and evaluate arguments once", t => {
  const f = fixture(t, `const feed = cloud.list<string>("feed", {shards:2});
    let calls = 0; let done = 0;
    function once(): string { calls++; return "a"; }
    onStart(() => {
      setVar("feed", "103ab"); setVar("feed#2", "c");
      console.log(feed.tryPush(once()), feed.length(), getVar("feed"), getVar("feed#2"), calls);
      setVar("feed", "000"); setVar("feed#2", "");
      console.log(feed.tryInsert(1, once()), getVar("feed"), calls);
      feed.clear(); setVar("feed", 0);
      console.log(feed.tryPush(once()), feed.trySet(0, once()), feed.tryInsert(1.5, "x"), calls);
      console.log(feed.length(), feed.get(1), feed.indexOf("absent"), feed.get(2) === "");
      done = 1;
    });`);
  for (const optimize of [false, true]) {
    const { out } = f.build(`invalid-${optimize}.bcmkn`, ...(optimize ? ["--optimize"] : []));
    assert.deepEqual(f.run(out).logs, ["false 0 103ab c 1", "false 000 2", "true false false 4", "1 a 0 true"]);
  }
});

test("numeric snapshots accept finite records, reject corruption and preserve operation order", t => {
  const f = fixture(t, `const rows = cloud.list<number>("rows", {shards:2});
    let path = ""; let done = 0;
    function index() { path += "i"; return 1; }
    function value() { path += "v"; return -2.5; }
    onStart(() => {
      setVar("rows", "103bad");
      console.log(rows.tryPush(1), rows.length(), getVar("rows"));
      setVar("rows", ""); setVar("rows#2", "1018");
      console.log(rows.tryPush(1), getVar("rows#2"));
      rows.clear();
      console.log(rows.tryInsert(index(),value()),path,rows.get(1));
      console.log(rows.tryPush(0/0),rows.trySet(1,1/0),rows.tryPush(1e-8),rows.tryPush(0));
      console.log(rows.length(), rows.get(1), rows.get(2), rows.get(3), rows.indexOf(0));
      done = 1;
    });`);
  for (const optimize of [false, true]) {
    const { out } = f.build(`number-${optimize}.bcmkn`, ...(optimize ? ["--optimize"] : []));
    assert.deepEqual(f.run(out).logs, ["false 0 103bad", "false 1018", "true iv -2.5",
      "false false true true", "3 -2.5 1e-8 0 3"]);
  }
});

test("KN fallback IDs stay associated with Chinese resource names when declarations move", t => {
  const one = `const a = cloud.variable("苹果", 4);`, two = `const b = cloud.variable("香蕉", 1);`;
  const script = `onStart(() => { a.add(4); b.add(1); console.log(a.get(), b.get()); });`;
  const f = fixture(t, `${one} ${two} ${script}`);
  const args = ["--cloud-namespace", "order", "--cloud-file", path.join(f.dir, "save.json")];
  assert.deepEqual(f.run(f.build("a.bcmkn").out, ...args).logs, ["8 2"]);
  f.save("main.ts", `${two} ${one} ${script}`);
  assert.deepEqual(f.run(f.build("b.bcmkn").out, ...args).logs, ["12 3"]);
});

test("explicit KN file profiles share public state and isolate private data by user and namespace", t => {
  const f = fixture(t, `const visits = cloud.variable("visits", 10);
    const coins = cloud.privateVariable("coins", 3);
    const bag = cloud.localList<number>("bag", [4]);
    onStart(() => { visits.add(1); coins.add(2); bag.push(visits.get()); console.log(visits.get(), coins.get(), bag.length()); });`);
  const { out } = f.build("profiles.bcmkn", "--optimize");
  const launch = (name, room = "first") => f.run(out, "--cloud-file", path.join(f.dir, "room.json"),
    "--cloud-namespace", room, "--cloud-user", name).logs;
  assert.deepEqual(launch("alice"), ["11 5 2"]);
  assert.deepEqual(launch("bob"), ["12 5 2"]);
  assert.deepEqual(launch("alice"), ["13 7 3"]);
  assert.deepEqual(launch("alice", "another"), ["11 5 2"]);
  assert.deepEqual(f.run(out).logs, ["11 5 2"]);
});

test("K4 emits native cloud fields and preserves bound template IDs", t => {
  const f = fixture(t, `const total = cloud.variable("shared",0);
    const saved = cloud.privateVariable("personal",0);
    const history = cloud.list<string>("items");
    let found = 0; let first = ""; let result = 0; let count = 0; let done = 0; let exists = false;
    onStart(() => {
      total.show(); history.show(); total.set(6); total.add(-1); saved.set(9);
      history.clear(); history.push("last"); history.insert(1, "first");
      history.set(2,"other"); history.delete(1);
      first = history.get(1); found = history.indexOf("other");
      exists = history.contains("other"); total.hide(); history.hide();
      count = history.length(); result = total.get() + saved.get(); done = 1;
    });`);
  for (const template of [false, true]) {
    const { project, out } = f.build(`native-${template}.bcm`,
      ...(template ? ["--template", "tests/fixtures/kitten4/cloud-writes.bcm"] : []));
    const data = project.cloud_variables;
    const id = template ? "items" : "kn-list-items";
    assert.equal(data[id].type, "public_list");
    if (template) assert.equal(data.items.cvid, "local-items");
    else assert.ok(Object.values(data).every(v => v.cvid === ""));
    assert.ok(!project.variables[id]);
    const all = [...Object.values(project.theatre.actors), ...Object.values(project.theatre.scenes)]
      .flatMap(owner => Object.values(owner.block_data_json?.blocks ?? {}));
    for (const op of ["append", "get_value", "insert_value", "replace", "delete", "index_of", "length", "is_exist"]) {
      assert.ok(all.some(b => b.type === `cloud_lists_${op}` && b.fields.VAR === id), op);
    }
    for (const kind of ["show_hide_cloud_list", "show_hide_cloud_variable"]) {
      assert.deepEqual(all.filter(b => b.type === kind).map(b => b.fields.FUNC).sort(), ["hide","show"]);
    }
    assert.ok(all.some(b => b.type === "change_cloud_variable" && b.fields.method === "decrease"));
    const r = f.run(out);
    assert.equal(r.variables["kn-var-result"], 14);
    assert.equal(r.variables["kn-var-first"], "other");
    assert.equal(r.variables["kn-var-found"], 1);
    assert.equal(r.variables["kn-var-count"], 1);
    assert.equal(r.variables["kn-var-exists"], true);
    assert.deepEqual(r.lists[id], ["other"]);
  }
});
