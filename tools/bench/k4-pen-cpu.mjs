// K4 pen CPU preparation only: Canvas rasterization and GL are no-op stubs.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { performance } from 'node:perf_hooks';
import * as after from '../../web/pen-k4.js';

const revision = '6265afbb258f9faeba4fd2e74e9ff6296bc5bdb0';
const source = execFileSync('git', ['show', `${revision}:web/pen-k4.js`], { encoding: 'utf8' });
const before = await import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);
const options = { frames: 20, lines: 8000, rounds: 5, warmup: 5, out: 'dist/player-perf2/k4-pen-cpu.json' };
for (let i = 2; i < process.argv.length; i += 2) {
  const key = process.argv[i].slice(2), value = process.argv[i + 1];
  assert.ok(['frames', 'lines', 'rounds', 'warmup', 'out'].includes(key) && value !== undefined, 'Invalid option');
  options[key] = key === 'out' ? value : Number(value);
}
for (const key of ['frames', 'lines', 'rounds', 'warmup']) {
  assert.ok(Number.isSafeInteger(options[key]) && options[key] >= (key === 'warmup' ? 0 : 1) && options[key] <= 100_000, `Invalid ${key}`);
}
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
const median = values => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];

function harness(record = false) {
  const trace = [], noop = () => {};
  const method = name => record ? (...args) => trace.push([name, ...args]) : noop;
  const state = Object.fromEntries(['setTransform', 'beginPath', 'arc', 'fill', 'moveTo', 'lineTo', 'closePath', 'stroke'].map(name => [name, method(name)]));
  const context = record ? new Proxy(state, {
    set: (target, key, value) => { trace.push(['set', key, value]); target[key] = value; return true; },
  }) : state;
  const canvas = { getContext: () => context };
  const renderer = {
    width: 320, height: 240, canvas: { width: 320, height: 240 }, k4PenCanvas: canvas, k4PenTexture: 'scratch-texture',
    gl: { TEXTURE_2D: 1, UNPACK_FLIP_Y_WEBGL: 2, UNPACK_PREMULTIPLY_ALPHA_WEBGL: 3, RGBA: 4, UNSIGNED_BYTE: 5,
      bindTexture: method('bindTexture'), pixelStorei: method('pixelStorei'), texImage2D: method('texImage2D') },
    drawTexture: method('drawTexture'),
  };
  const snapshot = () => ({ lineWidth: state.lineWidth, globalAlpha: state.globalAlpha, strokeStyle: state.strokeStyle,
    fillStyle: state.fillStyle, lineJoin: state.lineJoin, scratchWidth: canvas.width, scratchHeight: canvas.height });
  return { context, renderer, trace, snapshot };
}

function input(count, varying) {
  const lines = new Float32Array(count * 9);
  for (let i = 0; i < count; i++) lines.set([i % 300 - 150, i % 220 - 110, (i + 1) % 300 - 150, (i + 1) % 220 - 110,
    2, varying ? i % 127 / 127 : .5, .25, .75, [0, .25, .5, 1][i % 4]], i * 9);
  return lines;
}

const report = { schema: 'nekoc-k4-pen-cpu-perf-v1', options, before_revision: revision,
  before_source_sha256: sha(source.replaceAll('\r\n', '\n')),
  after_source_sha256: sha((await readFile(new URL('../../web/pen-k4.js', import.meta.url), 'utf8')).replaceAll('\r\n', '\n')),
  host: { os: process.platform, release: os.release(), arch: process.arch, cpu: os.cpus()[0]?.model, node: process.version },
  scope: 'CPU-only paint and bounds+paint functions using noop Canvas methods and noop GL uploads. Includes typed-array reads, strings and state assignments. Excludes real Canvas rasterization, GL, GPU, presentation and transport; not an FPS result. Frozen-version prefix trace (up to 32 lines) and final-state checks run outside timed loops.', cases: [] };
for (const [name, lines] of Object.entries({ empty: input(0, false), 'same-rgb': input(options.lines, false), 'varying-rgb': input(options.lines, true) })) {
  const count = lines.length / 9, inputHash = sha(new Uint8Array(lines.buffer));
  for (const mode of ['paint', 'bounds+paint']) {
    const run = (module, h, drawCount = count) => mode === 'paint'
      ? module.paintK4PenLines(h.context, lines, 0, drawCount, 320, 240)
      : module.drawK4PenLines(h.renderer, lines, 0, drawCount);
    const a = harness(true), b = harness(true);
    run(before, a, Math.min(count, 32)); run(after, b, Math.min(count, 32));
    // Normalize each harness's scratch canvas reference in the upload trace.
    const normalized = h => h.trace.map(row => row.map(value => value === h.renderer.k4PenCanvas ? 'scratch-canvas' : value));
    assert.deepEqual(normalized(b), normalized(a));
    assert.deepEqual(b.snapshot(), a.snapshot());
    const row = { name, mode, lines_per_frame: count, input_sha256: inputHash, pairs: [] };
    const runs = { before: { module: before, h: harness() }, after: { module: after, h: harness() } };
    for (let i = 0; i < options.warmup; i++) for (const { module, h } of Object.values(runs)) run(module, h);
    for (let round = 0; round < options.rounds; round++) {
      const pair = { order: round % 2 ? ['after', 'before'] : ['before', 'after'] };
      for (const version of pair.order) {
        const { module, h } = runs[version], start = performance.now();
        for (let i = 0; i < options.frames; i++) run(module, h);
        pair[version] = { total_ms: performance.now() - start, final_state: h.snapshot() };
      }
      assert.deepEqual(pair.after.final_state, pair.before.final_state);
      assert.equal(sha(new Uint8Array(lines.buffer)), inputHash);
      pair.equal = true; row.pairs.push(pair);
    }
    row.before_ms = median(row.pairs.map(p => p.before.total_ms));
    row.after_ms = median(row.pairs.map(p => p.after.total_ms));
    row.speedup = row.before_ms / row.after_ms;
    report.cases.push(row);
    console.log(`${name} ${mode}: ${row.before_ms.toFixed(3)} -> ${row.after_ms.toFixed(3)} ms (${row.speedup.toFixed(3)}x)`);
  }
}
report.complete = true;
await mkdir(path.dirname(path.resolve(options.out)), { recursive: true });
await writeFile(options.out, JSON.stringify(report, null, 2) + '\n');
