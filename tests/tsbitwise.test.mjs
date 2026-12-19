import assert from "node:assert/strict";
import { test } from "node:test";
import path from "node:path";
import vm from "node:vm";
import ts from "typescript";
import { bitwisePlan } from "../ts/bitwise.mjs";
import { compileFile, checkFile } from "../ts/compile-ts.mjs";
import { readManifest } from "../tools/compat/kn-share-player-check.mjs";
import { constantProbes, prepare, values } from "./tsbitwise-cases.mjs";

const compile = source => compileFile("bitwise.ts", { readFile: () => source });
const blocks = report => [report.workspaceData, ...report.procedures.map(p => p.workspaceData)].flatMap(w => Object.values(w.blocks));

test("tsbitwise dynamic paths use only share-player blocks and valid custom procedure shapes", async () => {
  const { expected, report } = prepare();
  assert.ok(expected.length > 8000);
  const manifest = await readManifest();
  for (const block of blocks(report)) {
    assert.ok([...manifest.blocks, ...manifest.metadataBlocks].includes(block.type), block.type);
    if (block.type === "procedures_2_return_value") {
      assert.match(block.mutation, /items="1"/);
      assert.match(block.shadows.VALUE, /type="math_number"/);
    }
  }
  for (const p of report.procedures) {
    const definitions = new Set(blocks({ workspaceData: p.workspaceData, procedures: [] })
      .filter(b => b.type === "procedures_2_stable_parameter").map(b => b.id));
    for (const param of p.params.filter(p => p.type === "String")) assert.ok(definitions.has(param.id));
    for (const b of Object.values(p.workspaceData.blocks).filter(b => b.type === "procedures_2_parameter")) {
      assert.ok(definitions.has(/id="([^"]+)"/.exec(b.mutation)?.[1]));
    }
  }
});

test("tsbitwise constant folding creates no helpers; common patterns avoid bit loops", () => {
  const r = compile("console.log(5 & 3, 5 | 3, 5 ^ 3, ~1, 1 << 33, -16 >> 2, -1 >>> 0);");
  assert.equal(r.procedures.length, 0);
  assert.ok(!blocks(r).some(b => b.type === "math_arithmetic"));
  for (const expression of ["x | 0", "x >>> 0", "x & 255", "x << 13", "x >> 17", "x >>> 5"]) {
    const r = compile(`let x = -1.9; console.log(${expression});`);
    assert.ok(!blocks(r).some(b => /^(?:controls_whileUntil|repeat_|while)/.test(b.type)), expression);
    assert.ok(!r.procedures.some(p => /__nekocBit_(and|or|xor)/.test(p.name)), expression);
  }
});

test("tsbitwise constant masks on either side and compound writes need no bit loop", () => {
  const r = compile(`let a = -1.9; ${constantProbes}`);
  assert.ok(!blocks(r).some(b => /^(?:controls_whileUntil|repeat_|while)/.test(b.type)));
  assert.ok(!r.procedures.some(p => /^__nekocBit_(and|or|xor)$/.test(p.name)));
  const repeated = compile(`let a = 42;
    a ^= 0xaaaaaaaa; a = -1431655766 ^ a; a = a ^ 0xaaaaaaaa;
    a |= 0; a &= 255; a &= 0; a |= -1;`);
  const calls = blocks(repeated).filter(b => b.type === "procedures_2_callreturn");
  assert.equal(calls.length, 7);
  assert.equal(new Set(calls.map(b => b.fields.NAME)).size, 5);
  const dynamic = compile("let a = 1, b = 2; console.log(a & b, a | b, a ^ b);");
  for (const name of ["and", "or", "xor"]) {
    assert.ok(dynamic.procedures.some(p => p.name === `__nekocBit_${name}`));
  }
});

test("tsbitwise mask arithmetic matches JS for every bit span and its complement", () => {
  const masks = new Set([0xaaaaaaaa, 0x55555555, 0x80000001, 0x00ff00ff, -257.9, 4294967297.9, NaN, Infinity, -Infinity]);
  const inputs = [...values.map(Number), -0.5, -4294967296, -Number.MIN_VALUE, -Number.MAX_VALUE];
  for (let lo = 0; lo < 32; lo++) {
    inputs.push(2 ** lo, 2 ** lo - 1);
    for (let hi = lo + 1; hi <= 32; hi++) {
      const mask = 2 ** hi - 2 ** lo;
      masks.add(mask);
      masks.add(~mask);
    }
  }
  const x = ts.factory.createCallExpression(ts.factory.createIdentifier("next"), undefined, []);
  const m = ts.factory.createIdentifier("mask");
  const printer = ts.createPrinter();
  for (const [op, expected] of [
    [ts.SyntaxKind.AmpersandToken, (a, b) => a & b],
    [ts.SyntaxKind.BarToken, (a, b) => a | b],
    [ts.SyntaxKind.CaretToken, (a, b) => a ^ b],
  ]) {
    for (const mask of masks) {
      const plan = bitwisePlan(op, x, m, node => node === m ? mask : null);
      const call = printer.printNode(ts.EmitHint.Expression, plan.expression, undefined);
      const run = vm.compileFunction(`${plan.sources.join("\n")}\nreturn ${call};`, ["next"]);
      for (const value of inputs) {
        const label = `${value} ${ts.tokenToString(op)} ${mask}`;
        let calls = 0;
        assert.equal(run(() => { calls++; return value; }), expected(value, mask), label);
        assert.equal(calls, 1, label);
      }
    }
  }
});

test("tsbitwise nonnumeric operands and assignment values fail with location and guidance", () => {
  for (const body of ['let x: any = 3; console.log(x & 1);', 'let x = "3"; console.log(~x);',
    'let x = 1; console.log(x &= 3);']) {
    const result = checkFile("bitwise.ts", { types: false, host: { readFile: () => body } });
    assert.equal(result.ok, false, body);
    assert.ok(result.diagnostics[0].line >= 1);
    assert.match(result.diagnostics[0].message, /numeric|convert|split|Assignment/i);
  }
});

test("tsbitwise helpers are available in imports, callbacks, classes and sprite workspaces", () => {
  const files = new Map([
    [path.resolve("main.ts"), `import { mix } from "./mix";
      class Bits { value = 42; run(x: number) { this.value ^= x; return this.value >>> 0; } }
      let bits = new Bits(); console.log(bits.run(mix(17)));
      console.log([1, 2].map(x => x << 1).join(","));
      sprite("bits", {}, self => { self.onStart(() => { let n = 7; n &= 3; console.log(~n); }); });`],
    [path.resolve("mix.ts"), "export function mix(n: number): number { return (n ^ 123) >>> n; }"],
  ]);
  const report = compileFile("main.ts", { readFile: name => files.get(path.resolve(name)) });
  assert.ok(report.procedures.some(p => /__nekocBit_xor/.test(p.name)));
  assert.ok(report.resources.sprites.length > 0);
});

test("tsbitwise reserves helper names before lowering entry and imported source files", () => {
  const entry = path.resolve("bitwise-collision/main.ts");
  const library = path.resolve("bitwise-collision/lib.ts");
  const dependency = path.resolve("bitwise-collision/dependency.ts");
  const cases = [
    { file: library, source: "\nfunction __nekocBit_uint(x: number): number { return 7; }\nexport function mix(x: number): number { return x >>> 0; }" },
    { file: library, source: "\nexport function __nekocBit_uint(x: number): number { return 7; }\nexport function mix(x: number): number { return x >>> 0; }" },
    { file: entry, source: "\nfunction __nekocBit_uint(x: number): number { return 7; }\nlet x = 123; console.log(x >>> 0);" },
    { file: entry, source: "\nlet __nekocBit_uint = 7;\nlet x = 123; console.log(x >>> 0);" },
    { file: entry, source: "\nfunction mix(__nekocBit_xor: number): number { return __nekocBit_xor ^ 3; }\nconsole.log(mix(123));" },
    { file: dependency, source: "\nfunction __nekocBit_futureHelper(x: number): number { return x; }\nexport function mix(x: number): number { return x >>> 0; }" },
  ];
  for (const c of cases) {
    const files = new Map([
      [entry, 'import { mix } from "./lib"; console.log(mix(123));'],
      [library, 'import { mix as inner } from "./dependency"; export function mix(x: number): number { return inner(x); }'],
      [dependency, "export function mix(x: number): number { return x >>> 0; }"],
      [c.file, c.source],
    ]);
    const host = { readFile: name => files.get(path.resolve(name)) };
    assert.throws(() => compileFile(entry, host), error => {
      assert.match(error.message, /__nekocBit_.*reserved.*rename/i);
      assert.equal(path.resolve(error.location.file), c.file);
      assert.equal(error.location.line, 2);
      assert.ok(error.location.column > 0);
      return true;
    });
    const checked = checkFile(entry, { types: false, host });
    assert.equal(checked.ok, false);
    assert.match(checked.diagnostics[0].message, /__nekocBit_.*reserved.*rename/i);
    assert.equal(path.resolve(checked.diagnostics[0].file), c.file);
    assert.equal(checked.diagnostics[0].line, 2);
  }
});
