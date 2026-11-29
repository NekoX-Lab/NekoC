import {defineConfig} from '@playwright/test';

export default defineConfig({
  testDir: './tests/browser',
  testMatch: 'player-smoke.spec.mjs',
  fullyParallel: false,
  workers: 1,
  retries: 0,
  forbidOnly: !!process.env.CI,
  timeout: 60000,
  expect: {timeout: 10000},
  outputDir: 'dist/browser-smoke/results',
  reporter: [['list'], ['html', {outputFolder: 'dist/browser-smoke/report', open: 'never'}]],
  use: {
    browserName: 'chromium',
    headless: true,
    viewport: {width: 1024, height: 768},
    locale: 'zh-CN',
    actionTimeout: 10000,
    navigationTimeout: 15000,
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
    launchOptions: {args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader']},
  },
});
