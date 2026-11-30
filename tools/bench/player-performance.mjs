#!/usr/bin/env node
// Fresh-process paired VM measurements on repository-owned projects only.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { isDeepStrictEqual } from "node:util";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { fixtures } from "./fixtures.mjs";
import { workspace } from "../compat/k4-scheduling-fixtures.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));
const hash = bytes => createHash("sha256").update(bytes).digest("hex");
const usage = "Usage: node tools/bench/player-performance.mjs --before <perf-bench executable> --after <perf-bench executable> --out <directory> [--rounds 5] [--frames 120] [--warmup 30] [--only numeric,decimal-division,kn-fill-heavy]";

export function parseArgs(argv) {
  const options = { rounds: 5, frames: 120, warmup: 30 };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--help") return null;
    const key = argv[i].slice(2);
    if (!argv[i].startsWith("--") || !["before", "after", "out", "rounds", "frames", "warmup", "only"].includes(key)
        || !argv[i + 1] || argv[i + 1].startsWith("--")) throw new Error(usage);
    options[key] = argv[++i];
  }
  for (const key of ["before", "after", "out"]) {
    if (!options[key]) throw new Error(usage);
    options[key] = path.resolve(options[key]);
  }
  for (const key of ["rounds", "frames", "warmup"]) {
    options[key] = Number(options[key]);
    if (!Number.isSafeInteger(options[key]) || options[key] < (key === "warmup" ? 0 : 1)
        || options[key] > (key === "rounds" ? 100 : 100_000)) throw new Error(`Invalid --${key}`);
  }
  if (options.frames + options.warmup > 100_000) throw new Error("Too many total frames");
  options.only = options.only ? options.only.split(",") : [];
  if (options.only.some(name => !name)) throw new Error("Empty --only case name");
  return options;
}

const block = (type, fields = {}, inputs = {}, statements = {}) => ({ id: "", type, fields, inputs, statements });
const number = n => block("math_number", { NUM: String(n) });
const chain = (...nodes) => { nodes.slice(1).forEach((node, i) => { nodes[i].next = node; }); return nodes[0]; };

export async function projects() {
  const cases = await fixtures();
  // The adapter reads legacy workspace definitions directly; modern definitions
  // need a published AST. This parameterless definition has the same body/calls
  // in the supported legacy representation, without an external compiler.
  const recursionBlocks = Object.values(Object.values(cases.recursion.theatre.actors)[0].block_data_json.blocks);
  const recursionDefinition = recursionBlocks.find(node => node.type === "procedures_2_defnoreturn");
  if (!recursionDefinition || recursionDefinition.fields.NAME !== "recur") throw new Error("Unexpected recursion fixture definition");
  recursionDefinition.type = "procedures_defnoreturn";
  recursionDefinition.mutation = "<mutation></mutation>";
  cases.recursion.project_name += " (legacy workspace definition)";
  const division = structuredClone(cases.numeric);
  const schema = JSON.parse(await readFile(new URL("../../docs/kitten4-block-schema.json", import.meta.url), "utf8")).blocks;
  const get = () => block("variables_get", { VAR: "log" });
  const arithmetic = (op, a, b) => block("math_arithmetic", { OP: op }, { A: a, B: b });
  const body = block("variables_set", { VAR: "log" }, {
    VALUE: arithmetic("DIVIDE", arithmetic("ADD", get(), number(1)), number(1.001)),
  });
  division.project_name = "NekoC performance decimal division";
  Object.values(division.theatre.actors)[0].block_data_json = workspace([
    chain(block("start_on_click"), block("repeat_forever", {}, {}, {
      DO: block("warp", {}, {}, {
        DO: block("repeat_n_times", {}, { times: number(4000) }, { DO: body }),
      }),
    })),
  ], schema);
  cases["decimal-division"] = division;

  // 960 fills stay below the output cap, so a frame always completes one
  // batch. Rechecking all prior fill lengths is deliberately the hot operation.
  const fills = JSON.parse(await readFile(new URL("../../samples/kitten-n-0.27.4.bcmkn", import.meta.url), "utf8"));
  const actor = Object.values(fills.actors.actorsDict)[0];
  const position = (x, y) => block("self_move_to", {}, { x: number(x), y: number(y) });
  const triangle = chain(position(0, 0), block("pen_begin_path"), position(2, 0), position(0, 2),
    block("pen_close_path"), block("change_variables", { variable: "log" }, { value: number(1) }));
  fills.projectName = "NekoC performance fill output budget";
  fills.variables.variablesDict.log = {
    id: "log", name: "log", value: 0, type: "any", isGlobal: true,
    currentEntityId: actor.id, visible: false, position: { x: 0, y: 0 },
  };
  actor.nekoBlockJsonList = [chain(block("on_running_group_activated"), block("repeat_forever", {}, {}, {
    DO: block("warp", {}, {}, { DO: chain(block("clear_drawing"), block("self_pen_up"),
      block("set_fill_style", { color: "#336699" }),
      block("repeat_n_times", {}, { times: number(960) }, { DO: triangle })) }),
  }))];
  cases["kn-fill-heavy"] = fills;
  return cases;
}

const median = values => {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted.length ? sorted[Math.floor(sorted.length / 2)] : null;
};
const total = values => values.reduce((sum, value) => sum + value, 0);
export function phase(values) {
  const sorted = [...values].sort((a, b) => a - b);
  return { total_ms: total(values), median_ms: median(values),
    p95_ms: sorted.length ? sorted[Math.ceil(sorted.length * 0.95) - 1] : null };
}

export function validateSample(sample, input, options) {
  if (sample.schema !== "nekoc-performance-v1" || sample.runtime !== "nekoc" || sample.deterministic !== true
      || sample.input !== input || sample.seed !== 1 || sample.frames !== options.frames || sample.warmup !== options.warmup
      || !sample.final_state || typeof sample.final_state !== "object"
      || ![sample.instructions, sample.pen_lines, sample.active_frames].every(n => Number.isSafeInteger(n) && n >= 0)
      || sample.active_frames !== options.frames
      || !Array.isArray(sample.frame_ms) || sample.frame_ms.length !== options.frames
      || !Array.isArray(sample.warmup_ms) || sample.warmup_ms.length !== options.warmup
      || [...sample.frame_ms, ...sample.warmup_ms].some(n => !Number.isFinite(n) || n < 0)) {
    throw new Error("Invalid or inactive deterministic perf-bench sample");
  }
  // This is equality of the existing JSON oracle projection, not bit-preserving
  // Cell equality: JSON cannot distinguish all null/nonfinite/undefined values.
  return { instructions: sample.instructions, pen_lines: sample.pen_lines,
    active_frames: sample.active_frames, final_state: sample.final_state };
}

export function assertEquivalent(expected, actual, context = "samples") {
  if (!isDeepStrictEqual(expected, actual)) throw new Error(`${context} semantic mismatch`);
}

function summarize(samples) {
  const result = { median_import_ms: median(samples.map(s => s.import_ms)),
    median_start_ms: median(samples.map(s => s.start_ms)) };
  for (const [name, key] of [["measured", "frame_ms"], ["warmup", "warmup_ms"]]) {
    const stats = samples.map(sample => phase(sample[key]));
    result[name] = { median_total_ms: median(stats.map(s => s.total_ms)),
      median_frame_ms: median(stats.map(s => s.median_ms).filter(n => n !== null)),
      median_p95_frame_ms: median(stats.map(s => s.p95_ms).filter(n => n !== null)) };
  }
  return result;
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  if (!options) { console.log(usage); return; }
  const cases = await projects();
  for (const name of options.only) if (!Object.hasOwn(cases, name)) throw new Error(`Unknown case ${name}; choose ${Object.keys(cases).join(",")}`);
  const binaries = Object.fromEntries(await Promise.all(["before", "after"].map(async name => [name, {
    path: options[name], sha256: hash(await readFile(options[name])),
  }])));
  const inputDirectory = path.join(options.out, "inputs");
  const rawDirectory = path.join(options.out, "raw");
  await Promise.all([mkdir(inputDirectory, { recursive: true }), mkdir(rawDirectory, { recursive: true })]);
  const report = { schema: "nekoc-player-performance-ab-v1", created_at: new Date().toISOString(),
    host: { platform: process.platform, arch: process.arch, cpu: os.cpus()[0]?.model, node: process.version },
    options, binaries, scope: "Headless VM advance only; frame encoding, network and GPU are excluded. JSON oracle projection equality is checked before comparing timings.",
    order: "AB/BA alternating; each sample runs in a fresh process; virtual clock and seed 1; profiling disabled", results: [] };
  const save = () => writeFile(path.join(options.out, "results.json"), JSON.stringify(report, null, 2) + "\n");
  await save();
  const env = { ...process.env };
  delete env.NEKOC_JIT;
  delete env.NEKOC_JIT_TIMING;
  try {
    for (const [name, project] of Object.entries(cases)) {
      if (options.only.length && !options.only.includes(name)) continue;
      const input = path.join(inputDirectory, `${name}.${name.startsWith("kn-") ? "json" : "bcm"}`);
      const inputBytes = JSON.stringify(project, null, 2) + "\n";
      await writeFile(input, inputBytes);
      const inputSha256 = hash(inputBytes);
      for (const tier of ["jit", "interpreter"]) {
        const result = { name, tier, input, input_sha256: inputSha256, pairs: [] };
        report.results.push(result);
        const samples = { before: [], after: [] };
        let expected;
        for (let round = 0; round < options.rounds; round++) {
          const order = round % 2 ? ["after", "before"] : ["before", "after"];
          const pair = { round: round + 1, order };
          result.pairs.push(pair);
          for (const version of order) {
            if (hash(await readFile(input)) !== inputSha256) throw new Error(`Input changed: ${input}`);
            const args = [input, "--frames", String(options.frames), "--warmup", String(options.warmup),
              "--seed", "1", "--deterministic", ...(tier === "interpreter" ? ["--interpreter"] : [])];
            const raw = path.join(rawDirectory, `${name}-${tier}-${round + 1}-${version}.json`);
            const run = spawnSync(binaries[version].path, args, {
              cwd: root, env, encoding: "utf8", timeout: 120_000, maxBuffer: 64 * 1024 * 1024,
            });
            await writeFile(raw, run.stdout ?? "");
            if (run.stderr) await writeFile(raw.replace(/\.json$/, ".stderr.log"), run.stderr);
            if (run.error || run.status !== 0) throw new Error(`${name}/${tier}/${version}: ${run.error?.message ?? run.stderr ?? `exit ${run.status}`}`);
            if (hash(await readFile(input)) !== inputSha256) throw new Error(`Input changed during run: ${input}`);
            const sample = JSON.parse(run.stdout);
            const semantic = validateSample(sample, input, options);
            if (expected) assertEquivalent(expected, semantic, `${name}/${tier}/${version} round ${round + 1}; inspect ${raw}`);
            expected ??= semantic;
            samples[version].push(sample);
            pair[version] = { raw, semantic_sha256: hash(JSON.stringify(semantic)),
              measured: phase(sample.frame_ms), warmup: phase(sample.warmup_ms) };
            await save();
          }
          pair.equal = true;
          pair.speedup = pair.before.measured.total_ms / pair.after.measured.total_ms;
          await save();
        }
        result.equal = true;
        result.before = summarize(samples.before);
        result.after = summarize(samples.after);
        result.speedup = result.before.measured.median_total_ms / result.after.measured.median_total_ms;
        result.time_reduction_percent = (1 - 1 / result.speedup) * 100;
        await save();
        console.log(`${name} ${tier}: ${result.before.measured.median_total_ms.toFixed(3)} -> ${result.after.measured.median_total_ms.toFixed(3)} ms (${result.speedup.toFixed(3)}x); warmup ${result.before.warmup.median_total_ms.toFixed(3)} -> ${result.after.warmup.median_total_ms.toFixed(3)} ms`);
      }
    }
    for (const binary of Object.values(binaries)) if (hash(await readFile(binary.path)) !== binary.sha256) throw new Error(`Binary changed: ${binary.path}`);
    report.complete = true;
    await save();
  } catch (error) {
    report.complete = false;
    report.error = error.stack || String(error);
    await save();
    throw error;
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch(error => { console.error(error.stack || error); process.exitCode = 1; });
}
