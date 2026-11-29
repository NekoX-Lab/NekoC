import {test as base, expect} from '@playwright/test';
import {access, readFile} from 'node:fs/promises';
import {createServer} from 'node:http';
import path from 'node:path';
import {fileURLToPath} from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
const fixture = path.join(root, 'tests/fixtures/kitten4/visual-stamp.bcm');
const inputFixture = path.join(root, 'tests/fixtures/input-kn.bcmkn');
const siteRoot = path.join(root, 'dist/pages');
const mime = {'.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.css': 'text/css', '.json': 'application/json', '.wasm': 'application/wasm', '.svg': 'image/svg+xml', '.png': 'image/png'};

const test = base.extend({
  site: async ({}, use, testInfo) => {
    // Exercise the shipped site and bindings produced by the existing WASM build.
    // Missing build output is a test failure, never a silent browser-test skip.
    for(const file of ['play/play.html', 'play/wasm-worker.js', 'play/wasm/nekoc_wasm_bg.wasm']) {
      await access(path.join(siteRoot, file)).catch(error => {
        throw Error(`Missing dist/pages/${file}; build the npm package and run tools/build-pages.mjs first`, {cause: error});
      });
    }
    const requests = [];
    const server = createServer(async (request, response) => {
      let pathname = request.url, status = 500;
      try {
        pathname = decodeURIComponent(new URL(request.url, 'http://localhost').pathname);
        const file = pathname === '/fixture.bcm' ? fixture : path.resolve(siteRoot, `.${pathname}`);
        const relative = path.relative(siteRoot, file);
        if(pathname !== '/fixture.bcm' && (relative.startsWith('..') || path.isAbsolute(relative))) {
          status = 403; response.writeHead(status).end(); return;
        }
        const bytes = await readFile(file);
        status = 200;
        response.writeHead(status, {'Content-Type': mime[path.extname(file)] || 'application/octet-stream', 'Content-Length': bytes.length});
        response.end(bytes);
      } catch(error) {
        status = error.code === 'ENOENT' || error.code === 'EISDIR' ? 404 : 500;
        response.writeHead(status).end(String(error.message));
      } finally {
        requests.push({path: pathname, status});
      }
    });
    try {
      // Let the OS choose a free port without reserve/release races.
      await new Promise((resolve, reject) => {
        server.once('error', reject);
        server.listen(0, '127.0.0.1', resolve);
      });
      await use({origin: `http://127.0.0.1:${server.address().port}`, requests});
    } finally {
      try {
        if(server.listening) await new Promise((resolve, reject) => {
          server.close(error => error ? reject(error) : resolve());
          server.closeAllConnections();
        });
      } finally {
        await testInfo.attach('static-server.json', {body: JSON.stringify(requests, null, 2), contentType: 'application/json'});
      }
    }
  },
});

// Read actual composited canvas pixels from a browser screenshot. The fixture's
// #204060 text appears only after the Rust VM executes its stamp instruction.
// Broad color ranges avoid platform-sensitive font or antialiasing snapshots.
async function inkPixels(page) {
  const png = await page.locator('#stage').screenshot();
  return page.evaluate(async data => {
    const image = new Image(); image.src = `data:image/png;base64,${data}`; await image.decode();
    const canvas = document.createElement('canvas'); canvas.width = image.width; canvas.height = image.height;
    const context = canvas.getContext('2d'); context.drawImage(image, 0, 0);
    const pixels = context.getImageData(0, 0, canvas.width, canvas.height).data;
    let ink = 0;
    for(let i = 0; i < pixels.length; i += 4) {
      const r = pixels[i], g = pixels[i + 1], b = pixels[i + 2];
      if(r < 80 && g > r + 10 && b > g + 10 && b < 160) ink++;
    }
    return ink;
  }, png.toString('base64'));
}

test('shipped WASM player draws, handles input, resumes and recovers from import errors', async ({page, site}, testInfo) => {
  const errors = [], workers = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('worker', worker => workers.push(worker.url()));
  const ready = () => expect.poll(() => page.evaluate(() => window.nekoPlayDiagnostics?.().busy)).toBe(false);
  const advancing = previous => expect.poll(() => page.evaluate(() => window.nekoPlayDiagnostics().totalUpdates)).toBeGreaterThan(previous);
  const variable = name => page.evaluate(async key => (await window.nekoPlaySnapshot()).variables[key], name);

  try {
    await test.step('load and draw a VM-generated stamp', async () => {
      await page.goto(`${site.origin}/play/play.html?src=/fixture.bcm`); await ready();
      await expect(page.locator('#toggle')).toBeEnabled();
      expect(await page.evaluate(() => window.nekoPlayDiagnostics().mode)).toBe('wasm');
      expect(workers).toEqual([`${site.origin}/play/wasm-worker.js`]);
      expect(site.requests).toContainEqual({path: '/play/wasm/nekoc_wasm_bg.wasm', status: 200});
      expect(await inkPixels(page)).toBe(0);
      await page.locator('#toggle').click(); await advancing(0);
      await expect.poll(() => inkPixels(page)).toBeGreaterThan(50);
      await expect(page.locator('#stage')).toBeFocused();
    });

    await test.step('deliver keyboard input through the Worker into WASM variables', async () => {
      await page.locator('#file').setInputFiles(inputFixture); await ready(); await advancing(0);
      await expect(page.locator('#stage')).toBeFocused();
      await expect.poll(() => variable('ready')).toBe(1);
      expect(await variable('a-down')).toBe(0); expect(await variable('a-up')).toBe(0);
      await page.keyboard.down('a');
      await expect.poll(() => variable('a-down')).toBeGreaterThan(0);
      await page.keyboard.up('a');
      await expect.poll(() => variable('a-up')).toBeGreaterThan(0);
    });

    await test.step('pause updates and resume the same session', async () => {
      await page.locator('#toggle').click();
      await expect.poll(() => page.evaluate(() => {
        const state = window.nekoPlayDiagnostics(); return !state.running && !state.pending;
      })).toBe(true);
      const paused = await page.evaluate(async () => {
        const before = window.nekoPlayDiagnostics().totalUpdates;
        for(let i = 0; i < 3; i++) await new Promise(requestAnimationFrame);
        return {before, after: window.nekoPlayDiagnostics().totalUpdates};
      });
      expect(paused.after).toBe(paused.before);
      await page.locator('#toggle').click(); await advancing(paused.after);
    });

    await test.step('recover after a real WASM import rejection', async () => {
      await page.locator('#file').setInputFiles({name: 'invalid.json', mimeType: 'application/json', buffer: Buffer.from('{}')});
      await ready(); await expect(page.locator('#import')).toBeEnabled();
      await expect(page.locator('#status')).toContainText('操作失败');
      await expect(page.locator('#notice-text')).not.toBeEmpty();
      // A valid subsequent upload must reimport, create a new session and draw.
      await page.locator('#file').setInputFiles(fixture); await ready(); await advancing(0);
      await expect.poll(() => inkPixels(page)).toBeGreaterThan(50);
      expect(await page.evaluate(() => window.nekoPlayDiagnostics().running)).toBe(true);
    });
    // Recovery must use the same actual Worker; there is no native HTTP backend.
    expect(workers).toEqual([`${site.origin}/play/wasm-worker.js`]);
    expect(site.requests.some(request => request.path.startsWith('/api/'))).toBe(false);
    expect(errors).toEqual([]);
  } finally {
    await testInfo.attach('page-errors.json', {body: JSON.stringify(errors, null, 2), contentType: 'application/json'});
  }
});
