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

  test('an update asks before it stops work, and can wait for it', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...UPDATER,
        'plugin:updater|check': newerVersion,
        keep_working_now: () => ({ runs: 1, programs: 0 }),
      },
    });
    await page.clock.install();
    await page.goto('/');
    const button = updateButton(page);
    const dialog = page.getByRole('dialog', { name: 'Update GlassWork?' });
    await button.click();
    await expect(dialog).toContainText('An agent is still working. Updating now stops it');
    await dialog.getByRole('button', { name: 'Cancel' }).click();
    await expect(dialog).toHaveCount(0);
    await expect(button).toHaveText('Update');

    await button.click();
    await dialog.getByRole('button', { name: 'Update when finished' }).click();
    await expect(button).toHaveText('Updating when finished');
    // A second click calls it off.
    await button.click();
    await expect(button).toHaveText('Update');

    await button.click();
    await dialog.getByRole('button', { name: 'Update when finished' }).click();
    await page.clock.runFor(30_000);
    expect(await calls(page, 'plugin:process|restart')).toBe(0);
    await mockTauriCommand(page, 'keep_working_now', () => ({ runs: 0, programs: 0 }));
    await page.clock.runFor(15_000);
    await expect.poll(() => calls(page, 'plugin:process|restart')).toBe(1);
  });

  test('an update keeps the draft and the queued message, and sends neither', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...UPDATER,
        'plugin:updater|check': newerVersion,
        keep_working_now: () => ({ runs: 1, programs: 0 }),
        // The file that outlives the app, for a page that is reloaded.
        unsent_save: ({ content }) => localStorage.setItem('e2e-unsent-file', String(content)),
        unsent_take: () => {
          const content = localStorage.getItem('e2e-unsent-file');
          localStorage.removeItem('e2e-unsent-file');
          return content;
        },
        list_projects: () => [
          {
            id: 'wp1',
            name: 'Website',
            workingDirectory: '/tmp/website',
            additionalDirectories: [],
            pinned: false,
            sortOrder: 0,
            collapsed: false,
            permissionLevel: 'standard',
            projectType: 'workroom',
            createdAt: '2026-01-01T00:00:00Z',
            lastActivityAt: '2026-01-01T00:00:00Z',
          },
        ],
        // The conversation the first page started, which the database keeps.
        list_sessions: () => !localStorage.getItem('e2e-restarted') ? [] : [
          {
            id: 'workroom-mock-session-1',
            name: 'Quarterly report',
            surface: 'workroom',
            sessionType: 'chat',
            workingDirectory: '/tmp/website',
            projectId: 'wp1',
            createdAt: '2026-01-01T00:00:00Z',
            lastActivityAt: '2026-01-01T00:00:00Z',
          },
        ],
        agent_start: () => null,
      },
    });
    await page.goto('/');
    const main = page.locator('main');
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    const saved = main.getByTestId('workroom-saved-messages');
    await page.locator('aside').first().getByRole('button', { name: /Website/i }).click();
    await textarea.fill('First task');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect.poll(() => calls(page, 'agent_start')).toBe(1);
    await textarea.fill('Then export a PDF');
    await textarea.press('Alt+Enter');
    await expect(main.getByTestId('workroom-run-queue')).toContainText('Then export a PDF');
    await textarea.fill('half a thou');

    await updateButton(page).click();
    await page.getByRole('button', { name: 'Update now' }).click();
    await expect.poll(() => calls(page, 'plugin:process|restart')).toBe(1);

    await page.evaluate(() => localStorage.setItem('e2e-restarted', '1'));
    await page.reload();
    await expect(textarea).toHaveValue('half a thou');
    await expect(saved).toContainText('Saved from before the update.');
    await expect(saved).toContainText('Then export a PDF');
    expect(await calls(page, 'agent_start')).toBe(0);

    // Sending would replace the text in the box, so that goes first.
    const send = saved.getByRole('button', { name: 'Send' });
    await expect(send).toBeDisabled();
    await textarea.fill('');
    await send.click();
    await expect.poll(() => calls(page, 'agent_start')).toBe(1);
    const start = (await getTauriCalls(page)).find((call) => call.cmd === 'agent_start');
    expect(JSON.stringify(start?.args)).toContain('Then export a PDF');
    await expect(saved).toHaveCount(0);
    await expect(textarea).toHaveValue('');
  });
});
