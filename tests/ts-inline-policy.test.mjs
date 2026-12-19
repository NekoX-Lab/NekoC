import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { compileFile } from "../ts/compile-ts.mjs";

const bin = path.resolve("target/debug", process.platform === "win32" ? "nekoc.exe" : "nekoc");
const compile = (source, options = {}) =>
  compileFile("main.ts", { readFile: name => name.endsWith("main.ts") ? source : undefined }, options);
const blocksOf = ws => Object.values(ws.blocks);
const typesOf = ws => blocksOf(ws).map(b => b.type);

function runVm(source) {
  const parent = path.resolve(process.env.NEKOC_SEMANTIC_ARTIFACT_DIR ?? "target");
  mkdirSync(parent, { recursive: true });
  const dir = mkdtempSync(path.join(parent, "ts-inline-policy-"));
  try {
    const input = path.join(dir, "main.ts");
    const output = path.join(dir, "main.bcmkn");
    writeFileSync(input, source);
    const env = { ...process.env, NEKOC_FRONTEND: path.resolve("ts") };
    const build = spawnSync(bin, ["build", input, "-o", output, "--optimize"], { encoding: "utf8", env });
    assert.equal(build.status, 0, build.stderr);
    const run = spawnSync(bin, ["run", output, "--ticks", "600"], { encoding: "utf8", env });
    assert.equal(run.status, 0, run.stderr);
    return JSON.parse(run.stdout).variables;
  } finally {
    if (!process.env.NEKOC_SEMANTIC_ARTIFACT_DIR) rmSync(dir, { recursive: true, force: true });
  }
}

const choiceCount = report => report.procedures.filter(p => p.id.startsWith("kn-proc-choice-")).length;

test("KN strict numeric comparisons read each list element once and distinguish NaNs", () => {
  const source = `let x = 0; let matches = 0; let different = 0;
    function item(n: string, i: number): number { return listItem(n, "any", i) as number; }
    function scalar(n: string): number { return getVar(n) as number; }
    onStart(() => { warp(() => {
      appendList("xs", 0 / 0); appendList("xs", 1 / 0); appendList("xs", -1 / 0);
      appendList("xs", 0); appendList("xs", -0); appendList("xs", 3.5);
      for (let i = 1; i <= 6; i++) {
        x = item("xs", i);
        for (let j = 1; j <= 6; j++) {
          if (scalar("x") === item("xs", j)) matches++;
          if ((listItem("xs", "any", j) as number) !== x) different++;
        }
      }
    }); });`;
  const p = compile(source);
  assert.equal(choiceCount(p), 0);
  assert.equal(typesOf(p.workspaceData).filter(k => k === "list_item").length, 3);
  if (existsSync(bin)) {
    const vars = runVm(source);
    assert.equal(vars["kn-var-matches"], 7);
    assert.equal(vars["kn-var-different"], 29);
  }
});

test("KN numeric equality captures operands if evaluating an index may change the scalar", () => {
  const source = `let x = 0; let calls = 0; let total = 0;
    function change(): number { x = 0 / 0; calls++; return 1; }
    onStart(() => {
      appendList("xs", 0);
      if (x === (listItem("xs", "any", change()) as number)) total++;
      x = 0;
      if ((listItem("xs", "any", change()) as number) !== x) total += 10;
    });`;
  assert.equal(choiceCount(compile(source)), 2);
  if (existsSync(bin)) {
    const vars = runVm(source);
    assert.equal(vars["kn-var-total"], 11);
    assert.equal(vars["kn-var-calls"], 2);
  }
});

test("KN condition sockets combine comparisons of plain reads without a reporter", () => {
  const source = `let i = 0; let limit = 7; let total = 0;
    function read(name: string): number { return getVar(name) as number; }
    sprite("stage actor", {}, () => {});
    onStart(() => {
      while (i < read("limit") && read("total") !== 99) {
        if ((i >= 2 && i < 5) || i === 6) total += i;
        i++;
      }
    });`;
  const p = compile(source);
  assert.equal(choiceCount(p), 0);
  assert.deepEqual(blocksOf(p.workspaceData).filter(b => b.type === "logic_operation")
    .map(b => b.fields.type).sort(), ["and", "and", "or"]);
  if (existsSync(bin)) {
    const vars = runVm(source);
    assert.equal(vars["kn-var-i"], 7);
    assert.equal(vars["kn-var-total"], 15);
  }
});

test("template-bound names remain short circuited, including reads through wrappers", () => {
  const id = "30000000-0000-4000-8000-000000000002";
  for (const right of [`getVar("${id}")`, `read("${id}")`, "privateValue"]) {
    const p = compile(`let done = 0; let privateValue = 1;
      function read(name: string): number { return getVar(name) as number; }
      onStart(() => { if (done > 0 && ${right} === 0) done = 2; else done = 1; });`);
    assert.ok(choiceCount(p) > 0, right);
    assert.ok(!typesOf(p.workspaceData).includes("logic_operation"), right);
  }
  const counted = compile(`let hits = 0; onStart(() => {
    for (let i = 0; i < 10; i++) if (i > 3 && i < 7) hits++;
  });`);
  assert.equal(choiceCount(counted), 0);
});

test("KN keeps short circuiting for calls, updates, guarded reads and value sockets", () => {
  const prelude = `let i = 0; let hits = 0; const a = [1];
    sprite("stage actor", {}, () => {});
    function hit(): number { hits++; return hits; }`;
  for (const body of [
    `if (i > 0 && hit() > 0) i++;`,
    `if (i === 0 || hits++ > 0) i++;`,
    `if (i > 0 && a[i] > 0) i++;`,
    `if (i > 0 && Math.random() > 0.5) i++;`,
    `if (i > 0 && 1 / i > 0) i++;`,
    `if (i || 2) i++;`,
    `console.log(i > 1 && hits < 5);`,
  ]) {
    const source = `${prelude} onStart(() => { ${body} });`;
    assert.ok(choiceCount(compile(source)) > 0, body);
  }
  if (existsSync(bin)) {
    const v = runVm(`${prelude} onStart(() => {
      if (i > 0 && hit() > 0) i++;
      if (i === 0 || hits++ > 0) i++;
      if (i > 0 && hit() > 0) i++;
    });`);
    assert.equal(v["kn-var-hits"], 1);
    assert.equal(v["kn-var-i"], 2);
  }
});

const vmTest = (name, source, expected) => test(name, { skip: !existsSync(bin) }, () => {
  const vars = runVm(source);
  for (const [k, v] of Object.entries(expected)) {
    assert.deepEqual(vars[`kn-var-${k}`], v, k);
  }
});

// 规则 1：带参数且有局部变量的语句函数编成 scriptLocals 过程，避免 kn-proc-choice 里局部变量落成全局变量
test("带参数且有局部变量的语句函数编成单过程 scriptLocals", () => {
  const report = compile(`let total = 0;
function addTwice(x: number) { const t = x * 2; total += t + t; }
onStart(() => { for (let i = 0; i < 5; i++) { addTwice(i); } });`);
  assert.ok(!report.procedures.some(p => p.id.startsWith("kn-proc-choice-")));
  assert.ok(!report.procedures.some(p => p.name.endsWith("(implementation)")));
  const proc = report.procedures.find(p => p.name.includes("addTwice"));
  assert.ok(proc);
  const types = typesOf(proc.workspaceData);
  assert.ok(types.includes("script_variables"));
  assert.ok(types.includes("script_variables_value"));
});

// 规则 2：无局部变量、单次读且纯实参的语句函数直接代入，不生成 kn-proc-choice
test("单次读纯实参的语句函数直接代入，不生成 evaluatedStatement 过程；副作用或被改写时仍冻结", () => {
  const direct = compile(`let total = 0;
function add(x: number) { total += x * 2; }
onStart(() => { for (let i = 0; i < 5; i++) { add(i); } });`);
  assert.equal(direct.procedures.length, 0);

  const mutated = compile(`let total = 0; let k = 1;
function bump(x: number) { k = 99; total += x; }
onStart(() => { bump(k); });`);
  assert.ok(mutated.procedures.some(p => p.id.startsWith("kn-proc-choice-")));

  const multiRead = compile(`let total = 0; let k = 1;
function add2(x: number) { total += x + x; }
onStart(() => { add2(k); });`);
  assert.ok(multiRead.procedures.some(p => p.id.startsWith("kn-proc-choice-")));

  // 函数体里的循环每轮都会让出，其他脚本可能在让出期间改写实参里的全局变量，必须先冻结。
  const yielding = compile(`let total = 0; let g = 1; let flag = 0;
function f(v: number) { while (flag < 5) { flag += 1; } total = v; }
onStart(() => { f(g); });
onStart(() => { g = 100; });`);
  assert.ok(yielding.procedures.some(p => p.id.startsWith("kn-proc-choice-")));
});

vmTest("计数 for 循环改名后的循环体里内联直接代入不崩溃", `
let total = 0; let n = 4;
function add(x: number) { total += x * 2; }
onStart(() => { for (let i = 0; i < n; i++) { add(i + 1); } });
onStart(() => { n = 4; });
`, { total: 20 });

vmTest("内联语句函数体内的循环让出时，实参仍按调用时的值", `
let total = 0; let g = 1; let flag = 0;
function f(v: number) { while (flag < 5) { flag += 1; } total = v; }
onStart(() => { f(g); });
onStart(() => { g = 100; });
`, { total: 1, g: 100 });

// 规则 3：表达式函数多次读参数且实参含列表读取时冻结一次，廉价实参保持直接内联
test("表达式函数多次读含列表读取的实参时冻结一次，廉价实参直接内联", () => {
  const cheap = compile(`let total = 0;
function f(x: number): number { return x * x + x; }
onStart(() => { for (let i = 0; i < 5; i++) { total += f(i); } });`);
  assert.equal(cheap.procedures.length, 0);

  const expensive = compile(`let total = 0;
const a: number[] = [1, 3, 5];
function f(x: number): number { return x * x + x; }
onStart(() => { for (let i = 0; i < 5; i++) { total += f(a[1]); } });`);
  assert.ok(expensive.procedures.some(p => p.id.startsWith("kn-proc-choice-")));
  const allBlocks = [expensive.workspaceData, ...expensive.procedures.map(p => p.workspaceData)]
    .flatMap(blocksOf);
  assert.equal(allBlocks.filter(b => b.type === "list_item").length, 1);
});

// 规则 4：非递归数组/字符串辅助函数与未捕获的 __cb* 改用 scriptLocals；递归或被嵌套回调捕获时保留帧列表
test("非递归数组辅助函数（map/reduce/includes）及未捕获回调改用 scriptLocals，不再建帧列表", () => {
  const report = compile(`let total = 0;
onStart(() => {
  const a: number[] = [1, 2, 3, 4];
  const b = a.map(x => x * 2);
  const s = b.reduce((acc, x) => acc + x, 0);
  if (b.includes(4, 1)) total = s;
});`);
  assert.ok(!report.procedures.some(p => p.name.endsWith("(implementation)")));
  assert.ok(!report.procedures.some(p => p.params.some(q => q.name === "__nekocFrame")));
  const mapProc = report.procedures.find(p => /^__map\d+$/.test(p.name));
  const reduceProc = report.procedures.find(p => /^__reduce\d+$/.test(p.name));
  const incProc = report.procedures.find(p => p.name === "__arr_includes");
  assert.ok(mapProc && reduceProc && incProc);
  assert.ok(typesOf(mapProc.workspaceData).includes("script_variables"));
  assert.ok(typesOf(reduceProc.workspaceData).includes("script_variables"));
  assert.ok(typesOf(incProc.workspaceData).includes("script_variables"));
});

const searchSource = `let total = 0;
const a = [3, 1, 3, 7];
const words = ["", "2", "02"];
onStart(() => {
  if (a.includes(7) && !a.includes(8) && words.includes("02")) {
    total = a.indexOf(3) * 100 + a.indexOf(7, 0) * 10 + a.indexOf(8) + words.indexOf("02");
  }
  for (let i = 0; i < 4; i++) if (a.includes(i)) total += a.indexOf(i);
});`;

test("单脚本从头查找直接使用 KN 列表积木，省去未调用的辅助过程", () => {
  const report = compile(searchSource);
  const types = [report.workspaceData, ...report.procedures.map(p => p.workspaceData)].flatMap(typesOf);
  assert.equal(types.filter(k => k === "list_is_exist").length, 4);
  assert.equal(types.filter(k => k === "list_index_of").length, 5);
  assert.ok(!report.procedures.some(p => /^__(?:arr|str)_/.test(p.name)));
});

vmTest("原生查找保留首次命中、未命中、零基下标与严格相等", searchSource, { total: 32 });

test("非零起点、可能为 NaN 的 includes 和并发脚本保留循环查找", () => {
  for (const source of [
    "const a = [1]; let n = 1; onStart(() => { console.log(a.includes(n)); });",
    "const a = [1]; onStart(() => { console.log(a.includes(1, -1)); });",
    "const a = [1]; onStart(() => { console.log(a.includes(1)); }); onStart(() => { a.push(2); });",
  ]) {
    const report = compile(source);
    assert.ok(report.procedures.some(p => p.name === "__arr_includes"), source);
    assert.ok(!report.procedures.some(p => p.name.startsWith("__str_")), source);
  }
});

vmTest("动态数值查找区分 NaN、无穷和普通数字", `
const a = [2, 0 / 0, 1 / 0]; let n = 2; let bits = 0;
onStart(() => {
  if (a.includes(n)) bits += 1;
  n = 0 / 0; if (a.includes(n)) bits += 2;
  n = 1 / 0; if (a.includes(n)) bits += 4;
  n = 3; if (a.includes(n)) bits += 8;
});`, { bits: 7 });

vmTest("查找接收者和参数各求值一次并保持顺序，includes 对 NaN 使用 SameValueZero", `
const xs = [2, 5, 0 / 0]; let order = 0; let match = 0; let index = 0;
function get(): number[] { order = order * 10 + 1; return xs; }
function search(): number { order = order * 10 + 2; return 5; }
onStart(() => {
  index = get().indexOf(search());
  if (xs.includes(0 / 0) && xs.indexOf(0 / 0) === -1) match = 1;
});`, { order: 12, match: 1, index: 1 });

test("共享辅助过程按实际调用传递保留，用户同名函数始终保留", () => {
  const report = compile(`function __arr_includes(n: number): number { let v = n; return v + 1; }
    let text = "abc"; let result = ""; onStart(() => { result = text.toUpperCase(); });
    onStart(() => { text = "def"; });`);
  const names = new Set(report.procedures.map(p => p.name));
  assert.ok(names.has("__str_toUpperCase") && names.has("__str_indexOf") && names.has("__str_range"));
  assert.ok(names.has("__arr_includes"));
});

test("KN 单脚本大小写转换只拆分固定字母表，按原生下标逐字查找", () => {
  const report = compile(`let text = "aZ0中"; onStart(() => {
    console.log(text.toUpperCase(), text.toLowerCase());
  });`);
  assert.ok(!report.procedures.some(p => p.name === "__str_indexOf"));
  for (const [name, letters] of [
    ["__str_toUpperCase", "abcdefghijklmnopqrstuvwxyz"],
    ["__str_toLowerCase", "ABCDEFGHIJKLMNOPQRSTUVWXYZ"],
  ]) {
    const ws = report.procedures.find(p => p.name === name).workspaceData;
    const types = typesOf(ws);
    assert.equal(types.filter(type => type === "text_split").length, 1);
    assert.equal(types.filter(type => type === "list_index_of").length, 1);
    assert.ok(!types.some(type => type.startsWith("String.")));
    assert.ok(blocksOf(ws).some(b => b.type === "text" && b.fields.TEXT === letters));
  }
});

vmTest("大小写转换保留前导零、非 ASCII 字符和空串，输入只求值一次", `
let calls = 0; let upper = ""; let lower = ""; let empty = "x";
function source(): string { calls++; return "00aZ1!中ßé"; }
onStart(() => {
  upper = source().toUpperCase();
  lower = source().toLowerCase();
  let s = "";
  empty = s.toUpperCase();
});`, { calls: 2, upper: "00AZ1!中ßé", lower: "00az1!中ßé", empty: "" });

test("递归经回调重入与嵌套回调捕获外层局部时仍保留帧列表", () => {
  const rec = compile(`let total = 0;
function walk(n: number): number {
  if (n <= 0) return 0;
  const xs: number[] = [n - 1];
  const ys = xs.map(v => walk(v) + 1);
  return ys[0];
}
onStart(() => { total = walk(3); });`);
  assert.ok(rec.procedures.some(p => p.name.startsWith("walk") && p.params.some(q => q.name === "__nekocFrame")));
  assert.ok(rec.procedures.some(p => /^__map\d+/.test(p.name) && p.params.some(q => q.name === "__nekocFrame")));

  const captured = compile(`let total = 0;
onStart(() => {
  const a: number[] = [1, 2];
  const b: number[] = [10, 20];
  const rows = a.map(x => {
    const base = x * 100;
    return b.reduce((acc, y) => acc + base + y, 0);
  });
  total = rows[0] + rows[1];
});`);
  // 外层 __cb 被内层回调捕获了局部 base，外层 __cb 必须保留帧列表。
  assert.ok(captured.procedures.some(p => /^__cb\d+/.test(p.name) && p.params.some(q => q.name === "__nekocFrame")));
});

// VM 语义核对
vmTest("内联策略调整与数组辅助函数 scriptLocals 的运行结果与 JS 一致", `
let stmtLocal = 0;
let stmtDirect = 0;
let stmtFreeze = 0;
let exprList = 0;
let mapReduce = 0;
let nestedMap = 0;
let nestedCapture = 0;
let recCallback = 0;
let incFound = 0;
let k = 5;

function addTwice(x: number) {
  const t = x * 2;
  stmtLocal += t + t;
}

function addDirect(x: number) {
  stmtDirect += x * 3;
}

function mutateThenUse(x: number) {
  k = 100;
  stmtFreeze += x;
}

function poly(x: number): number {
  return x * x + x;
}

function walk(n: number): number {
  if (n <= 0) return 0;
  const xs: number[] = [n - 1];
  const ys = xs.map(v => walk(v) + 1);
  return ys[0];
}

onStart(() => {
  for (let i = 1; i <= 4; i++) {
    addTwice(i);   // 4 * (1+2+3+4) = 40
    addDirect(i);  // 3 * (1+2+3+4) = 30
  }
  mutateThenUse(k); // 必须读到修改前的 k=5

  const a: number[] = [2, 3, 4];
  exprList = poly(a[1]); // 3*3 + 3 = 12

  const doubled = a.map(x => x * 2); // [4, 6, 8]
  mapReduce = doubled.reduce((acc, x) => acc + x, 0); // 18
  if (doubled.includes(6) && !doubled.includes(5)) incFound = 1;

  // 嵌套数组回调（不同调用点各自独立 helper 名）
  const sums = [1, 2].map(x => [10, 20].reduce((acc, y) => acc + y, x));
  nestedMap = sums[0] + sums[1]; // (1+10+20) + (2+10+20) = 31 + 32 = 63

  // 嵌套回调捕获外层回调局部变量
  const cap = [1, 2].map(x => {
    const base = x * 100;
    return [10, 20].reduce((acc, y) => acc + base + y, 0);
  });
  nestedCapture = cap[0] + cap[1]; // (110+120) + (210+220) = 230 + 430 = 660

  // 经回调递归
  recCallback = walk(4); // 1 + 1 + 1 + 1 = 4
});
`, {
  stmtLocal: 40,
  stmtDirect: 30,
  stmtFreeze: 5,
  exprList: 12,
  mapReduce: 18,
  incFound: 1,
  nestedMap: 63,
  nestedCapture: 660,
  recCallback: 4,
});

// 规则 5：去掉琐碎的 kn-proc-choice-* 包装过程（纯只读内联、廉价比较与判空、以及必须保留包装的反例）
test("纯只读内联包装与廉价比较直接内联，不生成 kn-proc-choice-*", () => {
  // 正例 1：getVar / listItem / floor 包装在单次读纯实参下直接展开
  const readOnly = compile(`
function v(name: string): number { return getVar(name) as number; }
function item(name: string, index: number): number { return listItem(name, "any", index) as number; }
function fl(x: number): number { return floor(x) as number; }
setVar("base", 1);
setVar("out", 0);
onStart(() => {
  appendList("w", 10);
  appendList("w", 20);
  setVar("out", item("w", v("base") + 1) + fl(v("base") / 2));
});`);
  assert.equal(readOnly.procedures.filter(p => p.id.startsWith("kn-proc-choice-")).length, 0);

  // 正例 2：多参函数仅需冻结昂贵多读参数，其余廉价参数不重复生成 kn-proc-choice
  const partial = compile(`
const a: number[] = [2, 4, 6];
let k = 3;
function mix(x: number, y: number): number { return x * x + y; }
onStart(() => {
  setVar("out", mix(a[1], k));
});`);
  assert.equal(partial.procedures.filter(p => p.id.startsWith("kn-proc-choice-")).length, 1);

  // 正例 3：同类型纯数值（含可证明非 NaN 如 .length/按位）与同类型纯文本 === / !== 直接内联
  const cmpInline = compile(`
let x = 1; let y = 2;
let s1 = "a"; let s2 = "b";
let any1: any = 1; let any2: any = "1";
const arr: number[] = [1, 2];
let hit = 0;
onStart(() => {
  if (x === arr.length) hit += 1;
  if (s1 !== s2) hit += 1;
  if (x === y) hit += 1;
  if (any1 === any2) hit += 1;
});`);
  assert.equal(cmpInline.procedures.filter(p => p.id.startsWith("kn-proc-choice-")).length, 0);

  // 正例 4：可证明非 NaN 的数值比较直接降为 logic_compare(EQ/NEQ)
  const nonNan = compile(`
const arr: number[] = [1, 2];
let x = 2; let out = 0;
onStart(() => {
  if (x === arr.length) out = 1;
});`);
  assert.equal(nonNan.procedures.length, 0);
  const eqBlock = blocksOf(nonNan.workspaceData).find(b => b.type === "logic_compare");
  assert.equal(eqBlock?.fields?.OP, "EQ");
});

test("昂贵多读、副作用、对象和列表比较及局部变量捕获保留单次求值与积木约束", () => {
  // 反例 1：obj.prop / arr[i] / arr.length 在形参多读时不得复制展开
  const objProp = compile(`
const obj = { v: 7 };
function sq(x: number): number { return x * x; }
let out = 0;
onStart(() => { out = sq(obj.v); });`);
  // 直接检查 sq 的输入。对象分配器也可能生成与这次读取无关的辅助过程。
  const reads = blocksOf(objProp.workspaceData).filter(b => b.type === "list_item");
  assert.equal(reads.length, 1);
  const square = objProp.procedures.find(p => p.name === "sq");
  const call = objProp.workspaceData.blocks[reads[0].parent_id];
  assert.equal(call.type, "procedures_2_callreturn");
  assert.equal(call.fields.NAME, square.id);
  assert.equal(typesOf(square.workspaceData).filter(t => t === "procedures_2_parameter").length, 2);

  // 反例 2：与普通变量比较时只执行一次列表读取。两侧都是列表读取时仍捕获。
  const listEq = compile(`
const arr: number[] = [1, 2];
let x = 2; let out = 0;
onStart(() => { if (arr[0] === x) out = 1; });`);
  assert.equal(choiceCount(listEq), 0);
  assert.equal(typesOf(listEq.workspaceData).filter(t => t === "list_item").length, 1);
  const twoReads = compile(`
const arr: number[] = [1, 2];
let out = 0;
onStart(() => { if (arr[0] === arr[1]) out = 1; });`);
  assert.equal(choiceCount(twoReads), 1);
  assert.equal(typesOf(twoReads.workspaceData).filter(t => t === "list_item").length, 2);

  // 反例 3：非已知非 NaN 的数值 x === y 不可降成 logic_compare(EQ)（否则 NaN === NaN 为 true）
  const nanEq = compile(`
let x = 0 / 0; let y = 0 / 0; let out = 0;
onStart(() => { if (x === y) out = 1; });`);
  assert.equal(nanEq.procedures.length, 0);
  const ifBlock = blocksOf(nanEq.workspaceData).find(b => b.type === "controls_if");
  const condBlock = blocksOf(nanEq.workspaceData).find(b => b.parent_id === ifBlock.id && b.type === "logic_operation");
  assert.equal(condBlock?.fields?.type, "and");
  assert.ok(blocksOf(nanEq.workspaceData).some(b => b.parent_id === condBlock.id && b.type === "logic_compare" && b.fields?.OP === "LTE"));
  assert.ok(blocksOf(nanEq.workspaceData).some(b => b.parent_id === condBlock.id && b.type === "logic_compare" && b.fields?.OP === "GTE"));

  // 反例 4：实参有副作用或函数体含 Math.random() 时必须保留 kn-proc-choice-*
  const sideEffect = compile(`
let trace = "";
function bump(tag: string, val: number): number { trace += tag; return val; }
function addPair(a: number, b: number): number { return b + a; }
let out = 0;
onStart(() => { out = addPair(bump("L", 2), bump("R", 5)); });`);
  assert.ok(sideEffect.procedures.some(p => p.id.startsWith("kn-proc-choice-")));

  const randBody = compile(`
function jitter(x: number): number { return x + Math.random(); }
let k = 1; let out = 0;
onStart(() => { out = jitter(k); });`);
  assert.ok(randBody.procedures.some(p => p.id.startsWith("kn-proc-choice-")));

  // 反例 5：所有生成的 choice 过程都遵守 CLAUDE.md 参数积木 id 与 mutation id 约定
  for (const proc of [...objProp.procedures, ...twoReads.procedures, ...sideEffect.procedures, ...randBody.procedures]) {
    for (const param of proc.params.filter(p => p.type === "String")) {
      assert.equal(proc.workspaceData.blocks[param.id]?.type, "procedures_2_stable_parameter");
    }
    for (const block of blocksOf(proc.workspaceData).filter(b => b.type === "procedures_2_parameter")) {
      assert.ok(proc.params.some(p => block.mutation.includes(`id="${p.id}"`)));
    }
  }
});

vmTest("去掉琐碎 choice 包装后，NaN/混型比较、副作用求值顺序与只读包装语义与 JS 一致", `
function v(name: string): number { return getVar(name) as number; }
function item(name: string, index: number): number { return listItem(name, "any", index) as number; }
let nanNumEq = 0;
let nanAnyEq = 0;
let strNumEq = 0;
let lenEq = 0;
let listItemVal = 0;
let sideOrder = "";
let sideSum = 0;
let captureOut = 0;

function bump(tag: string, val: number): number {
  sideOrder += tag;
  return val;
}
function addPair(a: number, b: number): number { return b + a; }
function withLocal(x: number): number {
  const y = 10;
  return v("captureOut") + x + y;
}

setVar("idx", 1);

onStart(() => {
  appendList("nums", 10);
  appendList("nums", 20);
  appendList("nums", 30);
  const n1 = 0 / 0;
  const n2 = 0 / 0;
  nanNumEq = (n1 === n2) ? 1 : 0; // 必须为 0
  const a1: any = 0 / 0;
  const a2: any = 0 / 0;
  nanAnyEq = (a1 === a2) ? 1 : 0; // 必须为 0
  const s: any = "0";
  const z: any = 0;
  strNumEq = (s === z) ? 1 : 0; // 必须为 0
  const arr: number[] = [4, 5, 6];
  lenEq = (3 === arr.length && "abc".length === 3) ? 1 : 0; // 1
  listItemVal = item("nums", v("idx") + 1); // 20
  sideSum = addPair(bump("L", 2), bump("R", 5)); // sideOrder = "LR", sideSum = 7
  const y = 7;
  captureOut = withLocal(y); // 0 + 7 + 10 = 17
});
`, {
  nanNumEq: 0,
  nanAnyEq: 0,
  strNumEq: 0,
  lenEq: 1,
  listItemVal: 20,
  sideOrder: "LR",
  sideSum: 7,
  captureOut: 17,
});
