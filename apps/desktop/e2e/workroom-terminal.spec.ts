import { test, expect, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

type ModeLabel = 'Work mode' | 'Plan mode' | 'Code mode' | 'Grounded Research';

const drawer = (page: Page) => page.getByTestId('workroom-terminal-drawer');
const composer = (page: Page) => page.locator('main').getByRole('textbox', { name: /Ask anything/i });

async function chooseMode(page: Page, label: ModeLabel) {
  await page.locator('main').getByRole('button', { name: /^Agent mode:/ }).click();
  await page.getByRole('menuitem', { name: label }).click();
  await expect(page.locator('main').getByRole('button', { name: `Agent mode: ${label}` })).toBeVisible();
}

async function openTools(page: Page) {
  await page.getByRole('button', { name: /Open work tools and capabilities/i }).click();
  await expect(page.getByText('Attach files', { exact: true })).toBeVisible();
}

async function openTerminal(page: Page) {
  await openTools(page);
  await page.getByText('Open terminal', { exact: true }).click();
  await expect(drawer(page)).toBeVisible();
  await expect.poll(async () => (await callsTo(page, 'pty_reconnect')).length).toBeGreaterThan(0);
}

async function callsTo(page: Page, cmd: string) {
  return (await getTauriCalls(page)).filter((call) => call.cmd === cmd);
}

/** Writes to the one live terminal through its store, so these tests do not
 *  depend on how shell output travels from the backend. */
async function writeToTerminal(page: Page, text: string) {
  await page.evaluate(async (value) => {
    const path = '/src/stores/terminalStore.ts';
    const { useTerminalStore } = await import(/* @vite-ignore */ path);
    const [instance] = [...useTerminalStore.getState().terminals.values()];
    await new Promise<void>((resolve) => instance.terminal.write(value, resolve));
  }, text);
}

async function terminalState(page: Page) {
  return page.evaluate(async () => {
    const path = '/src/stores/terminalStore.ts';
    const { useTerminalStore } = await import(/* @vite-ignore */ path);
    return [...useTerminalStore.getState().terminals.entries()].map(([sessionId, { terminal }]) => ({
      sessionId,
      cols: terminal.cols,
      firstLine: terminal.buffer.active.getLine(0)?.translateToString(true),
    }));
  });
}

test.describe('Workroom terminal belongs to Code mode', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page);
  });

  test('"Open terminal" shows in Code mode only', async ({ page }) => {
    await page.goto('/');
    for (const label of ['Work mode', 'Plan mode', 'Grounded Research', 'Code mode'] as const) {
      await chooseMode(page, label);
      await openTools(page);
      await expect(page.getByText('Open terminal', { exact: true })).toHaveCount(label === 'Code mode' ? 1 : 0);
      await page.keyboard.press('Escape');
    }
  });

  test('leaving Code mode hides the terminal and returning finds the same shell', async ({ page }) => {
    await page.goto('/');
    await chooseMode(page, 'Code mode');
    await openTerminal(page);
    await writeToTerminal(page, 'the dev server is still listening on its usual port');
    const before = await terminalState(page);
    expect(before).toHaveLength(1);
    const attaches = (await callsTo(page, 'pty_reconnect')).length;

    for (const label of ['Work mode', 'Plan mode', 'Grounded Research'] as const) {
      await chooseMode(page, label);
      await expect(drawer(page)).toBeHidden();
      // Outlast the terminal's 150 ms resize debounce.
      await page.waitForTimeout(250);
      // Mounted, with its text and its width.
      expect(await terminalState(page)).toEqual(before);
    }

    await chooseMode(page, 'Code mode');
    await expect(drawer(page)).toBeVisible();
    await page.waitForTimeout(250);
    expect(await terminalState(page)).toEqual(before);
    expect(await callsTo(page, 'pty_reconnect')).toHaveLength(attaches);
    expect(await callsTo(page, 'delete_session')).toHaveLength(0);
    for (const { args } of await callsTo(page, 'pty_resize')) {
      const size = (args.request ?? args) as { cols: number };
      expect(size.cols).toBe(before[0].cols);
    }
  });

  test('a minimized terminal stays minimized when Code mode returns', async ({ page }) => {
    await page.goto('/');
    await chooseMode(page, 'Code mode');
    await openTerminal(page);
    await writeToTerminal(page, 'kept');
    await drawer(page).getByTitle(/Minimize/i).click();
    await expect(drawer(page)).toBeHidden();
    await chooseMode(page, 'Work mode');
    await chooseMode(page, 'Code mode');
    await expect(composer(page)).toBeVisible();
    await expect(drawer(page)).toBeHidden();

    await openTools(page);
    await page.getByText('Open terminal', { exact: true }).click();
    await expect(drawer(page)).toBeVisible();
    expect((await terminalState(page))[0].firstLine).toBe('kept');
  });

  test('switching between a Code thread and a Work thread shows and hides the terminal', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_sessions: () => ['code', 'work'].map((mode, index) => ({
          id: `${mode}-thread`, name: `Saved ${mode} thread`,
          sessionType: 'chat', surface: 'workroom', workingDirectory: '/tmp/threads',
          provider: { type: 'openai', model: 'gpt-4o-mini', apiKeyId: 'openai' },
          status: 'idle', starred: false, projectId: null, sortOrder: index, pinned: false,
          createdAt: '2026-08-01T00:00:00Z', lastActivityAt: '2026-08-01T00:00:00Z',
        })),
        conversation_ensure_thread: ({ request }) => ({
          id: request.threadId, title: request.title, projectId: null,
          mode: request.threadId === 'code-thread' ? 'code' : 'work', pinned: false, sortOrder: 0,
          createdAt: '2026-08-01T00:00:00Z', updatedAt: '2026-08-01T00:00:00Z',
        }),
        conversation_load_transcript: () => [],
      },
    });
    await page.goto('/');
    const section = page.getByTestId('sidebar-unassigned-threads');
    await section.getByRole('button', { name: /Other threads/ }).click();
    const thread = (mode: string) =>
      section.getByTestId('sidebar-unassigned-thread').filter({ hasText: `Saved ${mode} thread` });

    await thread('code').click();
    await expect(page.locator('main').getByRole('button', { name: 'Agent mode: Code mode' })).toBeVisible();
    await openTerminal(page);
    const before = await terminalState(page);
    const attaches = (await callsTo(page, 'pty_reconnect')).length;

    await thread('work').click();
    await expect(drawer(page)).toBeHidden();
    await thread('code').click();
    await expect(drawer(page)).toBeVisible();
    // Reappearing must not take the keyboard: a task typed next is not for the shell.
    await page.waitForTimeout(100);
    expect(await drawer(page).evaluate((node) => node.contains(document.activeElement))).toBe(false);
    expect(await terminalState(page)).toEqual(before);
    expect(await callsTo(page, 'pty_reconnect')).toHaveLength(attaches);
    expect(await callsTo(page, 'delete_session')).toHaveLength(0);
  });
});
