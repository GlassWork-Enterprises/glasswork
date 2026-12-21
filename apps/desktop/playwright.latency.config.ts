import { defineConfig, devices } from '@playwright/test';
import { baseBundleDist, baseBundleUrl, bundlePort } from './e2e-latency/support/bundles';

/**
 * The latency probes and gates (docs/latency.md): the PRODUCTION
 * bundle, built here and served by `vite preview`, in Chromium and in
 * Playwright's WebKit, one test at a time. A dev server would time
 * unminified modules and React's development build.
 *
 * Kept out of the default `e2e` run on purpose: its specs live in
 * `e2e-latency/`, which `playwright.config.ts` never reads.
 *
 * Playwright's WebKit is the engine family of the app's WKWebView, not its
 * revision, so its numbers rank changes; they do not predict the app's.
 *
 * `GLASSWORK_LATENCY_BASE_DIST` names another commit's built bundle. It is
 * served beside this one, and the paired gates time both in one run.
 */
const baseURL = `http://127.0.0.1:${bundlePort}`;
const preview = (port: number, outDir?: string) =>
  `./node_modules/.bin/vite preview ${outDir ? `--outDir ${JSON.stringify(outDir)} ` : ''}--host 127.0.0.1 --port ${port} --strictPort`;

export default defineConfig({
  testDir: './e2e-latency',
  globalSetup: './e2e-latency/support/documents.ts',
  fullyParallel: false,
  workers: 1,
  retries: 0,
  reporter: 'list',
  timeout: 120_000,
  use: { baseURL, trace: 'off', screenshot: 'off', video: 'off' },
  projects: [
    {
      name: 'chromium',
      use: {
        ...devices['Desktop Chrome'],
        // As playwright.config.ts: the descriptor's Windows UA would draw
        // the Windows caption buttons.
        userAgent: devices['Desktop Chrome'].userAgent.replace(/\(Windows[^)]*\)/, '(X11; Linux x86_64)'),
      },
    },
    { name: 'webkit', use: { ...devices['Desktop Safari'] } },
  ],
  webServer: [
    { command: `pnpm build && ${preview(bundlePort)}`, url: baseURL, reuseExistingServer: false, timeout: 600_000 },
    ...(baseBundleDist && baseBundleUrl
      ? [{ command: preview(bundlePort + 1, baseBundleDist), url: baseBundleUrl, reuseExistingServer: false, timeout: 60_000 }]
      : []),
  ],
});
