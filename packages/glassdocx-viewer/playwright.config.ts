import { defineConfig, devices } from '@playwright/test';
// A lane or CI job that shares the machine picks its own port.
const port = process.env.GLASSDOCX_VIEWER_PORT ?? '1438';
// Reusing a server already on the port is opt-in: whatever answers there may
// be another checkout's harness, and its specs would pass against that code.
const reuseExistingServer = process.env.GLASSDOCX_VIEWER_REUSE === '1';
export default defineConfig({
  testDir: './tests/browser',
  timeout: 45000,
  fullyParallel: false,
  use: { baseURL: `http://127.0.0.1:${port}`, trace: 'retain-on-failure', screenshot: 'only-on-failure' },
  // Playwright's own WebKit build: the same engine family as WKWebView but a
  // different revision from the system WebKit GlassWork's webview runs. A
  // machine without it passes --project=chromium.
  projects: [
    { name: 'chromium', use: { ...devices['Desktop Chrome'] } },
    { name: 'webkit', use: { ...devices['Desktop Safari'] } },
  ],
  webServer: { command: `pnpm exec vite --host 127.0.0.1 --port ${port} --strictPort`, url: `http://127.0.0.1:${port}/tests/browser/`, reuseExistingServer },
});
