// Smoke tests of the critical journeys against the real server, on a
// desktop in Chromium and Firefox. Everything the server decides is tested
// in Rust; these only prove the pages and their scripts work.
//
//   cargo build && cd e2e && npm ci && npx playwright test
//
// The Firefox project runs where Firefox is installed (CI installs it; set
// E2E_BROWSERS=chromium to leave them out).
import { defineConfig, devices } from '@playwright/test';
import { baseURL } from './support/env.ts';

const browsers = (process.env.E2E_BROWSERS ?? 'chromium,firefox').split(',');
const desk = { viewport: { width: 1440, height: 900 } };

const projects = [
  { name: 'chromium', browser: 'chromium', use: { ...devices['Desktop Chrome'], ...desk } },
  { name: 'firefox', browser: 'firefox', use: { ...devices['Desktop Firefox'], ...desk } },
];

export default defineConfig({
  testDir: './tests',
  timeout: 30_000,
  expect: { timeout: 5_000 },
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 1 : 0,
  workers: process.env.CI ? 4 : undefined,
  reporter: process.env.CI ? [['list'], ['html', { open: 'never' }], ['github']] : [['list']],
  use: {
    baseURL,
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
    timezoneId: 'Europe/Berlin',
    locale: 'en-US',
  },
  projects: projects
    .filter((p) => browsers.includes(p.browser))
    .map(({ name, use }) => ({ name, use })),
  webServer: {
    command: 'node support/serve.ts',
    url: `${baseURL}/healthz`,
    reuseExistingServer: false,
    stdout: 'pipe',
    stderr: 'pipe',
    timeout: 60_000,
  },
});
