import { test, expect, type Locator, type Page } from '@playwright/test';
import {
  bypassOnboarding,
  getTauriCalls,
  installTauriMock,
  mockTauriCommand,
  seededSpreadsheetCellValue,
  type CommandHandler,
} from './support/tauri-mock';
import { mockDefaults } from './support/workbench-window-fixtures';

// Title-bar Workbench tabs:
// opening sessions builds the working set, tabs switch/close without
// deleting sessions, the set survives a reload, deleting a session
// force-closes its tab, and the strip works from the Workroom surface.

// Six persisted tabs spanning two projects: grouping engages (threshold 6,
// 2+ distinct projects). Seeded straight into the persisted store — the
// strip's cross-project hydration fetch fills the records after load.
const GROUPED_TAB_IDS = [
  'tabs-e2e-alpha',
  'tabs-e2e-beta',
  'tabs-e2e-gamma',
  'tabs-e2e-delta',
  'tabs-e2e-omega',
  'tabs-e2e-sigma',
];

async function seedGroupedTabs(page: Page) {
  // Wide viewport: six tabs plus two chips overflow at the default 1280,
  // and a scrolled strip makes chip geometry unstable for clicks/drops.
  await page.setViewportSize({ width: 1600, height: 800 });
  await page.addInitScript((ids) => {
    // First document load only — this script re-runs on page.reload(), and
    // overwriting there would wipe what the store persisted (collapse
    // choices) mid-test.
    if (localStorage.getItem('glasswork.workbenchTabs')) return;
    localStorage.setItem(
      'glasswork.workbenchTabs',
      JSON.stringify({ state: { tabIds: ids }, version: 0 })
    );
  }, GROUPED_TAB_IDS);
}

async function openWorkbench(page: Page) {
  await page.goto('/');
  const main = page.locator('main');
  // Auto-activation filters by the active project, so select it first.
  await page.locator('aside').first().getByRole('button', { name: /Tabs project/i }).click();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  // Hydration auto-shows the newest session (Alpha) WITHOUT a tab.
  await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
    seededSpreadsheetCellValue(1, 1)
  );
  return main;
}

function tabs(page: Page) {
  return page.locator('header').getByTestId('workbench-title-tab');
}

type WindowHost = typeof window & {
  __TAURI_INTERNALS__: { metadata: { currentWindow: { label: string } } };
  __TAURI_MOCK_OVERRIDE__: (cmd: string, fn: CommandHandler) => void;
  __TAURI_MOCK_EMIT__: (event: string, data: unknown) => void;
};

async function emitWindowEvent(page: Page, name: string, data: unknown) {
  await page.evaluate(({ name, data }) => {
    (window as WindowHost).__TAURI_MOCK_EMIT__(name, data);
  }, { name, data });
}

// Only a destination webview can measure its strip. Check the slot it
// offers to the window holding the dragged tab.
async function dragWindowAt(
  page: Page,
  dragId: number,
  phase: 'move' | 'drop',
  point: { x: number; y: number },
  tabIndex: number | null,
  hint?: string,
  source = { sessionId: 'tabs-e2e-alpha', sourceLabel: 'workbench-tabs-e2e-alpha' }
) {
  await emitWindowEvent(page, 'workbench:window-drag', {
    ...source, dragId, phase, ...point,
  });
  await expect.poll(async () => (await getTauriCalls(page))
    .filter((c) => c.cmd === 'plugin:event|emit_to' && c.args.event === 'workbench:window-drop')
    .at(-1)?.args
  ).toMatchObject({
    target: { label: source.sourceLabel },
    payload: { dragId, phase, tabIndex, ...(hint && { hint }) },
  });
  const marker = page.getByTestId('workbench-drop-marker');
  if (phase === 'move' && tabIndex !== null) await expect(marker).toBeVisible();
  else await expect(marker).toBeHidden();
}

async function openDetachedAlpha(page: Page) {
  // Simulate the other webview. It shares the main page's origin and
  // storage, but only receives the tab's selection and draft by event.
  await page.addInitScript(() => {
    const host = window as WindowHost;
    host.__TAURI_INTERNALS__.metadata.currentWindow.label = 'workbench-tabs-e2e-alpha';
    host.__TAURI_MOCK_OVERRIDE__('plugin:window|set_title', () => null);
    host.__TAURI_MOCK_OVERRIDE__('workbench_close_window', () => null);
    host.__TAURI_MOCK_OVERRIDE__('workbench_track_window_drag', () => null);
    host.__TAURI_MOCK_OVERRIDE__('plugin:event|emit_to', ({ event, payload }) => {
      if (event === 'workbench:request-view') {
        host.__TAURI_MOCK_EMIT__('workbench:view', {
          id: payload,
          draft: 'Check revenue',
          view: { selection: { sessionId: payload, sheetName: 'Sheet1', cellRef: 'B2' } },
        });
      }
      return null;
    });
  });
  await page.goto('/');
  await expect(tabs(page)).toHaveText(['Alpha Model.xlsx']);
  await expect(page.getByRole('button', { name: 'New Workbench tab' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Move Alpha Model.xlsx to new window' })).toHaveCount(0);
}

async function startWindowDrag(page: Page) {
  await page.getByTestId('workbench-drop-zone').hover();
  await page.mouse.down();
  const track = (await getTauriCalls(page)).filter((c) => c.cmd === 'workbench_track_window_drag').at(-1);
  if (!track) throw new Error('Window drag tracking did not start');
  expect(track.args.request).toMatchObject({ sessionId: 'tabs-e2e-alpha' });
  const { dragId } = track.args.request as { dragId: number };
  expect(Number.isInteger(dragId) && dragId > 0).toBe(true);
  return dragId;
}

/** The tab's visual frame, which also holds its close button. */
function tabFrame(tab: Locator) {
  return tab.locator('..');
}

async function dragOut(page: Page, tab: Locator) {
  const box = await tab.boundingBox();
  if (!box) throw new Error('Tab geometry was not measurable');
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  // No horizontal motion: the reorder threshold must not block tear-out.
  await page.mouse.move(x, y + 80, { steps: 6 });
  await expect(page.getByTestId('workbench-window-preview')).toBeVisible();
  return { x, y };
}

async function openSessionFromHome(page: Page, title: string) {
  const main = page.locator('main');
  await main
    .getByTestId('workbench-home-session')
    .filter({ hasText: title })
    .click();
  await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
    seededSpreadsheetCellValue(1, 1)
  );
}

test.describe('Workbench title-bar tabs', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page, { defaults: mockDefaults() });
  });

  test('sessions opened by the user become tabs; hydration opens none', async ({ page }) => {
    await openWorkbench(page);
    // Auto-activation is background reconciliation, not a user open.
    await expect(tabs(page)).toHaveCount(0);

    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');
    await expect(tabs(page)).toHaveCount(1);
    await expect(tabs(page).first()).toContainText('Alpha Model.xlsx');
    await expect(tabs(page).first()).toHaveAttribute('aria-pressed', 'true');
    // Tooltip carries the full path (slice 4).
    await expect(tabFrame(tabs(page).first())).toHaveAttribute(
      'title',
      '/tmp/tabs-project/Alpha Model.xlsx'
    );

    // "+" is the new-tab page: Workbench home.
    await page.locator('header').getByRole('button', { name: 'New Workbench tab' }).click();
    await openSessionFromHome(page, 'Beta Model.xlsx');
    await expect(tabs(page)).toHaveCount(2);
    const betaTab = tabs(page).nth(1);
    const betaClose = tabFrame(betaTab).getByRole('button', {
      name: 'Close tab Beta Model.xlsx',
      exact: true,
    });
    const [tabBox, closeBox] = await Promise.all([tabFrame(betaTab).boundingBox(), betaClose.boundingBox()]);
    if (!tabBox || !closeBox) throw new Error('Workbench tab close geometry was not measurable');
    expect(tabBox.x + tabBox.width - (closeBox.x + closeBox.width)).toBeLessThanOrEqual(14);
    await expect(tabs(page).nth(1)).toHaveAttribute('aria-pressed', 'true');
    await expect(tabs(page).first()).toHaveAttribute('aria-pressed', 'false');

    // Clicking a tab switches the visible session.
    await tabs(page).first().click();
    await expect(tabs(page).first()).toHaveAttribute('aria-pressed', 'true');
    await expect(tabs(page).nth(1)).toHaveAttribute('aria-pressed', 'false');

    // From Workroom the session stays aria-pressed (the strip's return
    // memory) but must not LOOK selected (2026-08-13 report): the active
    // card styling renders only while Workbench is on screen.
    await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();
    await expect(page.getByRole('button', { name: /New Project/i })).toBeVisible();
    await expect(tabs(page).first()).toHaveAttribute('aria-pressed', 'true');
    await expect(tabFrame(tabs(page).first())).not.toHaveClass(/bg-card/);
    await tabs(page).first().click();
    await expect(tabFrame(tabs(page).first())).toHaveClass(/bg-card/);
  });

  test('tabs survive a reload, work from Workroom, close without deleting, and follow deletes', async ({
    page,
  }) => {
    const pageErrors: Error[] = [];
    page.on('pageerror', (error) => pageErrors.push(error));
    await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');
    await page.locator('header').getByRole('button', { name: 'New Workbench tab' }).click();
    await openSessionFromHome(page, 'Beta Model.xlsx');
    await expect(tabs(page)).toHaveCount(2);

    // Restart-rehydrate: the working set is persisted; records refetch.
    await page.reload();
    await expect(tabs(page)).toHaveCount(2);
    await expect(tabs(page).first()).toContainText('Alpha Model.xlsx');

    // Visible from Workroom, and a click lands back in Workbench.
    await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();
    await expect(page.getByRole('button', { name: /New Project/i })).toBeVisible();
    await expect(tabs(page)).toHaveCount(2);
    await tabs(page).nth(1).click();
    await expect(
      page.locator('main').locator('[data-spreadsheet-cell="A1"]')
    ).toHaveText(seededSpreadsheetCellValue(1, 1));

    // Closing the visible tab activates its neighbor; the session stays.
    const betaClose = page
      .locator('header')
      .getByRole('button', { name: 'Close tab Beta Model.xlsx', exact: true });
    // Keep the title tooltip active while its owner is removed. This used
    // to queue getBoundingClientRect() against null and trip ErrorBoundary.
    await betaClose.hover();
    await expect(page.getByRole('tooltip')).toContainText('Beta Model.xlsx');
    await betaClose.click();
    await expect(tabs(page)).toHaveCount(1);
    expect(pageErrors.filter((error) => error.message.includes('getBoundingClientRect'))).toEqual([]);
    await expect(tabs(page).first()).toContainText('Alpha Model.xlsx');
    await expect(tabs(page).first()).toHaveAttribute('aria-pressed', 'true');
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await expect(
      page.locator('main').getByTestId('workbench-home-session').filter({ hasText: 'Beta Model.xlsx' })
    ).toBeVisible();

    // Deleting a session force-closes its tab.
    page.on('dialog', (dialog) => void dialog.accept());
    const alphaRow = page
      .locator('main')
      .locator('.group\\/workbench-session')
      .filter({ hasText: 'Alpha Model.xlsx' });
    await alphaRow.hover();
    await alphaRow.getByRole('button', { name: 'Actions for Alpha Model.xlsx' }).click();
    await page.getByRole('menuitem', { name: /Delete document/ }).click();
    await expect(tabs(page)).toHaveCount(0);
  });

  test('a tab clicked from Workroom survives the remount hydration (regression)', async ({
    page,
  }) => {
    // 2026-08-10 report: clicking an older session's tab from Workroom
    // showed the NEWEST session instead, because the surface remount's
    // hydration pass re-activated newest-per-kind over the tab's choice.
    await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');
    await page.locator('header').getByRole('button', { name: 'New Workbench tab' }).click();
    await openSessionFromHome(page, 'Beta Model.xlsx');

    await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();
    await expect(page.getByRole('button', { name: /New Project/i })).toBeVisible();
    // Beta is NOT the newest session — hydration used to clobber it.
    await tabs(page).filter({ hasText: 'Beta Model.xlsx' }).click();
    await expect(
      page.locator('main').locator('[data-spreadsheet-cell="A1"]')
    ).toHaveText(seededSpreadsheetCellValue(1, 1));
    await page.waitForTimeout(300); // let the mount hydration fetch settle
    await expect(
      tabs(page).filter({ hasText: 'Beta Model.xlsx' })
    ).toHaveAttribute('aria-pressed', 'true');
    await expect(
      tabs(page).filter({ hasText: 'Alpha Model.xlsx' })
    ).toHaveAttribute('aria-pressed', 'false');
  });

  test('tabs drag-to-reorder without opening, and the order persists', async ({ page }) => {
    await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');
    await page.locator('header').getByRole('button', { name: 'New Workbench tab' }).click();
    await openSessionFromHome(page, 'Beta Model.xlsx');
    await expect(tabs(page).nth(1)).toHaveAttribute('aria-pressed', 'true');

    // Drag the inactive Alpha tab past Beta's midpoint.
    const alpha = tabs(page).filter({ hasText: 'Alpha Model.xlsx' });
    const beta = tabs(page).filter({ hasText: 'Beta Model.xlsx' });
    const alphaBox = await alpha.boundingBox();
    const betaBox = await beta.boundingBox();
    if (!alphaBox || !betaBox) throw new Error('Tab geometry was not measurable');
    await page.mouse.move(alphaBox.x + alphaBox.width / 2, alphaBox.y + alphaBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(betaBox.x + betaBox.width - 4, betaBox.y + betaBox.height / 2, {
      steps: 8,
    });
    await page.mouse.up();

    await expect(tabs(page).first()).toContainText('Beta Model.xlsx');
    await expect(tabs(page).nth(1)).toContainText('Alpha Model.xlsx');
    // The drag must not have acted as a click: Beta stays the visible session.
    await expect(tabs(page).first()).toHaveAttribute('aria-pressed', 'true');
    await expect(tabs(page).nth(1)).toHaveAttribute('aria-pressed', 'false');

    await page.reload();
    await expect(tabs(page).first()).toContainText('Beta Model.xlsx');
  });

  test('dragging away moves one tab to its own window and Return to Workbench restores its place', async ({ page }) => {
    await openWorkbench(page);
    await mockTauriCommand(page, 'workbench_open_window', () => null);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');
    await page.getByRole('button', { name: 'New Workbench tab' }).click();
    await openSessionFromHome(page, 'Beta Model.xlsx');
    const alpha = tabs(page).filter({ hasText: 'Alpha Model.xlsx' });
    const beta = tabs(page).filter({ hasText: 'Beta Model.xlsx' });
    await alpha.click();
    await expect(alpha).toHaveAttribute('aria-pressed', 'true');

    await dragOut(page, alpha);
    const preview = page.getByTestId('workbench-window-preview');
    await expect(preview).toContainText('Alpha Model.xlsx');
    await expect(preview).toContainText('Move to new window');
    expect((await getTauriCalls(page)).some((c) => c.cmd === 'workbench_open_window')).toBe(false);
    await page.mouse.up();
    await expect(preview).toHaveCount(0);
    await expect(alpha).toHaveCount(0);
    await expect(beta).toHaveAttribute('aria-pressed', 'true');
    const calls = await getTauriCalls(page);
    expect(calls.filter((c) => c.cmd === 'workbench_open_window').map((c) => c.args))
      .toEqual([{ request: { sessionId: 'tabs-e2e-alpha' } }]);
    expect(calls.some((c) => c.cmd === 'workbench_tab_drag_targets')).toBe(false);
    expect(calls.some((c) => ['workbench_delete_session', 'artifact_export_reveal'].includes(c.cmd))).toBe(false);

    // Cycling from Workroom can only reach tabs in this window.
    await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();
    const mac = await page.evaluate(async () => {
      const keyboard = '/src/lib/keyboard.ts';
      return (await import(/* @vite-ignore */ keyboard)).isMac;
    });
    await page.keyboard.press(mac ? 'Meta+PageDown' : 'Control+PageDown');
    await expect(page.locator('main [data-spreadsheet-cell="A1"]')).toBeVisible();
    await expect(beta).toHaveAttribute('aria-pressed', 'true');

    await emitWindowEvent(page, 'workbench:window-closed', {
      sessionId: 'tabs-e2e-alpha', returnToWorkbench: true,
    });
    await expect(tabs(page)).toHaveCount(2);
    await expect(tabs(page).first()).toContainText('Alpha Model.xlsx');
    await expect(alpha).toHaveAttribute('aria-pressed', 'true');
  });

  test('closing a detached document leaves Workroom and the selected tab alone until reopened from Home', async ({ page }) => {
    await openWorkbench(page);
    await mockTauriCommand(page, 'workbench_open_window', () => null);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');
    await page.getByRole('button', { name: 'New Workbench tab' }).click();
    await openSessionFromHome(page, 'Beta Model.xlsx');
    await page.getByRole('button', { name: 'Move Beta Model.xlsx to new window' }).click();
    await expect(tabs(page)).toHaveCount(1);
    const workroom = page.locator('header').getByRole('button', { name: /^Workroom$/ });
    await workroom.click();
    await emitWindowEvent(page, 'workbench:view', { id: 'tabs-e2e-beta', draft: 'Check revenue' });
    await emitWindowEvent(page, 'workbench:window-closed', {
      sessionId: 'tabs-e2e-beta', returnToWorkbench: false,
    });
    await expect.poll(() => page.evaluate(() =>
      JSON.parse(localStorage.getItem('glasswork.workbenchTabs')!).state.tabIds
    )).toEqual(['tabs-e2e-alpha']);
    await expect(workroom).toHaveAttribute('aria-pressed', 'true');
    await expect(tabs(page)).toHaveCount(1);
    await expect(tabs(page).first()).toHaveText('Alpha Model.xlsx');
    await expect(tabs(page).first()).toHaveAttribute('aria-pressed', 'true');
    expect((await getTauriCalls(page)).some((c) => ['workbench_delete_session', 'agent_stop'].includes(c.cmd))).toBe(false);

    await page.getByRole('button', { name: 'New Workbench tab' }).click();
    await openSessionFromHome(page, 'Beta Model.xlsx');
    await expect(tabs(page)).toHaveCount(2);
    await expect(page.getByTestId('workmate-composer').locator('textarea')).toHaveValue('Check revenue');
  });

  test('a window dropped between tabs returns at the marker once the editor closes', async ({ page }) => {
    await openWorkbench(page);
    await mockTauriCommand(page, 'workbench_open_window', () => null);
    await mockTauriCommand(page, 'plugin:event|emit_to', () => null);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');
    const siblings = ['Beta Model.xlsx', 'Gamma Consolidated Forecast Model.xlsx'];
    for (const title of siblings) {
      await page.getByRole('button', { name: 'New Workbench tab' }).click();
      await openSessionFromHome(page, title);
    }
    await tabs(page).first().hover();
    await page.getByRole('button', { name: 'Move Alpha Model.xlsx to new window' }).click();
    await expect(tabs(page)).toHaveText(siblings);

    const zone = await page.getByTestId('workbench-drop-zone').boundingBox();
    const gamma = await tabFrame(tabs(page).last()).boundingBox();
    if (!zone || !gamma) throw new Error('Drop zone was not measurable');
    const y = zone.y + zone.height / 2;
    const end = { x: zone.x + zone.width - 5, y };
    const outside = { x: end.x, y: zone.y + zone.height + 60 };
    await dragWindowAt(page, 1, 'move', end, 2, `Release after ${siblings[1]}`);
    await dragWindowAt(page, 1, 'move', outside, null);
    // The OS can release over the document without one last move there.
    await dragWindowAt(page, 1, 'move', end, 2);
    await dragWindowAt(page, 1, 'drop', outside, null);
    await expect(tabs(page)).toHaveText(siblings);

    const between = { x: gamma.x + 5, y };
    await dragWindowAt(page, 2, 'move', between, 1, `Release before ${siblings[1]}`);
    const marker = await page.getByTestId('workbench-drop-marker').boundingBox();
    if (!marker) throw new Error('Insertion marker was not measurable');
    expect(Math.abs(marker.x - gamma.x)).toBeLessThan(4);
    await dragWindowAt(page, 2, 'drop', between, 1);
    // The editor can still veto the move if its edits fail to commit.
    await expect(tabs(page)).toHaveText(siblings);
    await emitWindowEvent(page, 'workbench:window-closed', {
      sessionId: 'tabs-e2e-alpha', returnToWorkbench: true, tabIndex: 1,
    });
    const order = [siblings[0], 'Alpha Model.xlsx', siblings[1]];
    await expect(tabs(page)).toHaveText(order);
    await expect(tabs(page).nth(1)).toHaveAttribute('aria-pressed', 'true');
    await page.reload();
    await expect(tabs(page)).toHaveText(order);
  });

  test('a direct upward drag can finish outside the app window and drop back on an empty strip', async ({ page }) => {
    await openWorkbench(page);
    await mockTauriCommand(page, 'workbench_open_window', () => null);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');
    const box = await tabs(page).first().boundingBox();
    if (!box) throw new Error('Tab geometry was not measurable');
    const x = box.x + box.width / 2;
    await page.mouse.move(x, box.y + box.height / 2);
    await page.mouse.down();
    await page.mouse.move(x, -60);
    await page.mouse.up();
    await expect(tabs(page)).toHaveCount(0);
    expect((await getTauriCalls(page)).filter((call) => call.cmd === 'workbench_open_window')).toHaveLength(1);

    await mockTauriCommand(page, 'plugin:event|emit_to', () => null);
    const zone = await page.getByTestId('workbench-drop-zone').boundingBox();
    if (!zone) throw new Error('Empty drop zone was not measurable');
    const center = { x: zone.x + zone.width / 2, y: zone.y + zone.height / 2 };
    await dragWindowAt(page, 1, 'move', center, 0);
    const cancelled = { sessionId: 'tabs-e2e-alpha', dragId: 1 };
    await emitWindowEvent(page, 'workbench:window-drag', { ...cancelled, phase: 'cancel' });
    await expect(page.getByTestId('workbench-drop-marker')).toBeHidden();
    // One in-flight cursor sample after Escape must not re-arm the strip.
    const before = (await getTauriCalls(page)).length;
    await emitWindowEvent(page, 'workbench:window-drag', { ...cancelled, phase: 'move', ...center });
    await expect(page.getByTestId('workbench-drop-marker')).toBeHidden();
    expect((await getTauriCalls(page)).slice(before).some((c) => c.args.event === 'workbench:window-drop')).toBe(false);
    await dragWindowAt(page, 2, 'move', center, 0);
    await dragWindowAt(page, 2, 'drop', center, 0);
    await emitWindowEvent(page, 'workbench:window-closed', {
      sessionId: 'tabs-e2e-alpha', returnToWorkbench: true, tabIndex: 0,
    });
    await expect(tabs(page)).toHaveText(['Alpha Model.xlsx']);
  });

  test('Escape, stale drag replies and outside drops leave the detached editor open', async ({ page }) => {
    await openDetachedAlpha(page);
    const hint = page.locator('header').getByRole('status');
    const first = await startWindowDrag(page);
    await emitWindowEvent(page, 'workbench:window-drop', { dragId: first, phase: 'move', tabIndex: 0 });
    await expect(hint).toHaveText('Release to return to Workbench');
    await page.keyboard.press('Escape');
    await page.mouse.up();
    await expect(hint).toHaveCount(0);
    expect((await getTauriCalls(page))
      .find((c) => c.cmd === 'plugin:event|emit_to' && c.args.event === 'workbench:window-drag')?.args)
      .toMatchObject({ target: { label: 'main' }, payload: { dragId: first, phase: 'cancel' } });
    await emitWindowEvent(page, 'workbench:window-drop', { dragId: first, phase: 'drop', tabIndex: 0 });

    const next = await startWindowDrag(page);
    expect(next).not.toBe(first);
    await emitWindowEvent(page, 'workbench:window-drop', { dragId: first, phase: 'drop', tabIndex: 1 });
    await page.mouse.up();
    await emitWindowEvent(page, 'workbench:window-drop', { dragId: next, phase: 'drop', tabIndex: null });
    await expect(page.getByTestId('spreadsheet-selection-label')).toHaveText('B2');
    expect((await getTauriCalls(page)).some((c) => c.cmd === 'workbench_close_window')).toBe(false);
  });

  test('a detached strip measures a tab from main or another editor and replies to its actual window', async ({ page }) => {
    await openDetachedAlpha(page);
    const box = await tabFrame(tabs(page).first()).boundingBox();
    if (!box) throw new Error('Missing detached tab');
    const before = { x: box.x + 5, y: box.y + box.height / 2 };
    const after = { ...before, x: box.x + box.width + 50 };
    const source = { sessionId: 'tabs-e2e-beta', sourceLabel: 'main' };
    await dragWindowAt(page, 11, 'move', before, 0, 'Release before Alpha Model.xlsx', source);
    await dragWindowAt(page, 11, 'drop', after, 1, 'Release after Alpha Model.xlsx', source);
    const other = { ...source, sourceLabel: 'workbench-tabs-e2e-gamma' };
    await dragWindowAt(page, 12, 'move', after, 1, 'Release after Alpha Model.xlsx', other);
    await dragWindowAt(page, 12, 'drop', before, 0, 'Release before Alpha Model.xlsx', other);
    await expect(tabs(page)).toHaveText(['Alpha Model.xlsx']);
  });

  test('a tab drag can reach a covered strip across scales and uses the slot measured on release', async ({ page }) => {
    await openDetachedAlpha(page);
    await mockTauriCommand(page, 'workbench_tab_drag_targets', () => [
      { label: 'main', x: 100, y: 110, width: 800, height: 500, scale: 2 },
    ]);
    const dragAt = async () => {
      await dragOut(page, tabs(page).first());
      await page.mouse.move(450, 122);
      const message = (await getTauriCalls(page))
        .filter((c) => c.cmd === 'plugin:event|emit_to' && c.args.event === 'workbench:window-drag')
        .at(-1)?.args;
      expect(message).toMatchObject({
        target: { label: 'main' },
        payload: { sourceLabel: 'workbench-tabs-e2e-alpha', phase: 'move', x: 700, y: 24 },
      });
      const { dragId } = message?.payload as { dragId: number };
      const reply = { targetLabel: 'main', dragId, phase: 'move', tabIndex: 0, hint: 'Release before Beta' };
      await emitWindowEvent(page, 'workbench:window-drop', reply);
      await expect(page.getByTestId('workbench-window-preview')).toContainText('Release before Beta');
      return { ...reply, phase: 'drop', tabIndex: 1 };
    };

    const stale = await dragAt();
    await page.keyboard.press('Escape');
    await page.mouse.up();
    await emitWindowEvent(page, 'workbench:window-drop', stale);
    const reply = await dragAt();
    expect(reply.dragId).not.toBe(stale.dragId);
    await mockTauriCommand(page, 'workbench_tab_drag_targets', () => [
      { label: 'main', x: 120, y: 105, width: 800, height: 500, scale: 1 },
    ]);
    await page.mouse.up();
    await emitWindowEvent(page, 'workbench:window-drop', { ...stale, tabIndex: 3 });
    await emitWindowEvent(page, 'workbench:window-drop', { ...reply, targetLabel: 'workbench-other', tabIndex: 4 });
    await emitWindowEvent(page, 'workbench:window-drop', reply);
    const calls = await getTauriCalls(page);
    expect(calls.filter((c) => c.cmd === 'workbench_tab_drag_targets')).toHaveLength(3);
    expect(calls.filter((c) => c.cmd === 'plugin:event|emit_to' && c.args.event === 'workbench:window-drag')
      .at(-1)?.args.payload).toMatchObject({ dragId: reply.dragId, phase: 'drop', x: 330, y: 17 });
    expect(calls.filter((c) => c.cmd === 'workbench_close_window').map((c) => c.args))
      .toEqual([{ request: { returnToWorkbench: true, tabIndex: 1 } }]);
    expect(calls.some((c) => ['workbench_track_window_drag', 'workbench_open_window'].includes(c.cmd))).toBe(false);
  });

  test('a detached tab targets the frontmost editor and hands off through main', async ({ page }) => {
    await openDetachedAlpha(page);
    await mockTauriCommand(page, 'workbench_tab_drag_targets', () =>
      ['workbench-other', 'main'].map((label) => ({ label, x: 100, y: 110, width: 800, height: 500, scale: 1 })));
    await mockTauriCommand(page, 'plugin:event|emit_to', ({ event, payload }) => {
      const { dragId, phase, reply } = payload as { dragId: number; phase: string; reply: string };
      const host = window as WindowHost;
      if (event === 'workbench:window-drag') {
        host.__TAURI_MOCK_EMIT__('workbench:window-drop', {
          dragId, phase, targetLabel: 'workbench-other', tabIndex: 2, hint: 'Release after Gamma',
        });
      } else if (event === 'workbench:transfer') host.__TAURI_MOCK_EMIT__(reply, null);
      return null;
    });
    await dragOut(page, tabs(page).first());
    await page.mouse.move(450, 122);
    await expect(page.getByTestId('workbench-window-preview')).toContainText('Release after Gamma');
    await page.mouse.up();
    await expect.poll(async () => (await getTauriCalls(page))
      .find((c) => c.cmd === 'plugin:event|emit_to' && c.args.event === 'workbench:transfer')?.args
    ).toMatchObject({
      target: { label: 'main' },
      payload: { tab: { id: 'tabs-e2e-alpha' }, source: 'workbench-tabs-e2e-alpha', destination: 'workbench-other', tabIndex: 2 },
    });
  });

  for (const action of ['Return to Workbench', 'native close', 'header drop']) {
    test(`detached window restores the editor and sends its draft back on ${action}`, async ({ page }) => {
      await openDetachedAlpha(page);
      await expect(page.getByRole('navigation', { name: 'Surfaces' })).toHaveCount(0);
      await expect(page.locator('main [data-spreadsheet-cell="B2"]')).toHaveText(
        seededSpreadsheetCellValue(2, 2)
      );
      await expect(page.getByTestId('spreadsheet-selection-label')).toHaveText('B2');
      await page.locator('main [data-spreadsheet-cell="B2"]').dblclick();
      await page.locator('main input[data-spreadsheet-cell="B2"]').fill('777');
      await page.keyboard.press('Enter');
      await expect(page.locator('header').getByRole('img', { name: 'Unsaved changes' })).toBeVisible();
      await page.locator('main [data-spreadsheet-cell="D4"]').click();
      await expect(page.getByTestId('spreadsheet-selection-label')).toHaveText('D4');
      const composer = page.getByTestId('workmate-composer').locator('textarea');
      await expect(composer).toHaveValue('Check revenue');
      await composer.fill('Check revenue and margins');
      const question = page.getByTestId('unsaved-close-dialog');
      if (action === 'native close') {
        await emitWindowEvent(page, 'tauri://close-requested', null);
        await expect(question).toContainText('Alpha Model.xlsx');
        await question.getByRole('button', { name: 'Cancel' }).click();
        await expect(question).toHaveCount(0);
        await expect(composer).toHaveValue('Check revenue and margins');
        expect((await getTauriCalls(page)).some((c) => c.cmd === 'workbench_close_window')).toBe(false);
        await emitWindowEvent(page, 'tauri://close-requested', null);
        await question.getByRole('button', { name: 'Don’t save' }).click();
      } else if (action === 'header drop') {
        const dragId = await startWindowDrag(page);
        await emitWindowEvent(page, 'workbench:window-drop', {
          dragId, phase: 'move', tabIndex: 1, hint: 'Release after Beta Model.xlsx',
        });
        await expect(page.locator('header').getByRole('status')).toHaveText('Release after Beta Model.xlsx');
        await page.mouse.up();
        await emitWindowEvent(page, 'workbench:window-drop', { dragId, phase: 'drop', tabIndex: 1 });
      } else {
        await page.getByRole('button', { name: action }).click();
      }
      const request = action === 'header drop'
        ? { returnToWorkbench: true, tabIndex: 1 }
        : { returnToWorkbench: action === 'Return to Workbench' };
      await expect.poll(async () => (await getTauriCalls(page))
        .filter((call) => call.cmd === 'workbench_close_window')
        .map((call) => call.args)
      ).toEqual([{ request }]);
      await expect(question).toHaveCount(0);
      const calls = await getTauriCalls(page);
      expect(calls.filter((call) => call.cmd === 'workbench_track_window_drag'))
        .toHaveLength(action === 'header drop' ? 1 : 0);
      const view = calls.find((call) => call.args.event === 'workbench:view' && call.cmd === 'plugin:event|emit_to');
      expect(view?.args).toMatchObject({
        target: { label: 'main' },
        payload: {
          id: 'tabs-e2e-alpha',
          draft: 'Check revenue and margins',
          view: { selection: { sessionId: 'tabs-e2e-alpha', sheetName: 'Sheet1', cellRef: 'D4' } },
        },
      });
      expect(calls.some((call) => ['plugin:window|destroy', 'artifact_mode_export'].includes(call.cmd))).toBe(false);
      expect(await page.evaluate(() => [
        localStorage.getItem('glasswork.navigation'), localStorage.getItem('glasswork.workbenchTabs'),
      ])).toEqual([null, null]);
    });
  }

  test('returning to the strip or cancelling a tear-out leaves the tab in place', async ({ page }) => {
    await seedGroupedTabs(page);
    await page.goto('/');
    const alpha = tabs(page).filter({ hasText: 'Alpha Model.xlsx' });
    await expect(alpha).toBeVisible();
    for (const cancel of ['return', 'escape', 'blur']) {
      const { x, y } = await dragOut(page, alpha);
      if (cancel === 'return') await page.mouse.move(x, y);
      if (cancel === 'escape') await page.keyboard.press('Escape');
      if (cancel === 'blur') await page.evaluate(() => window.dispatchEvent(new Event('blur')));
      await expect(page.getByTestId('workbench-window-preview')).toHaveCount(0);
      await page.mouse.up();
    }
    await expect(tabs(page)).toHaveCount(6);
    await expect(tabs(page).first()).toContainText('Alpha Model.xlsx');
    await expect(alpha).toHaveAttribute('aria-pressed', 'false');
    expect((await getTauriCalls(page)).some((c) => c.cmd === 'workbench_open_window')).toBe(false);
  });

  test('the keyboard window action leaves the original tab usable on failure', async ({ page, browserName }) => {
    await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');
    await mockTauriCommand(page, 'workbench_open_window', () => {
      throw new Error('Window unavailable');
    });
    await tabs(page).first().focus();
    // WebKit on macOS uses Option+Tab to include buttons in traversal.
    await page.keyboard.press(browserName === 'webkit' && process.platform === 'darwin' ? 'Alt+Tab' : 'Tab');
    await expect(page.getByRole('button', { name: 'Move Alpha Model.xlsx to new window' })).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(page.locator('[data-sonner-toast][data-type="error"]')).toBeVisible();
    expect((await getTauriCalls(page)).some((c) => c.cmd === 'workbench_open_window')).toBe(true);
    await expect(tabs(page).first()).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('main [data-spreadsheet-cell="A1"]')).toHaveText(
      seededSpreadsheetCellValue(1, 1)
    );
  });

  test('a running agent shows on its tab', async ({ page }) => {
    await openWorkbench(page);
    // A run that starts and never finishes keeps isRunning true. (Override
    // after goto — the mock override hook exists only on a loaded page.)
    await mockTauriCommand(page, 'agent_start', () => null);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');

    const composer = page.getByTestId('workmate-composer').locator('textarea');
    await composer.fill('Add a totals row');
    await composer.press('Enter');

    const alphaTab = tabs(page).filter({ hasText: 'Alpha Model.xlsx' });
    await expect(alphaTab.getByTestId('workbench-tab-running')).toBeVisible();
    // The indicator rides the tab even while another surface is up.
    await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();
    await expect(alphaTab.getByTestId('workbench-tab-running')).toBeVisible();
  });

  test('mod+PageDown/PageUp cycles tabs with wrap-around — except inside the sheet workspace', async ({
    page,
  }) => {
    await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');
    await page.locator('header').getByRole('button', { name: 'New Workbench tab' }).click();
    await openSessionFromHome(page, 'Beta Model.xlsx');
    const alpha = tabs(page).filter({ hasText: 'Alpha Model.xlsx' });
    const beta = tabs(page).filter({ hasText: 'Beta Model.xlsx' });
    await expect(beta).toHaveAttribute('aria-pressed', 'true');

    // Excel parity wins inside the spreadsheet workspace: with the grid
    // focused, the chord is SHEET navigation and must not switch tabs.
    await page.locator('main').locator('[data-spreadsheet-cell="A1"]').click();
    await page.keyboard.press('Control+PageDown');
    await expect(beta).toHaveAttribute('aria-pressed', 'true');

    // From Workroom the same chord cycles the title-bar tabs, wrapping:
    // Beta is last, so PageDown wraps to Alpha and surfaces Workbench.
    await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();
    await expect(page.getByRole('button', { name: /New Project/i })).toBeVisible();
    await page.keyboard.press('Control+PageDown');
    await expect(alpha).toHaveAttribute('aria-pressed', 'true');
    await expect(beta).toHaveAttribute('aria-pressed', 'false');
    await expect(
      page.locator('main').locator('[data-spreadsheet-cell="A1"]')
    ).toHaveText(seededSpreadsheetCellValue(1, 1));

    // And PageUp wraps the other way (Alpha is first → back to Beta).
    await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();
    await expect(page.getByRole('button', { name: /New Project/i })).toBeVisible();
    await page.keyboard.press('Control+PageUp');
    await expect(beta).toHaveAttribute('aria-pressed', 'true');
    await expect(alpha).toHaveAttribute('aria-pressed', 'false');
  });

  test('double-clicking a tab title renames the session and persists it', async ({ page }) => {
    await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');

    const tab = tabs(page).first();
    await tab.locator('span', { hasText: 'Alpha Model.xlsx' }).first().dblclick();
    const input = page.getByTestId('workbench-tab-rename-input');
    await expect(input).toBeVisible();
    await input.fill('Renamed Mortgage Model');
    await input.press('Enter');

    await expect(tab).toContainText('Renamed Mortgage Model');
    await expect
      .poll(async () =>
        (await getTauriCalls(page)).some(
          (call) =>
            call.cmd === 'workbench_upsert_session' &&
            ((call.args as { request?: { session?: { title?: string } } }).request?.session
              ?.title === 'Renamed Mortgage Model')
        )
      )
      .toBe(true);

    // Escape cancels without renaming.
    await tab.locator('span', { hasText: 'Renamed Mortgage Model' }).first().dblclick();
    await page.getByTestId('workbench-tab-rename-input').fill('Discarded');
    await page.getByTestId('workbench-tab-rename-input').press('Escape');
    await expect(tab).toContainText('Renamed Mortgage Model');
  });

  test('clicking the active tab title reveals its file without breaking rename', async ({ page }) => {
    await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');

    const label = tabs(page).first().locator('span', { hasText: 'Alpha Model.xlsx' }).first();
    await label.click();
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls
          .filter((call) => call.cmd === 'artifact_export_reveal')
          .at(-1)?.args;
      })
      .toEqual({ request: { path: '/tmp/tabs-project/Alpha Model.xlsx' } });

    const revealCount = (await getTauriCalls(page)).filter(
      (call) => call.cmd === 'artifact_export_reveal'
    ).length;
    await label.dblclick();
    await expect(page.getByTestId('workbench-tab-rename-input')).toBeVisible();
    await page.waitForTimeout(300);
    expect(
      (await getTauriCalls(page)).filter((call) => call.cmd === 'artifact_export_reveal')
    ).toHaveLength(revealCount);
  });

  test('overflow reports itself and the clicked tab scrolls into view', async ({ page }) => {
    // Leave less than five 90px tabs even with compact Windows font metrics
    // and the extra room from moving Feedback into Settings.
    await page.setViewportSize({ width: 860, height: 720 });
    await openWorkbench(page);
    const titles = [
      'Alpha Model.xlsx',
      'Beta Model.xlsx',
      'Gamma Consolidated Forecast Model.xlsx',
      'Delta Quarterly Variance Workbook.xlsx',
      'Epsilon Scenario Sensitivity Grid.xlsx',
    ];
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    for (const [index, title] of titles.entries()) {
      if (index > 0) {
        await page.locator('header').getByRole('button', { name: 'New Workbench tab' }).click();
      }
      await openSessionFromHome(page, title);
    }
    await expect(tabs(page)).toHaveCount(5);

    const strip = page.locator('header').getByTestId('workbench-title-tabs');
    await expect(strip).toHaveAttribute('data-overflowing', 'true');

    // Controls never scroll out of reach: "+" stays visible, and the
    // all-tabs menu lists every open session for direct jumps.
    const newTab = page.locator('header').getByRole('button', { name: 'New Workbench tab' });
    await expect(newTab).toBeVisible();
    const allTabs = page.locator('header').getByRole('button', { name: 'All Workbench tabs' });
    await expect(allTabs).toBeVisible();
    await allTabs.click();
    const menu = page.getByRole('menu');
    for (const title of titles) {
      await expect(menu.getByRole('menuitem', { name: new RegExp(title.slice(0, 12)) })).toBeVisible();
    }
    await menu.getByRole('menuitem', { name: /Alpha Model/ }).click();
    await expect(tabs(page).first()).toHaveAttribute('aria-pressed', 'true');

    // Activating the first tab scrolls it fully into the strip's viewport.
    const stripBox = await strip.boundingBox();
    const firstBox = await tabs(page).first().boundingBox();
    if (!stripBox || !firstBox) throw new Error('Strip geometry was not measurable');
    expect(firstBox.x).toBeGreaterThanOrEqual(stripBox.x - 1);
    expect(firstBox.x + firstBox.width).toBeLessThanOrEqual(stripBox.x + stripBox.width + 1);
  });

  test('"+" from Workroom opens Workbench HOME, not a leftover session (regression)', async ({
    page,
  }) => {
    // 2026-08-12 report: "+" cleared the active session, but the surface
    // remount's hydration then default-activated the newest session — the
    // user landed in an old workbook instead of the new-tab page.
    await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');

    await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();
    await expect(page.getByRole('button', { name: /New Project/i })).toBeVisible();
    await page.locator('header').getByRole('button', { name: 'New Workbench tab' }).click();
    // Home = the session list + import affordances, not a grid.
    await expect(page.locator('main').getByRole('button', { name: 'Add Sources' })).toBeVisible();
    await page.waitForTimeout(300); // let mount hydration settle
    await expect(page.locator('main').getByRole('button', { name: 'Add Sources' })).toBeVisible();
    await expect(page.locator('main').locator('[data-spreadsheet-cell="A1"]')).toHaveCount(0);
  });

  test('holding the modifier continues tab cycling across a focused grid', async ({ page }) => {
    await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await openSessionFromHome(page, 'Alpha Model.xlsx');
    await page.locator('header').getByRole('button', { name: 'New Workbench tab' }).click();
    await openSessionFromHome(page, 'Beta Model.xlsx');
    const alpha = tabs(page).filter({ hasText: 'Alpha Model.xlsx' });
    const beta = tabs(page).filter({ hasText: 'Beta Model.xlsx' });

    // Start the run OUTSIDE the grid (Workroom), then keep the modifier
    // held: the second press must cycle tabs even though the activated
    // spreadsheet grabbed focus.
    await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();
    await expect(page.getByRole('button', { name: /New Project/i })).toBeVisible();
    await page.keyboard.down('Control');
    await page.keyboard.press('PageDown');
    await expect(alpha).toHaveAttribute('aria-pressed', 'true');
    await page.keyboard.press('PageDown');
    await expect(beta).toHaveAttribute('aria-pressed', 'true');
    await page.keyboard.up('Control');

    // Run over: a fresh chord with the grid focused defers to Excel's
    // sheet navigation and leaves the tabs alone.
    await page.locator('main').locator('[data-spreadsheet-cell="A1"]').click();
    await page.keyboard.press('Control+PageDown');
    await expect(beta).toHaveAttribute('aria-pressed', 'true');
  });

  test('six tabs across two projects group by project; chips collapse, expand, persist', async ({
    page,
  }) => {
    await seedGroupedTabs(page);
    await page.goto('/');
    await expect(tabs(page)).toHaveCount(6);
    const chips = page.locator('header').getByTestId('workbench-tab-group');
    await expect(chips).toHaveCount(2);
    await expect(chips.first()).toContainText('Tabs project');
    await expect(chips.nth(1)).toContainText('Deals project');

    // A single click on the chip collapses the group: its four tabs hide
    // and the chip shows the member count.
    await chips.first().click();
    await expect(tabs(page)).toHaveCount(2);
    await expect(chips.first()).toContainText('4');

    // Cycling includes hidden tabs and auto-expands the group it lands in:
    // nothing is visible yet, so PageDown activates the FIRST display-order
    // tab — Alpha, inside the collapsed group.
    await page.keyboard.press('Control+PageDown');
    await expect(tabs(page)).toHaveCount(6);
    await expect(tabs(page).filter({ hasText: 'Alpha Model.xlsx' })).toHaveAttribute(
      'aria-pressed',
      'true'
    );

    // Collapse choices survive a reload.
    await chips.nth(1).click();
    await expect(tabs(page)).toHaveCount(4);
    await page.reload();
    await expect(page.locator('header').getByTestId('workbench-tab-group')).toHaveCount(2);
    await expect(tabs(page)).toHaveCount(4);
  });

  test('dropping a tab on another group chip moves the session to that project', async ({
    page,
  }) => {
    await seedGroupedTabs(page);
    await page.goto('/');
    await expect(tabs(page)).toHaveCount(6);
    const chips = page.locator('header').getByTestId('workbench-tab-group');
    const alpha = tabs(page).filter({ hasText: 'Alpha Model.xlsx' });
    const alphaBox = await alpha.boundingBox();
    const chipBox = await chips.nth(1).boundingBox();
    if (!alphaBox || !chipBox) throw new Error('Strip geometry was not measurable');
    await page.mouse.move(alphaBox.x + alphaBox.width / 2, alphaBox.y + alphaBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(chipBox.x + chipBox.width / 2, chipBox.y + chipBox.height / 2, {
      steps: 10,
    });
    await page.mouse.up();

    // The move persisted with the new projectId…
    await expect
      .poll(async () =>
        (await getTauriCalls(page)).some((call) => {
          const session = (
            call.args as { request?: { session?: { id?: string; projectId?: string } } }
          ).request?.session;
          return (
            call.cmd === 'workbench_upsert_session' &&
            session?.id === 'tabs-e2e-alpha' &&
            session?.projectId === 'tp2'
          );
        })
      )
      .toBe(true);
    // …and Alpha now renders inside the second group, right of its chip.
    await expect(tabs(page).nth(3)).toContainText('Alpha Model.xlsx');
    await expect(chips).toHaveCount(2);
    // The drag was not a click: no session was opened.
    await expect(alpha).toHaveAttribute('aria-pressed', 'false');
  });

  test('a collapsed group aggregates the running-agent dot onto its chip', async ({ page }) => {
    await seedGroupedTabs(page);
    await page.goto('/');
    await mockTauriCommand(page, 'agent_start', () => null);
    await tabs(page).filter({ hasText: 'Alpha Model.xlsx' }).click();
    await expect(page.locator('main').locator('[data-spreadsheet-cell="A1"]')).toHaveText(
      seededSpreadsheetCellValue(1, 1)
    );
    const composer = page.getByTestId('workmate-composer').locator('textarea');
    await composer.fill('Add a totals row');
    await composer.press('Enter');
    const alphaTab = tabs(page).filter({ hasText: 'Alpha Model.xlsx' });
    await expect(alphaTab.getByTestId('workbench-tab-running')).toBeVisible();

    // Collapsing Alpha's group hides the tab; the chip carries the dot.
    const chips = page.locator('header').getByTestId('workbench-tab-group');
    await chips.first().click();
    await expect(alphaTab).toHaveCount(0);
    await expect(chips.first().getByTestId('workbench-tab-group-running')).toBeVisible();
  });
});
