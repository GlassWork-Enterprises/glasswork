import { test, expect, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

/**
 * The user must be ASKED before GlassWork spends ~180 MB of their bandwidth.
 *
 * Charts are drawn by the same code that draws them on screen, which means a
 * real browser engine. GlassWork ships none: it downloads one pinned build,
 * once per machine, in the background, after the user allows it. The first
 * chart or PDF print that needs it asks (`consentNeeded`, once per launch);
 * nothing downloads until the user answers Download (PRIV-01). Before the
 * notice existed the only place the download surfaced was inside a tool
 * result an agent reads — a user on a tethered phone would have had no idea
 * where their data went.
 *
 * The unit test beside the hook
 * (`src/hooks/useChartRendererDownload.test.ts`) covers the WORDING. What it
 * cannot cover is whether the listener is actually mounted and reaches the
 * screen: a hook nobody calls passes every unit test it has. This drives the
 * whole chain — the real event name the Rust side emits on
 * (`app_runtime::CHROMIUM_DOWNLOAD_EVENT`), through the listener mounted in
 * `App.tsx`, to a toast a human can read.
 */

const EVENT = 'chromium:download';
const ALLOW = 'chromium_allow_download';

const allowCalls = async (page: Page) =>
  (await getTauriCalls(page)).filter((call) => call.cmd === ALLOW).length;

test.describe('chart renderer download notice', () => {
  test.beforeEach(async ({ page }) => {
    await installTauriMock(page);
    await bypassOnboarding(page);
  });

  test('asks before downloading, and starts the download only on Download', async ({ page }) => {
    await page.goto('/');
    await page.evaluate((event) => {
      (window as unknown as { __TAURI_MOCK_EMIT__?: (name: string, payload: unknown) => void })
        .__TAURI_MOCK_EMIT__?.(event, { phase: 'consentNeeded', revision: 1585606, approxMb: 180 });
    }, EVENT);

    // Shown on Workroom, the surface the app opens on, which suppresses
    // ordinary toasts.
    await expect(page.getByText('Download Chromium?')).toBeVisible();
    await expect(page.getByText(/180 MB download from Google/)).toBeVisible();
    await expect(page.getByText(/placeholders/i)).toBeVisible();
    expect(await allowCalls(page)).toBe(0);

    await page.getByRole('button', { name: 'Download', exact: true }).click();
    await expect.poll(() => allowCalls(page)).toBe(1);
    await expect(page.getByText('Download Chromium?')).toHaveCount(0);
  });

  test('Not now downloads nothing', async ({ page }) => {
    await page.goto('/');
    await page.evaluate((event) => {
      (window as unknown as { __TAURI_MOCK_EMIT__?: (name: string, payload: unknown) => void })
        .__TAURI_MOCK_EMIT__?.(event, { phase: 'consentNeeded', revision: 1585606, approxMb: 180 });
    }, EVENT);

    await page.getByRole('button', { name: 'Not now' }).click();
    await expect(page.getByText('Download Chromium?')).toHaveCount(0);
    expect(await allowCalls(page)).toBe(0);
  });

  test('announces the download, its size, and that work continues', async ({ page }) => {
    await page.goto('/');
    // Nothing on screen until a download actually starts — this must not be
    // a standing banner about a component most users already have.
    await expect(page.getByText(/Setting up chart rendering/i)).toHaveCount(0);

    await page.evaluate((event) => {
      (window as unknown as { __TAURI_MOCK_EMIT__?: (name: string, payload: unknown) => void })
        .__TAURI_MOCK_EMIT__?.(event, { phase: 'started', revision: 1585606, approxMb: 180 });
    }, EVENT);

    await expect(page.getByText(/Setting up chart rendering/i)).toBeVisible();
    // The size is the part that matters to someone on a metered connection.
    await expect(page.getByText(/180 MB/)).toBeVisible();
    // And that a placeholder chart meanwhile is expected, not a bug.
    await expect(page.getByText(/placeholders/i)).toBeVisible();
  });

  test('replaces the notice with confirmation rather than stacking both', async ({ page }) => {
    await page.goto('/');
    await page.evaluate((event) => {
      const emit = (window as unknown as {
        __TAURI_MOCK_EMIT__?: (name: string, payload: unknown) => void;
      }).__TAURI_MOCK_EMIT__;
      emit?.(event, { phase: 'started', revision: 1585606, approxMb: 180 });
    }, EVENT);
    await expect(page.getByText(/Setting up chart rendering/i)).toBeVisible();

    await page.evaluate((event) => {
      (window as unknown as { __TAURI_MOCK_EMIT__?: (name: string, payload: unknown) => void })
        .__TAURI_MOCK_EMIT__?.(event, { phase: 'ready', revision: 1585606, approxMb: 180 });
    }, EVENT);

    await expect(page.getByText(/Chart rendering ready/i)).toBeVisible();
    // Two toasts contradicting each other — "downloading" beside "ready" —
    // is the failure a shared toast id prevents.
    await expect(page.getByText(/Setting up chart rendering/i)).toHaveCount(0);
  });

  test('surfaces a failed download with its reason', async ({ page }) => {
    await page.goto('/');
    await page.evaluate((event) => {
      (window as unknown as { __TAURI_MOCK_EMIT__?: (name: string, payload: unknown) => void })
        .__TAURI_MOCK_EMIT__?.(event, {
          phase: 'failed',
          revision: 1585606,
          approxMb: 180,
          detail: 'connection reset by peer',
        });
    }, EVENT);

    await expect(page.getByText(/Chart rendering unavailable/i)).toBeVisible();
  });
});
