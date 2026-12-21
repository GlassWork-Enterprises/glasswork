import { defineConfig, devices } from '@playwright/test';

const port = 1439;
export default defineConfig({
  testDir: './tests/browser',
  timeout: 45000,
  fullyParallel: false,
  use: {
    ...devices['Desktop Chrome'],
    baseURL: `http://127.0.0.1:${port}`,
    viewport: { width: 1400, height: 1400 },
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
  },
  // Never reuse a server already on the port: it may serve another tree.
  webServer: {
    command: `node ./node_modules/vite/bin/vite.js --host 127.0.0.1 --port ${port} --strictPort`,
    url: `http://127.0.0.1:${port}/tests/browser/`,
    reuseExistingServer: false,
  },
});
