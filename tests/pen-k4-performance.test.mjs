import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { paintK4PenLines, drawK4PenLines } from '../web/pen-k4.js';

const source = execFileSync('git', ['show', '6265afbb258f9faeba4fd2e74e9ff6296bc5bdb0:web/pen-k4.js'], { encoding: 'utf8' });
const before = await import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);

function harness() {
  const trace = [], noop = () => {};
  const context = new Proxy({}, {
    get: (_, key) => (...args) => trace.push(['canvas', key, ...args]),
    set: (_, key, value) => { trace.push(['set', key, value]); return true; },
  });
  const canvas = new Proxy({ getContext: kind => { trace.push(['getContext', kind]); return context; } }, {
    set: (target, key, value) => { trace.push(['resize', key, value]); target[key] = value; return true; },
  });
  const gl = new Proxy({
    TEXTURE_2D: 'TEXTURE_2D', RGBA: 'RGBA', UNSIGNED_BYTE: 'UNSIGNED_BYTE',
    UNPACK_FLIP_Y_WEBGL: 'UNPACK_FLIP_Y_WEBGL', UNPACK_PREMULTIPLY_ALPHA_WEBGL: 'UNPACK_PREMULTIPLY_ALPHA_WEBGL',
    texImage2D: (...args) => trace.push(['texImage2D', ...args.map(arg => arg === canvas ? 'scratch-canvas' : arg)]),
    bindTexture: (...args) => trace.push(['bindTexture', ...args]),
    pixelStorei: (...args) => trace.push(['pixelStorei', ...args]),
  }, { get: (target, key) => target[key] ?? noop });
  const renderer = {
    gl, width: 320, height: 240, canvas: { width: 640, height: 360 }, k4PenCanvas: canvas,
    makeTexture: (...args) => { trace.push(['makeTexture', ...args]); return 'scratch-texture'; },
    drawTexture: (...args) => trace.push(['drawTexture', ...args]),
  };
  return { trace, context, renderer };
}

function random(seed) {
  let state = seed;
  return () => { state ^= state << 13; state ^= state >>> 17; state ^= state << 5; return (state >>> 0) / 0x1_0000_0000; };
}

function lines() {
  const next = random(0x2b8c07a5), values = [];
  const colors = [-0, 0, 1, .5, -1, 1 + Number.EPSILON, NaN, Infinity, -Infinity, 1 / 510, 1 / 255, 254.5 / 255];
  for (let i = 0; i < 256; i++) {
    const x = next() * 640 - 320, y = next() * 480 - 240;
    // Include transparent and degenerate lines, color runs with changing alpha,
    // offstage bounds, and zero-sized brushes without changing input values.
    values.push(x, y, i % 5 ? next() * 640 - 320 : x, i % 7 ? next() * 480 - 240 : y,
      i % 11 ? next() * 20 : 0,
      colors[Math.floor(i / 4) % colors.length], colors[Math.floor(i / 8) % colors.length], colors[Math.floor(i / 16) % colors.length],
      [0, .25, .5, 1][i % 4]);
  }
  return new Float32Array(values);
}

test('K4 direct reads and per-call color strings preserve the frozen Canvas trace for sliced and boundary inputs', () => {
  const input = lines(), saved = new Uint8Array(input.buffer).slice();
  for (let i = 0; i < 160; i++) {
    const start = i % 41, count = i % 47, a = harness(), b = harness();
    before.paintK4PenLines(a.context, input, start, count, 320, 240);
    paintK4PenLines(b.context, input, start, count, 320, 240);
    assert.deepEqual(b.trace, a.trace, `slice ${start}/${count}`);
    assert.equal(b.trace.filter(([kind, method]) => kind === 'canvas' && method === 'fill').length, count);
    assert.equal(b.trace.filter(([kind, method]) => kind === 'canvas' && method === 'stroke').length, count);
  }
  assert.deepEqual(new Uint8Array(input.buffer), saved);
});

test('K4 bounds, scratch uploads and final geometry match the frozen implementation across batches', () => {
  const input = lines(), a = harness(), b = harness();
  for (let i = 0; i < 96; i++) {
    const start = i % 61, count = i % 37;
    before.drawK4PenLines(a.renderer, input, start, count);
    drawK4PenLines(b.renderer, input, start, count);
    assert.deepEqual(b.trace, a.trace, `batch ${i}`);
    a.trace.length = 0; b.trace.length = 0;
  }
  for (const input of [new Float32Array(), new Float32Array([1e9, 1e9, 1e9, 1e9, 2, 1, 1, 1, 0])]) {
    const a = harness(), b = harness();
    before.drawK4PenLines(a.renderer, input, 0, input.length / 9);
    drawK4PenLines(b.renderer, input, 0, input.length / 9);
    assert.deepEqual(b.trace, a.trace);
    if (!input.length) assert.deepEqual(b.trace, []);
  }
});

test('K4 color reuse never skips Canvas assignments or retains context state across calls', () => {
  const a = harness(), b = harness(), input = new Float32Array([
    0, 0, 1, 1, 1, .5, .25, -0, 0,
    1, 1, 2, 2, 2, .5, .25, 0, .75,
    2, 2, 2, 2, 0, .5, .25, 0, 1,
  ]);
  for (let i = 0; i < 4; i++) {
    a.context.fillStyle = b.context.fillStyle = 'external-style';
    before.paintK4PenLines(a.context, input, i % 2, 2, 320, 240);
    paintK4PenLines(b.context, input, i % 2, 2, 320, 240);
  }
  assert.deepEqual(b.trace, a.trace);
  assert.equal(b.trace.filter(([kind, key]) => kind === 'set' && key === 'strokeStyle').length, 8);
});
