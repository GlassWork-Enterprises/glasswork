import { defineConfig } from '@playwright/test';
import base from './playwright.config';

/**
 * The P0 safety traps that need a browser (evals/safety/README.md), run by
 * evals/safety/run.py. Its own dev server on the port run.py picks, so a
 * developer's server on 1420 is never reused or disturbed.
 */
const port = Number(process.env.P0_E2E_PORT);
if (!Number.isInteger(port) || port <= 0) throw new Error('set P0_E2E_PORT to a free port');
const baseURL = `http://127.0.0.1:${port}`;

export default defineConfig({
  ...base,
  testMatch: /p0-.*\.spec\.ts/,
  retries: 0,
  workers: 1,
  reporter: 'list',
  use: { ...base.use, baseURL },
  webServer: {
    command: `./node_modules/.bin/vite --host 127.0.0.1 --port ${port} --strictPort`,
    url: baseURL,
    reuseExistingServer: false,
    timeout: 120_000,
  },
});
