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
