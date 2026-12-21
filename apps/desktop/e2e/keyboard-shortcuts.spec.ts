import { test, expect } from '@playwright/test';
import { bypassOnboarding, installTauriMock } from './support/tauri-mock';

test.describe('Keyboard shortcuts', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page);
  });

  test('Cmd+/Ctrl+1 keeps Workroom active and removed tab shortcuts are ignored', async ({ page }) => {
    await page.goto('/');
    // Top-level navigation now exposes Workroom only; modes live inside the
    // Workroom composer.

    await page.keyboard.press('Control+2');
    await expect(
      page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i })
    ).toBeVisible();

    await page.keyboard.press('Control+1');
    await expect(
      page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i })
    ).toBeVisible();
  });
});
