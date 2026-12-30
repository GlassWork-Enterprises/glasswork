import { expect, test, type Page } from '@playwright/test';
import type { Terminal } from '@xterm/xterm';
import { getTauriCalls, installTauriMock } from './support/tauri-mock';

type Reconnect = { cols: number; rows: number; scrollbackLines: number };
type TerminalWindow = Window & {
  __TAURI_MOCK_CALLS__: Array<{ cmd: string; args: { output: { onmessage: (message: ArrayBuffer) => void } } }>;
  terminal: Terminal;
};

const calls = async (page: Page, cmd: string) =>
  (await getTauriCalls(page)).filter((call) => call.cmd === cmd).map((call) => call.args);

/** Opens a terminal and returns how it asked for its shell. */
async function openTerminal(page: Page, snapshot?: string): Promise<Reconnect> {
  await installTauriMock(page);
  if (snapshot) {
    await page.addInitScript((snapshot) => {
      Object.assign(window, { __TAURI_MOCK_PTY_SNAPSHOT__: snapshot });
    }, snapshot);
  }
  await page.goto('/');
  await page.getByRole('button', { name: /Open work tools and capabilities/i }).click();
  await page.getByText('Open terminal', { exact: true }).click();
  await expect.poll(async () => (await calls(page, 'pty_reconnect')).length).toBe(1);
  await page.evaluate(async () => {
    const store = '/src/stores/terminalStore.ts';
    const { useTerminalStore } = await import(/* @vite-ignore */ store);
    const [instance] = useTerminalStore.getState().terminals.values();
    (window as unknown as TerminalWindow).terminal = instance.terminal;
  });
  return (await calls(page, 'pty_reconnect'))[0].request as Reconnect;
}

const receive = (page: Page, text: string) => page.evaluate((text) => {
  const { __TAURI_MOCK_CALLS__: made } = window as unknown as TerminalWindow;
  const { output } = made.find((call) => call.cmd === 'pty_reconnect')!.args;
  output.onmessage(new TextEncoder().encode(text).buffer as ArrayBuffer);
}, text);

const terminalState = (page: Page) => page.evaluate(async () => {
  const store = '/src/stores/terminalStore.ts';
  const { useTerminalStore } = await import(/* @vite-ignore */ store);
  const { terminal } = window as unknown as TerminalWindow;
  const { fontSize, cursorBlink, scrollback } = terminal.options;
  return {
    same: [...useTerminalStore.getState().terminals.values()].every((one) => one.terminal === terminal),
    firstLine: terminal.buffer.active.getLine(0)?.translateToString(true),
    cols: terminal.cols,
    fontSize, cursorBlink, scrollback,
  };
});

test('a changed setting reaches the terminal on screen and keeps its contents', async ({ page }) => {
  const { cols, scrollbackLines } = await openTerminal(page);
  expect(scrollbackLines).toBe(10_000);
  await receive(page, 'still here');
  await expect.poll(async () => (await terminalState(page)).firstLine).toBe('still here');

  await page.evaluate(async () => {
    const store = '/src/stores/settingsStore.ts';
    const { useSettingsStore } = await import(/* @vite-ignore */ store);
    const { settings } = useSettingsStore.getState();
    const terminal = { ...settings.terminal, fontSize: 28, cursorBlink: false, scrollback: 500 };
    useSettingsStore.setState({ settings: { ...settings, terminal, theme: 'light' } });
  });
  await expect.poll(() => terminalState(page)).toMatchObject({
    same: true, firstLine: 'still here', fontSize: 28, cursorBlink: false, scrollback: 500,
  });
  // Larger letters: fewer columns, which the shell hears about.
  const narrower = (await terminalState(page)).cols;
  expect(narrower).toBeLessThan(cols);
  await expect.poll(async () => (await calls(page, 'pty_resize')).at(-1)?.cols).toBe(narrower);
  expect(await calls(page, 'pty_reconnect')).toHaveLength(1);
  expect(await calls(page, 'pty_detach')).toHaveLength(0);
});

test('the first message loads at its own size and types nothing', async ({ page }) => {
  const { cols } = await openTerminal(page);
  await page.locator('.xterm-helper-textarea').focus();
  await page.setViewportSize({ width: 900, height: 700 });
  // Long enough for the resize to have reached the terminal.
  await page.waitForTimeout(400);
  expect((await terminalState(page)).cols).toBe(cols);

  // Turning focus reports on makes xterm.js send one.
  await receive(page, 'restored\x1b[?1004h');
  await expect.poll(async () => (await terminalState(page)).cols).toBeLessThan(cols);
  expect(await calls(page, 'pty_write')).toEqual([]);

  await receive(page, '\x1b[5n');
  await expect.poll(async () => (await calls(page, 'pty_write')).map((call) => call.data)).toEqual(['\x1b[0n']);
});

test('a reconnect restores existing output before live bytes', async ({ page }) => {
  await openTerminal(page, 'previous');
  await expect.poll(async () => (await terminalState(page)).firstLine).toBe('previous');
  await receive(page, ' output');
  await expect.poll(async () => (await terminalState(page)).firstLine).toBe('previous output');
  await expect(page.locator('.xterm-accessibility')).toHaveCount(1);
});
