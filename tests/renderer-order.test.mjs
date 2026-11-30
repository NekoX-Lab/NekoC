import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { StageRenderer, visitDrawingStamps } from '../web/renderer.js';

// Keep the previous algorithm independent of the linear merge. Each stream's
// index is its stable order; a fill is strictly between its adjacent cursors.
function sortedReference(texts, images, fills) {
  const rank = (index, key) => fills.filter(fill => fill[key] <= index).length * 2;
  return [
    ...texts.map((stamp, i) => ({ stamp, kind: 0, rank: rank(i, 'before_text') })),
    ...images.map((stamp, i) => ({ stamp, kind: 1, rank: rank(i, 'before_image') })),
    ...fills.map((stamp, i) => ({ stamp, kind: 2, rank: i * 2 + 1 })),
  ].sort((a, b) => a.stamp.before_line - b.stamp.before_line || a.rank - b.rank);
}

function generator() {
  let state = 0xb34a71d9;
  const next = n => {
    state ^= state << 13; state ^= state >>> 17; state ^= state << 5;
    return (state >>> 0) % n;
  };
  return (counts, lineCount = 11) => {
    const lists = counts.map((count, kind) => Array.from({ length: count }, (_, i) => ({
      id: `${kind}/${i}`, before_line: next(lineCount + 1),
    })).sort((a, b) => a.before_line - b.before_line));
    const tc = lists[2].map(() => next(counts[0] + 1)).sort((a, b) => a - b);
    const ic = lists[2].map(() => next(counts[1] + 1)).sort((a, b) => a - b);
    lists[2].forEach((fill, i) => Object.assign(fill, {
      before_text: tc[i], before_image: ic[i], points: [[0, 0], [1, 0], [0, 1]], color: [1, 0, 0, .5],
    }));
    return lists;
  };
}

test('drawing merge preserves stable line/fill/text/image ordering and never decorates inputs', () => {
  const make = generator();
  const counts = [[0, 0, 0], [3, 0, 0], [0, 3, 0], [0, 0, 3], [1, 1, 1], [1024, 1024, 1024]];
  for (let i = 0; i < 2048; i++) counts.push([i % 17, (i * 7) % 19, (i * 13) % 23]);
  for (const sizes of counts) {
    const lists = make(sizes), snapshot = structuredClone(lists), actual = [];
    visitDrawingStamps(...lists, (stamp, kind) => actual.push({ stamp, kind }));
    assert.deepEqual(actual, sortedReference(...lists).map(({ stamp, kind }) => ({ stamp, kind })));
    actual.forEach(({ stamp, kind }) => assert.ok(lists[kind].includes(stamp)));
    assert.deepEqual(lists, snapshot);
  }
});

// Exercise apply itself against the immutable previous renderer. The same GL
// and drawing-method trace implies identical submission order, including zero
// line ranges and legacy flags, without relying on host pixels or wall time.
const previous = execFileSync('git', ['show', '6265afbb258f9faeba4fd2e74e9ff6296bc5bdb0:web/renderer.js'], { encoding: 'utf8' });
const baseline = previous.replace("'./pen-k4.js'", JSON.stringify(new URL('../web/pen-k4.js', import.meta.url).href));
const { StageRenderer: PreviousRenderer } = await import(`data:text/javascript;base64,${Buffer.from(baseline).toString('base64')}`);

function harness(Renderer) {
  const trace = [], noop = () => {};
  const gl = new Proxy({ clear: () => trace.push(['clear']) }, { get: (target, key) => target[key] ?? noop });
  const r = Object.assign(Object.create(Renderer.prototype), {
    gl, lost: false, sceneId: 's', sprites: [], spriteIndices: new Map(), penLayer: 0,
    canvas: { width: 320, height: 240 }, stats: {}, gpuQueries: [], bufferCapacity: 0,
    applyVideos: noop, collectGpuTimes: noop, render: noop,
    flushTextureBatch: () => trace.push(['flush']),
    drawLines: (start, count) => trace.push(['line', start, count]),
    drawTextStamp: stamp => trace.push(['text', stamp.id]),
    drawImageStamp: stamp => trace.push(['image', stamp.id]),
    drawPenFill: stamp => trace.push(['fill', stamp.id]),
  });
  return { r, trace };
}

test('apply submits exactly the previous drawing trace and frame statistics', () => {
  const make = generator(), lines = new Float32Array(11 * 9);
  for (let i = 0; i < 128; i++) {
    const [texts, images, fills] = make([i % 17, (i * 7) % 19, (i * 13) % 23]);
    // Preserve the old precedence for extra flags too; transport frames do not
    // normally carry these fields, but callers may hand apply a plain object.
    if (texts.length && i % 3 === 0) texts[0].image = true;
    if (texts.length && i % 7 === 0) texts[0].fill = true;
    if (images.length && i % 5 === 0) images[0].fill = true;
    if (images.length && i % 11 === 0) images[0].image = false;
    if (fills.length && i % 13 === 0) { fills[0].fill = false; fills[0].image = true; }
    const frame = { scene: 's', sprites: [], text_stamps: texts, image_stamps: images, pen_fills: fills, clear: i % 2 === 0 };
    const saved = structuredClone(frame), a = harness(PreviousRenderer), b = harness(StageRenderer);
    a.r.apply(frame, lines, false); b.r.apply(frame, lines, false);
    assert.deepEqual(b.trace, a.trace);
    const stats = ({ submitMs, ...rest }) => rest;
    assert.deepEqual(stats(b.r.stats), stats(a.r.stats));
    assert.deepEqual(frame, saved);
    assert.equal(b.r.k4PenLines, null);
  }
});

test('apply rejects invalid order and fill cursors before submitting drawing', () => {
  const make = generator();
  for (const mutate of [
    f => { f.text_stamps[0].before_line = -1; },
    f => { f.image_stamps[0].before_line = 12; },
    f => { f.pen_fills[0].before_text = 99; },
    f => { f.pen_fills[0].before_image = NaN; },
    f => { f.pen_fills[0].points[0][0] = Infinity; },
  ]) {
    const [texts, images, fills] = make([3, 3, 3]);
    const frame = { sprites: [], text_stamps: texts, image_stamps: images, pen_fills: fills };
    mutate(frame);
    const a = harness(PreviousRenderer), b = harness(StageRenderer), lines = new Float32Array(11 * 9);
    assert.throws(() => a.r.apply(frame, lines, false));
    assert.throws(() => b.r.apply(frame, lines, false));
    assert.deepEqual(a.trace, []); assert.deepEqual(b.trace, []);
  }
});

function penHarness(Renderer, kitten4) {
  const { r, trace } = harness(Renderer), canvasTrace = [];
  const noop = () => {};
  const gl = {
    ARRAY_BUFFER: 'ARRAY_BUFFER', DYNAMIC_DRAW: 'DYNAMIC_DRAW',
    bindBuffer: (...args) => trace.push(['bindBuffer', ...args]),
    bufferData: (...args) => trace.push(['bufferData', ...args]),
    bufferSubData: (target, offset, data) => trace.push(['bufferSubData', target, offset, Array.from(data)]),
  };
  const context = new Proxy({}, {
    get: (_, key) => (...args) => canvasTrace.push([key, ...args]),
    set: (_, key, value) => { canvasTrace.push([key, value]); return true; },
  });
  Object.assign(r, {
    kitten4, gl: new Proxy(gl, { get: (target, key) => target[key] ?? noop }),
    width: 320, height: 240, buffer: 'pen-buffer',
    k4PenCanvas: { getContext: () => context }, k4PenTexture: 'k4-pen-texture',
    drawLines: Renderer.prototype.drawLines,
    drawTexture: (...args) => canvasTrace.push(['drawTexture', ...args]),
  });
  return { r, trace, canvasTrace };
}

test('K4 retains its exact Canvas drawing input while omitting the unused GL line upload', () => {
  const lines = new Float32Array([0, 0, 20, 30, 2, 1, .5, 0, .5, 20, 30, 40, -10, 3, 0, .25, 1, .75]);
  const frame = { sprites: [] }, before = penHarness(PreviousRenderer, true), after = penHarness(StageRenderer, true);
  before.r.apply(frame, lines, false); after.r.apply(frame, lines, false);
  assert.deepEqual(after.canvasTrace, before.canvasTrace);
  assert.ok(after.canvasTrace.some(([kind]) => kind === 'stroke'));
  const uploads = trace => trace.filter(([kind]) => kind === 'bufferData' || kind === 'bufferSubData');
  assert.equal(uploads(before.trace).length, 2);
  assert.deepEqual(uploads(after.trace), []);
  assert.equal(after.r.bufferCapacity, 0);
  assert.equal(after.r.k4PenLines, null);
});

test('KN always uploads current lines after K4 switches and initializes a fresh buffer after context loss', () => {
  const lines = new Float32Array([0, 0, 20, 30, 2, 1, .5, 0, .5]), frame = { sprites: [] };
  const { r, trace } = penHarness(StageRenderer, false);
  const expectUpload = data => {
    const upload = trace.findIndex(([kind]) => kind === 'bufferSubData');
    assert.ok(upload > 0);
    assert.deepEqual(trace[0], ['bindBuffer', 'ARRAY_BUFFER', 'pen-buffer']);
    assert.deepEqual(trace[upload], ['bufferSubData', 'ARRAY_BUFFER', 0, Array.from(data)]);
    assert.equal(trace.filter(([kind]) => kind === 'bufferSubData').length, 1);
  };
  r.apply(frame, lines, false); expectUpload(lines);
  assert.ok(trace.some(([kind]) => kind === 'bufferData'));
  trace.length = 0; r.kitten4 = true;
  const changed = Float32Array.from(lines, n => n + 1);
  r.apply(frame, changed, false);
  assert.ok(!trace.some(([kind]) => kind === 'bufferData' || kind === 'bufferSubData'));
  trace.length = 0; r.kitten4 = false;
  r.apply(frame, changed, false); expectUpload(changed);
  assert.ok(!trace.some(([kind]) => kind === 'bufferData'));
  trace.length = 0; r.lost = true;
  r.apply(frame, lines, false); assert.deepEqual(trace, []);
  // Context loss currently requires a new renderer/load. A fresh KN renderer
  // starts with zero capacity and allocates/uploads its own current line data.
  const fresh = penHarness(StageRenderer, false);
  fresh.r.apply(frame, changed, false);
  assert.ok(fresh.trace.some(([kind]) => kind === 'bufferData'));
  assert.deepEqual(fresh.trace.find(([kind]) => kind === 'bufferSubData'),
    ['bufferSubData', 'ARRAY_BUFFER', 0, Array.from(changed)]);
});
