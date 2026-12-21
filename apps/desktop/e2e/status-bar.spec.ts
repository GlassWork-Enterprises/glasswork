import { test, expect } from '@playwright/test';
import { bypassOnboarding, installTauriMock } from './support/tauri-mock';

test.describe('App chrome', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page);
  });

  test('keeps the app version in Settings without a bottom status bar', async ({ page }) => {
    await page.goto('/');
    await expect(page.locator('header').getByAltText('GlassWork')).toBeVisible();
    await expect(page.locator('footer')).toHaveCount(0);
    await expect(page.getByText('No active session')).toHaveCount(0);

    await page.locator('header').getByRole('button', { name: /^Settings$/ }).click();
    await expect(page.getByText(/GlassWork v/i)).toBeVisible();
  });
});
