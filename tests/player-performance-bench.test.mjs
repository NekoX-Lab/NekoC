import assert from "node:assert/strict";
import path from "node:path";
import test from "node:test";
import { fixtures } from "../tools/bench/fixtures.mjs";
import { assertEquivalent, parseArgs, phase, projects, validateSample } from "../tools/bench/player-performance.mjs";

const required = ["--before", "before.exe", "--after", "after.exe", "--out", "dist/player-performance-test"];

test("player performance CLI accepts bounded AB options and rejects malformed counts", () => {
  const defaults = parseArgs(required);
  assert.equal(defaults.before, path.resolve("before.exe"));
  assert.deepEqual([defaults.rounds, defaults.frames, defaults.warmup, defaults.only], [5, 120, 30, []]);
  assert.deepEqual(parseArgs([...required, "--only", "decimal-division,kn-fill-heavy", "--warmup", "0"]).only,
    ["decimal-division", "kn-fill-heavy"]);
  assert.equal(parseArgs(["--help"]), null);
  for (const args of [[], ["--before"], [...required, "--rounds", "0"], [...required, "--frames", "NaN"],
    [...required, "--frames", "100000", "--warmup", "1"], [...required, "--warmup", "-1"],
    [...required, "--rounds", "101"], [...required, "--only", "numeric,"], [...required, "--unknown", "1"]]) {
    assert.throws(() => parseArgs(args));
  }
});

test("timing summaries retain sample order, warmup totals and nearest-rank p95", () => {
  const values = [4, 1, 3, 2];
  assert.deepEqual(phase(values), { total_ms: 10, median_ms: 3, p95_ms: 4 });
  assert.deepEqual(values, [4, 1, 3, 2]);
  assert.deepEqual(phase([]), { total_ms: 0, median_ms: null, p95_ms: null });
});

function sample() {
  return { schema: "nekoc-performance-v1", runtime: "nekoc", deterministic: true,
    input: "probe.bcm", seed: 1, frames: 2, warmup: 1, instructions: 100, pen_lines: 9,
    active_frames: 2, final_state: { variables: { score: 10 }, entities: { actor: { x: 3 } } },
    frame_ms: [1, 2], warmup_ms: [5], import_ms: 20, start_ms: 1, peak_rss_bytes: 1234 };
}

test("paired measurements require matching work and full JSON state before timing ratios", () => {
  const expected = validateSample(sample(), "probe.bcm", { frames: 2, warmup: 1 });
  const faster = sample();
  faster.frame_ms = [0.1, 0.2];
  faster.import_ms = 1;
  faster.peak_rss_bytes = 9999;
  assert.doesNotThrow(() => assertEquivalent(expected, validateSample(faster, "probe.bcm", { frames: 2, warmup: 1 })));
  for (const mutate of [s => { s.instructions++; }, s => { s.pen_lines++; },
    s => { s.final_state.variables.score++; }, s => { s.final_state.entities.actor.x++; }]) {
    const different = sample();
    mutate(different);
    assert.throws(() => assertEquivalent(expected, validateSample(different, "probe.bcm", { frames: 2, warmup: 1 })), /semantic mismatch/);
  }
  for (const mutate of [s => { s.active_frames = 0; }, s => { s.frames = 1; }, s => { s.seed = 2; },
    s => { s.frame_ms.pop(); }, s => { s.warmup_ms[0] = NaN; }, s => { s.deterministic = false; },
    s => { delete s.final_state; }, s => { s.input = "other.bcm"; }]) {
    const invalid = sample();
    mutate(invalid);
    assert.throws(() => validateSample(invalid, "probe.bcm", { frames: 2, warmup: 1 }), /Invalid or inactive/);
  }
});

test("player probes keep the original workloads and use a directly importable recursive definition", async () => {
  const cases = await projects();
  assert.deepEqual(cases, await projects());
  assert.deepEqual(Object.keys(cases), ["numeric", "list", "string", "clones", "broadcast", "recursion", "pen", "decimal-division", "kn-fill-heavy"]);
  const originals = await fixtures();
  for (const name of ["numeric", "list", "string", "clones", "broadcast", "pen"]) assert.deepEqual(cases[name], originals[name]);
  const blocks = Object.values(Object.values(cases.recursion.theatre.actors)[0].block_data_json.blocks);
  const definition = blocks.find(node => node.type === "procedures_defnoreturn");
  assert.equal(definition.fields.NAME, "recur");
  assert.equal(definition.mutation, "<mutation></mutation>");
  assert.ok(blocks.filter(node => node.type === "procedures_2_callnoreturn").every(node => node.fields.NAME === "recur"));
  const division = Object.values(Object.values(cases["decimal-division"].theatre.actors)[0].block_data_json.blocks);
  assert.ok(division.some(node => node.type === "math_arithmetic" && node.fields.OP === "DIVIDE"));
  const actor = Object.values(cases["kn-fill-heavy"].actors.actorsDict)[0];
  const forever = actor.nekoBlockJsonList[0].next;
  assert.equal(forever.type, "repeat_forever");
  const warp = forever.statements.DO;
  assert.equal(warp.type, "warp");
  const repeat = warp.statements.DO.next.next.next;
  assert.equal(repeat.type, "repeat_n_times");
  assert.equal(Number(repeat.inputs.times.fields.NUM), 960);
  const triangle = repeat.statements.DO;
  assert.equal(triangle.next.type, "pen_begin_path");
  assert.equal(triangle.next.next.next.next.type, "pen_close_path");
  assert.equal(triangle.next.next.next.next.next.fields.variable, "log");
});
