import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";

const bin = path.resolve("target/debug", process.platform === "win32" ? "nekoc.exe" : "nekoc");

function check(source, expected, setup) {
  const base = path.resolve(process.env.NEKOC_SEMANTIC_ARTIFACT_DIR ?? "target");
  mkdirSync(base, { recursive: true });
  const dir = mkdtempSync(path.join(base, "kn-warp-"));
  const env = { ...process.env, NEKOC_FRONTEND: path.resolve("ts") };
  const cli = args => execFileSync(bin, args, { encoding: "utf8", env, stdio: "pipe" });
  try {
    setup?.(dir);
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

function blocks(roots) {
  const todo = [...roots];
  const out = [];
  while (todo.length) {
    const b = todo.pop();
    out.push(b);
    if (b.next) todo.push(b.next);
    todo.push(...Object.values(b.inputs ?? {}), ...Object.values(b.statements ?? {}));
  }
  return out;
}

function writes(owners, name) {
  return blocks(Object.values(owners).flatMap(o => o.nekoBlockJsonList))
    .filter(b => b.type === "variables_set" && b.fields.variable === `kn-var-${name}`);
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

function receiversOf(project) {
  const hats = Object.values(project.actors.actorsDict).flatMap(actor => actor.nekoBlockJsonList);
  const receivers = hats.filter(b => b.type === "self_listen");
  assert.ok(receivers.length);
  return receivers;
}

function receiverStores(project, name) {
  return writes([{ nekoBlockJsonList: receiversOf(project) }], name);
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

// Include live loop conditions, but not the statement after the loop.
function repeatedBlocks(receiver) {
  const loops = ["repeat_n_times", "repeat_forever", "repeat_forever_until", "controls_while", "traverse_number"];
  return blocks([receiver]).filter(b => loops.includes(b.type)).flatMap(loop => blocks([
    ...Object.values(loop.statements ?? {}),
    ...[loop.inputs?.condition, loop.inputs?.BOOL].filter(Boolean),
  ]));
}

function assertCached(receiver, name) {
  const all = blocks([receiver]);
  const repeated = repeatedBlocks(receiver);
  const accesses = all.filter(b => b.fields?.variable === `kn-var-${name}`);
  assert.equal(accesses.length, 1, `one read and no writeback for ${name}`);
  assert.equal(accesses[0].type, "variables_get", name);
  assert.ok(!repeated.includes(accesses[0]), name);
  const load = all.find(b => b.type === "variables_set" && b.inputs?.value === accesses[0]);
  assert.ok(load, name);
  const shadow = JSON.parse(load.fields.variable).name;
  assert.ok(all.some(b => b.type === "script_variables_param" && b.fields.TEXT === shadow), name);
  assert.ok(repeated.some(b => b.type === "script_variables_value" && b.fields.TEXT === shadow), name);
}

function assertLive(receiver, name, reason = name) {
  assert.ok(repeatedBlocks(receiver).some(b =>
    b.type === "variables_get" && b.fields.variable === `kn-var-${name}`), reason);
}

test("the pen display column renderer caches dimensions and leaves pixel reads in place", () => {
  const p = check(`
    import { displayInit } from "./display/display";
    import { displayClear } from "./display/framebuffer";
    import { displayPresentColumns, displayRenderColumn } from "./display/columns";
    sprite("controller", {}, () => {
      onStart(() => {
        displayInit(1, 2, 2, -1, 2, 30);
        displayClear(255); displayPresentColumns();
        displayClear(0); displayPresentColumns();
      });
    });
    sprite("column", {}, () => {
      onMessage("__pd_render_columns", () => {
        displayRenderColumn(0, "__pc_y", "__pc_end", "__pc_color", "__pc_r", "__pc_g", "__pc_b",
          "__pc_max", "__pc_min", "__pc_delta", "__pc_hue", "__pc_sat", "__pc_extend");
      });
    });`, { __pd_frames: 2, __pc_y: 2, __pc_color: 0 },
    dir => cpSync("modules/pen-display", path.join(dir, "display"), { recursive: true }));
  const [column] = receiversOf(p);
  for (const name of ["__pd_width", "__pd_height", "__pd_scale"]) assertCached(column, name);
  const repeated = repeatedBlocks(column);
  assert.ok(repeated.some(b => b.type === "list_item"));
  assert.ok(repeated.some(b => b.type === "replace_list_item"));
});

test("parallel columns reload sender-owned dimensions on each synchronous broadcast", () => {
  const p = check(`let area = 0; let widths = 0;
    sprite("controller", {}, () => {
      onStart(() => {
        setVar("__pd_width", 2); setVar("__pd_height", 2); setVar("__pd_scale", 3);
        appendList("pixels", 1);
        broadcastAndWait("draw");
        changeVar("__pd_width", 2); setVar("__pd_height", 3); setVar("__pd_scale", 2);
        broadcastAndWait("draw");
      });
      onKey("49", () => { console.log(getVar("__pd_width")); broadcast("other"); });
    });
    sprite("column", {}, () => {
      onMessage("draw", () => { warp(() => {
        setVar("__pc_y", 0);
        while ((getVar("__pc_y") as number) < (getVar("__pd_height") as number)) {
          if ((getVar("__pd_width") as number) > 0) {
            repeatTimes(2, () => {
              area += (getVar("__pd_width") as number) * (getVar("__pd_scale") as number)
                * (listLength("pixels") as number);
            });
          }
          changeVar("__pc_y", 1);
        }
      }); });
    });
    sprite("observer", {}, () => {
      onMessage("draw", () => { repeatTimes(3, () => {
        wait(0.01); widths += getVar("__pd_width") as number;
      }); });
    });`, { area: 72, widths: 18, __pd_width: 4, __pd_height: 3, __pd_scale: 2 });
  const receivers = receiversOf(p);
  assert.equal(receivers.length, 2);
  for (const receiver of receivers) assertCached(receiver, "__pd_width");
  const column = receivers.find(r => repeatedBlocks(r).some(b => b.type === "list_length"));
  assert.ok(column, "the list length stays in the loop");
  assertCached(column, "__pd_height");
  assertCached(column, "__pd_scale");
});

test("the exact sender must own every write, including named writes in procedures", () => {
  const live = ["selfWrite", "sibling", "keyboard", "otherStart", "otherOwner", "procWrite", "shown", "arrayRef"];
  const p = check(`let sum = 0;
    defineProc("bump", [], () => { changeVar("procWrite", 1); });
    onStart(() => {
      setVar("safeInput", 3); setVar("selfWrite", 1); setVar("sibling", 1);
      setVar("keyboard", 1); setVar("otherStart", 1); setVar("procWrite", 1);
      setVar("shown", 1); setVar("bounds", 3);
      appendList("pixels", 1); setVar("arrayRef", getList("pixels"));
      callProc("bump"); broadcastAndWait("draw");
    });
    onStart(() => { setVar("otherStart", 2); setVar("otherOwner", 10); });
    onKey("49", () => { changeVar("keyboard", 1); showVariable("shown"); });
    onMessage("draw", () => { changeVar("sibling", 1); });
    onMessage("draw", () => {
      repeatTimes(getVar("bounds"), () => {
        sum += getVar("safeInput") as number;
        ${live.map(name => `console.log(getVar("${name}"));`).join("\n")}
      });
      changeVar("selfWrite", 1);
    });`, { sum: 9, selfWrite: 2, sibling: 2, procWrite: 2 });
  const reader = receiversOf(p).find(r => repeatedBlocks(r).length);
  assert.ok(reader);
  assertCached(reader, "safeInput");
  for (const name of live) assertLive(reader, name);
  const loop = blocks([reader]).find(b => b.type === "repeat_n_times");
  assert.equal(loop.inputs.times.fields.variable, "kn-var-bounds", "the trip count is only evaluated once");
});

test("nonblocking, reentrant and procedure sends prevent listener read caching", () => {
  const messages = ["async", "parameter", "anotherStart", "key", "procedure"];
  const p = check(`let source = 0;
    defineProc("send", [], () => { broadcastAndWait("procedure"); });
    onStart(() => { source = 7;
      ${messages.map(name => `broadcastAndWait("${name}");`).join("\n")}
    });
    onStart(() => { broadcastAndWait("anotherStart"); });
    onKey("49", () => { broadcast("async"); broadcast("parameter", 1);
      broadcastAndWait("key"); callProc("send"); });
    ${messages.map(name => `onMessage("${name}", () => {
      repeatTimes(3, () => { console.log(source); });
    });`).join("\n")}`, { source: 7 });
  const receivers = receiversOf(p);
  assert.equal(receivers.length, messages.length);
  for (const receiver of receivers) assertLive(receiver, "source", receiver.inputs.message.fields.message);
});

test("clones, unresolved messages, tell, variable IDs and opaque effects block shared reads", () => {
  for (const extra of [
    `createClone();`,
    `broadcast("?");`,
    `tell("reader", () => { console.log(1); });`,
    `tellAndWait("reader", () => { console.log(1); });`,
    `changeVar("kn-var-source", 1);`,
    `showRanking("?");`,
  ]) {
    const p = check(`let source = 0; let total = 0;
      onStart(() => { source = 4; broadcastAndWait("draw"); });
      sprite("reader", {}, () => {
        onKey("49", () => { ${extra} });
        onMessage("draw", () => {
          repeatTimes(3, () => { total += source; });
        });
      });`, { total: 12 });
    assertLive(receiversOf(p)[0], "source", extra);
  }
});
