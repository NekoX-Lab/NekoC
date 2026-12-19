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
    const bufferParams = [];
    const slots = [];
    const replaces = [];
    while (pending.length) {
      const block = pending.pop();
      if (block.type === "script_variables_param" && block.fields.TEXT.startsWith("__nekoc_ts_slot_")) slots.push(block);
      if (block.type === "script_variables_param" && block.fields.TEXT.startsWith("__nekoc_ts_buffer_")) bufferParams.push(block.fields.TEXT);
      if (block.type === "replace_list_item") replaces.push(block);
      if (block.type === "list_copy" && block.inputs.list.type === "text_split") copies.push(block);
      if (block.type === "list_copy" && block.inputs.list.type === "script_variables_value"
        && block.inputs.list.fields.TEXT.startsWith("__nekoc_ts_buffer_")) buffers.push(block);
      if (block.next) pending.push(block.next);
      pending.push(...Object.values(block.inputs ?? {}), ...Object.values(block.statements ?? {}));
    }
    assert.equal(copies.length, expectedCopies, source);
    if (expectedBuffers !== undefined) {
      const names = buffers.map(b => b.inputs.list.fields.TEXT);
      assert.equal(new Set(names).size, buffers.length, source);
      assert.deepEqual(bufferParams.sort(), names.sort(), source);
      if (Array.isArray(expectedBuffers)) {
        const targets = buffers.map(b => project.variables.variablesDict[b.inputs.target_list.fields.list].name);
        assert.deepEqual(targets.sort(), [...expectedBuffers].sort(), source);
      } else {
        assert.equal(buffers.length, expectedBuffers, source);
      }
      assert.ok(!Object.keys(project.variables.variablesDict).some(id => id.includes("__nekoc_ts_buffer_")));
    }
    if (expectedLogs) {
      const result = JSON.parse(execFileSync(bin, ["run", output, "--ticks", "600"], options));
      assert.deepEqual(result.logs, expectedLogs);
    }
    assert.ok(!Object.keys(project.variables.variablesDict).some(id => id.includes("__nekoc_ts_slot_")));
    return { slots: slots.length, replaces };
  } finally {
    if (!process.env.NEKOC_SEMANTIC_ARTIFACT_DIR) rmSync(dir, { recursive: true, force: true });
  }
}

function fixed(source, count, logs) {
  const result = check(source, 0, logs);
  assert.equal(result.slots, count, source);
  if (logs) assert.equal(check(source, 0, logs, false).slots, 0);
  if (count) {
    assert.ok(result.replaces.length);
    for (const written of result.replaces) {
      const value = written.inputs.list_item_value;
      assert.equal(value.type, "script_variables_value");
      assert.match(value.fields.TEXT, /^__nekoc_ts_slot_\d+$/);
    }
  }
}

test("KN fixed slots preserve read-after-write order and reload on each invocation", () => {
  fixed(`const a = [1, 2, 3, 4];
    onStart(() => { repeatTimes(2, () => { warp(() => {
      for (let i = 0; i < 10; i++) {
        a[1] -= i;
        a[3] = a[1] + a[0];
        a[1] = a[3] + 1;
      }
      console.log(a[0], a[1], a[2], a[3], a.length);
    }); }); });`, 3, ["1 -23 3 -24 4", "1 -48 3 -49 4"]);
});

test("KN fixed slots keep compound updates to separate positions and publish before observers", () => {
  fixed(`const a = [1, 2, 3, 4];
    onStart(() => { warp(() => {
      for (let i = 0; i < 32; i++) { a[1] -= i; a[3] -= i % 3; }
    }); console.log(a[1], a[3]); });`, 2, ["-494 -27"]);
  fixed(`const a = ["001", "ok"];
    onStart(() => { warp(() => {
      for (let i = 0; i < 8; i++) a[0] = a[0] + "1";
      console.log(a[0], a[1]);
    }); });`, 1, ["00111111111 ok"]);
  fixed(`const a = [false, true];
    onStart(() => { warp(() => {
      for (let i = 0; i < 9; i++) a[1] = !a[1];
      console.log(a[0], a[1]);
    }); });`, 1, ["false false"]);
});

test("KN fixed slots accept local literals and write-only positions in long arrays", () => {
  fixed(`onStart(() => { warp(() => {
    const a = [1, 2, 3];
    for (let i = 0; i < 8; i++) { a[1] -= i; a[2] = i; }
    console.log(a[0], a[1], a[2]);
  }); });`, 2, ["1 -26 7"]);
  fixed(`const a = [${Array.from({ length: 64 }, (_, i) => i)}];
    onStart(() => { warp(() => {
      for (let i = 0; i < 10; i++) a[62] = a[62] + a[63];
      console.log(a[0], a[62], a[63]);
    }); });`, 2, ["0 692 63"]);
});

test("KN caches read-only positions, last and length without writing back", () => {
  for (const [source, count, logs] of [
    [`const a = [1, 2, 3, 4]; let total = 0;
      onStart(() => { warp(() => {
        for (let i = 0; i < 16; i++) total += a[1] + a[a.length - 1] + a.length;
        console.log(total);
      }); });`, 3, ["160"]],
    [`const a = [1, 2]; let total = 0;
      onStart(() => { repeatTimes(2, () => { a.push(4); warp(() => {
        for (let i = 0; i < 8; i++) total += a[a.length - 1] + a.length;
      }); }); console.log(total); });`, 2, ["120"]],
    [`let total = 0; onStart(() => { warp(() => {
      const a = [5, 6]; for (let i = 0; i < 16; i++) total += a[0] + a[0];
      console.log(total);
    }); });`, 1, ["160"]],
  ]) {
    const result = check(source, 0, logs);
    assert.equal(result.slots, count, source);
    assert.equal(result.replaces.length, 0);
    assert.equal(check(source, 0, logs, false).slots, 0);
  }
});

test("KN does not split a last-item read from a write to the same position", () => {
  fixed(`const a = [1, 2]; let sum = 0;
    onStart(() => { warp(() => {
      for (let i = 0; i < 16; i++) { a[1] = i; sum += a[a.length - 1]; }
      console.log(sum, a[1]);
    }); });`, 0, ["120 15"]);
  fixed(`const a = [1, 2]; let sum = 0; onStart(() => { warp(() => {
    for (let i = 0; i < 16; i++) sum += a[i % 2];
  }); });`, 0);
  fixed(`const a: number[] = []; let sum = 0; onStart(() => { warp(() => {
    for (let i = 0; i < 16; i++) sum += a[a.length - 1];
  }); });`, 0);
});

test("KN fixed slots require stable bounds, unique ownership and unconditional execution", () => {
  const loop = `for (let i = 0; i < 16; i++) a[0] = a[0] + 1;`;
  for (const program of [
    `onStart(() => { ${loop} });`,
    `onStart(() => { warp(() => { ${loop} }); }); onStart(() => { console.log(a[0]); });`,
    `onStart(() => { const alias = a; warp(() => { ${loop} }); console.log(alias[0], alias[1]); });`,
    `onStart(() => { a.pop(); warp(() => { ${loop} }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 16; i++) a[0] = a[i % 2] + 1; }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 16; i++) { a[0] = i; if (i === 3) break; } }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 16; i++) { a[0] = i; wait(0.01); } }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 16; i++) { a[0] = a[1] + 1; a.push(i); } }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 16; i++) console.log(a[0]); }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 16; i++) a[2] = i; }); });`,
    `onStart(() => { warp(() => { for (let i = 0; i < 7; i++) a[0] = i; }); });`,
    `function observe(): number { console.log(a[0]); return a[1]; }
     onStart(() => { warp(() => { for (let i = 0; i < 16; i++) a[0] = observe() + 1; }); });`,
  ]) fixed(`const a = [1, 2]; ${program}`, 0);
  fixed(`const a = [1, 2]; onStart(() => { warp(() => {
    repeatTimes(0, () => { a[1] = 0; }); console.log(a[1]);
  }); });`, 0, ["2"]);
});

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

function checkBuffer(source, expected, logs) {
  check(source, 0, logs, true, expected);
  if (logs) check(source, 0, logs, false, 0);
}

function branchPair(count) {
  return `onStart(() => { warp(() => {
    deleteListItem("left", "all", 1);
    deleteListItem("right", "all", 1);
    for (let i = 0; i < ${count}; i++) {
      if ((listLength("right") as number) % 2 === 0) {
        appendList("left", (listLength("right") as number) + 1);
        appendList("right", (listItem("left", "last", 1) as number) * 2);
      } else {
        appendList("right", (listItem("left", "last", 1) as number) + 3);
        appendList("left", (listItem("right", "last", 1) as number) + 1);
      }
    }
    console.log(listLength("left"), listLength("right"),
      listItem("left", "any", 1), listItem("right", "any", 1),
      listItem("left", "last", 1), listItem("right", "last", 1));
  }); });`;
}

function mixedColumns(count) {
  return `defineProc("rows", [], () => { warp(() => {
    deleteListItem("x", "all", 1);
    deleteListItem("y", "all", 1);
    for (let i = 0; i < ${count}; i++) {
      appendList("x", i / 2 + (listLength("z") as number));
      replaceListItem("y", "any", listLength("x"), (listItem("x", "last", 1) as number) * 2);
      appendList("z", (listItem("y", "last", 1) as number) + (listItem("bias", "any", 1) as number));
    }
  }); });
  onStart(() => {
    appendList("bias", 7);
    appendList("z", 99);
    repeatTimes(2, () => {
      callProc("rows");
      console.log(listLength("x"), listLength("y"), listLength("z"),
        listItem("x", "last", 1), listItem("y", "last", 1),
        listItem("z", "any", 1), listItem("z", "last", 1));
    });
  });`;
}

function fourColumns(count) {
  return `onStart(() => { warp(() => {
    for (let i = 0; i < ${count}; i++) {
      appendList("a", i / 2);
      appendList("b", (listItem("a", "last", 1) as number) * 2);
      if (i % 2 === 0) replaceListItem("c", "any", i + 1, i - 4);
      else appendList("c", i + 4);
      replaceListItem("d", "any", i + 1, (listItem("c", "last", 1) as number) * 2);
      replaceListItem("a", "last", 1, (listItem("d", "last", 1) as number) + 1);
    }
    console.log(listLength("a"), listLength("b"), listLength("c"), listLength("d"),
      listItem("a", "last", 1), listItem("b", "last", 1),
      listItem("c", "last", 1), listItem("d", "last", 1));
  }); });`;
}

test("KN buffers both destinations when branches write in opposite orders", () => {
  checkBuffer(branchPair(32), ["left", "right"], ["32 32 1 2 35 34"]);
});

test("KN buffers cleared and persisted columns independently across procedure calls", () => {
  checkBuffer(mixedColumns(24), ["x", "y", "z"], [
    "24 24 25 35.5 71 99 78", "24 24 49 59.5 119 99 126",
  ]);
});

test("KN redirects repeated writes, indices and intermediate reads across four columns", () => {
  checkBuffer(fourColumns(16), ["a", "b", "c", "d"], ["16 16 16 16 39 15 19 38"]);
});

test("KN buffers a group only if each list is private, scalar and written on every path", () => {
  const loop = (body, count = 32) => `warp(() => {
    for (let i = 0; i < ${count}; i++) { appendList("a", i + offset); ${body} }
  });`;
  const pair = loop(`appendList("b", i - offset);`);
  for (const body of [
    `onStart(() => { ${pair} }); onKey("49", () => { console.log(listLength("b")); });`,
    `onStart(() => { const alias = getList("b"); ${pair} console.log(alias.length); });`,
    `onStart(() => { ${loop('if (i > 2) appendList("b", i);')} });`,
    `onStart(() => { ${loop('appendList("b", getList("nested"));')} });`,
    `onStart(() => { ${loop('appendList("b", i); appendList("c", i); appendList("d", i); appendList("e", i);')} });`,
    `onStart(() => { ${loop('appendList("b", i); appendList("b", i + 1);', 8193)} });`,
  ]) checkBuffer(`let offset = 7; ${body}`, 0);
});

test("KN bounds growth by the largest branch rather than the sum of both branches", () => {
  checkBuffer(`let offset = 1; onStart(() => { warp(() => {
    for (let i = 0; i < 9000; i++) {
      appendList("a", i + offset);
      if (i === 1) appendList("b", 9);
      else replaceListItem("b", "any", i + 1, 7);
    }
  }); });`, ["a", "b"]);
});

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

test("KN tracks scalar values across a conditional before publishing a private list", () => {
  checkBuffer(`let acc = 0;
    defineProc("rows", [], () => { warp(() => {
      deleteListItem("out", "all", 1);
      for (let i = 0; i < 32; i++) {
        acc = i - 9;
        if (acc < 0) acc = 0;
        appendList("out", acc);
      }
    }); });
    onStart(() => { callProc("rows"); callProc("rows");
      console.log(listLength("out"), listItem("out", "any", 1), listItem("out", "last", 1));
    });`, 1, ["32 0 22"]);
});

test("both KN branches and their conditions read the current buffer", () => {
  checkBuffer(`onStart(() => { warp(() => {
    for (let i = 0; i < 24; i++) {
      if ((listLength("out") as number) < 2) appendList("out", i);
      else appendList("out", (listItem("out", "last", 1) as number) + 2);
    }
    console.log(listLength("out"), listItem("out", "any", 2), listItem("out", "last", 1));
  }); });`, 1, ["24 1 45"]);
});

test("KN buffering rejects a missing assignment, conditional effect or different destination", () => {
  for (const body of [
    `if (i === 0) v = 1; appendList("out", v);`,
    `if (i === 0) wait(0.01); appendList("out", i);`,
    `if (i === 0) appendList("other", i); else appendList("out", i);`,
    `if (i > 99) appendList("out", i);`,
    `if (i > 5) break; appendList("out", i);`,
    `v = 1; if (i === 0) v = listItem("other", "any", 1) as number; appendList("out", v);`,
  ]) checkBuffer(`let v = 0; onStart(() => {
    warp(() => { for (let i = 0; i < 24; i++) { ${body} } });
  });`, 0);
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
