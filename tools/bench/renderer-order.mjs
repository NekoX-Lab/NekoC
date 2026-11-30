// CPU-side apply/command merge benchmark. GL calls are stubbed; no GPU/FPS claim.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFile, writeFile, mkdir } from 'node:fs/promises';
import { performance } from 'node:perf_hooks';
import path from 'node:path';
import { StageRenderer } from '../../web/renderer.js';

const revision = '6265afbb258f9faeba4fd2e74e9ff6296bc5bdb0';
const source = execFileSync('git', ['show', `${revision}:web/renderer.js`], { encoding: 'utf8' });
const resolved = source.replace("'./pen-k4.js'", JSON.stringify(new URL('../../web/pen-k4.js', import.meta.url).href));
const { StageRenderer: Before } = await import(`data:text/javascript;base64,${Buffer.from(resolved).toString('base64')}`);
const options = { frames: 1000, rounds: 5, warmup: 200, out: 'dist/player-perf2/renderer-order.json' };
for (let i = 2; i < process.argv.length; i += 2) {
  const key = process.argv[i].slice(2), value = process.argv[i + 1];
  assert.ok(['frames', 'rounds', 'warmup', 'out'].includes(key) && value !== undefined, 'Invalid option');
  options[key] = key === 'out' ? value : Number(value);
}
for (const key of ['frames', 'rounds', 'warmup']) assert.ok(Number.isSafeInteger(options[key]) && options[key] >= (key === 'warmup' ? 0 : 1));

function harness(Renderer) {
  const noop = () => {}, gl = new Proxy({}, { get: () => noop });
  return Object.assign(Object.create(Renderer.prototype), {
    gl, lost: false, sceneId: 's', sprites: [], spriteIndices: new Map(), penLayer: 0,
    canvas: { width: 320, height: 240 }, stats: {}, gpuQueries: [], bufferCapacity: 0, checksum: 0,
    applyVideos: noop, collectGpuTimes: noop, render: noop, flushTextureBatch: noop,
    drawLines(start, count) { this.checksum = (Math.imul(this.checksum, 31) + start + count) | 0; },
    drawTextStamp(stamp) { this.checksum = (Math.imul(this.checksum, 31) + stamp.id + 1) | 0; },
    drawImageStamp(stamp) { this.checksum = (Math.imul(this.checksum, 31) + stamp.id + 2) | 0; },
    drawPenFill(stamp) { this.checksum = (Math.imul(this.checksum, 31) + stamp.id + 3) | 0; },
  });
}
function frame(textCount, imageCount, fillCount) {
  return { sprites: [],
    text_stamps: Array.from({ length: textCount }, (_, id) => ({ id, before_line: 0 })),
    image_stamps: Array.from({ length: imageCount }, (_, id) => ({ id, before_line: 0 })),
    pen_fills: Array.from({ length: fillCount }, (_, id) => ({ id, before_line: 0,
      before_text: Math.floor(id * textCount / fillCount), before_image: Math.floor(id * imageCount / fillCount),
      points: [[0, 0], [1, 0], [0, 1]], color: [1, 0, 0, .5],
    })),
  };
}
const cases = { empty: frame(0, 0, 0), text: frame(960, 0, 0), image: frame(0, 960, 0),
  fill: frame(0, 0, 960), mixed: frame(320, 320, 320), dense: frame(960, 960, 960) };
const sha = text => createHash('sha256').update(text).digest('hex');
const report = { schema: 'nekoc-drawing-order-perf-v1', options, node: process.version, before_revision: revision,
  before_source_sha256: sha(source.replaceAll('\r\n', '\n')),
  after_source_sha256: sha((await readFile(new URL('../../web/renderer.js', import.meta.url), 'utf8')).replaceAll('\r\n', '\n')),
  scope: 'StageRenderer.apply CPU submission with identical stub GL/draw methods. Includes validation/order/dispatch; excludes canvas rasterization, real GL, network and GPU. Checks ordered command checksum before timings.', cases: [] };
const lines = new Float32Array();
for (const [name, input] of Object.entries(cases)) {
  const row = { name, command_count: input.text_stamps.length + input.image_stamps.length + input.pen_fills.length, input_sha256: sha(JSON.stringify(input)), pairs: [] };
  const renderers = { before: harness(Before), after: harness(StageRenderer) };
  for (let i = 0; i < options.warmup; i++) for (const renderer of Object.values(renderers)) renderer.apply(input, lines, false);
  for (let round = 0; round < options.rounds; round++) {
    const pair = { order: round % 2 ? ['after', 'before'] : ['before', 'after'] };
    for (const version of pair.order) {
      const renderer = renderers[version]; renderer.checksum = 0;
      const start = performance.now();
      for (let i = 0; i < options.frames; i++) renderer.apply(input, lines, false);
      pair[version] = { total_ms: performance.now() - start, checksum: renderer.checksum };
    }
    assert.equal(pair.before.checksum, pair.after.checksum);
    row.pairs.push(pair);
  }
  const median = values => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];
  row.before_ms = median(row.pairs.map(p => p.before.total_ms));
  row.after_ms = median(row.pairs.map(p => p.after.total_ms));
  row.speedup = row.before_ms / row.after_ms;
  report.cases.push(row);
  console.log(`${name}: ${row.before_ms.toFixed(3)} -> ${row.after_ms.toFixed(3)} ms (${row.speedup.toFixed(3)}x)`);
}
await mkdir(path.dirname(path.resolve(options.out)), { recursive: true });
await writeFile(options.out, JSON.stringify(report, null, 2) + '\n');
