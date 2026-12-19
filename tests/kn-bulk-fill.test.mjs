import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";

const bin = path.resolve("target/debug", process.platform === "win32" ? "nekoc.exe" : "nekoc");
const env = { ...process.env, NEKOC_FRONTEND: path.resolve("ts") };

function check(source, expectedCopies, expectedLogs, optimize = true) {
  const parent = path.resolve(process.env.NEKOC_SEMANTIC_ARTIFACT_DIR ?? "target");
  mkdirSync(parent, { recursive: true });
  const dir = mkdtempSync(path.join(parent, "kn-fill-"));
  try {
    const input = path.join(dir, "main.ts");
    const output = path.join(dir, "main.bcmkn");
    writeFileSync(input, source);
    const options = { env, encoding: "utf8", stdio: "pipe" };
    execFileSync(bin, ["build", input, "-o", output, ...(optimize ? ["--optimize"] : [])], options);
    const project = JSON.parse(readFileSync(output, "utf8"));
    const pending = Object.values(project.actors.actorsDict).flatMap(actor => actor.nekoBlockJsonList);
    const copies = [];
    while (pending.length) {
      const block = pending.pop();
      if (block.type === "list_copy" && block.inputs.list.type === "text_split") copies.push(block);
      if (block.next) pending.push(block.next);
      pending.push(...Object.values(block.inputs ?? {}), ...Object.values(block.statements ?? {}));
    }
    assert.equal(copies.length, expectedCopies, source);
    if (expectedLogs) {
      const result = JSON.parse(execFileSync(bin, ["run", output, "--ticks", "600"], options));
      assert.deepEqual(result.logs, expectedLogs);
    }
  } finally {
    if (!process.env.NEKOC_SEMANTIC_ARTIFACT_DIR) rmSync(dir, { recursive: true, force: true });
  }
}

test("KN bulk fill computes a dense numeric sequence and keeps following statements", () => {
  const source = `const a: number[] = [];
    onStart(() => { warp(() => {
      for (let i = 0; i < 128; i++) a[i] = i * 3 + 2;
      const last = a.length - 1;
      console.log(a.length, a[last - 127], a[last - 82], a[last]);
      for (let i = 0; i < 64; i++) a[i] = 5;
      console.log(a.length, a[last - 64], a[last - 63], a[last]);
    }); });`;
  const logs = ["128 2 137 383", "128 5 194 383"];
  check(source, 2, logs);
  check(source, 0, logs, false);
});

test("KN bulk fill preserves every append if either list already has items", () => {
  for (const prefill of [false, true]) {
    check(`onStart(() => { warp(() => {
      ${prefill ? 'appendList("right", 9);' : ""}
      for (let i = 0; i < 128; i++) {
        appendList("left", 0);
        appendList("right", i + 20);
      }
      console.log(listLength("left"), listItem("left", "any", 128));
      console.log(listLength("right"), listItem("right", "any", 1), listItem("right", "any", listLength("right")));
    }); });`, 2, ["128 0", prefill ? "129 9 147" : "128 20 147"]);
  }
});

test("KN bulk fill keeps zeros in digit runs and evaluates positive integer remainders", () => {
  check(`onStart(() => { warp(() => {
    for (let i = 0; i < 150; i++) appendList("sequence", i % 7);
    console.log(listLength("sequence"), listItem("sequence","any",1),
      listItem("sequence","any",7), listItem("sequence","any",150));
    repeatTimes(100, () => { appendList("copies", 45); });
    console.log(listLength("copies"), listItem("copies","any",100));
  }); });`, 2, ["150 0 6 2", "100 45"]);
});

test("KN bulk fill keeps the guard on each execution and chains adjacent loops", () => {
  const source = `onStart(() => { repeatTimes(2, () => { warp(() => {
    for (let i = 0; i < 64; i++) appendList("first", 63 - i);
    for (let j = 0; j < 64; j++) appendList("second", j * j);
    console.log(listLength("first"), listItem("first", "any", 64),
      listLength("second"), listItem("second", "any", 64));
  }); }); });`;
  const logs = ["64 0 64 3969", "128 0 128 3969"];
  check(source, 2, logs);
  check(source, 0, logs, false);
});

test("KN bulk fill leaves yields, observers, escapes and repeated destinations alone", () => {
  const loop = `for (let i = 0; i < 80; i++) appendList("a", 0);`;
  for (const source of [
    `onStart(() => { ${loop} });`,
    `onStart(() => { warp(() => { ${loop} }); }); onStart(() => { console.log(listLength("a")); });`,
    `onStart(() => { const alias = getList("a"); warp(() => { ${loop} }); console.log(alias.length); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 80; i++) { appendList("a", 1); appendList("a", 2); } }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 80; i++) appendList("a", i / 3); }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 80; i++) appendList("a", 123 % i); }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 80; i++) appendList("a", i - 1); }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 80; i++) appendList("a", i * 1000000000); }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 63; i++) appendList("a", 0); }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 128; i++) replaceListItem("a", "any", i + 2, i); }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 16384; i++) appendList("a", 1234567890); }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 1000000; i++) appendList("a", 1); }); });`,
  ]) check(source, 0);
});
