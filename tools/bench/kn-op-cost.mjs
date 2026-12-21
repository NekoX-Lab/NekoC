#!/usr/bin/env node
// 官方 Kitten N 运行时的单项操作代价探针，为编译器的代价模型提供数据。
//
// 每个样例在 warp 里循环 N 次做同一件事，在官方 deterministic 模式下累计
// OptiRunner.step 的耗时（warp 按迭代次数让出，不受 4 ms 墙钟预算影响）。
// 官方编辑器页面和 JS 包从 --bundle-dir 指定的本地副本读取，不入库也不修改。
//
// node tools/bench/kn-op-cost.mjs --bundle-dir <本地官方编辑器目录> [--iterations 20000] [--reps 5]
import { execFileSync } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const SCRIPT_VARIABLE_TYPE = "NEKO_SCRIPT_VARIABLE_TYPE-957f2554-87af";

const { values } = parseArgs({ options: {
  "bundle-dir": { type: "string" },
  nekoc: { type: "string", default: path.join(root, "target/release/nekoc.exe") },
  iterations: { type: "string", default: "20000" },
  reps: { type: "string", default: "7" },
  out: { type: "string", default: path.join(root, "dist/bench/kn-op-cost") },
  case: { type: "string", multiple: true },
  channel: { type: "string", default: "msedge" },
} });
if (!values["bundle-dir"]) throw new Error("需要 --bundle-dir：本地保存的官方编辑器目录（含 editor.html 和 static/js 下的包）");
const bundleDir = path.resolve(values["bundle-dir"]);
const N = Number(values.iterations), reps = Number(values.reps);

const loop = body => `warp(() => { for (let i = 0; i < ${N}; i++) { ${body} } });`;
const sum = N * (N - 1); // Σ 2i
const four = v => Array(4).fill(v).join(" + ");
const forOfLen = Math.min(N, 1000);
const forOfReps = Math.max(1, Math.floor(N / forOfLen));
const forOfSum = forOfReps * forOfLen * (forOfLen - 1) / 2;
const forOfBody = `warp(() => { for (let k = 0; k < ${forOfLen}; k++) { a.push(k); } let s = 0; for (let r = 0; r < ${forOfReps}; r++) { for (const x of a) { s += x; } } total = s; });`;
const inlineN = Math.min(N, 10000);
const inlineLoop = body => `warp(() => { for (let i = 0; i < ${inlineN}; i++) { ${body} } });`;
const inlineSum2i1 = inlineN * (inlineN - 1) + inlineN;
const inlineSum4i = inlineN * (inlineN - 1) * 2;
const inlineSum2i = inlineN * (inlineN - 1);
const forCountedSum = N * (N - 1) / 2;
const forCountedBody = `warp(() => { let s = 0; for (let i = 0; i < limit; i++) { s += i; } total = s; });`;
// script: 把全局变量 LOCAL_y 改写成脚本变量 y（TS 前端只有读脚本变量的接口）。
export const CASES = {
  empty: { body: loop("if (i < 0) { total = 1; }"), total: 0 },
  globalWrite1: { body: loop("total += i * 2;"), total: sum },
  globalWrite2: { globals: ["y"], body: loop("y = i; total += i * 2;"), total: sum },
  scriptWrite: { body: `scriptVars("y"); ${loop('setVar("LOCAL_y", i); total += i * 2;')}`, total: sum, script: true },
  globalRead4: { globals: ["y = 3"], body: `${loop(`if (${four("y")} < 0) { total = 1; }`)} total = y;`, total: 3 },
  scriptRead4: { body: `scriptVars("y"); setVar("LOCAL_y", 3); ${loop(`if (${four('(scriptVar("y") as number)')} < 0) { total = 1; }`)} total = scriptVar("y") as number;`, total: 3, script: true },
  call: { functions: "function f(x: number): number { if (x < 0) { return 0; } return x * 2; }", body: loop("total += f(i);"), total: sum },
  nestedWarpCall: {
    globals: ["hits", "val"],
    functions: `defineProc("iterate", [], () => { warp(() => {
      for (let i = 0; i < 3; i++) { hits += 1; val += i; }
    }); });`,
    body: `warp(() => { for (let j = 0; j < 4800; j++) { callProc("iterate"); total += val; } });`,
    total: 34567200,
  },
  warpPipeline: {
    globals: ["x", "y", "z"],
    functions: `
      defineProc("a", [], () => { warp(() => { for (let i = 0; i < 3; i++) { x += i; y = x - 1; } }); });
      defineProc("b", [], () => { warp(() => { for (let i = 0; i < 2; i++) { z += i + x; y += z; } }); });
      defineProc("stage", [], () => { warp(() => { callProc("a"); callProc("b"); total += y; }); });
      defineProc("frame", [], () => { warp(() => { ${'callProc("stage");'.repeat(96)} }); });`,
    body: `repeatTimes(15, () => { callProc("frame"); });`,
    total: 5986487520,
  },
  inlineTemp: { body: loop("const x = i; if (x < 0) { total += 0; } else { total += x * 2; }"), total: sum },
  listPush: { body: `const a: number[] = []; ${loop("a.push(i * 2);")} total = a.length;`, total: N },
  textUpper: { globals: ['content = "...abcdeXYZ_1234!?"'], body: `warp(() => {
    let s = 0;
    for (let i = 0; i < 180; i++) if (content.toUpperCase() === "...ABCDEXYZ_1234!?") s++;
    total = s;
  });`, total: 180 },
  // 字符串查找和拆分，输入在循环外创建。
  textSearch: { globals: [`content = "127.001.008-${"abca".repeat(12)}--KN-世界"`],
    body: `warp(() => { let s = 0; for (let i = 0; i < 700; i++) s += content.indexOf("KN"); total = s; });`, total: 43400 },
  textLastSearch: { globals: [`content = "0007aaabaaaa--${"abc".repeat(21)}--世界"`],
    body: `warp(() => { let s = 0; for (let i = 0; i < 700; i++) s += content.lastIndexOf("aaa", 76 - i % 5); total = s; });`, total: 6300 },
  textAffix: { globals: [`content = "123abc${"KN~".repeat(14)}#abcabc"`],
    body: `warp(() => { let s = 0;
      for (let i = 0; i < 2500; i++) { if (content.startsWith("123")) s++; if (content.endsWith("abc")) s += 2; }
      total = s;
    });`, total: 7500 },
  textSplit: { globals: [`content = "${"x-y-z-q-".repeat(9)}-a"`],
    body: `warp(() => { let s = 0; for (let i = 0; i < 600; i++) { const items = content.split("-"); s += items.length; } total = s; });`, total: 22800 },
  // 列表读写（列表只建一次，循环里只做被测操作）。
  listItem: { globals: ["a: number[] = [1, 2, 3, 4]"], body: `${loop("if (a[1] < 0) { total = 1; }")} total = a[1];`, total: 2 },
  arrayReverse: { globals: ["a: number[] = []"], body: `warp(() => {
    for (let i = 0; i < 96; i++) a.push(i);
    let s = 0;
    for (let k = 0; k < 155; k++) { const b = a.reverse(); s += b[0] + a[3]; }
    total = s;
  });`, total: 14817 },
  arrayFlat: { globals: ["rows = [[1, 2], [], [3], [4, 5, 6, 7, 8], [9, 10], [], [11, 12, 13, 14, 15]]"],
    body: `warp(() => { let s = 0;
      for (let k = 0; k < 500; k++) { const b = rows.flat(); s += b[7] + b.length; }
      total = s;
    });`, total: 11500 },
  arrayTail: { globals: ["a: number[] = []"], body: `warp(() => {
    let sum = 0;
    for (let i = 0; i < ${N}; i++) { a.push(i); sum += a[a.length - 1]; }
    total = sum;
  });`, total: N * (N - 1) / 2 },
  listReplace: { globals: ["a: number[] = [1, 2, 3, 4]"], body: `${loop("a[1] = i;")} total = a[1];`, total: N - 1 },
  arrayFill: { globals: ["xs: number[] = []"], body: `${loop("xs[i] = i * 2 + 3;")} total = xs.length + xs[xs.length - 2] + xs[xs.length - 1];`, total: 5 * N },
  arrayRing: { globals: ["xs: number[] = []"], body: `warp(() => {
    for (let k = 0; k < 127; k++) xs.push(k);
    for (let i = 0; i < ${N}; i++) { const j = i % 127; xs[j] = xs[j] + i; }
    let s = 0; for (const x of xs) s += x; total = s;
  });`, total: 127 * 63 + N * (N - 1) / 2 },
  arrayCompound: { globals: ["xs = [1, 2, 3, 4]"], body: `${loop("xs[1] -= i; xs[3] -= i % 11;")} total = xs[1] + xs[3];`,
    total: 6 - N * (N - 1) / 2 - Math.floor(N / 11) * 55 - (N % 11) * (N % 11 - 1) / 2 },
  arrayStep: { globals: ["a: number[] = []"], body: `warp(() => {
    for (let i = 0; i < 1024; i++) a.push(i % 7);
    let s = 0;
    for (let r = 0; r < 80; r++) for (let k = 0; k < 256; k++) s += a[k * 4];
    total = s;
  });`, total: 61280 },
  matrix32: { globals: ["a: number[] = []", "b: number[] = []", "c: number[] = []"], body: `warp(() => {
    for (let i = 0; i < 1024; i++) { a.push(i % 7); b.push(i % 3); }
    let s = 0;
    for (let y = 0; y < 32; y++) for (let x = 0; x < 32; x++) {
      let dot = 0;
      for (let k = 0; k < 32; k++) dot += a[y * 32 + k] * b[k * 32 + x];
      c[y * 32 + x] = dot;
      s += dot;
    }
    total = s;
  });`, total: 98059 },
  listLength: { globals: ["a: number[] = [1, 2, 3, 4]"], body: `${loop("if (a.length < 0) { total = 1; }")} total = a.length;`, total: 4 },
  listInsert: { body: `const a: number[] = []; ${loop("a.unshift(i);")} total = a.length;`, total: N },
  arrayReads: { globals: ["xs = [1, 2, 3, 4]"], body: `warp(() => {
    let sum = 0;
    for (let i = 0; i < 10000; i++) sum += xs[1] + xs[xs.length - 1] + xs.length;
    total = sum;
  });`, total: 100000 },
  arraySearch: { globals: ["xs: number[] = []"], body: `warp(() => {
    for (let i = 0; i < 128; i++) xs.push(i * 2);
    let s = 0;
    for (let j = 0; j < 500; j++) { s += xs.indexOf(j % 257); if (xs.includes(j)) s++; }
    total = s;
  });`, total: 15387 },
  arraySlice: { globals: ["a: number[] = []"], body: `warp(() => {
    for (let i = 0; i < 80; i++) a.push(i % 11);
    let s = 0;
    for (let k = 0; k < 160; k++) { const b = a.slice(10, 70); s += b.length + b[2]; }
    total = s;
  });`, total: 9760 },
  arrayWords: { globals: ['words = ["alpha", "beta", "gamma", "delta", "zeta", "mu", "eta", "theta", "iota", "kappa"]'],
    body: `warp(() => { let s = 0; for (let i = 0; i < 4500; i++) {
      if (words.includes("iota")) s += words.indexOf("theta");
    } total = s; });`, total: 31500 },
  arrayJoin: { globals: ["data: number[] = []", 'out = ""'], body: `warp(() => {
    for (let i = 0; i < 96; i++) data.push(i);
    for (let j = 0; j < 200; j++) { out = data.join(","); total += out.length; }
  });`, total: 55400 },
  arrayJoinCustom: { globals: ["data: number[] = []", 'out = ""'], body: `warp(() => {
    for (let i = 0; i < 96; i++) data.push(i);
    for (let j = 0; j < 100; j++) { out = data.join("::"); total += out.length; }
  });`, total: 37200 },
  mapGet: { body: `warp(() => {
    const m = new Map<number, number>();
    for (let i = 0; i < 60; i++) m.set(i, i * 7);
    let sum = 0;
    for (let i = 0; i < 400; i++) { const n = m.get(i % 75); if (n !== undefined) sum += n; }
    total = sum;
  });`, total: 64050 },
  setHas: { body: `warp(() => {
    const seen = new Set<string>();
    for (let i = 0; i < 60; i++) seen.add("a" + i);
    let sum = 0;
    for (let j = 0; j < 400; j++) if (seen.has("a" + (j % 90))) sum += j;
    total = sum;
  });`, total: 54660 },
  mapWalk: { body: `warp(() => {
    const m = new Map<number, number>();
    for (let i = 0; i < 100; i++) m.set(i, i + 1);
    let sum = 0;
    for (let j = 0; j < 60; j++) for (const [k, v] of m) sum += k + v;
    total = sum;
  });`, total: 600000 },
  // 每轮重新声明一次脚本变量（声明会把值重置为 0），再写一次。
  scriptDecl: { body: loop('scriptVars("y"); setVar("LOCAL_y", i); total += i * 2;'), total: sum, script: true },
  // 编译成自制积木的函数（多处 return），过程内有一个局部变量。
  callLocal: { functions: "function g(x: number): number { const t = x * 2; if (t < 0) { return 0; } return t; }", body: loop("total += g(i);"), total: sum },
  // for...of 旧编法（并发事件迫使全局数组回退到 repeat_forever_until，不触发该事件，循环体内无额外语句）与新编法（traverse_number + 嵌入 list_item）对照。
  forOfOld: { globals: ["a: number[] = []"], functions: 'onMessage("__forof_unused", () => {});', body: forOfBody, total: forOfSum },
  forOfNew: { globals: ["a: number[] = []"], body: forOfBody, total: forOfSum },
  // 内联策略对照：表达式函数（单次读 vs 列表实参多次读）、语句函数（带局部变量 vs 单次纯参数）、数组辅助函数。
  inlineExpr1: { functions: "function f(x: number): number { return x * 2 + 1; }", body: `let s = 0; ${inlineLoop("s += f(i);")} total = s;`, total: inlineSum2i1 },
  procParam1: { functions: "function f(x: number): number { if (x < 0) { return 0; } return x * 2 + 1; }", body: `let s = 0; ${inlineLoop("s += f(i);")} total = s;`, total: inlineSum2i1 },
  procScript1: { functions: "function f(x: number): number { const t = x * 2 + 1; if (t < 0) { return 0; } return t; }", body: `let s = 0; ${inlineLoop("s += f(i);")} total = s;`, total: inlineSum2i1 },
  inlineExprMultiList: { globals: ["a: number[] = [1, 3, 5, 7]"], functions: "function f(x: number): number { return x * x + x; }", body: `let s = 0; ${inlineLoop("s += f(a[1]);")} total = s;`, total: inlineN * 12 },
  inlineStmtLocal2: { globals: ["acc = 0"], functions: "function add(x: number) { const t = x * 2; acc += t + t; }", body: `${inlineLoop("add(i);")} total = acc;`, total: inlineSum4i },
  inlineStmtParam1: { globals: ["acc = 0"], functions: "function add(x: number) { acc += x * 2; }", body: `${inlineLoop("add(i);")} total = acc;`, total: inlineSum2i },
  arrayIncludes: { globals: ["a: number[] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]"], body: `let s = 0; warp(() => { for (let i = 0; i < 1000; i++) { if (a.includes(9)) { s += 1; } } }); total = s;`, total: 1000 },
  arrayMap: { globals: ["a: number[] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]"], body: `let s = 0; warp(() => { for (let i = 0; i < 500; i++) { const b = a.map(x => x * 2); s += b.length; } }); total = s;`, total: 5000 },
  arrayReduce: { globals: ["a: number[] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]"], body: `let s = 0; warp(() => { for (let i = 0; i < 500; i++) { s += a.reduce((acc, x) => acc + x, 0); } }); total = s;`, total: 500 * 55 },
  // 计数 for 循环（变量边界 limit）：旧编法（并发事件迫使全局 limit 回退到 repeat_forever_until，循环体内无额外语句）与新编法（traverse_number）对照。
  forCountedOld: { globals: [`limit = ${N}`], functions: 'onMessage("__for_unused", () => {});', body: forCountedBody, total: forCountedSum },
  forCountedNew: { globals: [`limit = ${N}`], body: forCountedBody, total: forCountedSum },
  localPolynomial: { body: `warp(() => {
    let s = 17;
    for (let i = 2; i < 1800; i++) s += i * i - 2 * i + 3;
    total = s;
  });`, total: 1939147512 },
  localPairedSums: { body: `warp(() => {
    let a = 0, b = -7;
    for (let i = 36000; i > 0; i -= 3) { a += i % 31; b -= i / 8; }
    total = a + b;
  });`, total: -26822284 },
  listInitFraction: { body: `warp(() => {
    for (let i = 0; i < 4096; i++) {
      appendList("halves", i / 2 - 1024);
      appendList("quarters", i * 0.25 - 1);
    }
    total = (listItem("halves", "last", 1) as number) + (listItem("quarters", "any", 2) as number);
  });`, total: 1022.75 },
  listInitReverse: { body: `warp(() => {
    for (let i = 8192; i > 0; i -= 2) appendList("reverse", i / 16);
    total = (listLength("reverse") as number) + (listItem("reverse", "any", 17) as number);
  });`, total: 4606 },
  listInitPair: { body: `warp(() => {
    for (let i = 0; i < 4096; i++) {
      appendList("left", 0);
      appendList("right", i % 7);
    }
    total = (listLength("left") as number) + (listLength("right") as number)
      + (listItem("right", "any", 4096) as number);
  });`, total: 8192 },
  listBuffer: { globals: ["start = 13"], body: `warp(() => {
    for (let i = 0; i < 8000; i++) appendList("values", i / 2 + start);
    total = (listLength("values") as number) + (listItem("values", "any", 8000) as number);
  });`, total: 12012.5 },
  listBufferPair: { globals: ["offset = 7"], body: `warp(() => {
    for (let i = 0; i < 4096; i++) {
      appendList("left", i + offset);
      appendList("right", i * offset);
    }
    total = (listItem("left", "last", 1) as number) + (listItem("right", "last", 1) as number);
  });`, total: 32767 },
  classFields: {
    functions: `class Vec { x = 3; y = 4; }`,
    body: `warp(() => {
      let s = 0;
      for (let i = 0; i < 3500; i++) { const v = new Vec(); s += v.x + v.y; }
      total = s;
    });`,
    total: 24500,
  },
  listBufferBranch: { globals: ["acc", "bias = 37"], functions: `
    defineProc("rows", [], () => { warp(() => {
      deleteListItem("values", "all", 1);
      for (let i = 0; i < 128; i++) {
        acc = i - bias;
        if (acc < 0) acc = 0;
        appendList("values", acc);
      }
    }); });`, body: `warp(() => {
      for (let j = 0; j < 100; j++) { callProc("rows"); total += listItem("values", "any", 128) as number; }
    });`, total: 9000 },
  classMethod: {
    functions: `class Vec { x = 0; y = 0;
      step(v: number): number {
        const dx = v % 17; const dy = v % 19; this.x += dx; this.y += dy;
        return this.x - this.y;
      }
    }`,
    body: `warp(() => { const v = new Vec(); let sum = 0;
      for (let i = 0; i < 7000; i++) sum += v.step(i);
      total = sum + v.x + v.y;
    });`, total: -24342622,
  },
  // 递归函数去掉帧过程：旧编法（未触发的回调递归迫使保留外壳 + 帧列表）与新编法（单过程 + 脚本变量）对照。
  recOld: {
    functions: "function fib(n: number): number { const m = n - 1; if (n < 0) { repeatTimes(1, () => { fib(0); }); } if (n < 2) { return n; } return fib(m) + fib(n - 2); }",
    body: "let s = 0; warp(() => { for (let i = 0; i < 100; i++) { s += fib(12); } }); total = s;",
    total: 100 * 144,
  },
  recNew: {
    functions: "function fib(n: number): number { const m = n - 1; if (n < 0) { return 0; } if (n < 2) { return n; } return fib(m) + fib(n - 2); }",
    body: "let s = 0; warp(() => { for (let i = 0; i < 100; i++) { s += fib(12); } }); total = s;",
    total: 100 * 144,
  },
  // 性能退化器对照：同一个循环，第二个加 --pessimize 3（每条语句前 3 次无用全局写入）。
  pessimizeOff: { body: loop("const x = i * 2; total += x;"), total: sum },
  pessimizeOn: { body: loop("const x = i * 2; total += x;"), total: sum, args: ["--pessimize", "3"] },
};

function source(spec) {
  const globals = (spec.globals ?? []).map(g => `let ${g.includes("=") ? g : `${g} = 0`};`).join("\n");
  return `let total = 0;\nlet done = 0;\n${globals}\n${spec.functions ?? ""}\nonStart(() => {\n  ${spec.body}\n  done = 1;\n});\n`;
}

async function build(name, spec, dir) {
  const ts = path.join(dir, `${name}.ts`), out = path.join(dir, `${name}.bcmkn`);
  await writeFile(ts, source(spec));
  execFileSync(values.nekoc, ["compile-ts-bcmkn", ts, "--template", path.join(root, "samples/kitten-n-0.27.4.bcmkn"), "--out", out, "--optimize", ...(spec.args ?? [])], {
    stdio: "pipe",
    env: { ...process.env, NEKOC_FRONTEND: process.env.NEKOC_FRONTEND ?? path.join(root, "ts") },
  });
  if (spec.script) {
    const project = JSON.parse(await readFile(out, "utf8"));
    const local = Object.values(project.variables.variablesDict).find(v => v.name === "LOCAL_y");
    const descriptor = JSON.stringify({ name: "y", type: SCRIPT_VARIABLE_TYPE });
    const walk = o => { if (!o || typeof o !== "object") return; if (o.fields?.variable === local.id) o.fields.variable = descriptor; Object.values(o).forEach(walk); };
    walk(project.actors); walk(project.scenes); walk(project.procedures);
    delete project.variables.variablesDict[local.id];
    await writeFile(out, JSON.stringify(project));
  }
  return readFile(out, "utf8");
}

function playwright() {
  const base = process.env.NEKOC_NODE_MODULES ? path.join(process.env.NEKOC_NODE_MODULES, "package.json") : path.join(root, "package.json");
  return createRequire(base)("playwright");
}

async function measure(browser, project) {
  const page = await browser.newPage(), errors = [];
  page.on("pageerror", e => errors.push(String(e)));
  try {
    const projectUrl = "https://kn.codemao.cn/__nekoc_op_cost__.bcmkn";
    await page.route(projectUrl, r => r.fulfill({ contentType: "application/json", body: project }));
    await page.route(/^https:\/\/kn\.codemao\.cn\/editor(\?.*)?$/, async r => r.fulfill({ contentType: "text/html", body: await readFile(path.join(bundleDir, "editor.html")) }));
    await page.route(/\/static\/js\/[\w.-]+\.js(?:\?.*)?$/, async r => {
      const name = path.basename(new URL(r.request().url()).pathname);
      let body;
      try { body = await readFile(path.join(bundleDir, name)); } catch { return r.continue(); }
      if (name.startsWith("main.")) body = body.toString("utf8").replace("var __webpack_exports__=", "window.__nekocRequire=__webpack_require__;var __webpack_exports__=");
      await r.fulfill({ contentType: "application/javascript", body });
    });
    await page.goto(`https://kn.codemao.cn/editor?previewUrl=${encodeURIComponent(projectUrl)}`, { waitUntil: "domcontentloaded", timeout: 120000 });
    await page.waitForFunction(() => window.__nekocRequire && document.querySelector("canvas") &&
      (!document.querySelector("#init-loading") || getComputedStyle(document.querySelector("#init-loading")).display === "none"), null, { timeout: 120000 });
    await page.addStyleTag({ content: "#DialogContainer{display:none!important}" });
    const done = page.getByText(/^完成$/).last();
    if (await done.isVisible()) await done.dispatchEvent("click");
    await page.evaluate(() => {
      // 按导出名查找模块，不依赖随版本变化的模块编号。
      const req = window.__nekocRequire;
      let bcm, core, Runner;
      for (const [id, factory] of Object.entries(req.m)) {
        const text = factory.toString();
        if (!bcm && text.includes("BcmInstance")) { const e = req(id); if (e.BcmInstance?.variablesDict) bcm = e.BcmInstance; }
        if (!Runner && text.includes("e.OptiRunner=")) Runner = req(id).OptiRunner;
        if (!core && text.includes("getHeart")) for (const v of Object.values(req(id))) { try { const c = v?.get_instance?.()?.getHeart?.()?.core; if (c) { core = c; break; } } catch {} }
        if (bcm && core && Runner) break;
      }
      if (!bcm || !core || !Runner) throw new Error("官方模块结构变了：找不到 BcmInstance / core / OptiRunner");
      const manager = core.get_runtime_manager().run_mgr;
      core.get_util().config.get().deterministic = { seconds_per_update: 1 / 60 };
      const state = window.__opCost = { stepMs: 0, steps: 0 };
      const original = Runner.prototype.step;
      Runner.prototype.step = function (...args) {
        const t = performance.now();
        try { return original.apply(this, args); } finally { state.stepMs += performance.now() - t; state.steps++; }
      };
      window.__opVars = () => Object.fromEntries(Object.values(bcm.variablesDict).map(v => [v.name, manager.get_variable(v.id)]));
    });
    await page.getByText(/^开始$/).last().dispatchEvent("click");
    await page.waitForFunction(() => window.__opVars().done === 1, null, { timeout: 120000 });
    const result = await page.evaluate(() => ({ ...window.__opCost, variables: window.__opVars() }));
    return { ...result, errors };
  } finally { await page.close(); }
}

const median = xs => { const s = [...xs].sort((a, b) => a - b); return s[Math.floor(s.length / 2)]; };

async function main() {
  const dir = path.resolve(values.out);
  await mkdir(dir, { recursive: true });
  const names = values.case?.length ? values.case : Object.keys(CASES);
  const { chromium } = playwright();
  const browser = await chromium.launch({ headless: true, channel: values.channel });
  const report = { schema: "nekoc-kn-op-cost-v1", measuredAt: new Date().toISOString(), iterations: N, reps, browser: browser.version(), cases: {} };
  try {
    const projects = {};
    for (const name of names) {
      if (!CASES[name]) throw new Error(`未知样例 ${name}`);
      projects[name] = await build(name, CASES[name], dir);
      report.cases[name] = { runs: [] };
    }
    // 预热一次并丢弃：浏览器和官方代码刚加载时明显偏慢。
    await measure(browser, projects[names[0]]);
    // 各样例轮流测量，机器负载的漂移平摊到所有样例上，而不是集中在某一个。
    for (let r = 0; r < reps; r++) for (const name of names) {
      const spec = CASES[name];
      let last;
      for (let attempt = 0; attempt < 3; attempt++) {
        try { last = await measure(browser, projects[name]); break; } catch (e) { last = { error: String(e) }; }
      }
      if (last.error) throw new Error(`${name} 第 ${r + 1} 轮失败：${last.error}`);
      if (last.errors.length) throw new Error(`${name} 页面报错：${last.errors.join("; ")}`);
      if (last.variables.total !== spec.total) throw new Error(`${name} 结果不对：total=${last.variables.total}，应为 ${spec.total}`);
      report.cases[name].runs.push(+last.stepMs.toFixed(2));
      console.log(`第 ${r + 1} 轮`, name, `${report.cases[name].runs.at(-1)} ms`);
    }
    for (const c of Object.values(report.cases)) Object.assign(c, { medianMs: median(c.runs), minMs: Math.min(...c.runs) });
  } finally { await browser.close(); }
  // 单次操作代价（µs），由样例之差推出；缺样例时跳过。
  const m = name => report.cases[name]?.medianMs;
  const per = (a, b, count = 1) => m(a) != null && m(b) != null ? +(((m(a) - m(b)) * 1000) / N / count).toFixed(2) : null;
  report.derivedMicros = {
    globalWrite: per("globalWrite2", "globalWrite1"),
    scriptWrite: per("scriptWrite", "globalWrite1"),
    globalReadWithAdd: per("globalRead4", "empty", 4),
    scriptReadWithAdd: per("scriptRead4", "empty", 4),
    loopIteration: m("empty") != null ? +((m("empty") * 1000) / N).toFixed(2) : null,
    listPush: per("listPush", "empty"),
  };
  await writeFile(path.join(dir, "report.json"), JSON.stringify(report, null, 2) + "\n");
  console.log(JSON.stringify(report.derivedMicros, null, 2));
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main().catch(e => { console.error(e); process.exitCode = 1; });
