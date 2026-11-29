import {test as base, expect} from '@playwright/test';
import {spawn} from 'node:child_process';
import {setTimeout as delay} from 'node:timers/promises';
import path from 'node:path';
import {fileURLToPath} from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
const fixture = path.join(root, 'tests/fixtures/kitten4/visual-stamp.bcm');

const test = base.extend({
  backend: async ({}, use, testInfo) => {
    const bin = process.env.NEKOC_WEB_BIN || path.join(root, 'target/debug', process.platform === 'win32' ? 'web.exe' : 'web');
    // Let the OS choose a free port: there is no reserve/release race with other tests.
    const child = spawn(bin, [fixture, '--port', '0'], {cwd: root, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe']});
    let output = '', spawnError;
    const closed = new Promise(resolve => child.once('close', resolve));
    const started = new Promise((resolve, reject) => {
      child.once('error', error => {spawnError = error; reject(error);});
      child.once('exit', (code, signal) => reject(Error(`Web backend exited before startup (${code ?? signal})`)));
      child.stdout.on('data', data => {
        output += data;
        const origin = output.match(/NekoC Web Studio: (http:\/\/127\.0\.0\.1:\d+)\r?\n/)?.[1];
        if(origin) resolve(origin);
      });
      child.stderr.on('data', data => {output += data;});
    });
    try {
      const origin = await Promise.race([
        started,
        delay(15000, undefined, {ref: false}).then(() => {throw Error('Web backend did not announce a listening port');}),
      ]);
      await use(origin);
    } finally {
      // The directly spawned Rust server has no shell or child process tree.
      // Wait for actual exit before leaving the fixture, including test timeouts.
      const cleanupTimer = new AbortController();
      try {
        if(!spawnError && child.exitCode === null && child.signalCode === null) child.kill();
        await Promise.race([
          closed,
          delay(5000, undefined, {ref: false, signal: cleanupTimer.signal}).then(async () => {child.kill('SIGKILL'); await closed;}),
        ]);
      } finally {
        cleanupTimer.abort();
        await testInfo.attach('web-backend.log', {body: output + (spawnError ? `\n${spawnError.stack}` : ''), contentType: 'text/plain'});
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

test('real Rust player draws, sends input, resumes and recovers from import errors', async ({page, backend}, testInfo) => {
  const errors = [], sent = [];
  page.on('pageerror', error => errors.push(error.message));
  // Observe the real transport without replacing WebSocket, VM frames or renderer.
  page.on('websocket', socket => socket.on('framesent', ({payload}) => {
    if(typeof payload === 'string') sent.push(JSON.parse(payload));
  }));
  const ready = () => expect.poll(() => page.evaluate(() => window.nekoPlayDiagnostics?.().busy)).toBe(false);
  const advancing = previous => expect.poll(() => page.evaluate(() => window.nekoPlayDiagnostics().totalUpdates)).toBeGreaterThan(previous);

  try {
    await test.step('load and draw a VM-generated stamp', async () => {
      await page.goto(`${backend}/play`); await ready();
      await expect(page.locator('#toggle')).toBeEnabled();
      expect(await page.evaluate(() => window.nekoPlayDiagnostics().mode)).toBe('rust');
      expect(await inkPixels(page)).toBe(0);
      await page.locator('#toggle').click(); await advancing(0);
      await expect.poll(() => inkPixels(page)).toBeGreaterThan(50);
      await expect(page.locator('#stage')).toBeFocused();
    });

    await test.step('deliver keyboard input through the actual WebSocket', async () => {
      await page.keyboard.down('ArrowRight');
      await expect.poll(() => sent.some(frame => frame.events?.some(event => event.kind === 'key' && event.key === '39' && event.down))).toBe(true);
      await page.keyboard.up('ArrowRight');
      await expect.poll(() => sent.some(frame => frame.events?.some(event => event.kind === 'key' && event.key === '39' && !event.down))).toBe(true);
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

    await test.step('recover after a real backend import rejection', async () => {
      const rejected = page.waitForResponse(response => response.url() === `${backend}/api/import-player`);
      await page.locator('#file').setInputFiles({name: 'invalid.json', mimeType: 'application/json', buffer: Buffer.from('{}')});
      expect((await rejected).ok()).toBe(false);
      await ready(); await expect(page.locator('#import')).toBeEnabled();
      await expect(page.locator('#notice-text')).not.toBeEmpty();
      // A valid subsequent upload must reimport, create a new session and draw.
      await page.locator('#file').setInputFiles(fixture); await ready(); await advancing(0);
      await expect.poll(() => inkPixels(page)).toBeGreaterThan(50);
      expect(await page.evaluate(() => window.nekoPlayDiagnostics().running)).toBe(true);
    });
    expect(errors).toEqual([]);
  } finally {
    await testInfo.attach('page-errors.json', {body: JSON.stringify(errors, null, 2), contentType: 'application/json'});
  }
});
