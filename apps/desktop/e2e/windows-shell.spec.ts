import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

// The Windows Tauri shell runs decorations:false, so the title bar draws its
// own caption buttons (WindowControls). The harness default UA is pinned to
// Linux (playwright.config.ts), where the controls must not render — this
// spec forces a Windows webview UA to cover the Windows shell deliberately.
test.use({
  userAgent:
    'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/147.0.0.0 Safari/537.36',
});

test.describe('Windows shell title bar', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page);
  });

  test('caption buttons render flush right and invoke window ops', async ({ page }) => {
    await page.goto('/');
    const controls = page.locator('header').getByTestId('window-controls');
    await expect(controls).toBeVisible();
    const close = controls.getByRole('button', { name: 'Close window' });
    const closeBox = await close.boundingBox();
    const viewport = page.viewportSize();
    if (!closeBox || !viewport) throw new Error('Caption buttons were not measurable');
    // pr-0 on the Windows shell: Close sits flush with the window edge.
    expect(Math.abs(closeBox.x + closeBox.width - viewport.width)).toBeLessThanOrEqual(1);

    await controls.getByRole('button', { name: 'Minimize window' }).click();
    await close.click();
    // The click resolves before the async window op reaches the mock.
    await expect
      .poll(async () => (await getTauriCalls(page)).map((call) => call.cmd))
      .toEqual(expect.arrayContaining(['plugin:window|minimize', 'plugin:window|close']));
  });
});
