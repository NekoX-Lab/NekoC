import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { StageRenderer, softMeshUVAt } from '../web/renderer.js';

const frozen = execFileSync('git', ['show', '6265afbb258f9faeba4fd2e74e9ff6296bc5bdb0:web/renderer.js'], { encoding: 'utf8' });
const resolved = frozen.replace("'./pen-k4.js'", JSON.stringify(new URL('../web/pen-k4.js', import.meta.url).href));
const { StageRenderer: Before, softMeshUVAt: beforeUVAt } = await import(`data:text/javascript;base64,${Buffer.from(resolved).toString('base64')}`);

function renderer(Renderer) {
  const events = [], noop = () => {};
  let id = 0;
  const gl = new Proxy({
    getShaderParameter: () => true, getProgramParameter: () => true,
    createShader: () => ++id, createProgram: () => ++id, createBuffer: () => ++id, createVertexArray: () => ++id,
    bindTexture: (_target, texture) => events.push(['texture', texture]),
    bufferSubData: (_target, offset, data) => events.push(['upload', offset, [...new Uint32Array(data.buffer, data.byteOffset, data.length)]]),
    drawArraysInstanced: (_mode, _start, _vertices, count) => events.push(['draw', count]),
  }, { get: (target, key) => key in target ? target[key] : noop });
  return { r: Object.assign(Object.create(Renderer.prototype), {
    gl, uniform: {}, width: 320, height: 240, stats: { drawCalls: 0 }, textureBatchActive: true,
  }), events };
}

test('quad packing preserves every f32 bit and full-batch/texture flush order', () => {
  const a = renderer(Before), b = renderer(StageRenderer);
  const values = [0, -0, .5, -1.25, 1e30, Number.MIN_VALUE, Infinity, -Infinity, NaN];
  for (let i = 0; i < 2077; i++) {
    const texture = i < 1026 ? 'a' : i < 2057 ? 'b' : 'c';
    const value = index => values[(i + index) % values.length];
    const tint = [value(5), value(6), value(7), value(8)];
    for (const { r } of [a, b]) r.queueTexture(texture, value(0), value(1), value(2), value(3), value(4), tint);
  }
  a.r.flushTextureBatch(); b.r.flushTextureBatch();
  assert.deepEqual(b.events, a.events);
  assert.deepEqual(b.events.filter(([kind]) => kind === 'draw').map(([, count]) => count), [1024, 2, 1024, 7, 20]);
  assert.equal(b.r.textureBatch.count, 0);
  assert.equal(b.r.stats.drawCalls, a.r.stats.drawCalls);
  assert.deepEqual(new Uint32Array(b.r.textureBatch.data.buffer), new Uint32Array(a.r.textureBatch.data.buffer));
});

test('texture dimension limits are queried once per renderer context and reset for a different context', () => {
  const context = limit => ({ MAX_TEXTURE_SIZE: 17, queries: 0,
    getParameter(key) { assert.equal(key, this.MAX_TEXTURE_SIZE); this.queries++; return limit; } });
  const gl = context(4096), r = Object.assign(Object.create(StageRenderer.prototype), { gl });
  for (let i = 0; i < 128; i++) assert.equal(r.textureLimit(), 4096);
  assert.equal(gl.queries, 1);
  const next = context(2048); r.gl = next;
  assert.equal(r.textureLimit(), 2048); assert.equal(r.textureLimit(), 2048); assert.equal(next.queries, 1);
  const fresh = Object.assign(Object.create(StageRenderer.prototype), { gl });
  assert.equal(fresh.textureLimit(), 4096); assert.equal(gl.queries, 2);
});

test('soft mesh direct vertex lookup matches the frozen barycentric result for 8192 queries', () => {
  let state = 0x12345678;
  const next = () => { state ^= state << 13; state ^= state >>> 17; state ^= state << 5; return (state >>> 0) / 4294967296; };
  const image = { width: 16, height: 16, alpha: Uint8Array.from({ length: 256 }, (_, i) => i % 5 ? 255 : 0) };
  for (let group = 0; group < 128; group++) {
    const mesh = { vertices: Array.from({ length: 24 }, () => [next() * 100 - 50, next() * 100 - 50, next(), next()]),
      triangles: Array.from({ length: 32 }, () => [Math.floor(next() * 24), Math.floor(next() * 24), Math.floor(next() * 24)]) };
    mesh.triangles.push([0, 0, 1]);
    for (let query = 0; query < 64; query++) {
      const x = next() * 120 - 60, y = next() * 120 - 60;
      assert.deepEqual(softMeshUVAt(mesh, x, y, image), beforeUVAt(mesh, x, y, image));
    }
  }
});
