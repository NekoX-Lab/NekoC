import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";

const bin = path.resolve("target/debug", process.platform === "win32" ? "nekoc.exe" : "nekoc");

function check(source, expected) {
  const base = path.resolve(process.env.NEKOC_SEMANTIC_ARTIFACT_DIR ?? "target");
  mkdirSync(base, { recursive: true });
  const dir = mkdtempSync(path.join(base, "kn-warp-"));
  const env = { ...process.env, NEKOC_FRONTEND: path.resolve("ts") };
  const cli = args => execFileSync(bin, args, { encoding: "utf8", env, stdio: "pipe" });
  try {
    const input = path.join(dir, "main.ts");
    writeFileSync(input, source);
    for (const optimize of [false, true]) {
      const output = path.join(dir, optimize ? "on.bcmkn" : "off.bcmkn");
      cli(["build", input, "-o", output, ...(optimize ? ["--optimize"] : [])]);
      const { variables } = JSON.parse(cli(["run", output, "--ticks", "600", "--seed", "1"]));
      for (const [name, value] of Object.entries(expected)) {
        assert.equal(variables[`kn-var-${name}`], value, `${name}, optimize=${optimize}`);
      }
      if (optimize) return JSON.parse(readFileSync(output, "utf8"));
    }
  } finally {
    if (!process.env.NEKOC_SEMANTIC_ARTIFACT_DIR) rmSync(dir, { recursive: true, force: true });
  }
}

function writes(owners, name) {
  const todo = Object.values(owners).flatMap(o => o.nekoBlockJsonList);
  const out = [];
  while (todo.length) {
    const b = todo.pop();
    if (b.type === "variables_set" && b.fields.variable === `kn-var-${name}`) out.push(b);
    if (b.next) todo.push(b.next);
    todo.push(...Object.values(b.inputs ?? {}), ...Object.values(b.statements ?? {}));
  }
  return out;
}

const inner = `let x = 0; let total = 0;
  defineProc("inner", [], () => { warp(() => {
    for (let i = 0; i < 3; i++) x += i;
  }); });`;

test("a private nested warp writes back once at the caller, including through another procedure", () => {
  const p = check(`${inner}
    defineProc("middle", [], () => { callProc("inner"); total += x; });
    onStart(() => { warp(() => {
      for (let j = 0; j < 6; j++) { callProc("middle"); if (j === 3) break; }
    }); });`, { x: 12, total: 30 });
  assert.equal(writes(p.procedures.proceduresDict, "x").length, 0);
  assert.equal(writes(p.actors.actorsDict, "x").length, 1);
});

test("a reporter in the loop body returns its dirty values to the enclosing warp", () => {
  const p = check(`let x = 0; let total = 0;
    function calc(n: number): number {
      warp(() => { for (let i = 0; i < 3; i++) x += i; });
      return x + n;
    }
    onStart(() => { warp(() => {
      for (let j = 0; j < 4; j++) { if (calc(j) > 0) total += x; }
    }); });`, { x: 12, total: 30 });
  assert.equal(writes(p.procedures.proceduresDict, "x").length, 0);
  assert.equal(writes(p.actors.actorsDict, "x").length, 1);
});

test("one outside call or an ordinary loop keeps the procedure writeback", () => {
  const loop = `for (let j = 0; j < 4; j++) { callProc("inner"); total += x; }`;
  for (const body of [`warp(() => { callProc("inner"); ${loop} });`, `callProc("inner"); ${loop}`]) {
    const p = check(`${inner} onStart(() => { ${body} });`, { x: 15, total: 42 });
    assert.ok(writes(p.procedures.proceduresDict, "x").length > 0);
  }
});

function batch(middle = "", before = "", procedure = inner) {
  return `${procedure}
    defineProc("batch", [], () => { warp(() => {
      callProc("inner"); total += x; ${middle} callProc("inner"); total += x;
    }); });
    onStart(() => { ${before} repeatTimes(3, () => { callProc("batch"); }); });`;
}

function procStores(project, procedure, variable) {
  const owner = Object.values(project.procedures.proceduresDict).find(p => p.name === procedure);
  assert.ok(owner, procedure);
  return writes([owner], variable);
}

test("a private warp publishes a sequence of counted calls together on each ordinary iteration", () => {
  const p = check(batch(), { x: 18, total: 63 });
  for (const variable of ["x", "total"]) {
    assert.equal(procStores(p, "inner", variable).length, 0);
    const stores = procStores(p, "batch", variable);
    assert.equal(stores.length, 1);
    assert.equal(stores[0].inputs.value.type, "script_variables_value");
    assert.equal(writes(p.actors.actorsDict, variable).length, 0);
  }
});

test("a wait, another call site or a dynamic inner loop keeps its earlier publication", () => {
  const dynamic = `let x = 0; let total = 0;
    defineProc("inner", [], () => { warp(() => {
      let stop = x + 3; while (x < stop) x++;
    }); });`;
  for (const [source, x, total] of [
    [batch("wait(0.01);"), 18, 63],
    [batch("", 'callProc("inner");'), 21, 81],
    [batch("", "", dynamic), 18, 63],
  ]) {
    const p = check(source, { x, total });
    assert.equal(procStores(p, "inner", "x").length, 1);
  }
});

test("nested private batches write once before returning to the frame loop", () => {
  const p = check(`${inner}
    defineProc("pair", [], () => { warp(() => {
      callProc("inner"); callProc("inner"); total += x;
    }); });
    defineProc("frame", [], () => { warp(() => {
      callProc("pair"); callProc("pair");
    }); });
    onStart(() => { repeatTimes(3, () => { callProc("frame"); }); });`, { x: 36, total: 126 });
  for (const variable of ["x", "total"]) {
    assert.equal(procStores(p, "inner", variable).length, 0);
    assert.equal(procStores(p, "pair", variable).length, 0);
    assert.equal(procStores(p, "frame", variable).length, 1);
  }
});

test("explicit waits still flush inside a nested procedure", () => {
  const p = check(`let x = 0;
    defineProc("step", [], () => { warp(() => {
      for (let i = 0; i < 3; i++) x += i;
      wait(0.01);
    }); });
    onStart(() => { warp(() => { repeatTimes(4, () => { callProc("step"); }); }); });`, { x: 12 });
  const stores = writes(p.procedures.proceduresDict, "x");
  assert.equal(stores.length, 1);
  assert.equal(stores[0].next.type, "wait");
});

test("a continue on the final iteration still delivers dirty globals", () => {
  check(`let x = 0;
    onStart(() => { warp(() => {
      for (let i = 0; i < 4; i++) {
        x += 1;
        if (i === 3) continue;
        wait(0.01);
      }
    }); });`, { x: 4 });
});

const listener = `onMessage("sum", () => {
  warp(() => { repeatTimes(6, () => { x += 1; }); });
});`;

function receiverStores(project, name) {
  const hats = Object.values(project.actors.actorsDict).flatMap(actor => actor.nekoBlockJsonList);
  const receivers = hats.filter(b => b.type === "self_listen");
  assert.ok(receivers.length);
  return writes([{ nekoBlockJsonList: receivers }], name);
}

test("synchronous receivers load their own globals again on each broadcast", () => {
  const p = check(`let x = 4; let y = 0; let sum = 0;
    onStart(() => { repeatTimes(2, () => { broadcastAndWait("sum"); });
      broadcastAndWait("sum"); });
    sprite("left", {}, () => { ${listener} });
    sprite("right", {}, () => {
      onMessage("sum", () => {
        warp(() => { repeatTimes(5, () => { y += 2; }); });
        wait(0.01); sum += y;
      });
    });`, { x: 22, y: 30, sum: 60 });
  for (const name of ["x", "y"]) {
    const [store] = receiverStores(p, name);
    assert.equal(store.inputs.value.type, "script_variables_value");
  }
});

test("other messages do not disqualify an independent synchronous receiver", () => {
  const p = check(`let x = 0; onStart(() => { broadcastAndWait("sum"); });
    onKey("49", () => { broadcast("other"); }); ${listener}`, { x: 6 });
  assert.equal(receiverStores(p, "x")[0].inputs.value.type, "script_variables_value");
});

test("a comparison helper using only its parameters leaves the writeback outside the loop", () => {
  const p = check(`let x = 0; let total = 0;
    onStart(() => { appendList("vals", 9); repeatTimes(3, () => { broadcastAndWait("sum"); }); });
    onMessage("sum", () => { warp(() => { repeatTimes(6, () => {
      if (x !== (listItem("vals", "any", 1) as number)) total += 1;
      x += 1;
    }); }); });`, { x: 18, total: 17 });
  assert.ok(Object.keys(p.procedures.proceduresDict).some(id => id.startsWith("kn-proc-choice-")));
  const receiver = Object.values(p.actors.actorsDict).flatMap(a => a.nekoBlockJsonList)
    .find(b => b.type === "self_listen");
  let warp = receiver.statements.DO;
  while (warp && warp.type !== "warp") warp = warp.next;
  const loop = warp.statements.DO;
  assert.equal(loop.type, "repeat_n_times");
  for (const name of ["x", "total"]) {
    const stores = receiverStores(p, name);
    assert.equal(stores.length, 1, name);
    assert.equal(stores[0].inputs.value.type, "script_variables_value");
    assert.deepEqual(writes([{ nekoBlockJsonList: [loop.next] }], name), stores);
  }
});

test("a second sender, async send, clone or outside observer keeps global updates live", () => {
  for (const extra of [
    `onKey("49", () => { broadcast("sum"); });`,
    `onKey("49", () => { broadcast("sum", 42); });`,
    `onKey("49", () => { broadcastAndWait("sum"); });`,
    `onStart(() => { broadcastAndWait("sum"); });`,
    `onKey("49", () => { createClone(); });`,
    `onKey("49", () => { console.log(x); });`,
    `onMessage("sum", () => { console.log(x); });`,
    `onKey("49", () => { showVariable("x"); });`,
    `defineProc("send", [], () => { broadcastAndWait("sum"); }); onKey("49", () => { callProc("send"); });`,
  ]) {
    const p = check(`let x = 0; onStart(() => { broadcastAndWait("sum"); });
      ${listener} ${extra}`, { x: extra.startsWith("onStart") ? 12 : 6 });
    const [store] = receiverStores(p, "x");
    assert.equal(store.inputs.value.type, "math_arithmetic", extra);
  }
});
