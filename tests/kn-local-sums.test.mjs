import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import vm from "node:vm";

const bin = path.resolve("target/debug", process.platform === "win32" ? "nekoc.exe" : "nekoc");
const knTest = (name, run) => test(name, { skip: !existsSync(bin) }, run);

function compare(source, expectedLoops, execute = true) {
  const parent = path.resolve(process.env.NEKOC_SEMANTIC_ARTIFACT_DIR ?? "target");
  mkdirSync(parent, { recursive: true });
  const dir = mkdtempSync(path.join(parent, "kn-local-sums-"));
  const file = path.join(dir, "input.ts");
  writeFileSync(file, source);
  const options = { encoding: "utf8", stdio: "pipe", env: { ...process.env, NEKOC_FRONTEND: path.resolve("ts") } };
  try {
    const call = fn => fn();
    const expected = execute && vm.runInNewContext(source + "\n;out", {
      onStart: call, warp: call, repeatTimes: (n, fn) => { for (let i = 0; i < n; i++) fn(); },
    }, { timeout: 3000 });
    for (const optimize of [true, false]) {
      if (!execute && !optimize) continue;
      const output = path.join(dir, optimize ? "on.bcmkn" : "off.bcmkn");
      execFileSync(bin, ["build", file, "-o", output, ...(optimize ? ["--optimize"] : [])], options);
      const project = JSON.parse(readFileSync(output, "utf8"));
      const pending = Object.values(project.actors.actorsDict).flatMap(actor => actor.nekoBlockJsonList);
      let loops = 0;
      while (pending.length) {
        const block = pending.pop();
        if (["traverse_number", "repeat_n_times", "repeat_forever_until"].includes(block.type)) loops++;
        if (block.next) pending.push(block.next);
        pending.push(...Object.values(block.statements ?? {}));
      }
      if (optimize) assert.equal(loops, expectedLoops, source);
      else assert.ok(loops > 0, source);
      if (execute) {
        const result = JSON.parse(execFileSync(bin, ["run", output, "--ticks", "500"], options));
        assert.equal(result.variables["kn-var-out"], expected, source);
      }
    }
  } finally {
    if (!process.env.NEKOC_SEMANTIC_ARTIFACT_DIR) rmSync(dir, { recursive: true, force: true });
  }
}

const wrap = body => `let out = 0; onStart(() => { warp(() => { ${body} }); });`;

knTest("KN folds exact local sums and preserves the statement after each loop", () => {
  compare(wrap(`let s = 17;
    for (let i = 2; i < 1800; i++) s += i * i - 2 * i + 3;
    out = s;
    let a = 0, b = -7;
    for (let j = 360; j > 0; j -= 3) { a += j % 31; b -= j / 8; a += 1; }
    out = out + a + b;`), 0);
  compare(wrap(`let q = 0;
    repeatTimes(64, () => { q += 0.25; q -= 1; });
    out = q;`), 0);
});

knTest("KN keeps a loop if any update is inexact, observable or exceeds the bound", () => {
  for (const update of [
    "s += i / 3;", "s += (i / 3) * 3;", "s += i * 0.1;",
    "s += (31 - i) * -2;", "s += i; out += s;", "s += i; s += s;",
    "s += 4294967295; s += 1; s -= 4294967295;",
    "if (i < 3) s += i;", "s += out;", "s += Math.random();",
  ]) {
    const body = `let s = 0; for (let i = 0; i < 32; i++) { ${update} } out += s;`;
    compare(wrap(body), 1, !update.includes("Math.random"));
  }
});

knTest("KN preserves frame boundaries, concurrent scripts, unknown seeds and compilation budget", () => {
  const body = `let s = 1; for (let i = 0; i < 64; i++) s += i; out = s;`;
  compare(`let out = 0; onStart(() => { ${body} });`, 1);
  compare(wrap(body) + `onStart(() => {});`, 1);
  compare(wrap(`let s = out; for (let i = 0; i < 64; i++) s -= i; out = s;`), 1);
  compare(wrap(`let s = 1; for (let i = 0; i < 131073; i++) s += 1; out = s;`), 1, false);
  compare(wrap(`let s = 1; for (let i = 0; i < 64; i++) { s++; wait(0.1); } out = s;`), 1, false);
});
