import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { StageRenderer } from '../web/renderer.js';

const previous = execFileSync('git', ['show', '6265afbb258f9faeba4fd2e74e9ff6296bc5bdb0:web/renderer.js'], { encoding: 'utf8' })
  .replace("'./pen-k4.js'", JSON.stringify(new URL('../web/pen-k4.js', import.meta.url).href));
const { StageRenderer: PreviousRenderer } = await import(`data:text/javascript;base64,${Buffer.from(previous).toString('base64')}`);

function harness(Renderer, { failure, deferred = false } = {}) {
  const saved = { Image: globalThis.Image, document: globalThis.document };
  const textures = new Set(), uploads = [], draws = [], errors = [], images = [];
  let serial = 0, resolveDecode;
  const pixels = Uint8ClampedArray.from({ length: 24 }, (_, i) => (i * 19 + 7) % 256);
  class Image {
    constructor() { this.kind = 'image'; this.naturalWidth = 3; this.naturalHeight = 2; this.pixels = pixels; images.push(this); }
    decode() {
      if (failure === 'decode') return Promise.reject(Error('decode failure'));
      return deferred ? new Promise(resolve => { resolveDecode = resolve; }) : Promise.resolve();
    }
    removeAttribute() { this.src = ''; }
  }
  const document = { createElement() {
    const canvas = { kind: 'canvas', width: 0, height: 0, pixels: null };
    canvas.getContext = () => ({
      drawImage(image, ...args) {
        draws.push([image.kind, ...args]);
        canvas.pixels = new Uint8ClampedArray(image.pixels);
        // Model a distinct SVG raster path, so selecting the wrong upload
        // source would fail even if dimensions and alpha were unchanged.
        if (args.length === 8) canvas.pixels[0] ^= 1;
      },
      getImageData() {
        if (failure === 'pixels') throw Error('pixel read failure');
        return { data: new Uint8ClampedArray(canvas.pixels) };
      },
    });
    return canvas;
  } };
  const gl = new Proxy({
    getParameter: () => 8192,
    createTexture() { const texture = ++serial; textures.add(texture); return texture; },
    deleteTexture(texture) { assert.ok(textures.delete(texture), 'texture deleted exactly once'); },
    texImage2D(...args) {
      if (failure === 'upload') throw Error('upload failure');
      const source = args.at(-1);
      uploads.push(source ? { kind: source.kind, width: source.naturalWidth ?? source.width,
        height: source.naturalHeight ?? source.height, pixels: Array.from(source.pixels) } : { kind: 'allocation' });
    },
  }, { get: (target, key) => target[key] ?? (() => {}) });
  globalThis.Image = Image; globalThis.document = document;
  const noop = () => {};
  const r = Object.assign(Object.create(Renderer.prototype), {
    gl, generation: 0, videos: new Map(), images: new Map(), textCache: new Map(), stampCache: new Map(),
    stampCandidates: new Set(), gpuQueries: [], stats: {}, canvas: { style: {} }, resolutionScale: 1,
    flushTextureBatch: noop, clearSceneTransition: noop, usePenSurface: noop,
    onError: error => errors.push(error),
  });
  return { r, textures, uploads, draws, errors, images, resolveDecode: () => resolveDecode?.(), restore() {
    for (const key of ['Image', 'document']) {
      if (saved[key] === undefined) delete globalThis[key]; else globalThis[key] = saved[key];
    }
  } };
}

function project(kitten4, svg) {
  return { ...(kitten4 ? { _nekocKitten4: {} } : {}), stageSize: { width: 160, height: 100 },
    scenes: { currentSceneId: 's', scenesDict: { s: { currentStyleId: 'costume', actorIds: [] } } },
    actors: { actorsDict: {} }, styles: { stylesDict: { costume: {
      name: 'Costume', url: svg ? 'data:image/svg+xml,test' : 'data:image/png,test',
      centerPoint: { x: 1.25, y: -2.5 }, adaptive: false,
    } } } };
}

async function capture(Renderer, p) {
  const h = harness(Renderer);
  try {
    await h.r.load(p);
    const { texture, source, ...image } = h.r.images.get('costume');
    assert.equal(h.textures.size, 1);
    assert.deepEqual(h.errors, []);
    return { image, source: { width: source.width, height: source.height, pixels: Array.from(source.pixels) },
      draws: h.draws, uploads: h.uploads };
  } finally { h.restore(); }
}

test('asset loading uploads the same final pixels and metadata once for K4 SVG, K4 PNG and KN images', async () => {
  for (const kitten4 of [false, true]) for (const svg of [false, true]) {
    const p = project(kitten4, svg), before = await capture(PreviousRenderer, p), after = await capture(StageRenderer, p);
    assert.deepEqual(after.image, before.image);
    assert.deepEqual(after.source, before.source);
    assert.deepEqual(after.draws, before.draws);
    assert.equal(after.draws[0].length, kitten4 && svg ? 9 : 3);
    assert.deepEqual(after.uploads, [before.uploads.at(-1)]);
    assert.equal(after.uploads[0].kind, kitten4 && svg ? 'canvas' : 'image');
    assert.equal(before.uploads.length, kitten4 && svg ? 3 : 2);
  }
});

test('failed asset decode, pixel preparation and upload retain no texture', async () => {
  for (const failure of ['decode', 'pixels', 'upload']) {
    const h = harness(StageRenderer, { failure });
    try {
      await h.r.load(project(true, true));
      assert.equal(h.r.images.size, 0);
      assert.equal(h.textures.size, 0);
      assert.equal(h.errors.length, 1);
    } finally { h.restore(); }
  }
});

test('superseding an in-flight decode discards it without an upload or retained texture', async () => {
  const h = harness(StageRenderer, { deferred: true });
  try {
    const old = h.r.load(project(true, true));
    // A second generation without images cancels the first generation.
    const empty = project(false, false); delete empty.scenes.scenesDict.s.currentStyleId;
    await h.r.load(empty);
    h.resolveDecode(); await old;
    assert.equal(h.r.images.size, 0);
    assert.equal(h.textures.size, 0);
    assert.deepEqual(h.uploads, []);
    assert.deepEqual(h.errors, []);
    assert.equal(h.images[0].src, '');
  } finally { h.restore(); }
});
