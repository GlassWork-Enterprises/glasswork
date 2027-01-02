import { test, expect, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock, mockTauriCommand } from './support/tauri-mock';

// Self-contained: the mock runs handlers by source inside the page.
const newerVersion = () => ({ rid: 1, currentVersion: '0.0.1', version: '9.9.9', rawJson: {} });
const UPDATER = {
  'plugin:updater|check': () => null,
  'plugin:updater|download_and_install': () => null,
  'plugin:process|restart': () => null,
};
const updateButton = (page: Page) => page.locator('header').getByTestId('update-relaunch-button');
const calls = async (page: Page, cmd: string) =>
  (await getTauriCalls(page)).filter((call) => call.cmd === cmd).length;

test.describe('App updates', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
  });

  test('GlassWork Dev identifies itself and never offers production updates', async ({ page }) => {
    await page.addInitScript(() => Object.defineProperty(window, '__GLASSWORK_DEV__', { value: true }));
    await installTauriMock(page, { defaults: { ...UPDATER, 'plugin:updater|check': newerVersion } });
    await page.goto('/');
    await page.locator('header').getByRole('button', { name: 'Settings', exact: true }).click();
    await expect(page.getByText('GlassWork Dev · Updates disabled')).toBeVisible();
    await expect(page.getByRole('button', { name: 'Check for updates' })).toHaveCount(0);
    await expect(updateButton(page)).toHaveCount(0);
    expect(await calls(page, 'plugin:updater|check')).toBe(0);
  });

  test('an update found at launch lights up the title bar button, which relaunches', async ({ page }) => {
    await installTauriMock(page, { defaults: { ...UPDATER, 'plugin:updater|check': newerVersion } });
    await page.goto('/');
    const button = updateButton(page);
    await expect(button).toBeVisible();
    await expect(button).toContainText('Update');
    expect(await calls(page, 'plugin:updater|download_and_install')).toBe(1);
    expect(await calls(page, 'plugin:process|restart')).toBe(0);

    await button.hover();
    await expect(page.getByRole('tooltip')).toContainText('GlassWork 9.9.9 is ready. Relaunch to use it.');
    await button.click();
    await expect.poll(() => calls(page, 'plugin:process|restart')).toBe(1);
  });

  test('Settings checks on demand and says what it found', async ({ page }) => {
    await installTauriMock(page, { defaults: UPDATER });
    await page.goto('/');
    await page.locator('header').getByRole('button', { name: 'Settings', exact: true }).click();
    await expect(page.getByText('Up to date')).toBeVisible();
    await expect(updateButton(page)).toHaveCount(0);

    await mockTauriCommand(page, 'plugin:updater|check', () => {
      throw new Error('offline');
    });
    await page.getByRole('button', { name: 'Check for updates' }).click();
    await expect(page.getByText('Could not get updates')).toBeVisible();

    await mockTauriCommand(page, 'plugin:updater|check', newerVersion);
    await page.getByRole('button', { name: 'Check for updates' }).click();
    await expect(page.getByText('9.9.9 is ready')).toBeVisible();
    await page.getByRole('button', { name: 'Relaunch to update' }).click();
    await expect.poll(() => calls(page, 'plugin:process|restart')).toBe(1);
  });
});
