import { expect, test, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock, type CommandHandler } from './support/tauri-mock';
import { mockDefaults } from './support/workbench-window-fixtures';

const alpha = 'tabs-e2e-alpha';
const beta = 'tabs-e2e-beta';
const editor = 'workbench-' + alpha;
const tabs = (page: Page) => page.locator('header').getByTestId('workbench-title-tab');
const tab = (page: Page, id: string) => page.locator(`header [data-session-id="${id}"]`);

type Host = typeof window & {
  __TAURI_INTERNALS__: { metadata: { currentWindow: { label: string } } };
  __TAURI_MOCK_OVERRIDE__: (cmd: string, fn: CommandHandler) => void;
  __TAURI_MOCK_EMIT__: (event: string, data: unknown) => void;
};

// Give two actual webviews independent stores. Only native window geometry,
// window commands and the targeted Tauri event transport are simulated.
async function openPage(page: Page, label: string) {
  await bypassOnboarding(page);
  await installTauriMock(page, { defaults: mockDefaults() });
  await page.addInitScript(({ label, editor, alpha, beta }) => {
    const host = window as Host;
    host.__TAURI_INTERNALS__.metadata.currentWindow.label = label;
    if (label === 'main' && !localStorage.getItem('glasswork.workbenchTabs')) {
      localStorage.setItem('glasswork.workbenchTabs', JSON.stringify({
        state: { tabIds: [alpha, beta, 'tabs-e2e-gamma'] }, version: 0,
      }));
    }
    const bus = new BroadcastChannel('test-window-events');
    bus.onmessage = ({ data }) => {
      if (data.target.label === label) host.__TAURI_MOCK_EMIT__(data.event, data.payload);
    };
    const mock = host.__TAURI_MOCK_OVERRIDE__;
    mock('plugin:event|emit_to', (args) => bus.postMessage(args));
    mock('plugin:window|get_all_windows', () => ['main', editor]);
    for (const name of ['show', 'unminimize', 'set_focus', 'set_title']) {
      mock('plugin:window|' + name, () => null);
    }
    mock('workbench_open_window', () => null);
    mock('workbench_close_window', () => null);
    mock('workbench_tab_drag_targets', () => [
      { label: editor, x: 0, y: 120, width: innerWidth, height: innerHeight, scale: 1 },
    ]);
  }, { label, editor, alpha, beta });
  await page.goto('/');
}

async function groupTabs(main: Page) {
  await openPage(main, 'main');
  await tab(main, alpha).hover();
  await tab(main, alpha).locator('[data-tab-action=detach]').click();
  await expect(tabs(main)).toHaveCount(2);
  const child = await main.context().newPage();
  await openPage(child, editor);
  await expect(tabs(child)).toHaveText(['Alpha Model.xlsx']);
  const a = await tab(child, alpha).boundingBox();
  const b = await tab(main, beta).boundingBox();
  if (!a || !b) throw new Error('Missing tab geometry');
  await main.bringToFront();
  await main.mouse.move(b.x + 30, b.y + 15);
  await main.mouse.down();
  // The source is in front. It exposes the covered strip even before the
  // pointer reaches a valid slot, then reflects the insertion marker.
  await main.mouse.move(a.x + 20, 240, { steps: 8 });
  const band = main.getByTestId('workbench-window-target');
  await expect(band).toHaveText('Alpha Model.xlsx');
  await expect(child.getByTestId('workbench-drop-marker')).toBeHidden();
  await main.mouse.move(a.x + 20, 120 + a.y + 15, { steps: 10 });
  await expect(child.getByTestId('workbench-drop-marker')).toBeVisible();
  await expect(band.locator('div')).toBeVisible();
  await main.mouse.up();
  await expect(band).toBeHidden();
  await expect(tabs(child)).toHaveText(['Beta Model.xlsx', 'Alpha Model.xlsx']);
  await expect(tabs(child).first()).toHaveAttribute('aria-pressed', 'true');
  await expect(tabs(main)).toHaveText(['Gamma Consolidated Forecast Model.xlsx']);
  expect((await getTauriCalls(main)).filter((call) => call.cmd === 'workbench_open_window')).toHaveLength(1);
  return child;
}

test('a second tab joins an existing window and the first tab can leave and detach again', async ({ page }) => {
  const child = await groupTabs(page);
  await tabs(child).last().click();
  await expect(tabs(child).last()).toHaveAttribute('aria-pressed', 'true');
  // Reopening an inactive document must target its containing window,
  // including when the document did not create that window.
  await page.evaluate((id) => (window as Host).__TAURI_MOCK_EMIT__('workbench:show-session', id), beta);
  await expect(tabs(child).first()).toHaveAttribute('aria-pressed', 'true');
  expect((await getTauriCalls(page)).filter((c) => c.cmd === 'workbench_open_window').at(-1)?.args.request)
    .toEqual({ sessionId: beta, windowId: alpha });
  await tabs(child).last().click();
  await expect(tabs(child).last()).toHaveAttribute('aria-pressed', 'true');
  await child.getByRole('button', { name: 'Return to Workbench' }).click();
  await expect(tabs(child)).toHaveText(['Beta Model.xlsx']);
  await expect(tabs(child)).toHaveAttribute('aria-pressed', 'true');
  await expect(tabs(page)).toHaveText(['Alpha Model.xlsx', 'Gamma Consolidated Forecast Model.xlsx']);
  expect((await getTauriCalls(child)).some((c) => c.cmd === 'workbench_close_window')).toBe(false);

  await tab(page, alpha).hover();
  await tab(page, alpha).locator('[data-tab-action=detach]').click();
  await expect(tabs(page)).toHaveCount(1);
  const request = (await getTauriCalls(page)).filter((c) => c.cmd === 'workbench_open_window').at(-1)?.args.request;
  expect(request).toMatchObject({ sessionId: alpha, windowId: expect.any(String) });
  expect((request as { windowId: string }).windowId).not.toBe(alpha);
  await expect(tabs(child)).toHaveText(['Beta Model.xlsx']);
});

test('closing a background tab leaves its sibling active and the main strip unchanged', async ({ page }) => {
  const child = await groupTabs(page);
  await tab(child, alpha).hover();
  await tab(child, alpha).locator('[data-tab-action=close]').click();
  await expect(tabs(child)).toHaveText(['Beta Model.xlsx']);
  await expect(tabs(child)).toHaveAttribute('aria-pressed', 'true');
  await expect(tabs(page)).toHaveText(['Gamma Consolidated Forecast Model.xlsx']);
  expect((await getTauriCalls(child)).some((c) => c.cmd === 'workbench_close_window')).toBe(false);
  await child.getByRole('button', { name: 'Return to Workbench' }).click();
  await expect.poll(async () => (await getTauriCalls(child)).filter((c) => c.cmd === 'workbench_close_window')
    .map((c) => c.args.request)).toEqual([{ returnToWorkbench: true }]);
  await page.evaluate((sessionId) => (window as Host).__TAURI_MOCK_EMIT__('workbench:window-closed', {
    sessionId, returnToWorkbench: true,
  }), alpha);
  await expect(tabs(page)).toHaveText(['Beta Model.xlsx', 'Gamma Consolidated Forecast Model.xlsx']);
});

test('a native close can be cancelled on the second workbook without losing either tab', async ({ page }) => {
  const child = await groupTabs(page);
  const close = () => child.evaluate(() => {
    const host = window as Host;
    host.__TAURI_MOCK_OVERRIDE__('spreadsheet_save_state', () => ({ unsaved: true }));
    host.__TAURI_MOCK_EMIT__('tauri://close-requested', null);
  });
  const dialog = child.getByTestId('unsaved-close-dialog');
  const discard = dialog.getByRole('button', { name: 'Don’t save' });
  await close();
  await expect(dialog).toContainText('Beta Model.xlsx');
  await discard.click();
  await expect(dialog).toContainText('Alpha Model.xlsx');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(tabs(child)).toHaveText(['Beta Model.xlsx', 'Alpha Model.xlsx']);
  expect((await getTauriCalls(child)).some((c) => c.cmd === 'workbench_close_window')).toBe(false);

  await close();
  await discard.click();
  await discard.click();
  await expect.poll(async () => (await getTauriCalls(child)).filter((c) => c.cmd === 'workbench_close_window')
    .map((c) => c.args.request)).toEqual([{ returnToWorkbench: false }]);
  await page.evaluate((sessionId) => (window as Host).__TAURI_MOCK_EMIT__('workbench:window-closed', {
    sessionId, returnToWorkbench: false,
  }), alpha);
  await expect.poll(() => page.evaluate(() =>
    JSON.parse(localStorage.getItem('glasswork.workbenchTabs')!).state.tabIds
  )).toEqual(['tabs-e2e-gamma']);
});

test('main reload rediscovers the group and a rejected transfer leaves the source open', async ({ page }) => {
  const child = await groupTabs(page);
  await page.reload();
  await expect(tabs(page)).toHaveText(['Gamma Consolidated Forecast Model.xlsx']);
  await child.evaluate(() => {
    (window as Host).__TAURI_MOCK_OVERRIDE__('workbench_list_sessions', () => []);
  });
  const from = await tabs(page).boundingBox();
  const to = await tabs(child).first().boundingBox();
  if (!from || !to) throw new Error('Missing tab geometry');
  await page.mouse.move(from.x + 20, from.y + 15);
  await page.mouse.down();
  await page.mouse.move(to.x + 20, 120 + to.y + 15, { steps: 10 });
  await expect(child.getByTestId('workbench-drop-marker')).toBeVisible();
  await page.mouse.up();
  await expect(page.getByText(/session is no longer available/)).toBeVisible();
  await expect(tabs(page)).toHaveText(['Gamma Consolidated Forecast Model.xlsx']);
  await expect(tabs(child)).toHaveText(['Beta Model.xlsx', 'Alpha Model.xlsx']);
  expect((await getTauriCalls(page)).some((c) => c.cmd === 'workbench_open_window')).toBe(false);
});
