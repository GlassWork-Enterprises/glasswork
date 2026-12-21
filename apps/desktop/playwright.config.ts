import { defineConfig, devices } from '@playwright/test';

const ciChromeChannel = process.env.CI ? { channel: 'chrome' as const } : {};
const videoMode = process.env.CI ? 'off' : 'retain-on-failure';
const externalBaseUrl = process.env.GLASSWORK_E2E_BASE_URL;
const baseUrl = externalBaseUrl ?? 'http://localhost:1420';

/**
 * Playwright config for the GlassWork web layer.
 *
 * We test against the Vite dev server (`pnpm dev`) in headless Chromium
 * with Tauri commands mocked at the boundary. This catches React-layer
 * regressions deterministically on every push without the Tauri shell
 * setup that `tauri-driver` requires.
 *
 * Tauri-shell-specific behavior (native dialogs, drag-drop file paths)
 * is out of scope for this harness and would be added later via
 * `tauri-driver` if alpha users hit issues.
 */
export default defineConfig({
  testDir: './e2e',
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 2 : 0,
  workers: process.env.CI ? 1 : undefined,
  reporter: process.env.CI ? [['list'], ['html', { open: 'never' }]] : 'list',
  use: {
    baseURL: baseUrl,
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
    video: videoMode,
  },
  projects: [
    {
      name: 'chromium',
      use: {
        ...devices['Desktop Chrome'],
        ...ciChromeChannel,
        // The Desktop Chrome descriptor pins a Windows UA on every host.
        // Combined with the Tauri mock's __TAURI_INTERNALS__ that flips
        // isWindowsShell, so the app draws the Windows caption buttons in
        // every run. Pin the platform token to Linux so the harness
        // exercises the neutral shell (no macOS inset, no WindowControls)
        // on all hosts; shell-specific specs force their own UA per test.
        userAgent: devices['Desktop Chrome'].userAgent.replace(
          /\(Windows[^)]*\)/,
          '(X11; Linux x86_64)'
        ),
      },
    },
  ],
  webServer: externalBaseUrl
    ? undefined
    : {
        command: 'pnpm dev',
        env: { GLASSWORK_SOURCE_DIALOG_FIXTURES: '1' },
        url: baseUrl,
        reuseExistingServer: !process.env.CI,
        timeout: 120_000,
      },
});
