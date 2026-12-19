import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";

const bin = path.resolve("target/debug", process.platform === "win32" ? "nekoc.exe" : "nekoc");
const env = { ...process.env, NEKOC_FRONTEND: path.resolve("ts") };

function check(source, expectedCopies, expectedLogs, optimize = true, expectedBuffers) {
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
    const pending = [...Object.values(project.actors.actorsDict), ...Object.values(project.procedures.proceduresDict)]
      .flatMap(owner => owner.nekoBlockJsonList);
    const copies = [];
    const buffers = [];
    while (pending.length) {
      const block = pending.pop();
      if (block.type === "list_copy" && block.inputs.list.type === "text_split") copies.push(block);
      if (block.type === "list_copy" && block.inputs.list.type === "script_variables_value"
        && block.inputs.list.fields.TEXT.startsWith("__nekoc_ts_buffer_")) buffers.push(block);
      if (block.next) pending.push(block.next);
      pending.push(...Object.values(block.inputs ?? {}), ...Object.values(block.statements ?? {}));
    }
    assert.equal(copies.length, expectedCopies, source);
    if (expectedBuffers !== undefined) {
      assert.equal(buffers.length, expectedBuffers, source);
      assert.ok(!Object.keys(project.variables.variablesDict).some(id => id.includes("__nekoc_ts_buffer_")));
    }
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

function checkBuffer(source, count, logs) {
  check(source, 0, logs, true, count);
  if (logs) check(source, 0, logs, false, 0);
}

test("dynamic KN writes read back from the buffer and publish before the next statement", () => {
  checkBuffer(`let sum = 0;
    onStart(() => { warp(() => {
      for (let i = 0; i < 32; i++) {
        appendList("data", (listLength("data") as number) + 10);
        sum += listItem("data", "any", i + 1) as number;
      }
      console.log(sum, listLength("data"), listItem("data", "any", 32));
    }); });`, 1, ["816 32 41"]);
});

test("buffered replace on an empty list and prefilled lists keeps original indices", () => {
  for (const initial of ["", 'appendList("data", 99); appendList("data", 98);']) {
    checkBuffer(`onStart(() => { warp(() => {
      ${initial}
      for (let i = 0; i < 32; i++) replaceListItem("data", "any", 1, i / 2);
      console.log(listLength("data"), listItem("data", "any", 1),
        listItem("data", "any", listLength("data")));
    }); });`, 1, [initial ? "2 15.5 98" : "1 15.5 15.5"]);
  }
});

test("a private procedure can reuse a cleared named list on successive calls", () => {
  checkBuffer(`let acc = 0; let bias = 3;
    defineProc("rows", [], () => { warp(() => {
      deleteListItem("values", "all", 1);
      for (let i = 0; i < 32; i++) {
        acc = 0; acc += i * 2; acc += bias + 1;
        appendList("values", acc);
      }
    }); });
    onStart(() => { callProc("rows");
      console.log(listLength("values"), listItem("values", "any", 32));
      bias = 9; callProc("rows");
      console.log(listLength("values"), listItem("values", "any", 32));
    });`, 1, ["32 66", "32 72"]);
});

test("dynamic KN buffering avoids escaped or shared lists, nested values and effects", () => {
  const loop = `for (let i = 0; i < 32; i++) appendList("x", i / 2);`;
  for (const source of [
    `onStart(() => { ${loop} });`,
    `onStart(() => { warp(() => { ${loop} }); }); onStart(() => { console.log(listLength("x")); });`,
    `defineProc("rows", [], () => { warp(() => { ${loop} }); });
     onStart(() => { callProc("rows"); }); onKey("49", () => { callProc("rows"); });`,
    `onStart(() => { const alias = getList("x"); warp(() => { ${loop} }); console.log(alias.length); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 32; i++) appendList("x", getList("y")); }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 32; i++) { appendList("x", i / 2); wait(0.01); } }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 32; i++) { appendList("x", i / 2); deleteListItem("x", "all", 1); } }); });`,
  ]) checkBuffer(source, 0);
});

test("a buffer on the first pass appends to the original list on subsequent passes", () => {
  checkBuffer(`onStart(() => { repeatTimes(2, () => { warp(() => {
    for (let i = 0; i < 32; i++) { appendList("x", "007"); appendList("x", i === 3); }
    console.log(listLength("x"), listItem("x", "any", 1), listItem("x", "any", 8));
  }); }); });`, 1, ["64 007 true", "128 007 true"]);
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
