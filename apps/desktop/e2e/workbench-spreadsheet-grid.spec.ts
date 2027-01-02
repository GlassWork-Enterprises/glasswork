import { test, expect, type Locator, type Page } from '@playwright/test';
import {
  bypassOnboarding,
  getTauriCalls,
  installTauriMock,
  mockTauriCommand,
  seededSpreadsheetCellValue,
} from './support/tauri-mock';

// Drives the live Workbench spreadsheet grid against the Tauri mock's op
// ledger: the grid hydrates its window from spreadsheet_grid_fetch_range
// (the mock serves a deterministic 60x12 sheet where cell (r, c) holds
// String(r * 100 + c) — A1 is "101"), routes edits through
// spreadsheet_apply_operations as set_cells batches, repaints from the
// spreadsheet_model:cells_updated event, and undoes via mod+Z ->
// spreadsheet_undo. Cells are addressable as [data-spreadsheet-cell="A1"],
// the convention the SpreadsheetGrid component already uses.

const MODEL_ID = 'e2e-spreadsheet-model';

/**
 * Pin the platform the app's `mod()` helper (src/lib/keyboard.ts) detects,
 * so the metaKey and ctrlKey shortcut paths are each testable on any host.
 * Must run before page.goto.
 */
async function forcePlatform(page: Page, platform: string, userAgent: string) {
  await page.addInitScript(
    ([plat, ua]) => {
      Object.defineProperty(navigator, 'platform', { get: () => plat });
      Object.defineProperty(navigator, 'userAgent', { get: () => ua });
    },
    [platform, userAgent] as const
  );
}

async function openSpreadsheetGrid(page: Page, beforeWorkbench?: () => Promise<void>, expectHydrated = true) {
  await page.goto('/');
  await beforeWorkbench?.();
  // Select the project in the Workroom sidebar first — the Workbench surface
  // reuses the Workroom's active project.
  await page.locator('aside').first().getByRole('button', { name: /Model project/i }).click();
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  const main = page.locator('main');
  if (await main.getByTestId('workbench-home').isVisible().catch(() => false)) {
    await main.getByTestId('workbench-home-session').filter({ hasText: 'Model workbook' }).click();
  }
  // The seeded session mounts the spreadsheet workspace. Spreadsheet mode
  // deliberately avoids repeating the document title inside the artifact
  // chrome, so the hydrated grid is the stable readiness signal.
  // A1 shows the mock's seeded value once the grid hydrates from
  // spreadsheet_grid_fetch_range instead of the imported-rows snapshot.
  if (expectHydrated) {
    await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
      seededSpreadsheetCellValue(1, 1)
    );
  }
  return main;
}

function cell(main: ReturnType<Page['locator']>, ref: string) {
  return main.locator(`[data-spreadsheet-cell="${ref}"]`).first();
}

function selectionLabel(main: ReturnType<Page['locator']>) {
  return main.getByTestId('spreadsheet-selection-label');
}

function rowHeader(main: ReturnType<Page['locator']>, row: number) {
  return main.locator(`[data-spreadsheet-row-header="${row}"]`).first();
}

function colHeader(main: ReturnType<Page['locator']>, label: string) {
  return main.locator(`[data-spreadsheet-col-header="${label}"]`).first();
}

async function editCell(main: ReturnType<Page['locator']>, page: Page, ref: string, value: string) {
  await cell(main, ref).dblclick();
  const editor = main.locator(`input[data-spreadsheet-cell="${ref}"]`);
  await editor.fill(value);
  await editor.press('Enter');
}

async function dispatchMacSheetShortcut(target: Locator, key: 'PageUp' | 'PageDown') {
  const accepted = await target.evaluate((element, shortcutKey) => {
    return element.dispatchEvent(new KeyboardEvent('keydown', {
      key: shortcutKey,
      metaKey: true,
      bubbles: true,
      cancelable: true,
    }));
  }, key);
  expect(accepted).toBe(false);
}

async function applyOperationCalls(page: Page) {
  const calls = await getTauriCalls(page);
  return calls
    .filter((call) => call.cmd === 'spreadsheet_apply_operations')
    .map((call) => (call.args as any).request);
}

/** Hold every edit until `refuseEdit`, which fails the latest one the way the
 *  host does when somebody else changed the workbook first. */
async function holdEdits(page: Page) {
  await mockTauriCommand(page, 'spreadsheet_apply_operations', () =>
    new Promise((_resolve, reject) => {
      (window as any).__REFUSE_SPREADSHEET_EDIT__ = () =>
        reject(new Error('SPREADSHEET_REVISION_CONFLICT: the workbook changed. No operation was applied.'));
    })
  );
}

async function refuseEdit(page: Page) {
  await page.evaluate(() => (window as any).__REFUSE_SPREADSHEET_EDIT__());
}

async function applyOperations(page: Page, actor: string, operations: unknown[]) {
  await page.evaluate(
    ({ modelId, actor, operations }) =>
      (window as any).__TAURI_INTERNALS__.invoke('spreadsheet_apply_operations', {
        request: { modelId, actor, operations },
      }),
    { modelId: MODEL_ID, actor, operations }
  );
}

test.describe('Workbench spreadsheet live grid', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page, {
      defaults: {
        // Inline literals — handlers are serialized via toString() and must
        // not close over module-scope variables (MODEL_ID is repeated).
        list_projects: () => [
          {
            id: 'cp1',
            name: 'Model project',
            workingDirectory: '/tmp/model-project',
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
        // One spreadsheet session pointing at the mock grid's model. The
        // empty imported rows force the grid onto the windowed-fetch path.
        workbench_list_sessions: () => [
          {
            id: 'workbench-spreadsheet-e2e',
            projectId: 'cp1',
            kind: 'spreadsheet',
            title: 'Model workbook',
            sourcePath: '/tmp/model-project/model.xlsx',
            importModel: {
              format: 'xlsx',
              summary: 'Seeded 60x12 model',
              textPreview: '',
              spreadsheet: {
                modelId: 'e2e-spreadsheet-model',
                snapshotId: null,
                duckdbPath: null,
                sheets: [{ name: 'Sheet1', rows: [], formulas: {} }],
              },
            },
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-01T00:00:00Z',
            currentVersionId: 'workbench-spreadsheet-e2e:v1',
            versions: [
              {
                id: 'workbench-spreadsheet-e2e:v1',
                label: 'v1 Current',
                createdAt: '2026-01-01T00:00:00Z',
                author: 'user',
                summary: 'Opened from project file.',
              },
            ],
            patches: [],
            comments: [],
            links: [],
            provenance: [],
            commands: [],
          },
          {
            id: 'workbench-spreadsheet-target-e2e',
            projectId: 'cp1',
            kind: 'spreadsheet',
            title: 'Archive workbook',
            sourcePath: '/tmp/model-project/archive.xlsx',
            importModel: {
              format: 'xlsx',
              summary: 'Transfer target',
              textPreview: '',
              spreadsheet: {
                modelId: 'e2e-spreadsheet-target-model',
                snapshotId: null,
                duckdbPath: null,
                sheets: [{ name: 'Archive', rows: [], formulas: {} }],
              },
            },
            createdAt: '2025-01-01T00:00:00Z',
            updatedAt: '2025-01-01T00:00:00Z',
            currentVersionId: 'workbench-spreadsheet-target-e2e:v1',
            versions: [
              {
                id: 'workbench-spreadsheet-target-e2e:v1',
                label: 'v1 Current',
                createdAt: '2025-01-01T00:00:00Z',
                author: 'user',
                summary: 'Opened from project file.',
              },
            ],
            patches: [],
            comments: [],
            links: [],
            provenance: [],
            commands: [],
          },
        ],
        spreadsheet_transfer_sheet: ({ request }) => ({
          targetSheetName: (request as any).sourceSheetName,
          target: {
            sequence: 1,
            changedCells: 0,
            sheetNames: ['Archive', (request as any).sourceSheetName],
            sheetTabColors: [],
          },
          source: null,
        }),
        spreadsheet_transfer_targets: () => [
          {
            modelId: 'e2e-spreadsheet-target-model',
            sessionId: 'workbench-spreadsheet-target-e2e',
            title: 'Archive workbook',
            sourcePath: '/tmp/model-project/archive.xlsx',
            sheetNames: ['Archive'],
          },
        ],
      },
    });
  });


  // Performance gate. A drag-select re-renders every cell in the viewport, so
  // this is the grid's most render-heavy interaction and the first place a
  // regression in cell rendering shows up.
  //
  // It measures work, not waiting. The obvious version — dispatch, await a
  // frame, time the gap — reports ~8.3ms on an idle page with nothing
  // dispatched at all, because a single `requestAnimationFrame` wait averages
  // half a frame. The first version of this gate did exactly that, and was
  // reporting vsync phase rather than the grid. So each sample settles on a
  // macrotask, and the same run measures the empty-settle floor and subtracts
  // it.
  //
  // The viewport is pinned wide on purpose: cell count drives this cost
  // super-linearly, and the default 1280x720 test window holds a quarter of
  // the cells a maximized window does, which is where users actually are.
  /// How much MORE per-step work a grid with many more cells may cost.
  ///
  /// This replaced an absolute 30ms wall-clock budget, which never once passed
  /// on GitHub's Linux runners: they measured 53-77ms across four consecutive
  /// commits while a dev machine measured 1.9ms. The settle floor was the SAME
  /// on both (4.1ms vs 4.5ms), so the runner's event loop is not slow — its
  /// software rasterizer is, because CI runs with --disable-gpu and
  /// swiftshader. An absolute millisecond budget cannot be meaningful across a
  /// 28x rasterization gap, so it only ever blocked.
  ///
  /// The claim worth gating is the one the test is named for: per-step cost is
  /// driven by the SELECTION, not by how many cells are on screen. Measuring
  /// the same drag at two viewport sizes on the SAME machine tests exactly
  /// that, and cancels the machine out.
  const DRAG_SCALING_ALLOWANCE = 2.0;
  /// Absorbs jitter when both measurements are sub-millisecond, which is what
  /// a GPU-backed dev machine produces.
  const DRAG_SCALING_FLOOR_MS = 6;

  async function measureDragStepCost(
    page: Page,
    main: Locator,
    viewport: { width: number; height: number }
  ) {
    // Set the viewport, then RELOAD so the virtualized grid measures its
    // window against the new size. Resizing in place is not enough — the
    // rendered window barely moves (170 cells to 238), which is exactly why
    // this cost does not scale, and it leaves the two measurements too close
    // to compare. A reload lands straight back in the grid because the
    // Workbench session is persisted, so the sidebar steps
    // `openSpreadsheetGrid` performs are already done.
    await page.setViewportSize(viewport);
    await page.goto('/');
    await expect(main.locator('[data-spreadsheet-cell]').first()).toBeVisible({
      timeout: 15_000,
    });
    const cells = await main.locator('[data-spreadsheet-cell]').count();

    const measured = await page.evaluate(async () => {
      const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 0));
      const median = (values: number[]) => {
        const sorted = [...values].sort((a, b) => a - b);
        return sorted[Math.floor(sorted.length / 2)];
      };

      // The event-loop floor, subtracted from every later measurement so the
      // result is work rather than scheduling.
      const idle: number[] = [];
      for (let index = 0; index < 40; index += 1) {
        const started = performance.now();
        await settle();
        idle.push(performance.now() - started);
      }

      const cellElements = Array.from(
        document.querySelectorAll('[data-spreadsheet-cell]')
      ) as HTMLElement[];
      const path = cellElements.slice(0, 30);
      const origin = path[0].getBoundingClientRect();
      path[0].dispatchEvent(new MouseEvent('mousedown', {
        bubbles: true, buttons: 1, button: 0,
        clientX: origin.x + 2, clientY: origin.y + 2,
      }));
      await settle();

      const drag: number[] = [];
      for (const target of path) {
        const box = target.getBoundingClientRect();
        const started = performance.now();
        target.dispatchEvent(new MouseEvent('mousemove', {
          bubbles: true, buttons: 1,
          clientX: box.x + 2, clientY: box.y + 2,
        }));
        await settle();
        drag.push(performance.now() - started);
      }
      document.dispatchEvent(new MouseEvent('mouseup', { bubbles: true }));

      const idleMs = median(idle);
      return { idleMs, workMs: Math.max(0, median(drag) - idleMs) };
    });

    return { cells, ...measured };
  }

  test('the nonblank filter removes hidden rows and their cell buttons until cleared', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await cell(main, 'A6').click();
    await cell(main, 'A7').click({ modifiers: ['Shift'] });
    await page.keyboard.press('Delete');
    await expect(cell(main, 'A6')).toHaveText('');
    await expect(cell(main, 'A7')).toHaveText('');
    await expect(cell(main, 'D6')).toHaveText(seededSpreadsheetCellValue(6, 4));

    await cell(main, 'A1').click();
    await cell(main, 'A7').click({ modifiers: ['Shift'] });
    await main.getByRole('tab', { name: 'Data', exact: true }).click();
    const filter = main.getByTestId('spreadsheet-filter-toggle');
    await filter.click();
    for (const row of [6, 7]) {
      await expect(rowHeader(main, row)).toHaveCount(0);
      await expect(cell(main, `D${row}`)).toHaveCount(0);
    }
    await expect(rowHeader(main, 5)).toBeVisible();
    await expect(cell(main, 'D8')).toHaveText(seededSpreadsheetCellValue(8, 4));

    await filter.click();
    for (const row of [6, 7]) {
      await expect(rowHeader(main, row)).toBeVisible();
      await expect(cell(main, `D${row}`)).toHaveText(seededSpreadsheetCellValue(row, 4));
    }
  });

  test('sorting moves explicit and General number formats with their source records', async ({ page }) => {
    await forcePlatform(page, 'Win32', 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36');
    const main = await openSpreadsheetGrid(page);
    await cell(main, 'B2').click();
    const before = (await applyOperationCalls(page)).length;
    await page.keyboard.press('Control+Shift+KeyN');
    await expect.poll(async () => (await applyOperationCalls(page)).length).toBe(before + 1);
    await page.keyboard.press('Control+Shift+KeyN');
    await expect.poll(async () => (await applyOperationCalls(page)).length).toBe(before + 2);
    await cell(main, 'B2').click();
    await cell(main, 'B3').click({ modifiers: ['Shift'] });
    await expect(selectionLabel(main)).toHaveText('B2:B3');
    await main.getByRole('tab', { name: 'Data', exact: true }).click();
    await main.getByTestId('spreadsheet-sort-descending').click();
    await expect.poll(async () => (await applyOperationCalls(page)).length).toBe(before + 3);
    const requests = await applyOperationCalls(page);
    expect(requests.at(-1).operations[0].cells).toEqual([
      { cell_ref: 'B2', value: Number(seededSpreadsheetCellValue(3, 2)), number_format: { code: 'General' } },
      { cell_ref: 'B3', value: Number(seededSpreadsheetCellValue(2, 2)), number_format: { code: '#,##0.00' } },
    ]);
  });

  test('drag-select cost does not scale with the viewport cell count', async ({ page }) => {
    await page.setViewportSize({ width: 900, height: 620 });
    const main = await openSpreadsheetGrid(page);
    const small = await measureDragStepCost(page, main, { width: 900, height: 620 });
    const large = await measureDragStepCost(page, main, { width: 2560, height: 1400 });

    // eslint-disable-next-line no-console
    console.log(
      `grid drag-select: ${small.workMs.toFixed(2)}ms over ${small.cells} cells vs ` +
      `${large.workMs.toFixed(2)}ms over ${large.cells} cells ` +
      `(settle floors ${small.idleMs.toFixed(2)}ms / ${large.idleMs.toFixed(2)}ms, ` +
      `allowance ${DRAG_SCALING_ALLOWANCE}x + ${DRAG_SCALING_FLOOR_MS}ms)`
    );

    // The comparison is only meaningful if the two viewports really do hold
    // very different numbers of cells.
    expect(large.cells).toBeGreaterThan(small.cells * 2);
    expect(small.cells).toBeGreaterThan(50);

    // A selection-driven implementation costs about the same per step either
    // way. One that re-rendered every visible cell would scale with the grid,
    // and on the large viewport that is several times the small-viewport cost.
    expect(large.workMs).toBeLessThan(
      small.workMs * DRAG_SCALING_ALLOWANCE + DRAG_SCALING_FLOOR_MS
    );
  });

  test('Workmate composer remains active across surfaces until the spreadsheet is clicked', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    const composer = main.getByRole('textbox', { name: /GlassWork can work natively/i });
    await composer.fill('Alpha omega');
    await composer.evaluate((element: HTMLTextAreaElement) => {
      element.focus();
      element.setSelectionRange(6, 6);
    });

    await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await expect(composer).toBeFocused();
    await expect
      .poll(() => composer.evaluate((element: HTMLTextAreaElement) => element.selectionStart))
      .toBe(6);

    await cell(main, 'A1').click();
    await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await expect(composer).not.toBeFocused();
  });

  test('editing the first frozen column preserves its slot beside other frozen columns', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await cell(main, 'C3').click();
    await main.getByTestId('spreadsheet-ribbon-tab-view').click();
    await main.getByTestId('spreadsheet-freeze-panes').click();
    await expect(main.getByTestId('spreadsheet-freeze-column-boundary').first()).toBeVisible();
    const scroll = main.getByTestId('spreadsheet-model-scroll');
    await scroll.evaluate((element) => {
      element.scrollLeft = 80;
      element.dispatchEvent(new Event('scroll'));
    });

    // Exercise both the frozen intersection and an ordinary row. Sticky
    // editors must replace their original flex item, not follow column B.
    for (const row of [1, 4]) {
      const ref = `A${row}`;
      const first = cell(main, ref);
      const neighbor = cell(main, `B${row}`);
      const before = await first.boundingBox();
      const neighborBefore = await neighbor.boundingBox();
      expect(before).not.toBeNull();
      expect(neighborBefore).not.toBeNull();
      await first.dblclick();
      const editor = main.locator(`input[data-spreadsheet-cell="${ref}"]`);
      await expect(editor).toBeFocused();
      const editorBox = await editor.boundingBox();
      const neighborAfter = await neighbor.boundingBox();
      expect(editorBox?.x).toBeCloseTo(before!.x, 0);
      expect(editorBox?.y).toBeCloseTo(before!.y, 0);
      expect(editorBox?.width).toBeCloseTo(before!.width, 0);
      expect(neighborAfter?.x).toBeCloseTo(neighborBefore!.x, 0);
      expect((editorBox?.x ?? 0) + (editorBox?.width ?? 0)).toBeLessThanOrEqual(
        (neighborAfter?.x ?? 0) + 1
      );
      await editor.press('Escape');
      await expect(first).toHaveText(String(row * 100 + 1));
    }
  });

  test('the ribbon organizes spreadsheet commands and the formula strip has real edit controls', async ({
    page,
  }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);
    const tabIds = ['home', 'insert', 'page_layout', 'formulas', 'data', 'view', 'developer'];
    for (const id of tabIds) {
      await expect(main.getByTestId(`spreadsheet-ribbon-tab-${id}`)).toBeVisible();
    }
    // The duplicate document chrome is gone; lifecycle controls share the
    // formula strip instead.
    await expect(main.getByRole('button', { name: 'Workbench home' })).toHaveCount(0);
    await expect(main.getByTestId('spreadsheet-toolbar').getByRole('button', { name: 'v1 Current' })).toBeVisible();

    await main.getByTestId('spreadsheet-ribbon-tab-page_layout').click();
    const gridlines = main.getByTestId('spreadsheet-view-gridlines');
    await expect(gridlines).toBeChecked();
    await gridlines.uncheck();
    await expect(cell(main, 'A1')).toHaveClass(/border-transparent/);

    await cell(main, 'D4').click();
    await main.getByTestId('spreadsheet-ribbon-tab-view').click();
    await main.getByTestId('spreadsheet-freeze-panes').click();
    await expect(main.getByTestId('spreadsheet-freeze-row-boundary').first()).toBeVisible();
    await expect(main.getByTestId('spreadsheet-freeze-column-boundary').first()).toBeVisible();
    // An edit of the workbook, not of the view: it is saved and undoable.
    await expect
      .poll(async () => (await applyOperationCalls(page)).at(-1)?.operations?.[0])
      .toEqual({ type: 'set_freeze_panes', sheet_name: 'Sheet1', rows: 3, columns: 3 });
    await cell(main, 'D4').click();
    await page.keyboard.press('Control+z');
    await expect(main.getByTestId('spreadsheet-freeze-row-boundary')).toHaveCount(0);
    await main.getByTestId('spreadsheet-freeze-panes').click();
    await expect(main.getByTestId('spreadsheet-freeze-row-boundary').first()).toBeVisible();
    await main.getByTestId('spreadsheet-unfreeze-panes').click();
    await expect(main.getByTestId('spreadsheet-freeze-row-boundary')).toHaveCount(0);

    await main.getByTestId('spreadsheet-freeze-top-row').click();
    await main.getByTestId('spreadsheet-freeze-first-column').click();
    await expect(main.getByTestId('spreadsheet-freeze-row-boundary').first()).toBeVisible();
    await expect(main.getByTestId('spreadsheet-freeze-column-boundary').first()).toBeVisible();
    await main.getByTestId('spreadsheet-unfreeze-panes').click();

    await main.getByTestId('spreadsheet-ribbon-tab-home').click();
    await expect(main.getByTestId('spreadsheet-paste-special')).toHaveAttribute(
      'title',
      'Paste Special (Alt, E, S or Ctrl+Alt+V)'
    );
    await cell(main, 'B2').click();
    await page.keyboard.press('Alt');
    await page.keyboard.press('e');
    await page.keyboard.press('s');
    const pasteSpecial = page.getByTestId('spreadsheet-paste-special-dialog');
    await expect(pasteSpecial).toBeVisible();
    await page.keyboard.press('V');
    await expect(pasteSpecial.getByLabel('Values')).toBeChecked();
    await page.keyboard.press('Escape');

    const formulaBar = main.getByLabel('Formula');
    await formulaBar.click();
    await formulaBar.fill('=SUM(A1:A2)');
    await expect(main.getByTestId('spreadsheet-formula-cancel')).toBeEnabled();
    await main.getByTestId('spreadsheet-formula-cancel').click();
    await expect(formulaBar).not.toHaveValue('=SUM(A1:A2)');
    await main.getByTestId('spreadsheet-formula-insert-function').click();
    await expect(page.getByTestId('spreadsheet-function-dialog')).toBeVisible();
    await page.getByLabel('Search functions').fill('xlookup');
    await page.getByRole('button', { name: 'XLOOKUP' }).click();
    await expect(formulaBar).toHaveValue(/XLOOKUP\($/);
  });

  test('Sparkline dialog creates, edits, and clears a cell-native graph', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    // Make the adjacent destination available, then select one numeric
    // source column. The dialog proposes C2 without hiding the mapping.
    await editCell(main, page, 'C2', '');
    await cell(main, 'B2').click();
    await page.keyboard.press('Shift+ArrowDown');
    await page.keyboard.press('Shift+ArrowDown');
    await main.getByTestId('spreadsheet-ribbon-tab-insert').click();
    await main.getByTestId('spreadsheet-insert-sparkline').click();

    const dialog = page.getByTestId('spreadsheet-sparkline-dialog');
    await expect(dialog).toBeVisible();
    await expect(dialog.getByLabel('Sparkline data range')).toHaveValue('B2:B4');
    await expect(dialog.getByLabel('Sparkline location range')).toHaveValue('C2');
    await dialog.getByLabel('High point').check();
    await dialog.getByTestId('spreadsheet-sparkline-apply').click();

    await expect(cell(main, 'C2').getByTestId('spreadsheet-sparkline')).toBeVisible();
    await expect(main.getByTestId('spreadsheet-chart-card')).toHaveCount(0);
    const addChart = (await getTauriCalls(page))
      .filter((call) => call.cmd === 'spreadsheet_apply_operations')
      .flatMap((call) => ((call.args as any).request?.operations ?? []))
      .find((operation: any) => operation.type === 'add_chart');
    expect(addChart).toMatchObject({
      anchor_cell: 'C2',
      spec: {
        kind: 'line',
        placement: 'cell',
        sparkline: { kind: 'line', high_point: true },
        legend: 'none',
      },
    });
    expect(addChart).not.toHaveProperty('width');
    expect(addChart).not.toHaveProperty('height');

    await cell(main, 'C2').click({ button: 'right' });
    const menu = page.getByTestId('spreadsheet-cell-menu');
    await expect(menu.getByRole('menuitem', { name: 'Edit sparkline…' })).toBeVisible();
    await expect(menu.getByRole('menuitem', { name: 'Clear sparkline' })).toBeVisible();
    await menu.getByRole('menuitem', { name: 'Edit sparkline…' }).click();
    const editDialog = page.getByTestId('spreadsheet-sparkline-dialog');
    await expect(editDialog).toBeVisible();
    await expect(page.getByLabel('High point')).toBeChecked();
    await editDialog.getByLabel('Column').check();
    await editDialog.getByTestId('spreadsheet-sparkline-apply').click();
    await expect(cell(main, 'C2').getByTestId('spreadsheet-sparkline')).toHaveAttribute(
      'data-sparkline-kind',
      'column'
    );
    const updatedOperations = (await getTauriCalls(page))
      .filter((call) => call.cmd === 'spreadsheet_apply_operations')
      .flatMap((call) => ((call.args as any).request?.operations ?? []));
    expect(updatedOperations.some(
      (operation: any) =>
        operation.type === 'update_chart' && operation.spec?.sparkline?.kind === 'column'
    )).toBe(true);

    await cell(main, 'C2').click({ button: 'right' });
    await page.getByTestId('spreadsheet-cell-menu').getByRole('menuitem', { name: 'Clear sparkline' }).click();
    await expect(cell(main, 'C2').getByTestId('spreadsheet-sparkline')).toHaveCount(0);
    const operations = (await getTauriCalls(page))
      .filter((call) => call.cmd === 'spreadsheet_apply_operations')
      .flatMap((call) => ((call.args as any).request?.operations ?? []));
    expect(operations.some((operation: any) => operation.type === 'delete_chart')).toBe(true);
  });

  test('inserted charts keep the rendered canvas inside the fixed chart card', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await applyOperations(page, 'user', [
      {
        type: 'set_cells',
        sheet_name: 'Sheet1',
        cells: [
          { cell_ref: 'A1', value: 'Fuel' },
          { cell_ref: 'A2', value: 'Capital' },
          { cell_ref: 'A3', value: 'Total Additional' },
          { cell_ref: 'B1', value: 85.41 },
          { cell_ref: 'B2', value: 153 },
          { cell_ref: 'B3', value: 238.41 },
        ],
      },
    ]);
    await cell(main, 'A1').click();
    await page.keyboard.press('Shift+ArrowRight');
    await page.keyboard.press('Shift+ArrowDown');
    await page.keyboard.press('Shift+ArrowDown');
    await main.getByTestId('spreadsheet-ribbon-tab-insert').click();
    await main.getByTestId('spreadsheet-insert-line-chart').click();

    const card = main.getByTestId('spreadsheet-chart-card');
    const canvas = card.locator('canvas');
    await expect(canvas).toBeVisible();
    const bounds = await card.evaluate((element) => {
      const cardRect = element.getBoundingClientRect();
      const canvasRect = element.querySelector('canvas')?.getBoundingClientRect();
      return {
        card: { left: cardRect.left, top: cardRect.top, right: cardRect.right, bottom: cardRect.bottom },
        canvas: canvasRect
          ? {
              left: canvasRect.left,
              top: canvasRect.top,
              right: canvasRect.right,
              bottom: canvasRect.bottom,
            }
          : null,
      };
    });
    expect(bounds.canvas).not.toBeNull();
    expect(bounds.canvas!.left).toBeGreaterThanOrEqual(bounds.card.left - 1);
    expect(bounds.canvas!.top).toBeGreaterThanOrEqual(bounds.card.top - 1);
    expect(bounds.canvas!.right).toBeLessThanOrEqual(bounds.card.right + 1);
    expect(bounds.canvas!.bottom).toBeLessThanOrEqual(bounds.card.bottom + 1);
  });

  test('a formula committed with the formula-bar checkmark is undoable', async ({ page }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);
    await editCell(main, page, 'A1', '=B1+1');
    await cell(main, 'A1').click();
    const formulaBar = main.getByLabel('Formula');
    await formulaBar.click();
    await formulaBar.fill('=B1+2');
    await main.getByTestId('spreadsheet-formula-accept').click();
    await expect(formulaBar).toHaveValue('=B1+2');

    await page.keyboard.press('Control+z');
    await expect(formulaBar).toHaveValue('=B1+1');
  });

  test('million-row logical extents keep browser work proportional to the viewport', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    await page.evaluate(() => {
      const state = (window as any).__TAURI_MOCK_SPREADSHEET_STATE__();
      state.sheets[0].declaredTotalRows = 1_000_000;
      state.sheets[0].declaredTotalCols = 16_384;
      state.sequence += 1;
      (window as any).__TAURI_MOCK_EMIT__('spreadsheet_model:cells_updated', {
        modelId: 'e2e-spreadsheet-model',
        actor: 'performance-gate',
        sequence: state.sequence,
        refetch: true,
        sheets: [],
        sheetNames: ['Sheet1'],
        columnWidths: [],
        rowHeights: [],
      });
    });

    await expect
      .poll(async () =>
        main.locator('[data-spreadsheet-cell]').count()
      )
      .toBeGreaterThan(0);
    const visibleCells = await main.locator('[data-spreadsheet-cell]').count();
    const visibleRows = await main.locator('[data-spreadsheet-row-header]').count();
    const visibleColumns = await main.locator('[data-spreadsheet-col-header]').count();
    expect(visibleCells).toBeLessThan(1_000);
    expect(visibleRows).toBeLessThan(200);
    expect(visibleColumns).toBeLessThan(100);

    const scroll = main.getByTestId('spreadsheet-model-scroll');
    await scroll.evaluate((element) => {
      element.scrollTop = element.scrollHeight / 2;
      element.scrollLeft = element.scrollWidth / 2;
      element.dispatchEvent(new Event('scroll', { bubbles: true }));
    });
    await expect
      .poll(async () => main.locator('[data-spreadsheet-cell]').count())
      .toBeLessThan(1_000);
    await expect
      .poll(async () => {
        const headers = await main
          .locator('[data-spreadsheet-row-header]')
          .evaluateAll((elements) =>
            elements.map((element) => Number(element.getAttribute('data-spreadsheet-row-header')))
          );
        return headers.some((row) => row >= 450_000 && row <= 550_000);
      })
      .toBe(true);
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls
          .filter((call) => call.cmd === 'spreadsheet_grid_fetch_range')
          .map((call) => Number((call.args as any).request.rowStart))
          .some((row) => row >= 450_000 && row <= 550_000);
      })
      .toBe(true);
  });

  test('failed visible blocks warn, never auto-retry, and manual Retry populates the grid', async ({ page }, testInfo) => {
    const main = await openSpreadsheetGrid(page, () => mockTauriCommand(
      page, 'spreadsheet_grid_fetch_range', ({ request }) => {
        const range = request as { rowStart: number; rowEnd: number; colStart: number; colEnd: number };
        const win = window as any;
        win.__gridFailures ??= 0;
        if (range.rowStart === 1 && range.colStart === 1 && win.__gridFailures++ < 2) {
          throw new Error('fetch failed');
        }
        return {
          snapshotId: 'mock-snapshot-0', ledgerSeq: 0,
          sheetIndex: 0, sheetName: 'Sheet1', sheetNames: ['Sheet1'],
          sheetTabColors: [{ sheetName: 'Sheet1', color: null }],
          sheetFreezePanes: (window as any).__TAURI_MOCK_SPREADSHEET_STATE__().sheets
            .map((sheet: any) => ({ sheetName: sheet.name, rows: 0, columns: 0, ...sheet.freezePanes })),
          totalRows: 60, totalCols: 12, colWidths: [], rowHeights: [],
          ...range, cells: range.rowStart === 1 && range.colStart === 1
            ? [{ r: 1, c: 1, v: '101', t: 'n' }] : [],
        };
      }
    ), false);
    const warning = main.getByTestId('spreadsheet-grid-load-warning');
    await expect(warning).toBeVisible();
    await expect(cell(main, 'A1')).toBeEmpty();
    await page.screenshot({ path: testInfo.outputPath('glasssheet-load-failure.png') });
    const fetchCount = async () => (await getTauriCalls(page))
      .filter(({ cmd, args }) => cmd === 'spreadsheet_grid_fetch_range'
        && (args as any).request.rowStart === 1 && (args as any).request.colStart === 1).length;
    expect(await fetchCount()).toBe(1);
    // Another render, without a click on Retry, cannot start another fetch.
    await cell(main, 'B2').click();
    expect(await fetchCount()).toBe(1);
    await warning.getByRole('button', { name: 'Retry' }).click();
    await expect(warning).toBeVisible();
    expect(await fetchCount()).toBe(2);
    await warning.getByRole('button', { name: 'Retry' }).focus();
    await warning.getByRole('button', { name: 'Retry' }).press('Enter');
    await expect(cell(main, 'A1')).toHaveText('101');
    await expect(warning).toHaveCount(0);
    await page.screenshot({ path: testInfo.outputPath('glasssheet-load-recovered.png') });
    // The first successful response initializes the canonical tab colors and
    // serves the window, so the two failures plus this retry need three reads.
    expect(await fetchCount()).toBe(3);
  });

  test('load warning stays legible at overview zoom', async ({ page }, testInfo) => {
    const main = await openSpreadsheetGrid(page, () => mockTauriCommand(
      page, 'spreadsheet_grid_fetch_range', () => { throw new Error('fetch unavailable'); }
    ), false);
    const warning = main.getByTestId('spreadsheet-grid-load-warning');
    await expect(warning).toBeVisible();
    const normalWarning = await warning.boundingBox();
    await main.getByTestId('spreadsheet-zoom-value').click();
    await main.getByTestId('spreadsheet-zoom-input').fill('10');
    await main.getByTestId('spreadsheet-zoom-input').press('Enter');
    const overviewWarning = await warning.boundingBox();
    expect(overviewWarning?.height).toBe(normalWarning?.height);
    await page.screenshot({ path: testInfo.outputPath('glasssheet-load-failure-overview.png') });
    await main.getByTestId('spreadsheet-zoom-value').click();
    await main.getByTestId('spreadsheet-zoom-input').fill('100');
    await main.getByTestId('spreadsheet-zoom-input').press('Enter');
    await expect(warning.getByRole('button', { name: 'Retry' })).toBeVisible();
  });

  test('offscreen failure does not warn until a frozen pane brings it into scope', async ({ page }) => {
    const main = await openSpreadsheetGrid(page, () => mockTauriCommand(
      page, 'spreadsheet_grid_fetch_range', ({ request }) => {
        const range = request as { rowStart: number; rowEnd: number; colStart: number; colEnd: number };
        if (range.rowStart === 1 && range.colStart === 1) throw new Error('fetch failed');
        return {
          snapshotId: 'mock-snapshot-0', ledgerSeq: 0,
          sheetIndex: 0, sheetName: 'Sheet1', sheetNames: ['Sheet1'],
          sheetTabColors: [{ sheetName: 'Sheet1', color: null }],
          sheetFreezePanes: (window as any).__TAURI_MOCK_SPREADSHEET_STATE__().sheets
            .map((sheet: any) => ({ sheetName: sheet.name, rows: 0, columns: 0, ...sheet.freezePanes })),
          totalRows: 60, totalCols: 12, colWidths: [], rowHeights: [],
          ...range, cells: [],
        };
      }
    ), false);
    const warning = main.getByTestId('spreadsheet-grid-load-warning');
    await expect(warning).toBeVisible();
    const scroll = main.getByTestId('spreadsheet-model-scroll');
    await scroll.evaluate((element) => { element.scrollTop = 12_000; });
    await expect(main.locator('[data-spreadsheet-row-header="350"]').first()).toBeVisible();
    await expect(warning).toHaveCount(0);
    await main.getByTestId('spreadsheet-ribbon-tab-view').click();
    await main.getByTestId('spreadsheet-freeze-top-row').click();
    await expect(warning).toBeVisible();
    // Freeze controls can cause a focus/resume revalidation; the warning
    // must stay scoped to the frozen row even when the main viewport moved.
    await expect(cell(main, 'A1')).toBeVisible();
  });

  test('renders the seeded sheet from spreadsheet_grid_fetch_range', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    await expect(cell(main, 'B2')).toHaveText(seededSpreadsheetCellValue(2, 2));
    await expect(cell(main, 'C3')).toHaveText(seededSpreadsheetCellValue(3, 3));
    // Spreadsheet identity lives only in the title-bar tab; the formula row
    // keeps the version control without repeating the path or filename.
    await expect(main.getByText('/tmp/model-project/model.xlsx')).toHaveCount(0);
    await expect(main.getByText('v1 Current', { exact: true })).toHaveCount(1);
    const calls = await getTauriCalls(page);
    const fetches = calls.filter((call) => call.cmd === 'spreadsheet_grid_fetch_range');
    expect(fetches.length).toBeGreaterThan(0);
    expect((fetches[0].args as any).request.modelId).toBe(MODEL_ID);
  });

  test('new-sheet controls create unique tabs and double-click renames a tab', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    const tabs = main.getByTestId('spreadsheet-sheet-tabs');
    const addSheet = tabs.getByRole('button', { name: 'Insert Sheet' });

    await expect(addSheet).not.toHaveAttribute('title');
    await addSheet.hover();
    await expect(page.locator('div[role="tooltip"]')).toContainText('Insert Sheet');
    await expect(page.locator('div[role="tooltip"]')).toContainText('⇧F11');

    await addSheet.click();
    await expect(tabs.getByRole('button', { name: 'Sheet2', exact: true })).toBeVisible();
    await expect(tabs.getByRole('button', { name: 'Sheet2', exact: true })).toHaveClass(/bg-primary/);
    await expect
      .poll(async () => (await applyOperationCalls(page)).at(-1)?.operations?.[0])
      .toEqual({ type: 'add_sheet', name: 'Sheet2' });

    await addSheet.click();
    await expect(tabs.getByRole('button', { name: 'Sheet3', exact: true })).toBeVisible();
    await expect(tabs.getByRole('button', { name: 'Sheet3', exact: true })).toHaveClass(/bg-primary/);

    await cell(main, 'A1').click();
    await page.keyboard.press('Shift+F11');
    await expect(tabs.getByRole('button', { name: 'Sheet4', exact: true })).toBeVisible();
    await expect(tabs.getByRole('button', { name: 'Sheet4', exact: true })).toHaveClass(/bg-primary/);
    // Excel parity (Windows round 3 finding #4): Shift+F11 inserts BEFORE
    // the active sheet — Sheet3 was active at position 2, so the op names
    // index 2 — while the "+" button keeps appending (no index above).
    await expect
      .poll(async () => (await applyOperationCalls(page)).at(-1)?.operations?.[0])
      .toEqual({ type: 'add_sheet', name: 'Sheet4', index: 2 });

    await tabs.getByRole('button', { name: 'Sheet4', exact: true }).dblclick();
    const renameInput = tabs.getByRole('textbox', { name: 'Rename sheet Sheet4' });
    await expect(renameInput).toBeFocused();
    await renameInput.fill('Forecast');
    await renameInput.press('Enter');
    await expect(tabs.getByRole('button', { name: 'Forecast', exact: true })).toHaveClass(
      /bg-primary/
    );
    await expect
      .poll(async () => (await applyOperationCalls(page)).at(-1)?.operations?.[0])
      .toEqual({ type: 'rename_sheet', old: 'Sheet4', new: 'Forecast' });
  });

  test('many sheet tabs stay inside Workbench and use dedicated tab arrows', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await applyOperations(
      page,
      'tab-overflow-test',
      Array.from({ length: 20 }, (_unused, index) => ({
        type: 'add_sheet',
        name: `Long Sheet ${index + 2}`,
      }))
    );
    const tabs = main.getByTestId('spreadsheet-sheet-tabs');
    const strip = main.getByTestId('spreadsheet-sheet-tab-strip');
    const sheetScrollbar = main.getByTestId('spreadsheet-horizontal-scrollbar');
    const addSheet = tabs.getByRole('button', { name: 'Insert Sheet' });
    await expect(tabs.getByRole('button', { name: 'Long Sheet 21', exact: true })).toBeAttached();
    await expect(sheetScrollbar).toBeVisible();
    await expect(addSheet).toBeVisible();

    const geometry = await Promise.all([
      tabs.boundingBox(),
      main.boundingBox(),
      sheetScrollbar.boundingBox(),
      addSheet.boundingBox(),
    ]);
    expect((geometry[0]?.x ?? 0) + (geometry[0]?.width ?? 0)).toBeLessThanOrEqual(
      (geometry[1]?.x ?? 0) + (geometry[1]?.width ?? 0) + 1
    );
    expect(geometry[2]?.y).toBeGreaterThanOrEqual(geometry[0]?.y ?? 0);
    expect((geometry[2]?.y ?? 0) + (geometry[2]?.height ?? 0)).toBeLessThanOrEqual(
      (geometry[0]?.y ?? 0) + (geometry[0]?.height ?? 0) + 1
    );
    await expect
      .poll(() => strip.evaluate((element) => element.scrollWidth > element.clientWidth))
      .toBe(true);
    await tabs.getByRole('button', { name: 'Scroll sheet tabs right' }).click();
    await expect.poll(() => strip.evaluate((element) => element.scrollLeft)).toBeGreaterThan(0);
    const addSheetAfterTabScroll = await addSheet.boundingBox();
    expect(addSheetAfterTabScroll?.x).toBeCloseTo(geometry[3]?.x ?? 0, 0);

    // Footer sheet-scroll arrows snap to real column boundaries, independent
    // of the separately scrolling tab strip.
    const modelScroll = main.getByTestId('spreadsheet-model-scroll');
    await modelScroll.evaluate((element) => {
      element.scrollLeft = 0;
      element.dispatchEvent(new Event('scroll'));
    });
    const firstColumnWidth = (await colHeader(main, 'A').boundingBox())?.width ?? 0;
    await main.getByRole('button', { name: 'Scroll sheet right one column' }).click();
    await expect
      .poll(() => modelScroll.evaluate((element) => element.scrollLeft))
      .toBeCloseTo(firstColumnWidth, 0);
    await main.getByRole('button', { name: 'Scroll sheet left one column' }).click();
    await expect.poll(() => modelScroll.evaluate((element) => element.scrollLeft)).toBe(0);
    // The tab strip must never widen the application canvas and create the
    // second, page-level horizontal scrollbar seen in the Windows report.
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(
      await page.evaluate(() => document.documentElement.clientWidth)
    );
  });

  test('sheet tab menu deletes, reuses live names, copies, moves, and colors tabs', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    const tabs = main.getByTestId('spreadsheet-sheet-tabs');
    const addSheet = tabs.getByRole('button', { name: 'Insert Sheet' });

    await addSheet.click();
    const sheet2 = tabs.getByRole('button', { name: 'Sheet2', exact: true });
    await sheet2.click({ button: 'right' });
    await expect
      .poll(() => page.evaluate(() => window.getSelection()?.toString() ?? ''))
      .toBe('');
    await expect(
      page.getByTestId('spreadsheet-sheet-context-menu').getByText('Insert Sheet', { exact: true })
    ).toHaveCount(0);
    await page.getByTestId('spreadsheet-sheet-context-menu').getByText('Delete', { exact: true }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Delete', exact: true }).click();
    await expect(sheet2).toHaveCount(0);

    // Naming is derived from the current workbook, not names that once
    // existed: deleting Sheet2 makes Sheet2 the next available name again.
    await addSheet.click();
    await expect(tabs.getByRole('button', { name: 'Sheet2', exact: true })).toBeVisible();
    await expect
      .poll(async () => (await applyOperationCalls(page)).at(-1)?.operations?.[0])
      .toEqual({ type: 'add_sheet', name: 'Sheet2' });

    await tabs.getByRole('button', { name: 'Sheet2', exact: true }).click({ button: 'right' });
    await page
      .getByTestId('spreadsheet-sheet-context-menu')
      .getByText('Tab Color', { exact: true })
      .click();
    await page.getByTestId('spreadsheet-tab-color-menu').getByTitle('Input blue').click();
    await expect
      .poll(async () => (await applyOperationCalls(page)).at(-1)?.operations?.[0])
      .toEqual({ type: 'set_sheet_tab_color', name: 'Sheet2', color: '#0000FF' });

    await tabs.getByRole('button', { name: 'Sheet1', exact: true }).click({ button: 'right' });
    await page
      .getByTestId('spreadsheet-sheet-context-menu')
      .getByText('Move or Copy', { exact: true })
      .click();
    const moveCopyDialog = page.getByRole('dialog');
    await moveCopyDialog.getByLabel('Create a copy').check();
    await moveCopyDialog.getByLabel('Before sheet').click();
    await page.getByRole('option', { name: '(move to end)' }).click();
    await moveCopyDialog.getByRole('button', { name: 'Copy', exact: true }).click();
    await expect(tabs.getByRole('button', { name: 'Sheet1 (2)', exact: true })).toBeVisible();
    await expect
      .poll(async () => (await applyOperationCalls(page)).at(-1)?.operations?.[0])
      .toEqual({ type: 'copy_sheet', source: 'Sheet1', name: 'Sheet1 (2)', index: 2 });

    const copiedTab = tabs.getByRole('button', { name: 'Sheet1 (2)', exact: true });
    const firstTab = tabs.getByRole('button', { name: 'Sheet1', exact: true });
    const [copiedBox, firstBox] = await Promise.all([copiedTab.boundingBox(), firstTab.boundingBox()]);
    expect(copiedBox).not.toBeNull();
    expect(firstBox).not.toBeNull();
    await page.mouse.move(copiedBox!.x + copiedBox!.width / 2, copiedBox!.y + copiedBox!.height / 2);
    await page.mouse.down();
    await page.mouse.move(firstBox!.x + 1, firstBox!.y + firstBox!.height / 2, { steps: 6 });
    await page.mouse.up();
    await expect
      .poll(async () => (await applyOperationCalls(page)).at(-1)?.operations?.[0])
      .toEqual({ type: 'move_sheet', name: 'Sheet1 (2)', index: 0 });
    await expect(tabs.locator('[data-sheet-name]').nth(0)).toHaveAttribute('data-sheet-name', 'Sheet1 (2)');
  });

  test('Move or Copy can target another Workbench spreadsheet', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    const tabs = main.getByTestId('spreadsheet-sheet-tabs');
    await tabs.getByRole('button', { name: 'Sheet1', exact: true }).click({ button: 'right' });
    await page
      .getByTestId('spreadsheet-sheet-context-menu')
      .getByText('Move or Copy', { exact: true })
      .click();

    const dialog = page.getByRole('dialog');
    await dialog.getByLabel('To workbook').click();
    await page.getByRole('option', { name: 'Archive workbook' }).click();
    await expect(dialog.getByLabel('Before sheet')).toContainText('(move to end)');
    await dialog.getByLabel('Before sheet').click();
    await page.getByRole('option', { name: 'Before Archive' }).click();
    await dialog.getByLabel('Create a copy').check();
    await dialog.getByRole('button', { name: 'Copy', exact: true }).click();

    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls
          .filter((call) => call.cmd === 'spreadsheet_transfer_sheet')
          .at(-1)?.args;
      })
      .toEqual({
        request: {
          sourceModelId: MODEL_ID,
          targetModelId: 'e2e-spreadsheet-target-model',
          sourceSheetName: 'Sheet1',
          targetIndex: 0,
          moveSource: false,
          actor: 'user',
          expectedSourceSnapshotId: 'mock-snapshot-0',
          expectedSourceLedgerSeq: 0,
          expectedTargetSnapshotId: 'mock-snapshot-0',
          expectedTargetLedgerSeq: 0,
        },
      });
  });

  test('each sheet restores its own previous active cell', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    const tabs = main.getByTestId('spreadsheet-sheet-tabs');

    await cell(main, 'C10').click();
    await expect(selectionLabel(main)).toHaveText('C10');

    await tabs.getByRole('button', { name: 'Insert Sheet' }).click();
    await expect(tabs.getByRole('button', { name: 'Sheet2', exact: true })).toHaveClass(
      /bg-primary/
    );
    await expect(selectionLabel(main)).toHaveText('A1');
    await cell(main, 'D4').click();
    await expect(selectionLabel(main)).toHaveText('D4');

    await tabs.getByRole('button', { name: 'Sheet1', exact: true }).click();
    await expect(selectionLabel(main)).toHaveText('C10');
    await expect(cell(main, 'C10')).toHaveClass(/ring-2/);
    await expect(colHeader(main, 'C')).toHaveAttribute('data-active', 'true');
    await expect(rowHeader(main, 10)).toHaveAttribute('data-active', 'true');

    await tabs.getByRole('button', { name: 'Sheet2', exact: true }).click();
    await expect(selectionLabel(main)).toHaveText('D4');
    await expect(cell(main, 'D4')).toHaveClass(/ring-2/);
  });

  test('sheet tabs restore both scroll axes independently of the active cell', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    const tabs = main.getByTestId('spreadsheet-sheet-tabs');
    const scroll = main.getByTestId('spreadsheet-model-scroll');
    const viewport = () => scroll.evaluate((element) => ({
      top: element.scrollTop, left: element.scrollLeft,
    }));
    const moveViewport = async (top: number, left: number) => {
      await scroll.evaluate((element, position) => {
        element.scrollTop = position.top;
        element.scrollLeft = position.left;
        element.dispatchEvent(new Event('scroll', { bubbles: true }));
      }, { top, left });
      await expect.poll(viewport).toEqual({ top, left });
    };

    await cell(main, 'C10').click();
    await moveViewport(144, 90);
    await tabs.getByRole('button', { name: 'Insert Sheet' }).click();
    await expect(selectionLabel(main)).toHaveText('A1');
    await expect.poll(viewport).toEqual({ top: 0, left: 0 });
    await cell(main, 'D4').click();
    // An active cell may be offscreen after ordinary scrolling. Returning
    // to this sheet must preserve that view rather than reveal the cell.
    await moveViewport(1200, 500);

    await tabs.getByRole('button', { name: 'Sheet1', exact: true }).click();
    await expect(selectionLabel(main)).toHaveText('C10');
    await expect.poll(viewport).toEqual({ top: 144, left: 90 });
    await tabs.getByRole('button', { name: 'Sheet2', exact: true }).click();
    await expect(selectionLabel(main)).toHaveText('D4');
    await expect.poll(viewport).toEqual({ top: 1200, left: 500 });

    // Explicit keyboard navigation still brings its destination into view.
    await main.getByTestId('spreadsheet-grid-region').press('ArrowDown');
    await expect(selectionLabel(main)).toHaveText('D5');
    await expect.poll(async () => (await viewport()).top).toBeLessThan(1200);
    await expect(cell(main, 'D5')).toBeInViewport();
  });

  test('wheel-scrolling past the extent edge never snaps back to the clicked cell', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    const scroll = main.getByTestId('spreadsheet-model-scroll');
    await cell(main, 'C3').click();
    await expect(selectionLabel(main)).toHaveText('C3');
    // Record every position the grid scrolls through: a snap back to C3 can
    // land between two wheel steps, where step-by-step reads would miss it.
    await scroll.evaluate((element) => {
      const samples = { top: [] as number[], left: [] as number[] };
      (window as any).__gridScrollSamples = samples;
      element.addEventListener('scroll', () => {
        samples.top.push(element.scrollTop);
        samples.left.push(element.scrollLeft);
      });
    });
    const offset = (axis: 'top' | 'left') => scroll.evaluate(
      (element, key) => (key === 'top' ? element.scrollTop : element.scrollLeft),
      axis
    );
    const extent = () => scroll.evaluate((element) => ({
      height: element.scrollHeight, width: element.scrollWidth,
    }));
    const box = await scroll.boundingBox();
    await page.mouse.move(box!.x + box!.width / 2, box!.y + box!.height / 2);

    // Wheel well past the initial 1000-row / 52-column extent; nearing its
    // edge grows the extent, which used to re-run C3's reveal.
    const initial = await extent();
    for (const axis of ['top', 'left'] as const) {
      const edge = axis === 'top' ? initial.height : initial.width;
      for (let step = 0; step < Math.ceil(edge / 1000) + 5; step += 1) {
        const previous = await offset(axis);
        await page.mouse.wheel(axis === 'left' ? 1000 : 0, axis === 'top' ? 1000 : 0);
        await expect.poll(() => offset(axis)).toBeGreaterThan(previous);
      }
      expect(await offset(axis)).toBeGreaterThan(edge);
    }
    const grown = await extent();
    expect(grown.height).toBeGreaterThan(initial.height);
    expect(grown.width).toBeGreaterThan(initial.width);
    const samples = await page.evaluate(() => (window as any).__gridScrollSamples);
    const drops = (values: number[]) =>
      values.filter((value, index) => index > 0 && value < values[index - 1]);
    expect(drops(samples.top)).toEqual([]);
    expect(drops(samples.left)).toEqual([]);

    // A new navigation still reveals its target from far away.
    await main.getByTestId('spreadsheet-grid-region').press('ArrowDown');
    await expect(selectionLabel(main)).toHaveText('C4');
    await expect(cell(main, 'C4')).toBeInViewport();
  });

  test("a scroll right after a click survives the reveal's next frame", async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    const scroll = main.getByTestId('spreadsheet-model-scroll');
    const target = await cell(main, 'C3').boundingBox();
    // Hold the page's animation frames so the scroll below lands before the
    // click's next frame, as it can under CPU load; then run them.
    await page.evaluate(() => {
      const held = new Map<number, FrameRequestCallback>();
      const request = window.requestAnimationFrame;
      const cancel = window.cancelAnimationFrame;
      let nextId = 0;
      window.requestAnimationFrame = (callback) => {
        nextId += 1;
        held.set(nextId, callback);
        return nextId;
      };
      window.cancelAnimationFrame = (id) => held.delete(id);
      (window as any).__releaseFrames = () => {
        window.requestAnimationFrame = request;
        window.cancelAnimationFrame = cancel;
        held.forEach((callback) => callback(performance.now()));
      };
    });
    await page.mouse.click(target!.x + target!.width / 2, target!.y + target!.height / 2);
    await expect(selectionLabel(main)).toHaveText('C3');
    await scroll.evaluate((element) => {
      element.scrollTop = 1200;
      element.scrollLeft = 500;
    });
    await page.evaluate(() => (window as any).__releaseFrames());
    await page.evaluate(() => new Promise((resolve) => {
      requestAnimationFrame(() => requestAnimationFrame(resolve));
    }));
    expect(await scroll.evaluate((element) => [element.scrollTop, element.scrollLeft]))
      .toEqual([1200, 500]);
  });

  test('a reveal beyond the extent grows the grid and lands in view', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await mockTauriCommand(page, 'spreadsheet_checks_list', () => [
      {
        assertionId: 'assert_far',
        label: 'Far check',
        formula: '=1=1',
        status: 'pass',
        message: "Assertion 'Far check' passed",
        tolerance: null,
        sheetName: 'Sheet1',
        cellRef: 'C5000',
      },
    ]);
    // The checks pill re-reads its list on the model's cells_updated event.
    await page.evaluate(() => {
      (window as any).__TAURI_MOCK_EMIT__('spreadsheet_model:cells_updated', {
        modelId: 'e2e-spreadsheet-model',
        actor: 'checks-refresh',
        sequence: (window as any).__TAURI_MOCK_SPREADSHEET_STATE__().sequence,
        refetch: false,
        sheets: [],
        sheetNames: ['Sheet1'],
        columnWidths: [],
        rowHeights: [],
      });
    });

    await main.getByTestId('verification-summary').click();
    const panel = main.getByTestId('verification-panel');
    await panel.getByRole('button', { name: 'Sheet1!C5000' }).click();
    // Row 5000 lies past the 1000-row extent: the reveal waits for the
    // extent to grow, then scrolls the target into view.
    await expect(selectionLabel(main)).toHaveText('C5000');
    await expect(cell(main, 'C5000')).toBeInViewport();
  });

  test('highlights the active cell row and column headers', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'C3').click();
    await expect(colHeader(main, 'C')).toHaveAttribute('data-active', 'true');
    await expect(rowHeader(main, 3)).toHaveAttribute('data-active', 'true');
    await expect(colHeader(main, 'A')).not.toHaveAttribute('data-active', 'true');
    await expect(rowHeader(main, 1)).not.toHaveAttribute('data-active', 'true');

    const activeBackground = await colHeader(main, 'C').evaluate(
      (element) => getComputedStyle(element).backgroundColor
    );
    const inactiveBackground = await colHeader(main, 'B').evaluate(
      (element) => getComputedStyle(element).backgroundColor
    );
    expect(activeBackground).not.toBe(inactiveBackground);
    const [labelBox, gutterBox] = await Promise.all([
      selectionLabel(main).boundingBox(),
      rowHeader(main, 3).boundingBox(),
    ]);
    expect(labelBox).not.toBeNull();
    expect(gutterBox).not.toBeNull();
    expect(Math.abs(
      (labelBox!.x + labelBox!.width) - (gutterBox!.x + gutterBox!.width)
    )).toBeLessThanOrEqual(1);

    await cell(main, 'F8').click();
    await expect(colHeader(main, 'F')).toHaveAttribute('data-active', 'true');
    await expect(rowHeader(main, 8)).toHaveAttribute('data-active', 'true');
    await expect(colHeader(main, 'C')).not.toHaveAttribute('data-active', 'true');
    await expect(rowHeader(main, 3)).not.toHaveAttribute('data-active', 'true');
  });

  test('editing a cell sends one set_cells op and repaints from the mock event', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    await editCell(main, page, 'B2', '4242');

    await expect
      .poll(async () => {
        const requests = await applyOperationCalls(page);
        return requests.some(
          (request) =>
            request.modelId === MODEL_ID &&
            request.operations?.some(
              (op: any) =>
                op.type === 'set_cells' &&
                op.cells?.some((edit: any) => edit.cell_ref === 'B2' && String(edit.value) === '4242')
            )
        );
      })
      .toBeTruthy();

    // The grid repaints from spreadsheet_model:cells_updated, which the mock
    // fires as the apply resolves.
    await expect(cell(main, 'B2')).toHaveText('4242');
  });

  test('a slow large-workbook commit stays visible and blocks premature inspection', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    await mockTauriCommand(
      page,
      'spreadsheet_apply_operations',
      () =>
        new Promise((resolve) => {
          (window as any).__RELEASE_SLOW_CELL_APPLY__ = () =>
            resolve({ applied: true, sequence: 9001, changedCells: 1 });
        })
    );

    await cell(main, 'B2').dblclick();
    const editor = main.locator('input[data-spreadsheet-cell="B2"]');
    await editor.fill('4242');
    await editor.press('Enter');

    // The draft becomes a provisional cache value immediately instead of
    // disappearing while the native calculation/projection pass runs.
    await expect(cell(main, 'B2')).toHaveText('4242');
    await expect(cell(main, 'B2')).toHaveAttribute('data-edit-pending', 'true');
    await expect(main.getByRole('button', { name: 'Applying edit…' })).toBeDisabled();

    await page.evaluate(() => (window as any).__RELEASE_SLOW_CELL_APPLY__());
    await expect(cell(main, 'B2')).not.toHaveAttribute('data-edit-pending', 'true');
    await expect(main.getByRole('button', { name: 'Inspect changes' })).toBeEnabled();
  });

  test('a slow undo exposes the same pending cell and toolbar state as an edit', async ({
    page,
  }) => {
    await forcePlatform(
      page,
      'MacIntel',
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);
    await cell(main, 'B2').click();
    await mockTauriCommand(
      page,
      'spreadsheet_undo',
      () =>
        new Promise((resolve) => {
          (window as any).__RELEASE_SLOW_UNDO__ = () =>
            resolve({ applied: true, sequence: 9002, changedCells: 1 });
        })
    );

    await page.keyboard.press('Meta+z');

    await expect(cell(main, 'B2')).toHaveAttribute('data-edit-pending', 'true');
    await expect(main.getByRole('button', { name: 'Applying edit…' })).toBeDisabled();

    await page.evaluate(() => (window as any).__RELEASE_SLOW_UNDO__());
    await expect(cell(main, 'B2')).not.toHaveAttribute('data-edit-pending', 'true');
    await expect(main.getByRole('button', { name: 'Inspect changes' })).toBeEnabled();
  });

  test('Inspect changes stays inside the artifact, shows cell details, and safely reverts', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await applyOperations(page, 'agent:run-inspection', [
      {
        type: 'set_cells',
        sheet_name: 'Sheet1',
        cells: [
          { cell_ref: 'B2', value: 4242 },
          { cell_ref: 'C2', formula: '=B2*2' },
        ],
      },
    ]);

    await main.getByRole('button', { name: 'Inspect changes' }).click();
    const inspector = main.getByTestId('spreadsheet-change-inspector');
    await expect(inspector).toBeVisible();
    await expect(inspector.getByText('Workbench · 1 operation')).toBeVisible();
    await expect(inspector.getByText('Edited 2 cells')).toBeVisible();
    await expect(inspector.getByText('Sheet1 · B2, C2')).toBeVisible();
    await expect(inspector.getByText('4242', { exact: true })).toBeVisible();
    await expect(inspector.getByText('=B2*2', { exact: true })).toBeVisible();

    const artifact = main.getByTestId('workbench-artifact-region');
    const panel = main.getByTestId('artifact-inspector-panel');
    const [artifactBox, panelBox] = await Promise.all([artifact.boundingBox(), panel.boundingBox()]);
    expect(artifactBox).not.toBeNull();
    expect(panelBox).not.toBeNull();
    expect(panelBox!.y).toBeGreaterThanOrEqual(artifactBox!.y);
    expect(panelBox!.y + panelBox!.height).toBeLessThanOrEqual(
      artifactBox!.y + artifactBox!.height
    );

    // Cancel keeps the change: the shell's window.confirm is always truthy
    // (see the mock), so only the awaited native dialog can stop a revert.
    page.once('dialog', (dialog) => void dialog.dismiss());
    await inspector.getByRole('button', { name: 'Reverse Batch Operation' }).click();
    await expect
      .poll(async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'plugin:dialog|message').length)
      .toBe(1);
    expect((await getTauriCalls(page)).some((call) => call.cmd === 'spreadsheet_revert_batch')).toBe(false);
    await expect(cell(main, 'B2')).toHaveText('4242');

    page.once('dialog', (dialog) => dialog.accept());
    await inspector.getByRole('button', { name: 'Reverse Batch Operation' }).click();
    await expect(cell(main, 'B2')).toHaveText(seededSpreadsheetCellValue(2, 2));
    await expect(cell(main, 'C2')).toHaveText(seededSpreadsheetCellValue(2, 3));
    await expect(inspector.getByText('Reverted')).toBeVisible();
    await expect(page.getByText(/Spreadsheet (batch )?operation reversed/)).toHaveCount(0);
  });

  test('Inspect changes renders the saved prior value alongside the edited cell', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await mockTauriCommand(page, 'spreadsheet_change_batches_list', () => [{
      sequence: 1, actor: 'user', createdAt: '2026-12-22T00:00:00Z', active: true, canRevert: true,
      operations: [{ type: 'set_cell', sheet: 'Margin Review', cell: 'E3', value: 23 }],
      previousCellValues: { 0: [29] },
    }]);
    await main.getByRole('button', { name: 'Inspect changes' }).click();
    const inspector = main.getByTestId('spreadsheet-change-inspector');
    await expect(inspector.getByText('Previous value / formula', { exact: true })).toBeVisible();
    const row = inspector.getByText('E3', { exact: true }).locator('..');
    await expect(row.getByText('29', { exact: true })).toBeVisible();
    await expect(row.getByText('23', { exact: true })).toBeVisible();
  });

  test('Inspect changes calls a one-cell reversal an operation, not a batch operation', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    await editCell(main, page, 'B2', '4242');
    await main.getByRole('button', { name: 'Inspect changes' }).click();
    const inspector = main.getByTestId('spreadsheet-change-inspector');
    await expect(inspector.getByRole('button', { name: 'Reverse Operation' })).toBeVisible();
    await expect(
      inspector.getByRole('button', { name: 'Reverse Batch Operation' })
    ).toHaveCount(0);
  });

  test('a cell source renders as a click-through provenance chip', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await applyOperations(page, 'agent:run-source', [
      {
        type: 'set_cells',
        sheet_name: 'Sheet1',
        cells: [{ cell_ref: 'B2', value: 99 }],
      },
      {
        type: 'attach_source',
        sheet: 'Sheet1',
        cell: 'B2',
        title: 'FY27 consensus',
        uri: 'https://example.com/consensus',
        source_type: 'web',
        excerpt: 'Median analyst estimate',
      },
    ]);

    const chip = main.getByTestId('spreadsheet-cell-source-B2');
    await expect(chip).toBeVisible();
    await chip.click();
    await expect(main.getByText('Source Reference')).toBeVisible();
    await expect(main.getByText('FY27 consensus', { exact: true })).toBeVisible();
    await expect(main.getByText('Sheet1!B2', { exact: true })).toBeVisible();
    await expect(main.getByText('Median analyst estimate')).toBeVisible();
  });

  test('a user can attach exact provenance from the cell context menu', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await cell(main, 'C3').click({ button: 'right' });
    const menu = main.getByTestId('spreadsheet-cell-menu');
    await menu.getByRole('menuitem', { name: 'Attach source…' }).click();

    const dialog = page.getByTestId('spreadsheet-source-dialog');
    await expect(dialog).toBeVisible();
    await expect(dialog.getByText('Attach source for C3')).toBeVisible();
    await dialog.getByTestId('spreadsheet-source-title').fill('FY26 10-K');
    await dialog.getByTestId('spreadsheet-source-uri').fill('https://example.com/fy26-10k');
    await dialog
      .getByTestId('spreadsheet-source-excerpt')
      .fill('Reported revenue was $42 million.');
    await dialog.getByTestId('spreadsheet-source-attach').click();

    const chip = main.getByTestId('spreadsheet-cell-source-C3');
    await expect(chip).toBeVisible();
    const requests = await applyOperationCalls(page);
    expect(requests.at(-1)?.actor).toBe('user');
    expect(requests.at(-1)?.operations).toEqual([
      expect.objectContaining({
        type: 'attach_source',
        sheet: 'Sheet1',
        cell: 'C3',
        title: 'FY26 10-K',
        uri: 'https://example.com/fy26-10k',
        source_type: 'web',
        excerpt: 'Reported revenue was $42 million.',
      }),
    ]);

    await chip.click();
    await expect(main.getByText('Source Reference')).toBeVisible();
    await expect(main.getByText('FY26 10-K', { exact: true })).toBeVisible();
    await expect(main.getByText('Sheet1!C3', { exact: true })).toBeVisible();
    await expect(main.getByText('Reported revenue was $42 million.')).toBeVisible();
    await expect(
      main.getByRole('button', { name: 'Open source: https://example.com/fy26-10k' })
    ).toBeVisible();
    await expect(main.getByText(/Connector:|Anchor:|Page:|Reference:/)).toHaveCount(0);
    await expect(page.getByText(/Source attached to/)).toHaveCount(0);

    await main.getByRole('button', { name: 'Edit source' }).click();
    await expect(dialog).toBeVisible();
    await expect(dialog.getByText('Edit source for C3')).toBeVisible();
    await dialog.getByTestId('spreadsheet-source-title').fill('FY26 filing note');
    await dialog.getByTestId('spreadsheet-source-uri').fill('');
    await dialog.getByTestId('spreadsheet-source-attach').click();
    await expect(dialog).toHaveCount(0);

    await chip.click();
    await expect(main.getByText('FY26 filing note', { exact: true })).toBeVisible();
    await expect(main.getByRole('button', { name: /^Open source:/ })).toHaveCount(0);
    await main.getByRole('button', { name: 'Edit source' }).click();
    await dialog.getByTestId('spreadsheet-source-remove').click();
    await expect(chip).toHaveCount(0);
    const afterRemove = await applyOperationCalls(page);
    expect(afterRemove.at(-1)?.operations).toEqual([
      { type: 'remove_source', sheet: 'Sheet1', cell: 'C3' },
    ]);
  });

  // The app's mod() helper takes Cmd on macOS and Ctrl elsewhere, so each
  // modifier path gets its own test with the platform pinned to match.
  const UNDO_PLATFORMS = [
    {
      label: 'metaKey (macOS)',
      platform: 'MacIntel',
      userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36',
      chord: 'Meta+z',
    },
    {
      label: 'ctrlKey (Windows/Linux)',
      platform: 'Win32',
      userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36',
      chord: 'Control+z',
    },
  ] as const;

  for (const { label, platform, userAgent, chord } of UNDO_PLATFORMS) {
    test(`${chord} (${label}) triggers spreadsheet_undo and reverts the cell`, async ({
      page,
    }) => {
      await forcePlatform(page, platform, userAgent);
      const main = await openSpreadsheetGrid(page);

      await editCell(main, page, 'B2', '4242');
      await expect(cell(main, 'B2')).toHaveText('4242');

      // Refocus the grid: committing the edit unmounts the editor input, and
      // the undo chord must land inside the workspace's key handler.
      await cell(main, 'C3').click();
      await page.keyboard.press(chord);

      await expect
        .poll(async () => {
          const calls = await getTauriCalls(page);
          return calls.some((call) => call.cmd === 'spreadsheet_undo');
        })
        .toBeTruthy();
      await expect(cell(main, 'B2')).toHaveText(seededSpreadsheetCellValue(2, 2));
    });
  }

  // Finding 5: Cmd+Y did nothing on macOS because the redo binding tested
  // event.ctrlKey directly. Redo is mod+Y, so both platforms get pinned.
  const REDO_PLATFORMS = [
    {
      label: 'metaKey (macOS)',
      platform: 'MacIntel',
      userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36',
      undoChord: 'Meta+z',
      redoChord: 'Meta+y',
    },
    {
      label: 'ctrlKey (Windows/Linux)',
      platform: 'Win32',
      userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36',
      undoChord: 'Control+z',
      redoChord: 'Control+y',
    },
  ] as const;

  for (const { label, platform, userAgent, undoChord, redoChord } of REDO_PLATFORMS) {
    test(`${redoChord} (${label}) triggers spreadsheet_redo and reapplies the cell`, async ({
      page,
    }) => {
      await forcePlatform(page, platform, userAgent);
      const main = await openSpreadsheetGrid(page);

      await editCell(main, page, 'B2', '4242');
      await expect(cell(main, 'B2')).toHaveText('4242');

      // Refocus the grid (committing the edit unmounts the editor input),
      // then undo to arm the redo stack.
      await cell(main, 'C3').click();
      await page.keyboard.press(undoChord);
      await expect(cell(main, 'B2')).toHaveText(seededSpreadsheetCellValue(2, 2));

      await page.keyboard.press(redoChord);

      await expect
        .poll(async () => {
          const calls = await getTauriCalls(page);
          return calls.some((call) => call.cmd === 'spreadsheet_redo');
        })
        .toBeTruthy();
      await expect(cell(main, 'B2')).toHaveText('4242');
    });
  }

  // Composer chords act on the TEXT, not the sheet: with focus in a text
  // field, mod+Y and mod+Shift+Z stay NATIVE (typing-redo where the
  // platform binds them) — the grid handles redo/repeat only with grid
  // focus, below its text-field early-return, mirroring mod+Z (typing
  // undo). This REVERSES the earlier mod+Y hoist.
  test('Meta+y and Meta+Shift+z in the composer stay native; grid Meta+y still redoes', async ({
    page,
  }) => {
    await forcePlatform(
      page,
      'MacIntel',
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    await editCell(main, page, 'B2', '4242');
    await expect(cell(main, 'B2')).toHaveText('4242');

    // Arm the redo stack from the grid, then move focus into the composer.
    await cell(main, 'C3').click();
    await page.keyboard.press('Meta+z');
    await expect(cell(main, 'B2')).toHaveText(seededSpreadsheetCellValue(2, 2));

    const composer = main.getByTestId('workmate-composer').locator('textarea');
    await composer.click();
    await expect(composer).toBeFocused();

    // Neither chord may touch the ledger from the composer. Proven
    // deterministically below — after the grid-focused Meta+y redo, the
    // call log holds exactly ONE spreadsheet_redo (a hijacked composer
    // chord would have fired earlier ones).
    await page.keyboard.press('Meta+y');
    await page.keyboard.press('Meta+Shift+z');
    await expect(cell(main, 'B2')).toHaveText(seededSpreadsheetCellValue(2, 2));

    // Grid focus: Meta+y redoes the sheet.
    await cell(main, 'C3').click();
    await page.keyboard.press('Meta+y');
    await expect(cell(main, 'B2')).toHaveText('4242');
    const redoCalls = (await getTauriCalls(page)).filter(
      (call) => call.cmd === 'spreadsheet_redo'
    );
    expect(redoCalls).toHaveLength(1);
  });

  // mod+X from a text field cuts TEXT, never grid cells: the clipboard
  // chords sit below the grid's text-field early-return. The cut marquee
  // only appears when the chord fires with grid focus.
  test('Meta+x in the composer never cuts the grid selection', async ({ page }) => {
    await forcePlatform(
      page,
      'MacIntel',
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    // Select a grid cell, then move focus into the composer.
    await cell(main, 'B2').click();
    const composer = main.getByTestId('workmate-composer').locator('textarea');
    await composer.click();
    await expect(composer).toBeFocused();

    await page.keyboard.press('Meta+x');
    await expect(main.getByTestId('spreadsheet-clipboard-marquee')).toHaveCount(0);

    // Control: the same chord from the grid arms the cut marquee, proving
    // the composer press above was ignored by the grid rather than lost.
    // The re-check after the click flushes any async cut the composer
    // press could (wrongly) have started.
    await cell(main, 'B2').click();
    await expect(main.getByTestId('spreadsheet-clipboard-marquee')).toHaveCount(0);
    await page.keyboard.press('Meta+x');
    await expect(main.getByTestId('spreadsheet-clipboard-marquee')).toBeVisible();
  });

  // Grid-only redo alias: mod+Shift+Z still redoes when focus sits on the
  // grid itself (below the text-field early-return, like mod+Z).
  test('Meta+Shift+z redoes from the grid', async ({ page }) => {
    await forcePlatform(
      page,
      'MacIntel',
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    await editCell(main, page, 'B2', '4242');
    await expect(cell(main, 'B2')).toHaveText('4242');

    await cell(main, 'C3').click();
    await page.keyboard.press('Meta+z');
    await expect(cell(main, 'B2')).toHaveText(seededSpreadsheetCellValue(2, 2));

    await page.keyboard.press('Meta+Shift+z');
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.some((call) => call.cmd === 'spreadsheet_redo');
      })
      .toBeTruthy();
    await expect(cell(main, 'B2')).toHaveText('4242');
  });

  // Excel repeat-last-action: with the redo stack EMPTY, mod+Y (and F4)
  // REPEATS the last grid action at the active cell — a cell entry replays
  // with relative refs rewritten by the offset (the user's repro: "=D7"
  // entered in E7, repeated in E8, becomes "=D8") — and each repeat is
  // itself ONE undoable batch. Backend redo keeps precedence: the chord
  // tries spreadsheet_redo first and repeats only on "Nothing to redo".
  test('Meta+y with no redo history repeats the last entry with shifted refs', async ({
    page,
  }) => {
    await forcePlatform(
      page,
      'MacIntel',
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    await editCell(main, page, 'E7', '=D7');
    // The mock displays formulas verbatim.
    await expect(cell(main, 'E7')).toHaveText('=D7');

    await cell(main, 'E8').click();
    await page.keyboard.press('Meta+y');

    // Redo was tried first (Excel precedence), found empty, then repeated.
    await expect(cell(main, 'E8')).toHaveText('=D8');
    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'spreadsheet_redo')).toBeTruthy();

    // The repeat is one undoable batch: undo reverts E8 only.
    await page.keyboard.press('Meta+z');
    await expect(cell(main, 'E8')).toHaveText(seededSpreadsheetCellValue(8, 5));
    await expect(cell(main, 'E7')).toHaveText('=D7');
  });

  test('F4 in navigation mode repeats the last entry like mod+Y', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    await editCell(main, page, 'E7', '=D7');
    await expect(cell(main, 'E7')).toHaveText('=D7');

    await cell(main, 'E8').click();
    await page.keyboard.press('F4');

    await expect(cell(main, 'E8')).toHaveText('=D8');
  });

  // F4 while EDITING is Excel's $-anchor cycle at the caret, not repeat.
  test('F4 while editing cycles $ anchors on the caret reference', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'E7').dblclick();
    const editor = main.locator('input[data-spreadsheet-cell="E7"]');
    await editor.fill('=D7');

    await page.keyboard.press('F4');
    await expect(editor).toHaveValue('=$D$7');
    await page.keyboard.press('F4');
    await expect(editor).toHaveValue('=D$7');
    await page.keyboard.press('F4');
    await expect(editor).toHaveValue('=$D7');
    await page.keyboard.press('F4');
    await expect(editor).toHaveValue('=D7');

    // Cancel: the cycling probe must not commit anything.
    await page.keyboard.press('Escape');
    await expect(cell(main, 'E7')).toHaveText(seededSpreadsheetCellValue(7, 5));
  });

  test('typing on a cell (Enter mode) commits on ArrowDown and moves down', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    // Typing on a selected cell replaces its content (Enter mode)...
    await cell(main, 'B2').click();
    await page.keyboard.press('7');
    const editor = main.locator('input[data-spreadsheet-cell="B2"]');
    await expect(editor).toHaveValue('7');
    await expect(editor).toHaveAttribute('data-edit-mode', 'enter');
    // ...and ArrowDown COMMITS the draft and moves the selection down.
    await page.keyboard.press('ArrowDown');

    await expect(selectionLabel(main)).toHaveText('B3');
    await expect
      .poll(async () => {
        const requests = await applyOperationCalls(page);
        return requests.some((request) =>
          request.operations?.some(
            (op: any) =>
              op.type === 'set_cells' &&
              op.cells?.some((edit: any) => edit.cell_ref === 'B2' && String(edit.value) === '7')
          )
        );
      })
      .toBeTruthy();
    await expect(cell(main, 'B2')).toHaveText('7');
  });

  test('Enter in navigation mode moves the selection down without editing', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    await expect(selectionLabel(main)).toHaveText('B2');
    await page.keyboard.press('Enter');

    await expect(selectionLabel(main)).toHaveText('B3');
    await expect(main.locator('input[data-spreadsheet-cell]')).toHaveCount(0);
  });

  test('F2 opens Edit mode where arrows move the caret, not the selection', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    await page.keyboard.press('F2');
    const editor = main.locator('input[data-spreadsheet-cell="B2"]');
    await expect(editor).toHaveValue(seededSpreadsheetCellValue(2, 2)); // "202"
    await expect(editor).toHaveAttribute('data-edit-mode', 'edit');

    await page.keyboard.press('ArrowLeft');

    // Still editing the same cell: the arrow moved the caret only.
    await expect(editor).toBeVisible();
    await expect(selectionLabel(main)).toHaveText('B2');
    const caret = await editor.evaluate((input: HTMLInputElement) => input.selectionStart);
    expect(caret).toBe(seededSpreadsheetCellValue(2, 2).length - 1);
  });

  test('Shift+ArrowDown twice selects a 3-row range with a range label', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    await page.keyboard.press('Shift+ArrowDown');
    await page.keyboard.press('Shift+ArrowDown');

    await expect(selectionLabel(main)).toHaveText('B2:B4');
    await expect(main.getByTestId('spreadsheet-selection-range')).toBeVisible();

    // A plain arrow collapses back to a single cell, moving from the anchor
    // (the active cell), exactly like Excel.
    await page.keyboard.press('ArrowUp');
    await expect(selectionLabel(main)).toHaveText('B1');
    await expect(main.getByTestId('spreadsheet-selection-range')).toHaveCount(0);
  });

  test('mod+ArrowDown jumps to the seeded data edge (row 60)', async ({ page }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    await page.keyboard.press('Control+ArrowDown');

    // The seeded sheet holds a contiguous 60-row run, so the jump lands on
    // its last occupied row and scrolls it into the fetched window.
    await expect(selectionLabel(main)).toHaveText('B60');
    await expect(cell(main, 'B60')).toHaveText(seededSpreadsheetCellValue(60, 2));
    const assertTargetVisible = async () => {
      const target = await cell(main, 'B60').boundingBox();
      const viewport = await main.getByTestId('spreadsheet-model-scroll').boundingBox();
      if (!target || !viewport) throw new Error('spreadsheet visibility geometry unavailable');
      expect(target.y + target.height).toBeLessThanOrEqual(viewport.y + viewport.height + 1);
      expect(target.y).toBeGreaterThanOrEqual(viewport.y - 1);
    };
    await assertTargetVisible();
    await page.evaluate(() => window.dispatchEvent(new Event('blur')));
    await page.evaluate(() => window.dispatchEvent(new Event('focus')));
    await assertTargetVisible();

    const calls = await getTauriCalls(page);
    const edges = calls.filter((call) => call.cmd === 'spreadsheet_grid_data_edge');
    expect(edges.length).toBeGreaterThan(0);
    expect((edges[edges.length - 1].args as any).request).toMatchObject({
      modelId: MODEL_ID,
      row: 2,
      col: 2,
      direction: 'down',
    });
  });

  test('window focus does not recenter the selected cell after a screenshot', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    const scroll = main.getByTestId('spreadsheet-model-scroll');
    await cell(main, 'A1').click();
    await scroll.evaluate((element) => {
      element.scrollTop = 1_200;
      element.dispatchEvent(new Event('scroll', { bubbles: true }));
    });
    const before = await scroll.evaluate((element) => element.scrollTop);
    expect(before).toBeGreaterThan(1_000);

    await page.evaluate(() => window.dispatchEvent(new Event('blur')));
    await page.evaluate(() => window.dispatchEvent(new Event('focus')));
    await page.waitForTimeout(50);

    expect(await scroll.evaluate((element) => element.scrollTop)).toBeCloseTo(before, 0);
  });

  test('mod+A selects the data region, then the used range — never the window text', async ({
    page,
  }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    // The app's mod() runs on the pinned Win32 platform, so the GRID chord
    // is Control+a. The browser ENGINE's native input select-all is a
    // different beast: it follows the real host build (Cmd+A on a macOS
    // Chromium) no matter what navigator.platform claims — so the
    // formula-bar assertion below presses the host's own chord instead.
    const nativeSelectAll = process.platform === 'darwin' ? 'Meta+a' : 'Control+a';
    const main = await openSpreadsheetGrid(page);

    // Carve the seeded 60x12 sheet into regions: clear row 5 and column D,
    // isolating the A1:C4 block around B2 (the rest of the sheet keeps its
    // values, so the used range stays A1:L60).
    await page.evaluate(async () => {
      const cells: Array<{ cell_ref: string }> = [];
      for (let col = 1; col <= 12; col += 1) {
        cells.push({ cell_ref: `${String.fromCharCode(64 + col)}5` });
      }
      for (let row = 1; row <= 60; row += 1) {
        if (row !== 5) cells.push({ cell_ref: `D${row}` }); // D5 already queued
      }
      await (window as any).__TAURI_INTERNALS__.invoke('spreadsheet_apply_operations', {
        request: {
          modelId: 'e2e-spreadsheet-model',
          actor: 'user',
          operations: [{ type: 'set_cells', sheet_name: 'Sheet1', cells }],
        },
      });
    });
    await expect(cell(main, 'D2')).toHaveText(''); // the repaint landed

    await cell(main, 'B2').click();
    await page.keyboard.press('Control+a');

    // First press: the contiguous data block around B2 — bounded by the
    // blank row/column — not the whole sheet.
    await expect(selectionLabel(main)).toHaveText('A1:C4');
    await expect(main.getByTestId('spreadsheet-selection-range')).toBeVisible();
    // ...and the webview's select-all never ran: no window text selected.
    expect(await page.evaluate(() => String(window.getSelection() ?? ''))).toBe('');

    // Second consecutive press expands to the used range.
    await page.keyboard.press('Control+a');
    await expect(selectionLabel(main)).toHaveText('A1:L60');
    expect(await page.evaluate(() => String(window.getSelection() ?? ''))).toBe('');

    // Text fields keep the NATIVE select-all: mod+A inside the formula bar
    // selects the input's text and leaves the grid selection alone.
    const formulaBar = main.getByLabel('Formula');
    await formulaBar.click();
    await page.keyboard.press(nativeSelectAll);
    const selectedAll = await formulaBar.evaluate(
      (input: HTMLInputElement) =>
        input.value.length > 0 &&
        input.selectionStart === 0 &&
        input.selectionEnd === input.value.length
    );
    expect(selectedAll).toBe(true);
    await expect(selectionLabel(main)).toHaveText('A1:L60');
  });

  // The first-press gap: opening the surface leaves focus on the Workbench
  // nav tab (or on <body>), OUTSIDE the ArtifactModeHost root — keydowns
  // from there never reach the host's forwarder, so the FIRST mod+A used to
  // run the webview's native whole-window select-all until a click landed
  // in the grid. Two layers close it: the grid autofocuses its region on
  // session bind, and a window-level fallback routes mod+A to the grid when
  // focus later escapes the surface entirely.
  test('mod+A works before any click into the grid, and with focus outside the surface', async ({
    page,
  }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    // openSpreadsheetGrid's last click is the Workbench nav tab — the exact
    // reported repro. Deliberately NO click into the grid before the chord.
    const main = await openSpreadsheetGrid(page);

    await page.keyboard.press('Control+a');
    // The fully seeded 60x12 sheet makes A1's data region the used range.
    await expect(selectionLabel(main)).toHaveText('A1:L60');
    await expect(main.getByTestId('spreadsheet-selection-range')).toBeVisible();
    // ...and the webview's select-all never ran: no window text selected.
    expect(await page.evaluate(() => String(window.getSelection() ?? ''))).toBe('');

    // The autofocus covers every grid chord, not just mod+A: an arrow press
    // still without any click collapses to A2 (and scrolls the viewport back
    // from L60, where select-all parked the selection focus).
    await page.keyboard.press('ArrowDown');
    await expect(selectionLabel(main)).toHaveText('A2');

    // A MODAL dialog (Settings) owns the window while open: even with focus
    // parked on body, the fallback must not select grid cells underneath it.
    await cell(main, 'B2').click();
    await expect(selectionLabel(main)).toHaveText('B2');
    await page.locator('header').getByRole('button', { name: /^Settings$/ }).click();
    const settings = page.getByRole('dialog', { name: 'Settings' });
    await expect(settings).toBeVisible();
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
    expect(await page.evaluate(() => document.activeElement === document.body)).toBe(true);
    await page.keyboard.press('Control+a');
    await expect(selectionLabel(main)).toHaveText('B2'); // grid selection unmoved
    // Close the modal via the backdrop (also clears any native selection).
    await settings.click({ position: { x: 5, y: 5 } });
    await expect(settings).not.toBeVisible();

    // Focus escaping the surface later (app chrome clicks, blur to body)
    // bypasses the host forwarder again; with no modal left, the
    // window-level fallback routes mod+A to the grid instead of the
    // webview default.
    await expect(selectionLabel(main)).toHaveText('B2');
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
    expect(await page.evaluate(() => document.activeElement === document.body)).toBe(true);
    await page.keyboard.press('Control+a');
    await expect(selectionLabel(main)).toHaveText('A1:L60');
    expect(await page.evaluate(() => String(window.getSelection() ?? ''))).toBe('');
  });

  // The modal gap the test above leaves open: the grid fallback standing
  // down on [aria-modal] kept grid cells unselected, but the webview's
  // NATIVE select-all then ran and highlighted the entire app behind the
  // Settings overlay. MainLayout's modal guard preventDefaults mod+A while
  // the modal is open unless the target is a text field, so the chord is a
  // deliberate no-op app-wide. Platform pinning is load-bearing in the
  // OPPOSITE direction from the other tests: the engine's native
  // select-all follows the real HOST build no matter what
  // navigator.platform claims, while the app's mod() follows
  // navigator.platform (which the Desktop Chrome device descriptor pins to
  // Win32). The guard's preventDefault can only be what stops the native
  // selection if the two chords AGREE — so pin the app to the host's
  // platform and press the host's own chord.
  test('mod+A over the Settings modal selects nothing; its text fields keep native select-all', async ({
    page,
  }) => {
    const hostIsMac = process.platform === 'darwin';
    await forcePlatform(
      page,
      hostIsMac ? 'MacIntel' : 'Win32',
      hostIsMac
        ? 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36'
        : 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const nativeSelectAll = hostIsMac ? 'Meta+a' : 'Control+a';
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    await expect(selectionLabel(main)).toHaveText('B2');

    await page.locator('header').getByRole('button', { name: /^Settings$/ }).click();
    const settings = page.getByRole('dialog', { name: 'Settings' });
    await expect(settings).toBeVisible();

    // Focus parked on body — the reported repro (nothing in the dialog
    // focused, e.g. after the opener control blurred).
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
    expect(await page.evaluate(() => document.activeElement === document.body)).toBe(true);

    await page.keyboard.press(nativeSelectAll);
    // Nothing app-wide got selected...
    expect(await page.evaluate(() => String(window.getSelection() ?? ''))).toBe('');
    // ...and the grid selection underneath is untouched.
    await expect(selectionLabel(main)).toHaveText('B2');

    // Text fields keep the NATIVE per-field select-all: mod+A inside a
    // provider API-key input selects that field's text only.
    await settings.getByRole('tab', { name: /Models/i }).click();
    const keyInput = settings.getByLabel(/API key$/i).first();
    await keyInput.click();
    await keyInput.fill('sk-e2e-select-all');
    await page.keyboard.press(nativeSelectAll);
    const selectedAll = await keyInput.evaluate(
      (input: HTMLInputElement) =>
        input.value.length > 0 &&
        input.selectionStart === 0 &&
        input.selectionEnd === input.value.length
    );
    expect(selectedAll).toBe(true);
    await expect(selectionLabel(main)).toHaveText('B2');
  });

  test('Delete clears the selected range as one set_cells batch', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    await page.keyboard.press('Shift+ArrowRight');
    await page.keyboard.press('Shift+ArrowDown');
    await expect(selectionLabel(main)).toHaveText('B2:C3');

    const applyCountBefore = (await applyOperationCalls(page)).length;
    await page.keyboard.press('Delete');

    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBefore + 1);
    const requests = await applyOperationCalls(page);
    const clear = requests[requests.length - 1];
    expect(clear.operations).toHaveLength(1);
    const [op] = clear.operations;
    expect(op.type).toBe('set_cells');
    expect(op.cells.map((edit: any) => edit.cell_ref).sort()).toEqual(['B2', 'B3', 'C2', 'C3']);
    for (const edit of op.cells) {
      expect(edit.value ?? undefined).toBeUndefined();
      expect(edit.formula ?? undefined).toBeUndefined();
    }

    // The repaint from the mock event empties the cleared cells.
    await expect(cell(main, 'B2')).not.toHaveText(seededSpreadsheetCellValue(2, 2));
    await expect(cell(main, 'C3')).not.toHaveText(seededSpreadsheetCellValue(3, 3));
  });

  test('mod+C copies the selected range and shows the marching-ants marquee', async ({
    page,
  }) => {
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    await page.keyboard.press('Shift+ArrowRight');
    await page.keyboard.press('Shift+ArrowDown');
    await expect(selectionLabel(main)).toHaveText('B2:C3');
    await page.keyboard.press('Control+c');

    // The marquee outlines the copy source; the system clipboard holds the
    // range as TSV.
    await expect(main.getByTestId('spreadsheet-clipboard-marquee')).toBeVisible();
    const clipboardText = await page.evaluate(() => navigator.clipboard.readText());
    expect(clipboardText.replace(/\r\n/g, '\n')).toBe(
      [
        [seededSpreadsheetCellValue(2, 2), seededSpreadsheetCellValue(2, 3)].join('\t'),
        [seededSpreadsheetCellValue(3, 2), seededSpreadsheetCellValue(3, 3)].join('\t'),
      ].join('\n')
    );

    // A copy marquee survives a paste (Excel allows repeated paste)...
    await cell(main, 'E10').click();
    await page.keyboard.press('Control+v');
    await expect(cell(main, 'E10')).toHaveText(seededSpreadsheetCellValue(2, 2));
    await expect(main.getByTestId('spreadsheet-clipboard-marquee')).toBeVisible();
    // ...and Esc dismisses it even after focus has moved outside the grid.
    // This is the focus path that previously let macOS consume Escape as
    // "exit fullscreen" instead of cancelling the copy operation.
    await main.getByTestId('spreadsheet-ribbon-tab-home').focus();
    await page.keyboard.press('Escape');
    await expect(main.getByTestId('spreadsheet-clipboard-marquee')).toHaveCount(0);
  });

  test('macOS uses Control+Command+V for Paste Special', async ({ page }) => {
    await forcePlatform(
      page,
      'MacIntel',
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);
    await main.getByTestId('spreadsheet-ribbon-tab-home').click();
    await expect(main.getByTestId('spreadsheet-paste-special')).toHaveAttribute(
      'title',
      'Paste Special (Control+Command+V)'
    );
    await cell(main, 'B2').click();
    await page.keyboard.press('Control+Meta+v');
    await expect(page.getByTestId('spreadsheet-paste-special-dialog')).toBeVisible();
  });

  test('Paste Special tiles one copied format across the selection and resets its choices', async ({
    page,
  }) => {
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    const main = await openSpreadsheetGrid(page);
    await cell(main, 'B2').click();
    await page.keyboard.press('Control+c');
    await cell(main, 'B3').click();
    await page.keyboard.press('Shift+ArrowDown');
    await expect(selectionLabel(main)).toHaveText('B3:B4');

    await main.getByTestId('spreadsheet-ribbon-tab-home').click();
    await main.getByTestId('spreadsheet-paste-special').click();
    const dialog = page.getByTestId('spreadsheet-paste-special-dialog');
    await dialog.getByRole('radio', { name: /Formats/ }).check();
    await dialog.getByTestId('spreadsheet-paste-special-apply').click();

    await expect.poll(async () => (await applyOperationCalls(page)).at(-1)?.operations)
      .toEqual(expect.arrayContaining([
        expect.objectContaining({
          type: 'set_cells',
          cells: expect.arrayContaining([
            expect.objectContaining({ cell_ref: 'B3' }),
            expect.objectContaining({ cell_ref: 'B4' }),
          ]),
        }),
        expect.objectContaining({
          type: 'set_cell_styles',
          styles: expect.arrayContaining([
            expect.objectContaining({ cell: 'B3' }),
            expect.objectContaining({ cell: 'B4' }),
          ]),
        }),
      ]));

    await main.getByTestId('spreadsheet-paste-special').click();
    await expect(dialog.getByRole('radio', { name: /All/ })).toBeChecked();
    await expect(dialog.getByRole('radio', { name: /None/ })).toBeChecked();
  });

  test('cut+paste is ONE batch with source clears, restored by a single undo', async ({
    page,
  }) => {
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    await page.keyboard.press('Shift+ArrowRight');
    await expect(selectionLabel(main)).toHaveText('B2:C2');
    await page.keyboard.press('Control+x');
    await expect(main.getByTestId('spreadsheet-clipboard-marquee')).toBeVisible();
    // Cut does NOT clear the source until paste.
    await expect(cell(main, 'B2')).toHaveText(seededSpreadsheetCellValue(2, 2));

    await cell(main, 'E10').click();
    const applyCountBefore = (await applyOperationCalls(page)).length;
    await page.keyboard.press('Control+v');

    // ONE apply call whose single set_cells batch carries BOTH the source
    // clears and the destination writes.
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBefore + 1);
    const requests = await applyOperationCalls(page);
    const paste = requests[requests.length - 1];
    expect(paste.operations).toHaveLength(1);
    const [op] = paste.operations;
    expect(op.type).toBe('set_cells');
    const byRef = new Map(op.cells.map((edit: any) => [edit.cell_ref, edit]));
    expect([...byRef.keys()].sort()).toEqual(['B2', 'C2', 'E10', 'F10']);
    expect((byRef.get('B2') as any).value ?? undefined).toBeUndefined();
    expect((byRef.get('C2') as any).value ?? undefined).toBeUndefined();
    expect(String((byRef.get('E10') as any).value)).toBe(seededSpreadsheetCellValue(2, 2));
    expect(String((byRef.get('F10') as any).value)).toBe(seededSpreadsheetCellValue(2, 3));

    await expect(cell(main, 'B2')).not.toHaveText(seededSpreadsheetCellValue(2, 2));
    await expect(cell(main, 'E10')).toHaveText(seededSpreadsheetCellValue(2, 2));
    // The cut marquee is consumed by the paste.
    await expect(main.getByTestId('spreadsheet-clipboard-marquee')).toHaveCount(0);

    // ONE undo restores the source AND clears the destination.
    await page.keyboard.press('Control+z');
    await expect(cell(main, 'B2')).toHaveText(seededSpreadsheetCellValue(2, 2));
    await expect(cell(main, 'C2')).toHaveText(seededSpreadsheetCellValue(2, 3));
    await expect(cell(main, 'E10')).not.toHaveText(seededSpreadsheetCellValue(2, 2));
  });

  for (const scenario of ['new owner', 'identical text', 'pending cut', 'plain paste', 'owned cut'] as const) {
    test(`Mac native clipboard: ${scenario}`, async ({ page }) => {
      await forcePlatform(
        page,
        'MacIntel',
        'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36'
      );
      const main = await openSpreadsheetGrid(page);
      await page.evaluate(() => {
        // Simulate signed WKWebView: the web clipboard path cannot be used.
        Object.defineProperties(navigator.clipboard, {
          readText: { value: async () => { throw new Error('Web clipboard read denied'); } },
          writeText: { value: async () => { throw new Error('Web clipboard write denied'); } },
        });
      });
      if (scenario === 'pending cut') {
        await mockTauriCommand(page, 'spreadsheet_sql_run', (args) => {
          const request = (args as { request: { modelId?: unknown } }).request;
          return new Promise((resolve) => {
            (window as any).__FINISH_CUT_CAPTURE__ = () => resolve({
              modelId: request.modelId,
              columns: [],
              rows: [],
              rowCount: 0,
              truncated: false,
            });
          });
        });
      }

      const sourceText = seededSpreadsheetCellValue(2, 2);
      const externalText = scenario === 'identical text' ? sourceText : '90210';
      const marquee = main.getByTestId('spreadsheet-clipboard-marquee');
      if (scenario !== 'plain paste') {
        await cell(main, 'B2').click();
        await page.keyboard.press('Meta+x');
        if (scenario === 'pending cut') {
          await page.waitForFunction(() => !!(window as any).__FINISH_CUT_CAPTURE__);
        } else {
          await expect(marquee).toBeVisible();
        }
      }
      if (scenario !== 'owned cut') {
        // A native app takes ownership. WKWebView need not deliver blur.
        await page.evaluate((text) => {
          const w = window as any;
          const generation = (w.__SPREADSHEET_CLIPBOARD_MOCK__?.generation ?? 0) + 1;
          w.__SPREADSHEET_CLIPBOARD_MOCK__ = { generation, text };
          w.__FINISH_CUT_CAPTURE__?.();
        }, externalText);
      }

      const before = (await applyOperationCalls(page)).length;
      await cell(main, 'E10').click();
      await page.keyboard.press('Meta+v');
      const owned = scenario === 'owned cut';
      await expect(cell(main, 'E10')).toHaveText(owned ? sourceText : externalText);
      await expect(marquee).toHaveCount(0);
      const pastes = (await applyOperationCalls(page)).slice(before);
      expect(pastes).toHaveLength(1);
      const [op] = pastes[0].operations;
      expect(op.type).toBe('set_cells');
      expect(op.cells.map((edit: any) => edit.cell_ref)).toEqual(owned ? ['B2', 'E10'] : ['E10']);
      if (owned) {
        await expect(cell(main, 'B2')).not.toHaveText(sourceText);
        await page.keyboard.press('Meta+z');
        await expect(cell(main, 'E10')).not.toHaveText(sourceText);
      }
      await expect(cell(main, 'B2')).toHaveText(sourceText);
    });
  }

  test('rapid native pastes reserve a Cut only once while the move is pending', async ({ page }) => {
    await forcePlatform(
      page,
      'MacIntel',
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);
    await mockTauriCommand(page, 'spreadsheet_apply_operations', () =>
      new Promise((resolve) => {
        (window as any).__FINISH_CUT_MOVE__ = () => resolve({ applied: true, sequence: 9001 });
      })
    );
    await cell(main, 'B2').click();
    await page.keyboard.press('Meta+x');
    const marquee = main.getByTestId('spreadsheet-clipboard-marquee');
    await expect(marquee).toBeVisible();
    const applyBefore = (await applyOperationCalls(page)).length;
    const readsBefore = (await getTauriCalls(page)).filter((call) => call.cmd === 'spreadsheet_clipboard_read').length;

    await cell(main, 'E10').click();
    await page.keyboard.press('Meta+v');
    await page.waitForFunction(() => !!(window as any).__FINISH_CUT_MOVE__);
    await cell(main, 'F10').click();
    await page.keyboard.press('Meta+v');
    await expect.poll(async () => (await getTauriCalls(page))
      .filter((call) => call.cmd === 'spreadsheet_clipboard_read').length).toBe(readsBefore + 2);
    expect((await applyOperationCalls(page)).length).toBe(applyBefore + 1);
    await page.evaluate(() => (window as any).__FINISH_CUT_MOVE__());
    await expect(marquee).toHaveCount(0);
  });

  // Latest capture wins: copy/cut awaits a raw-content read
  // (spreadsheet_sql_run), so two quick chords can resolve out of order.
  // A stale FIRST capture (here a cut whose read is delayed) must never
  // commit after the newer copy — without the generation guard it would
  // overwrite the internal buffer AND the OS clipboard, and the next paste
  // would MOVE the cut range (source clears ride in the paste batch).
  test('a delayed cut never overwrites a newer copy (latest capture wins)', async ({
    page,
  }) => {
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    // Delay ONLY the first raw-content read (the cut's); later reads (the
    // copy's) answer immediately. Empty rows are fine: the capture then
    // commits display strings, which is all this race needs.
    await mockTauriCommand(page, 'spreadsheet_sql_run', (args) => {
      const request = (args as { request: { modelId?: unknown } }).request;
      const respond = () => ({
        modelId: request.modelId,
        columns: ['cell_ref', 'value_json', 'formula', 'number_format'],
        rows: [] as unknown[],
        rowCount: 0,
        truncated: false,
      });
      const w = window as unknown as {
        __SQL_RUN_CALLS__?: number;
        __SQL_RUN_DELAYED_DONE__?: boolean;
      };
      w.__SQL_RUN_CALLS__ = (w.__SQL_RUN_CALLS__ ?? 0) + 1;
      if (w.__SQL_RUN_CALLS__ === 1) {
        return new Promise((resolve) =>
          setTimeout(() => {
            w.__SQL_RUN_DELAYED_DONE__ = true;
            resolve(respond());
          }, 1000)
        );
      }
      return respond();
    });

    // Cut A1 (its raw read stalls)...
    await cell(main, 'A1').click();
    await page.keyboard.press('Control+x');
    // ...then immediately copy B2: its read resolves first and commits.
    await cell(main, 'B2').click();
    await page.keyboard.press('Control+c');
    await expect(main.getByTestId('spreadsheet-clipboard-marquee')).toBeVisible();

    // Wait for the delayed cut read to resolve, then confirm the stale
    // capture was dropped: the OS clipboard still holds the copied cell.
    await expect
      .poll(() => page.evaluate(() => (window as any).__SQL_RUN_DELAYED_DONE__ === true))
      .toBeTruthy();
    await expect
      .poll(() => page.evaluate(() => navigator.clipboard.readText()))
      .toBe(seededSpreadsheetCellValue(2, 2));

    // Pasting proves the INTERNAL buffer is the copy, not the stale cut:
    // one destination write, no A1 source clear.
    await cell(main, 'E10').click();
    const applyCountBefore = (await applyOperationCalls(page)).length;
    await page.keyboard.press('Control+v');
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBefore + 1);
    const requests = await applyOperationCalls(page);
    const [op] = requests[requests.length - 1].operations;
    expect(op.type).toBe('set_cells');
    expect(op.cells.map((edit: any) => edit.cell_ref)).toEqual(['E10']);
    expect(String(op.cells[0].value)).toBe(seededSpreadsheetCellValue(2, 2));
    await expect(cell(main, 'A1')).toHaveText(seededSpreadsheetCellValue(1, 1));
  });

  test('the first paste waits for an in-flight copy capture', async ({ page }) => {
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    await forcePlatform(
      page,
      'MacIntel',
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);
    await page.evaluate(() => {
      const clipboard = navigator.clipboard;
      const original = clipboard.readText.bind(clipboard);
      (window as any).__INTERNAL_PASTE_CLIPBOARD_READS__ = 0;
      Object.defineProperty(clipboard, 'readText', {
        configurable: true,
        value: async () => {
          (window as any).__INTERNAL_PASTE_CLIPBOARD_READS__ += 1;
          return original();
        },
      });
    });
    await mockTauriCommand(page, 'spreadsheet_sql_run', (args) => {
      const request = (args as { request: { modelId?: unknown } }).request;
      return new Promise((resolve) =>
        setTimeout(
          () => resolve({
            modelId: request.modelId,
            columns: ['cell_ref', 'value_json', 'formula', 'number_format'],
            rows: [],
            rowCount: 0,
            truncated: false,
          }),
          250
        )
      );
    });

    await cell(main, 'B2').click();
    await page.keyboard.press('Meta+c');
    const applyCountBefore = (await applyOperationCalls(page)).length;
    // Mousedown selection + paste in one browser task reproduces the native
    // WKWebView race: React has not rendered the destination yet, so the
    // clipboard path must use the synchronous live selection.
    await cell(main, 'E10').evaluate((target) => {
      target.dispatchEvent(new MouseEvent('mousedown', { button: 0, bubbles: true }));
      target.dispatchEvent(
        new KeyboardEvent('keydown', {
          key: 'v',
          metaKey: true,
          bubbles: true,
          cancelable: true,
        })
      );
    });

    await expect(cell(main, 'E10')).toHaveText(seededSpreadsheetCellValue(2, 2));
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBefore + 1);
    expect(await page.evaluate(() => (window as any).__INTERNAL_PASTE_CLIPBOARD_READS__)).toBe(0);

    // A first Enter in the same selection/render race must also paste once
    // and end the copy operation.
    await cell(main, 'F10').evaluate((target) => {
      target.dispatchEvent(new MouseEvent('mousedown', { button: 0, bubbles: true }));
      target.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })
      );
    });
    await expect(cell(main, 'F10')).toHaveText(seededSpreadsheetCellValue(2, 2));
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBefore + 2);
    await expect(main.getByTestId('spreadsheet-clipboard-marquee')).toHaveCount(0);
  });

  test('cross-sheet point mode keeps the origin draft and sheet shortcuts navigate tabs', async ({
    page,
  }) => {
    await forcePlatform(
      page,
      'MacIntel',
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);
    await page.evaluate(() => {
      const state = (window as any).__TAURI_MOCK_SPREADSHEET_STATE__();
      state.sheets.push({
        name: 'Tab2',
        cells: { '1:1': { v: '9001' } },
        colWidths: {},
        rowHeights: {},
      });
      state.sequence += 1;
      (window as any).__TAURI_MOCK_EMIT__('spreadsheet_model:cells_updated', {
        modelId: 'e2e-spreadsheet-model',
        actor: 'user',
        sequence: state.sequence,
        refetch: false,
        sheets: [],
        sheetNames: state.sheets.map((sheet: { name: string }) => sheet.name),
        columnWidths: [],
        rowHeights: [],
      });
    });
    await expect(main.getByRole('button', { name: 'Tab2' })).toBeVisible();

    // Navigation mode: Cmd+PageDown/PageUp moves through tabs without
    // wrapping, matching Excel (Ctrl on Windows through mod()).
    await cell(main, 'C3').click();
    await page.keyboard.press('Meta+PageDown');
    await expect(main.getByRole('button', { name: 'Tab2' })).toHaveClass(/bg-primary/);
    await page.keyboard.press('Meta+PageUp');
    await expect(main.getByRole('button', { name: 'Sheet1' })).toHaveClass(/bg-primary/);

    // Boundary sheet shortcuts do not commit a partial formula. A valid
    // shortcut transfers the draft to the formula bar without applying it.
    await page.keyboard.press('Meta+PageUp');
    await expect(main.getByRole('button', { name: 'Sheet1' })).toHaveClass(/bg-primary/);
    const callsBeforePointing = (await applyOperationCalls(page)).length;

    // Editing "=A1+" in Sheet1 and shortcutting to Tab2 must preserve the
    // one draft. Pointing A1 there inserts the sheet-qualified reference;
    // Enter commits back to the origin, exits text focus, and moves down.
    await cell(main, 'B2').dblclick();
    const editor = main.locator('input[data-spreadsheet-cell="B2"]');
    await editor.fill('=A1+');
    await editor.focus();
    await dispatchMacSheetShortcut(editor, 'PageDown');
    const formulaBar = main.getByLabel('Formula');
    await expect(main.getByRole('button', { name: 'Tab2' })).toHaveClass(/bg-primary/);
    await expect(formulaBar).toHaveValue('=A1+');
    // The target sheet has no ordinary active cell until the user chooses a
    // reference. In particular, neither its default A1 nor the unqualified
    // A1 from the origin formula may paint a stale ring/header highlight.
    await expect(selectionLabel(main)).toHaveText('');
    await expect(colHeader(main, 'A')).not.toHaveAttribute('data-active', 'true');
    await expect(rowHeader(main, 1)).not.toHaveAttribute('data-active', 'true');
    await expect(cell(main, 'A1')).not.toHaveClass(/ring-2/);
    expect((await applyOperationCalls(page)).length).toBe(callsBeforePointing);
    // Already at the last tab: the same chord is a no-op, not #ERROR!.
    await dispatchMacSheetShortcut(formulaBar, 'PageDown');
    await expect(formulaBar).toHaveValue('=A1+');
    expect((await applyOperationCalls(page)).length).toBe(callsBeforePointing);
    await cell(main, 'D3').hover();
    await expect(cell(main, 'D3')).toHaveClass(/ring-2/);
    await expect(selectionLabel(main)).toHaveText('');
    await expect(formulaBar).toHaveValue('=A1+');
    const rangeStart = await cell(main, 'D3').boundingBox();
    const rangeEnd = await cell(main, 'D5').boundingBox();
    if (!rangeStart || !rangeEnd) throw new Error('cross-sheet drag cells were not laid out');
    await page.mouse.move(
      rangeStart.x + rangeStart.width / 2,
      rangeStart.y + rangeStart.height / 2
    );
    await page.mouse.down();
    await page.mouse.move(
      rangeEnd.x + rangeEnd.width / 2,
      rangeEnd.y + rangeEnd.height / 2,
      { steps: 4 }
    );
    await page.mouse.up();
    await expect(formulaBar).toHaveValue('=A1+Tab2!D3:D5');
    await expect(selectionLabel(main)).toHaveText('D3:D5');
    await expect(colHeader(main, 'D')).toHaveAttribute('data-active', 'true');
    await expect(rowHeader(main, 3)).toHaveAttribute('data-active', 'true');
    const crossSheetReference = main.locator(
      '[data-testid="spreadsheet-ref-highlight"][data-reference="Tab2!D3"]'
    );
    const crossSheetRange = main.locator(
      '[data-testid="spreadsheet-ref-highlight"][data-reference="Tab2!D3:D5"]'
    );
    await expect(crossSheetReference).toHaveCount(0);
    await expect(crossSheetRange).toBeVisible();
    await expect(crossSheetRange).toHaveCSS('border-color', 'rgb(237, 125, 49)');
    // The ordinary active-cell ring must not repaint the second formula
    // token blue; the orange range-finder border is the only cell outline.
    await expect(cell(main, 'D3')).not.toHaveClass(/ring-2/);
    await formulaBar.press('Enter');

    await expect(main.getByRole('button', { name: 'Sheet1' })).toHaveClass(/bg-primary/);
    await expect(selectionLabel(main)).toHaveText('B3');
    await expect(formulaBar).not.toBeFocused();
    await expect
      .poll(async () => {
        const requests = await applyOperationCalls(page);
        const operation = requests.at(-1)?.operations?.[0];
        return {
          sheet: operation?.sheet_name,
          cell: operation?.cells?.[0]?.cell_ref,
          formula: operation?.cells?.[0]?.formula,
        };
      })
      .toEqual({ sheet: 'Sheet1', cell: 'B2', formula: '=A1+Tab2!D3:D5' });

    // The reverse direction behaves identically from the right-most tab.
    await main
      .getByTestId('spreadsheet-sheet-tabs')
      .getByRole('button', { name: 'Tab2', exact: true })
      .click();
    await cell(main, 'C3').dblclick();
    const reverseEditor = main.locator('input[data-spreadsheet-cell="C3"]');
    await reverseEditor.fill('=');
    const callsBeforeReverse = (await applyOperationCalls(page)).length;
    await reverseEditor.focus();
    await dispatchMacSheetShortcut(reverseEditor, 'PageUp');
    await expect(main.getByRole('button', { name: 'Sheet1' })).toHaveClass(/bg-primary/);
    await expect(formulaBar).toHaveValue('=');
    await dispatchMacSheetShortcut(formulaBar, 'PageUp');
    await expect(formulaBar).toHaveValue('=');
    expect((await applyOperationCalls(page)).length).toBe(callsBeforeReverse);
    await cell(main, 'A1').click();
    await expect(formulaBar).toHaveValue('=Sheet1!A1');
    await formulaBar.press('Enter');
    await expect(main.getByRole('button', { name: 'Tab2' })).toHaveClass(/bg-primary/);
    await expect(selectionLabel(main)).toHaveText('C4');
    await expect(formulaBar).not.toBeFocused();
  });

  test('copy-pasting a formula rewrites relative references by the offset', async ({ page }) => {
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    // Seed a formula cell first (the mock stores formulas verbatim).
    await editCell(main, page, 'D2', '=A1+$A$2');
    await expect(cell(main, 'D2')).toHaveText('=A1+$A$2');

    await cell(main, 'D2').click();
    await page.keyboard.press('Control+c');
    // Paste one row down and one column right: relative refs shift by
    // (+1, +1), the anchored $A$2 stays put.
    await cell(main, 'E3').click();
    const applyCountBefore = (await applyOperationCalls(page)).length;
    await page.keyboard.press('Control+v');

    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBefore + 1);
    const requests = await applyOperationCalls(page);
    const [op] = requests[requests.length - 1].operations;
    expect(op.type).toBe('set_cells');
    expect(op.cells).toEqual([{ cell_ref: 'E3', formula: '=B2+$A$2' }]);
    await expect(cell(main, 'E3')).toHaveText('=B2+$A$2');
  });

  // Excel fill: mod+D copies the selection's TOP row into the rows below
  // it (mod+R the LEFT column rightward) as ONE set_cells batch — formulas
  // rewrite relative refs per target exactly like copy/paste, and the
  // source's RAW value and number format ride along (the mock's seeded
  // numeric cells read back as typed numbers with known-General formats,
  // so the edits carry a typed number plus the 'general' reset — proof
  // the raw/format read went through the projection query instead of
  // re-entering the formatted display).
  test('mod+D fills the top row down the selection with shifted formula refs', async ({
    page,
  }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    await editCell(main, page, 'D2', '=A1+$A$1');
    await expect(cell(main, 'D2')).toHaveText('=A1+$A$1');

    await cell(main, 'D2').click();
    await page.keyboard.press('Shift+ArrowDown');
    await page.keyboard.press('Shift+ArrowDown');
    await expect(selectionLabel(main)).toHaveText('D2:D4');

    const applyCountBefore = (await applyOperationCalls(page)).length;
    await page.keyboard.press('Control+d');

    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBefore + 1);
    const requests = await applyOperationCalls(page);
    const fill = requests[requests.length - 1];
    expect(fill.actor).toBe('user');
    expect(fill.operations).toEqual([
      {
        type: 'set_cells',
        sheet_name: 'Sheet1',
        cells: [
          { cell_ref: 'D3', formula: '=A2+$A$1', number_format: 'general' },
          { cell_ref: 'D4', formula: '=A3+$A$1', number_format: 'general' },
        ],
      },
    ]);
    // The repaint shows the shifted formulas (the mock displays them
    // verbatim): relative row shifted, $-anchored ref pinned.
    await expect(cell(main, 'D3')).toHaveText('=A2+$A$1');
    await expect(cell(main, 'D4')).toHaveText('=A3+$A$1');

    // ONE undo reverts the whole fill (one batch), leaving the seed edit.
    await page.keyboard.press('Control+z');
    await expect(cell(main, 'D3')).toHaveText(seededSpreadsheetCellValue(3, 4));
    await expect(cell(main, 'D4')).toHaveText(seededSpreadsheetCellValue(4, 4));
    await expect(cell(main, 'D2')).toHaveText('=A1+$A$1');
  });

  test('mod+R fills the left column rightward through the selection', async ({ page }) => {
    await forcePlatform(
      page,
      'MacIntel',
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    await page.keyboard.press('Shift+ArrowRight');
    await page.keyboard.press('Shift+ArrowRight');
    await expect(selectionLabel(main)).toHaveText('B2:D2');

    const applyCountBefore = (await applyOperationCalls(page)).length;
    await page.keyboard.press('Meta+r');

    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBefore + 1);
    const requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      {
        type: 'set_cells',
        sheet_name: 'Sheet1',
        cells: [
          // The raw read re-enters the TYPED number, not the display string.
          { cell_ref: 'C2', value: Number(seededSpreadsheetCellValue(2, 2)), number_format: 'general' },
          { cell_ref: 'D2', value: Number(seededSpreadsheetCellValue(2, 2)), number_format: 'general' },
        ],
      },
    ]);
    await expect(cell(main, 'C2')).toHaveText(seededSpreadsheetCellValue(2, 2));
    await expect(cell(main, 'D2')).toHaveText(seededSpreadsheetCellValue(2, 2));
  });

  test('mod+D/R fill from app chrome without invoking webview defaults', async ({ page }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);
    const workbenchTab = page.locator('header').getByRole('button', { name: /^Workbench$/i });
    await page.evaluate(() => {
      (window as any).__WORKBENCH_NO_RELOAD_MARKER__ = 'alive';
    });

    await cell(main, 'B2').click();
    await page.keyboard.press('Shift+ArrowDown');
    await expect(selectionLabel(main)).toHaveText('B2:B3');
    const downCount = (await applyOperationCalls(page)).length;
    await workbenchTab.focus();
    await expect(workbenchTab).toBeFocused();
    await page.keyboard.press('Control+d');
    await expect.poll(async () => (await applyOperationCalls(page)).length).toBe(downCount + 1);
    await expect(cell(main, 'B3')).toHaveText(seededSpreadsheetCellValue(2, 2));

    await cell(main, 'B2').click();
    await page.keyboard.press('Shift+ArrowRight');
    await page.keyboard.press('Shift+ArrowRight');
    await expect(selectionLabel(main)).toHaveText('B2:D2');
    const rightCount = (await applyOperationCalls(page)).length;
    await workbenchTab.focus();
    await page.keyboard.press('Control+r');
    await expect.poll(async () => (await applyOperationCalls(page)).length).toBe(rightCount + 1);
    await expect(cell(main, 'C2')).toHaveText(seededSpreadsheetCellValue(2, 2));
    await expect(cell(main, 'D2')).toHaveText(seededSpreadsheetCellValue(2, 2));
    expect(await page.evaluate(() => (window as any).__WORKBENCH_NO_RELOAD_MARKER__)).toBe('alive');
  });

  test('single-cell mod+D fills from the cell directly above', async ({ page }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B3').click();
    await expect(selectionLabel(main)).toHaveText('B3');

    const applyCountBefore = (await applyOperationCalls(page)).length;
    await page.keyboard.press('Control+d');

    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBefore + 1);
    const requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      {
        type: 'set_cells',
        sheet_name: 'Sheet1',
        cells: [
          { cell_ref: 'B3', value: Number(seededSpreadsheetCellValue(2, 2)), number_format: 'general' },
        ],
      },
    ]);
    await expect(cell(main, 'B3')).toHaveText(seededSpreadsheetCellValue(2, 2));
  });

  test('a slow mod+D formula fill marks its target pending with the toolbar', async ({ page }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);
    await cell(main, 'B2').dblclick();
    const editor = main.locator('input[data-spreadsheet-cell="B2"]');
    await editor.fill('=A2');
    await editor.press('Enter');
    // The transport mock preserves formula text (native calculation is
    // covered by Rust); that is sufficient for the fill source snapshot.
    await expect(cell(main, 'B2')).toHaveText('=A2');

    await mockTauriCommand(
      page,
      'spreadsheet_apply_operations',
      () =>
        new Promise((resolve) => {
          (window as any).__RELEASE_SLOW_FILL_APPLY__ = () =>
            resolve({ applied: true, sequence: 9003, changedCells: 1 });
        })
    );
    await cell(main, 'B3').click();
    await page.keyboard.press('Control+d');

    await expect(cell(main, 'B3')).toHaveAttribute('data-edit-pending', 'true');
    await expect(main.getByLabel('Applying edit to B3')).toBeVisible();
    await expect(main.getByRole('button', { name: 'Applying edit…' })).toBeDisabled();

    // Calculation progress belongs to the affected cell; it must not turn
    // the workbook into a blocking modal while the native apply finishes.
    await cell(main, 'C3').click();
    await expect(selectionLabel(main)).toHaveText('C3');
    await expect(main.getByLabel('Applying edit to B3')).toBeVisible();

    await page.evaluate(() => (window as any).__RELEASE_SLOW_FILL_APPLY__());
    await expect(cell(main, 'B3')).not.toHaveAttribute('data-edit-pending', 'true');
    await expect(main.getByRole('button', { name: 'Inspect changes' })).toBeEnabled();
  });

  // The webview trap: mod+R is PAGE RELOAD (and mod+D bookmark) in the
  // embedded webview. The grid's key handler swallows both chords on every
  // press that reaches the Workbench surface — grid focus AND composer focus
  // (keydowns bubble through the ArtifactModeHost root forwarder) — while
  // the fill itself runs only when focus sits outside text fields.
  test('mod+R never reloads the Workbench surface, even from the composer', async ({ page }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);
    // A reload would wipe this in-memory marker.
    await page.evaluate(() => {
      (window as any).__WORKBENCH_NO_RELOAD_MARKER__ = 'alive';
    });

    // From the grid: A1 selected, fill right has no column left of A — a
    // quiet no-op that must still swallow the chord.
    await cell(main, 'A1').click();
    const applyCountBefore = (await applyOperationCalls(page)).length;
    await page.keyboard.press('Control+r');
    await expect(cell(main, 'A1')).toHaveText(seededSpreadsheetCellValue(1, 1));
    expect(await page.evaluate(() => (window as any).__WORKBENCH_NO_RELOAD_MARKER__)).toBe('alive');
    expect((await applyOperationCalls(page)).length).toBe(applyCountBefore);

    // From the composer: the chord is swallowed but never fills.
    const composer = main.getByTestId('workmate-composer').locator('textarea');
    await composer.click();
    await expect(composer).toBeFocused();
    await page.keyboard.press('Control+r');
    await page.keyboard.press('Control+d');
    expect(await page.evaluate(() => (window as any).__WORKBENCH_NO_RELOAD_MARKER__)).toBe('alive');
    expect((await applyOperationCalls(page)).length).toBe(applyCountBefore);

    // The suppression contract itself, like the context-menu test:
    // dispatchEvent returns false iff a handler called preventDefault on
    // the cancelable keydown.
    const chordSwallowed = (target: Locator, key: string) =>
      target.evaluate(
        (el, k) =>
          !el.dispatchEvent(
            new KeyboardEvent('keydown', { key: k, ctrlKey: true, bubbles: true, cancelable: true })
          ),
        key
      );
    expect(await chordSwallowed(composer, 'r')).toBe(true);
    expect(await chordSwallowed(composer, 'd')).toBe(true);
    expect(await chordSwallowed(cell(main, 'A1'), 'r')).toBe(true);
  });

  test('formula point mode: clicking a cell inserts its ref without committing', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    await page.keyboard.press('=');
    const editor = main.locator('input[data-spreadsheet-cell="B2"]');
    const formulaBar = main.getByLabel('Formula');
    await expect(editor).toHaveValue('=');
    await expect(formulaBar).toHaveValue('=');

    const applyCountBefore = (await applyOperationCalls(page)).length;
    // Clicking D5 while the caret follows "=" INSERTS the ref (point mode).
    await cell(main, 'D5').click();
    await expect(editor).toHaveValue('=D5');
    await expect(formulaBar).toHaveValue('=D5');
    await expect(selectionLabel(main)).toHaveText('B2');
    // Clicking another cell while still pointing REPLACES the ref.
    await cell(main, 'C7').click();
    await expect(editor).toHaveValue('=C7');
    await expect(formulaBar).toHaveValue('=C7');
    // No commit happened: the edit is still open and nothing was applied.
    expect((await applyOperationCalls(page)).length).toBe(applyCountBefore);
  });

  test('F2 point mode replaces highlighted formula text with the clicked reference', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    await page.keyboard.press('=');
    await page.keyboard.type('#REF!/(D7-C7)');
    await page.keyboard.press('Enter');

    await cell(main, 'B2').click();
    await page.keyboard.press('F2');
    const editor = main.locator('input[data-spreadsheet-cell="B2"]');
    const formulaBar = main.getByLabel('Formula');
    await expect(editor).toHaveValue('=#REF!/(D7-C7)');
    await expect(formulaBar).toHaveValue('=#REF!/(D7-C7)');
    await editor.evaluate((input: HTMLInputElement) => {
      input.focus();
      input.setSelectionRange(1, 6);
    });

    const applyCountBefore = (await applyOperationCalls(page)).length;
    await cell(main, 'C5').click();
    await expect(editor).toHaveValue('=C5/(D7-C7)');
    await expect(formulaBar).toHaveValue('=C5/(D7-C7)');
    await expect(selectionLabel(main)).toHaveText('B2');
    expect((await applyOperationCalls(page)).length).toBe(applyCountBefore);
  });

  test('F2 range-finder borders drag a reference to another cell without committing', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    await editCell(main, page, 'D5', '=A1+A2');

    await cell(main, 'D5').click();
    await page.keyboard.press('F2');
    const editor = main.locator('input[data-spreadsheet-cell="D5"]');
    const formulaBar = main.getByLabel('Formula');
    await expect(editor).toHaveValue('=A1+A2');

    const highlight = main.locator(
      '[data-testid="spreadsheet-ref-highlight"][data-reference="A1"]'
    );
    const handle = highlight.getByTestId('spreadsheet-ref-drag-handle').first();
    const handleBox = await handle.boundingBox();
    const targetBox = await cell(main, 'C3').boundingBox();
    if (!handleBox || !targetBox) throw new Error('reference drag geometry is unavailable');

    const applyCountBefore = (await applyOperationCalls(page)).length;
    await page.mouse.move(handleBox.x + handleBox.width / 2, handleBox.y + handleBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(targetBox.x + targetBox.width / 2, targetBox.y + targetBox.height / 2);
    await page.mouse.up();

    await expect(editor).toHaveValue('=C3+A2');
    await expect(formulaBar).toHaveValue('=C3+A2');
    expect((await applyOperationCalls(page)).length).toBe(applyCountBefore);
  });

  test('text overflows through empty neighbors and stops before occupied cells', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    await applyOperations(page, 'user', [
      {
        type: 'set_cells',
        sheet_name: 'Sheet1',
        cells: [
          { cell_ref: 'B2', value: 'A long spreadsheet label that should remain visible' },
          { cell_ref: 'C2' },
          { cell_ref: 'D2' },
          { cell_ref: 'E2', value: 'Blocker' },
        ],
      },
    ]);

    const overflow = main.getByTestId('spreadsheet-cell-overflow-B2');
    await expect(overflow).toHaveText('A long spreadsheet label that should remain visible');
    const overflowBox = await overflow.boundingBox();
    const sourceBox = await cell(main, 'B2').boundingBox();
    const blockerBox = await cell(main, 'E2').boundingBox();
    if (!overflowBox || !sourceBox || !blockerBox) {
      throw new Error('text overflow geometry is unavailable');
    }
    expect(overflowBox.width).toBeGreaterThan(sourceBox.width * 2);
    expect(overflowBox.x + overflowBox.width).toBeLessThanOrEqual(blockerBox.x + 1);
  });

  // Point-mode arrows and the auto-closing Enter commit are keyboard
  // behavior, so both mod() platforms get pinned coverage even though the
  // keys themselves carry no modifier.
  const POINT_MODE_PLATFORMS = [
    {
      label: 'metaKey (macOS)',
      platform: 'MacIntel',
      userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36',
    },
    {
      label: 'ctrlKey (Windows/Linux)',
      platform: 'Win32',
      userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36',
    },
  ] as const;

  for (const { label, platform, userAgent } of POINT_MODE_PLATFORMS) {
    test(`arrow keys in a formula draft enter point mode instead of committing (${label})`, async ({
      page,
    }) => {
      await forcePlatform(page, platform, userAgent);
      const main = await openSpreadsheetGrid(page);

      await cell(main, 'B5').click();
      await page.keyboard.press('=');
      const editor = main.locator('input[data-spreadsheet-cell="B5"]');
      await expect(editor).toHaveValue('=');
      await editor.pressSequentially('SUM(');
      await expect(editor).toHaveValue('=SUM(');

      const applyCountBefore = (await applyOperationCalls(page)).length;
      // ArrowUp moves a phantom ref cursor from B5 instead of committing the
      // incomplete formula (the old behavior produced #ERROR!).
      await page.keyboard.press('ArrowUp');
      await expect(editor).toHaveValue('=SUM(B4');
      await page.keyboard.press('ArrowUp');
      await expect(editor).toHaveValue('=SUM(B3');
      // The pointed ref gets a range-finder border overlay in the grid.
      await expect(main.getByTestId('spreadsheet-ref-highlight')).toHaveCount(1);
      // Still editing: nothing was applied.
      expect((await applyOperationCalls(page)).length).toBe(applyCountBefore);

      // Enter commits the pointed formula: the set_cells payload references
      // the cell two above the edited one AND is auto-closed to a balanced
      // formula — the mock stores formulas verbatim, so asserting the payload
      // (not the rendered cell text) is what proves no #ERROR! can occur.
      await page.keyboard.press('Enter');
      await expect
        .poll(async () => {
          const requests = await applyOperationCalls(page);
          return requests.some((request) =>
            request.operations?.some(
              (op: any) =>
                op.type === 'set_cells' &&
                op.cells?.some(
                  (edit: any) => edit.cell_ref === 'B5' && edit.formula === '=SUM(B3)'
                )
            )
          );
        })
        .toBeTruthy();
    });
  }

  test('Shift+arrow in point mode extends the ref to a range; Esc cancels', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B5').click();
    await page.keyboard.press('=');
    const editor = main.locator('input[data-spreadsheet-cell="B5"]');
    await expect(editor).toHaveValue('=');
    await editor.pressSequentially('SUM(');

    await page.keyboard.press('ArrowUp');
    await expect(editor).toHaveValue('=SUM(B4');
    await page.keyboard.press('Shift+ArrowUp');
    await expect(editor).toHaveValue('=SUM(B3:B4');

    // Typing a non-ref character locks the pointed range in.
    await editor.pressSequentially(')');
    await expect(editor).toHaveValue('=SUM(B3:B4)');

    // Esc exits without committing: the editor closes, nothing applies, and
    // the cell keeps its seeded value.
    const applyCountBefore = (await applyOperationCalls(page)).length;
    await page.keyboard.press('Escape');
    await expect(main.locator('input[data-spreadsheet-cell]')).toHaveCount(0);
    expect((await applyOperationCalls(page)).length).toBe(applyCountBefore);
    await expect(cell(main, 'B5')).toHaveText(seededSpreadsheetCellValue(5, 2));
  });

  test('mod+Shift+Arrow extends a pointed formula reference to its data edge', async ({
    page,
  }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);
    await applyOperations(page, 'user', [
      {
        type: 'set_cells',
        sheet_name: 'Sheet1',
        cells: Array.from({ length: 2 }, (_, index) => ({ cell_ref: `J${index + 1}` })),
      },
    ]);

    await cell(main, 'J5').click();
    await page.keyboard.press('=');
    const editor = main.locator('input[data-spreadsheet-cell="J5"]');
    await editor.pressSequentially('SUM(');
    await page.keyboard.press('ArrowUp');
    await expect(editor).toHaveValue('=SUM(J4');
    await page.keyboard.press('Control+Shift+ArrowUp');
    await expect(editor).toHaveValue('=SUM(J3:J4');
    await page.keyboard.press('Enter');

    await expect
      .poll(async () => {
        const requests = await applyOperationCalls(page);
        return requests.some((request) =>
          request.operations?.some((op: any) =>
            op.cells?.some(
              (edit: any) => edit.cell_ref === 'J5' && edit.formula === '=SUM(J3:J4)'
            )
          )
        );
      })
      .toBeTruthy();
  });

  test('point-mode navigation follows the latest reference while keeping the editor alive', async ({
    page,
  }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);
    await cell(main, 'B5').click();
    await page.keyboard.press('=');
    const editor = main.locator('input[data-spreadsheet-cell="B5"]');
    await editor.pressSequentially('SUM(');
    await page.keyboard.press('ArrowUp');
    await expect(editor).toHaveValue('=SUM(B4');
    await page.keyboard.press('Control+Shift+ArrowDown');
    await expect(editor).toHaveValue('=SUM(B4:B60');

    const target = await cell(main, 'B60').boundingBox();
    const viewport = await main.getByTestId('spreadsheet-model-scroll').boundingBox();
    if (!target || !viewport) throw new Error('point-mode visibility geometry unavailable');
    expect(target.y).toBeGreaterThanOrEqual(viewport.y - 1);
    expect(target.y + target.height).toBeLessThanOrEqual(viewport.y + viewport.height + 1);
    // The edited cell is outside the viewport, but its pinned editor stays
    // mounted and focused so the next key still belongs to this formula.
    await expect(editor).toBeAttached();
    await page.keyboard.press('Enter');
    await expect
      .poll(async () => {
        const requests = await applyOperationCalls(page);
        return requests.some((request) =>
          request.operations?.some((op: any) =>
            op.cells?.some(
              (edit: any) => edit.cell_ref === 'B5' && edit.formula === '=SUM(B4:B60)'
            )
          )
        );
      })
      .toBeTruthy();
  });

  test('the first Enter commits a just-arrowed formula reference', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await cell(main, 'B5').click();
    await page.keyboard.press('=');
    const editor = main.locator('input[data-spreadsheet-cell="B5"]');
    await editor.pressSequentially('SUM(');
    await editor.evaluate((input) => {
      input.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true, cancelable: true })
      );
      input.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })
      );
    });
    await expect
      .poll(async () => {
        const requests = await applyOperationCalls(page);
        return requests.some((request) =>
          request.operations?.some((op: any) =>
            op.cells?.some(
              (edit: any) => edit.cell_ref === 'B5' && edit.formula === '=SUM(B4)'
            )
          )
        );
      })
      .toBeTruthy();
  });

  test('Escape in the formula bar cancels the draft without blur-committing it', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    await cell(main, 'B2').click();
    const formulaBar = main.getByLabel('Formula');
    const original = await formulaBar.inputValue();
    const applyCountBefore = (await applyOperationCalls(page)).length;
    await formulaBar.click();
    await formulaBar.fill('=SUM(B1:B9)');
    await formulaBar.press('Escape');

    await expect(formulaBar).toHaveValue(original);
    await expect(formulaBar).not.toBeFocused();
    expect((await applyOperationCalls(page)).length).toBe(applyCountBefore);
  });

  // Enter-paste is keyboard behavior, so both mod() platforms get pinned
  // coverage even though plain Enter itself carries no modifier.
  const ENTER_PASTE_PLATFORMS = [
    {
      label: 'metaKey (macOS)',
      platform: 'MacIntel',
      userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36',
      copyChord: 'Meta+c',
    },
    {
      label: 'ctrlKey (Windows/Linux)',
      platform: 'Win32',
      userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36',
      copyChord: 'Control+c',
    },
  ] as const;

  for (const { label, platform, userAgent, copyChord } of ENTER_PASTE_PLATFORMS) {
    test(`Enter pastes the copied range once and ends the clipboard op (${label})`, async ({
      page,
    }) => {
      await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
      await forcePlatform(page, platform, userAgent);
      const main = await openSpreadsheetGrid(page);

      await cell(main, 'B2').click();
      await page.keyboard.press(copyChord);
      await expect(main.getByTestId('spreadsheet-clipboard-marquee')).toBeVisible();

      await cell(main, 'E10').click();
      const applyCountBefore = (await applyOperationCalls(page)).length;
      await page.keyboard.press('Enter');

      // ONE apply pastes at the active cell...
      await expect
        .poll(async () => (await applyOperationCalls(page)).length)
        .toBe(applyCountBefore + 1);
      const requests = await applyOperationCalls(page);
      const [op] = requests[requests.length - 1].operations;
      expect(op.type).toBe('set_cells');
      expect(op.cells).toHaveLength(1);
      expect(op.cells[0].cell_ref).toBe('E10');
      expect(String(op.cells[0].value)).toBe(seededSpreadsheetCellValue(2, 2));
      await expect(cell(main, 'E10')).toHaveText(seededSpreadsheetCellValue(2, 2));
      // ...and the clipboard op is over: the marquee is gone (one-shot).
      await expect(main.getByTestId('spreadsheet-clipboard-marquee')).toHaveCount(0);

      // A second Enter is plain navigation again — no further paste.
      await page.keyboard.press('Enter');
      await expect(selectionLabel(main)).toHaveText('E11');
      expect((await applyOperationCalls(page)).length).toBe(applyCountBefore + 1);
    });
  }

  test('Tab in the editor autocompletes a formula function name', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    // Press '=' alone first: the editor mounts asynchronously, and keys
    // typed before it takes focus would land on the grid handler.
    await page.keyboard.press('=');
    const editor = main.locator('input[data-spreadsheet-cell="B2"]');
    await expect(editor).toHaveValue('=');
    await editor.pressSequentially('su');
    await expect(editor).toHaveValue('=su');

    await page.keyboard.press('Tab');
    // "=su" completes to "=SUM(" with the caret inside the parens — the
    // editor stays open (Tab did not commit-and-move).
    await expect(editor).toHaveValue('=SUM(');
    await expect(selectionLabel(main)).toHaveText('B2');
    const caret = await editor.evaluate((input: HTMLInputElement) => input.selectionStart);
    expect(caret).toBe('=SUM('.length);
  });

  test('header clicks select full rows/columns with Excel-style labels', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    // Row header click selects the full row; Shift+click extends the span.
    await rowHeader(main, 5).click();
    await expect(selectionLabel(main)).toHaveText('5:5');
    await expect(main.getByTestId('spreadsheet-selection-range')).toBeVisible();
    await rowHeader(main, 7).click({ modifiers: ['Shift'] });
    await expect(selectionLabel(main)).toHaveText('5:7');

    // Column header click selects the full column; Shift+click extends.
    await colHeader(main, 'B').click();
    await expect(selectionLabel(main)).toHaveText('B:B');
    await colHeader(main, 'D').click({ modifiers: ['Shift'] });
    await expect(selectionLabel(main)).toHaveText('B:D');

    // A plain cell click drops the header selection and its label style.
    await cell(main, 'B2').click();
    await expect(selectionLabel(main)).toHaveText('B2');
  });

  test('right-click row header inserts a row above and shifts formula references', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    // Seed a formula whose range crosses the insertion point (the mock
    // rewrites refs like the engine does).
    await editCell(main, page, 'D2', '=SUM(A5:A7)');
    await expect(cell(main, 'D2')).toHaveText('=SUM(A5:A7)');
    const applyCountBefore = (await applyOperationCalls(page)).length;

    await rowHeader(main, 5).click({ button: 'right' });
    const menu = page.getByTestId('spreadsheet-structure-menu');
    await expect(menu).toBeVisible();
    await menu.getByRole('menuitem', { name: 'Insert 1 row above' }).click();

    // ONE apply batch with the single structural op, as the user.
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBefore + 1);
    const requests = await applyOperationCalls(page);
    const insert = requests[requests.length - 1];
    expect(insert.modelId).toBe(MODEL_ID);
    expect(insert.actor).toBe('user');
    expect(insert.operations).toEqual([
      { type: 'insert_rows', sheet_name: 'Sheet1', row: 5, count: 1 },
    ]);

    // The repaint shifts row 5 down and rewrites the seeded formula.
    await expect(cell(main, 'D2')).toHaveText('=SUM(A6:A8)');
    await expect(cell(main, 'A6')).toHaveText(seededSpreadsheetCellValue(5, 1));
    await expect(cell(main, 'A5')).not.toHaveText(seededSpreadsheetCellValue(5, 1));
    await expect(menu).toHaveCount(0);
  });

  test('deleting two columns via the header menu, then undo restores values and formulas', async ({
    page,
  }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    // Seed a formula referencing a column PAST the deleted band (D shifts).
    await editCell(main, page, 'E1', '=A1+D1');
    await expect(cell(main, 'E1')).toHaveText('=A1+D1');

    await colHeader(main, 'B').click();
    await colHeader(main, 'C').click({ modifiers: ['Shift'] });
    await expect(selectionLabel(main)).toHaveText('B:C');
    await colHeader(main, 'C').click({ button: 'right' });
    const menu = page.getByTestId('spreadsheet-structure-menu');
    await menu.getByRole('menuitem', { name: 'Delete columns B:C' }).click();

    await expect
      .poll(async () => {
        const requests = await applyOperationCalls(page);
        return requests.some((request) =>
          request.operations?.some(
            (op: any) => op.type === 'delete_cols' && op.col === 2 && op.count === 2
          )
        );
      })
      .toBeTruthy();

    // Columns D.. shift into B..: B1 now holds old D1; the formula cell
    // moved from E1 to C1 with its D1 ref rewritten to B1.
    await expect(cell(main, 'B1')).toHaveText(seededSpreadsheetCellValue(1, 4));
    await expect(cell(main, 'C1')).toHaveText('=A1+B1');

    // ONE undo restores the deleted columns' values AND the formula.
    await cell(main, 'A1').click();
    await page.keyboard.press('Control+z');
    await expect(cell(main, 'B1')).toHaveText(seededSpreadsheetCellValue(1, 2));
    await expect(cell(main, 'C1')).toHaveText(seededSpreadsheetCellValue(1, 3));
    await expect(cell(main, 'E1')).toHaveText('=A1+D1');
  });

  // Structural shortcuts run through mod(), so both platforms get pinned
  // coverage: mod+Shift+Plus inserts before the selection, mod+Minus
  // deletes it.
  const STRUCTURE_SHORTCUT_PLATFORMS = [
    {
      label: 'metaKey (macOS)',
      platform: 'MacIntel',
      userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36',
      insertChord: 'Meta+Shift+Equal',
      deleteChord: 'Meta+Minus',
    },
    {
      label: 'ctrlKey (Windows/Linux)',
      platform: 'Win32',
      userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36',
      insertChord: 'Control+Shift+Equal',
      deleteChord: 'Control+Minus',
    },
  ] as const;

  for (const { label, platform, userAgent, insertChord, deleteChord } of STRUCTURE_SHORTCUT_PLATFORMS) {
    test(`mod+Shift+Plus inserts and mod+Minus deletes full rows/cols (${label})`, async ({
      page,
    }) => {
      await forcePlatform(page, platform, userAgent);
      const main = await openSpreadsheetGrid(page);

      // Full-row selection: the insert chord inserts above the span.
      await cell(main, 'A1').click();
      await rowHeader(main, 5).click();
      await expect(selectionLabel(main)).toHaveText('5:5');
      await page.keyboard.press(insertChord);
      await expect
        .poll(async () => {
          const requests = await applyOperationCalls(page);
          return requests.some((request) =>
            request.operations?.some(
              (op: any) => op.type === 'insert_rows' && op.row === 5 && op.count === 1
            )
          );
        })
        .toBeTruthy();
      await expect(cell(main, 'A6')).toHaveText(seededSpreadsheetCellValue(5, 1));

      // Full-column selection: the delete chord deletes the span.
      await colHeader(main, 'C').click();
      await expect(selectionLabel(main)).toHaveText('C:C');
      await page.keyboard.press(deleteChord);
      await expect
        .poll(async () => {
          const requests = await applyOperationCalls(page);
          return requests.some((request) =>
            request.operations?.some(
              (op: any) => op.type === 'delete_cols' && op.col === 3 && op.count === 1
            )
          );
        })
        .toBeTruthy();
      // Row 1 is above the inserted row, so old D1 lands at C1.
      await expect(cell(main, 'C1')).toHaveText(seededSpreadsheetCellValue(1, 4));
    });
  }

  // Without a full-row/col selection the structural shortcuts open a small
  // rows/columns chooser (Excel's insert/delete dialog, minus shift-cells)
  // anchored at the active cell: Enter confirms the default (rows), Esc
  // cancels. Chord behavior runs through mod(), so both platforms pin.
  for (const { label, platform, userAgent, insertChord, deleteChord } of STRUCTURE_SHORTCUT_PLATFORMS) {
    test(`structural shortcuts with a partial selection open the axis chooser (${label})`, async ({
      page,
    }) => {
      await forcePlatform(page, platform, userAgent);
      const main = await openSpreadsheetGrid(page);

      await cell(main, 'B2').click();
      const chooser = page.getByTestId('spreadsheet-structure-chooser');

      // Insert chord: the chooser opens and Enter confirms the default
      // option (entire rows) — one insert_rows op for the selection's span.
      await page.keyboard.press(insertChord);
      await expect(chooser).toBeVisible();
      await page.keyboard.press('Enter');
      await expect(chooser).toHaveCount(0);
      await expect
        .poll(async () => {
          const requests = await applyOperationCalls(page);
          return requests.some((request) =>
            request.operations?.some(
              (op: any) => op.type === 'insert_rows' && op.row === 2 && op.count === 1
            )
          );
        })
        .toBeTruthy();
      // Old row 2 shifted down.
      await expect(cell(main, 'B3')).toHaveText(seededSpreadsheetCellValue(2, 2));

      // Delete chord: Esc cancels without applying anything.
      const applyCountAfterInsert = (await applyOperationCalls(page)).length;
      await page.keyboard.press(deleteChord);
      await expect(chooser).toBeVisible();
      await page.keyboard.press('Escape');
      await expect(chooser).toHaveCount(0);
      expect((await applyOperationCalls(page)).length).toBe(applyCountAfterInsert);

      // Delete chord again: picking the columns option deletes the span.
      await page.keyboard.press(deleteChord);
      await chooser.getByRole('menuitem', { name: 'Delete entire column(s)' }).click();
      await expect
        .poll(async () => {
          const requests = await applyOperationCalls(page);
          return requests.some((request) =>
            request.operations?.some(
              (op: any) => op.type === 'delete_cols' && op.col === 2 && op.count === 1
            )
          );
        })
        .toBeTruthy();
    });
  }

  test('pasting a 2x2 clipboard range produces one set_cells batch with 4 cells', async ({
    page,
  }) => {
    // The grid selects single cells today, so the 2x2 source range comes in
    // through the system clipboard as TSV — the same shape a range copied
    // from Excel or Sheets produces.
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    // Pin the platform so the chord below matches what the app's mod()
    // helper detects. (Playwright's Desktop Chrome device emulates Win32
    // regardless of host, so ControlOrMeta on a mac host would mismatch.)
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    const tsv = [
      [seededSpreadsheetCellValue(1, 1), seededSpreadsheetCellValue(1, 2)].join('\t'),
      [seededSpreadsheetCellValue(2, 1), seededSpreadsheetCellValue(2, 2)].join('\t'),
    ].join('\n');
    await page.evaluate((text) => navigator.clipboard.writeText(text), tsv);

    // Paste anchored at D5 with the pinned platform's modifier.
    await cell(main, 'D5').click();
    const applyCountBeforePaste = (await applyOperationCalls(page)).length;
    await page.keyboard.press('Control+v');

    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBeforePaste + 1);

    const requests = await applyOperationCalls(page);
    const paste = requests[requests.length - 1];
    expect(paste.modelId).toBe(MODEL_ID);
    expect(paste.operations).toHaveLength(1);
    const [op] = paste.operations;
    expect(op.type).toBe('set_cells');
    expect(op.cells).toHaveLength(4);
    expect(op.cells.map((edit: any) => edit.cell_ref).sort()).toEqual(['D5', 'D6', 'E5', 'E6']);

    // The pasted window shows the clipboard values after the mock event.
    await expect(cell(main, 'D5')).toHaveText(seededSpreadsheetCellValue(1, 1));
    await expect(cell(main, 'E6')).toHaveText(seededSpreadsheetCellValue(2, 2));
  });

  test('dragging a column-header edge sends ONE set_column_width op and resizes', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    const headerB = colHeader(main, 'B');
    const before = await headerB.boundingBox();
    expect(before).not.toBeNull();
    expect(Math.round(before!.width)).toBe(132); // the default template width

    // Drag the resize grip on B's right edge 60px to the right.
    const grip = main.locator('[data-spreadsheet-col-resize="B"]');
    const gripBox = (await grip.boundingBox())!;
    const startX = gripBox.x + gripBox.width / 2;
    const startY = gripBox.y + gripBox.height / 2;
    await page.mouse.move(startX, startY);
    await page.mouse.down();
    await page.mouse.move(startX + 60, startY, { steps: 4 });
    await page.mouse.up();

    // Exactly one width op with the op-ledger payload: 1-based col, px width
    // (132 default + 60 drag = 192).
    await expect
      .poll(async () => {
        const requests = await applyOperationCalls(page);
        return requests.flatMap((request) =>
          (request.operations ?? []).filter((op: any) => op.type === 'set_column_width')
        );
      })
      .toEqual([{ type: 'set_column_width', sheet_name: 'Sheet1', col: 2, width: 192 }]);

    // The grid repaints from the mock's cells_updated columnWidths delta.
    await expect
      .poll(async () => Math.round((await headerB.boundingBox())!.width))
      .toBe(192);
    // Neighbors keep the default width; no header selection was made.
    expect(Math.round((await colHeader(main, 'C').boundingBox())!.width)).toBe(132);
  });

  test('double-clicking a column-header edge autofits to the cached content', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    // Column A's widest cached value is 4 chars ("6001"):
    // ceil(4 * 7.2) + 26 = 55px (see lib/gridColumnWidths.ts).
    await main.locator('[data-spreadsheet-col-resize="A"]').dblclick();

    await expect
      .poll(async () => {
        const requests = await applyOperationCalls(page);
        return requests.flatMap((request) =>
          (request.operations ?? []).filter((op: any) => op.type === 'set_column_width')
        );
      })
      .toEqual([{ type: 'set_column_width', sheet_name: 'Sheet1', col: 1, width: 55 }]);
    await expect
      .poll(async () => Math.round((await colHeader(main, 'A').boundingBox())!.width))
      .toBe(55);
  });

  test('dragging a row-header edge sends ONE set_row_height op; double-click resets', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    // Measured header height sits 1px under the 36px row (the row's bottom
    // border), so the DOM assertions below are relative to this baseline;
    // the op payloads below pin the exact px contract.
    const header5 = rowHeader(main, 5);
    const defaultHeight = Math.round((await header5.boundingBox())!.height);

    // Drag the resize grip on row 5's bottom edge 30px down.
    const grip = main.locator('[data-spreadsheet-row-resize="5"]');
    const gripBox = (await grip.boundingBox())!;
    const startX = gripBox.x + gripBox.width / 2;
    const startY = gripBox.y + gripBox.height / 2;
    await page.mouse.move(startX, startY);
    await page.mouse.down();
    await page.mouse.move(startX, startY + 30, { steps: 4 });
    await page.mouse.up();

    // Exactly one height op with the op-ledger payload: 1-based row, px
    // height (36 default + 30 drag = 66).
    await expect
      .poll(async () => {
        const requests = await applyOperationCalls(page);
        return requests.flatMap((request) =>
          (request.operations ?? []).filter((op: any) => op.type === 'set_row_height')
        );
      })
      .toEqual([{ type: 'set_row_height', sheet_name: 'Sheet1', row: 5, height: 66 }]);

    // The grid repaints from the mock's cells_updated rowHeights delta.
    await expect
      .poll(async () => Math.round((await header5.boundingBox())!.height))
      .toBe(defaultHeight + 30);
    // Neighbors keep the default height; no header selection was made.
    expect(Math.round((await rowHeader(main, 6).boundingBox())!.height)).toBe(defaultHeight);

    // Double-click the grip: the reset rides the ledger as the ENGINE
    // default height (28px, IronCalc DEFAULT_ROW_HEIGHT), which clears the
    // custom entry — the event carries a null delta and the row renders at
    // the grid default again.
    await grip.dblclick();
    await expect
      .poll(async () => {
        const requests = await applyOperationCalls(page);
        return requests.flatMap((request) =>
          (request.operations ?? []).filter((op: any) => op.type === 'set_row_height')
        );
      })
      .toEqual([
        { type: 'set_row_height', sheet_name: 'Sheet1', row: 5, height: 66 },
        { type: 'set_row_height', sheet_name: 'Sheet1', row: 5, height: 28 },
      ]);
    await expect
      .poll(async () => Math.round((await header5.boundingBox())!.height))
      .toBe(defaultHeight);
  });

  test('right-clicking a cell opens the cell menu; Clear contents clears in one batch', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    await page.keyboard.press('Shift+ArrowRight');
    await page.keyboard.press('Shift+ArrowDown');
    await expect(selectionLabel(main)).toHaveText('B2:C3');

    // Right-click INSIDE the multi-cell selection keeps it (Excel).
    await cell(main, 'C3').click({ button: 'right' });
    const menu = page.getByTestId('spreadsheet-cell-menu');
    await expect(menu).toBeVisible();
    await expect(selectionLabel(main)).toHaveText('B2:C3');
    await expect(menu.getByRole('menuitem', { name: 'Cut' })).toBeVisible();
    await expect(menu.getByRole('menuitem', { name: 'Copy' })).toBeVisible();
    await expect(menu.getByRole('menuitem', { name: 'Paste' })).toBeVisible();

    // Clear contents empties the whole selection as ONE set_cells batch.
    const applyCountBefore = (await applyOperationCalls(page)).length;
    await menu.getByRole('menuitem', { name: 'Clear contents' }).click();
    await expect(menu).toHaveCount(0);
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBefore + 1);
    const requests = await applyOperationCalls(page);
    const clear = requests[requests.length - 1];
    expect(clear.operations).toHaveLength(1);
    expect(clear.operations[0].type).toBe('set_cells');
    expect(clear.operations[0].cells.map((edit: any) => edit.cell_ref).sort()).toEqual([
      'B2',
      'B3',
      'C2',
      'C3',
    ]);
    await expect(cell(main, 'B2')).not.toHaveText(seededSpreadsheetCellValue(2, 2));

    // Right-click OUTSIDE the selection moves the active cell first (Excel),
    // and Insert... defers to the axis chooser for a partial selection.
    await cell(main, 'E10').click({ button: 'right' });
    await expect(menu).toBeVisible();
    await expect(selectionLabel(main)).toHaveText('E10');
    await menu.getByRole('menuitem', { name: 'Insert...' }).click();
    const chooser = page.getByTestId('spreadsheet-structure-chooser');
    await expect(chooser).toBeVisible();
    await chooser.getByRole('menuitem', { name: 'Insert entire row(s)' }).click();
    await expect
      .poll(async () => {
        const calls = await applyOperationCalls(page);
        return calls.some((request) =>
          request.operations?.some(
            (op: any) => op.type === 'insert_rows' && op.row === 10 && op.count === 1
          )
        );
      })
      .toBeTruthy();
  });

  test('cell menu Insert/Delete act directly over a full-row selection', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    await rowHeader(main, 5).click();
    await expect(selectionLabel(main)).toHaveText('5:5');

    // Right-click a cell inside the full-row selection: the cell menu's
    // structural entries carry the header labels and apply directly.
    await cell(main, 'C5').click({ button: 'right' });
    const menu = page.getByTestId('spreadsheet-cell-menu');
    await expect(menu).toBeVisible();
    await expect(selectionLabel(main)).toHaveText('5:5');
    await menu.getByRole('menuitem', { name: 'Insert 1 row above' }).click();

    await expect
      .poll(async () => {
        const calls = await applyOperationCalls(page);
        return calls.some((request) =>
          request.operations?.some(
            (op: any) => op.type === 'insert_rows' && op.row === 5 && op.count === 1
          )
        );
      })
      .toBeTruthy();
    await expect(cell(main, 'A6')).toHaveText(seededSpreadsheetCellValue(5, 1));
  });

  // Track D: AutoColor classifies the selection (inputs blue #0000FF,
  // cross-sheet formulas green #008000) as ONE set_cell_styles batch; the
  // grid renders the ledger styles from the cells_updated `st` ride-along,
  // and a single undo clears them.
  test('AutoColor display toggle is green/on by default and can hide automatic cues', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    const autoColor = main.getByTestId('spreadsheet-autocolor');

    await expect(autoColor).toBeChecked();
    await expect(autoColor).toHaveCSS('background-color', 'rgb(95, 191, 118)');
    await expect(cell(main, 'B2')).toHaveCSS('color', 'rgb(0, 0, 255)');

    // Imported sheets often carry an explicit black font. The display lens
    // still identifies the numeric constant as blue without mutating that
    // stored style; disabling the lens reveals black again.
    await cell(main, 'B2').click();
    await main.getByTestId('spreadsheet-style-font-color').click();
    await page
      .getByTestId('spreadsheet-font-color-menu')
      .getByTitle('Black', { exact: true })
      .click();
    await expect(cell(main, 'B2')).toHaveCSS('color', 'rgb(0, 0, 255)');

    await autoColor.click();
    await expect(autoColor).not.toBeChecked();
    await expect(cell(main, 'B2')).toHaveCSS('color', 'rgb(0, 0, 0)');

    await autoColor.click();
    await expect(autoColor).toBeChecked();
    await expect(cell(main, 'B2')).toHaveCSS('color', 'rgb(0, 0, 255)');
  });

  // Windows round 3 finding #7: a deliberate NON-black font color must win
  // over the AutoColor lens — only explicit black (what Excel exporters
  // stamp everywhere) stays lens-classified.
  test('an explicit non-black font color beats the AutoColor lens', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await expect(cell(main, 'B2')).toHaveCSS('color', 'rgb(0, 0, 255)');

    await cell(main, 'B2').click();
    await main.getByTestId('spreadsheet-style-font-color').click();
    await page
      .getByTestId('spreadsheet-font-color-menu')
      .getByTitle('Negative red', { exact: true })
      .click();

    // #C00000
    await expect(cell(main, 'B2')).toHaveCSS('color', 'rgb(192, 0, 0)');
  });

  test('Dependents reads formulas from the live model cache', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    await editCell(main, page, 'I10', '=C10+C11');
    await cell(main, 'C10').click();
    await main.getByTestId('spreadsheet-ribbon-tab-formulas').click();
    await main.getByTestId('spreadsheet-dependents').click();

    const mechanics = main.getByText('Formula mechanics for C10').locator('..');
    await expect(mechanics).toContainText('Direct dependents: I10');
    await expect(mechanics).toContainText('All downstream: I10');

    await main.getByTestId('spreadsheet-dependents').click();
    await editCell(main, page, 'I10', '=B1');
    await cell(main, 'C10').click();
    await main.getByTestId('spreadsheet-dependents').click();
    await expect(mechanics).toContainText('Direct dependents: No parsed dependents');
    await cell(main, 'B1').click();
    await expect(main.getByText('Formula mechanics for B1').locator('..'))
      .toContainText('All downstream: I10');
  });

  test('AutoColor colors a constant/formula pair in one batch; undo clears', async ({ page }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    // Seed a cross-sheet formula next to the seeded numeric constant B2.
    await editCell(main, page, 'C2', '=Sheet9!A1');
    await expect(cell(main, 'C2')).toHaveText('=Sheet9!A1');

    // The toolbar affordance exists in model mode...
    await expect(main.getByTestId('spreadsheet-autocolor')).toBeVisible();

    // ...and the cell context menu carries the same command; apply from
    // there over the B2:C2 selection.
    await cell(main, 'B2').click();
    await page.keyboard.press('Shift+ArrowRight');
    await expect(selectionLabel(main)).toHaveText('B2:C2');
    const applyCountBefore = (await applyOperationCalls(page)).length;
    await cell(main, 'C2').click({ button: 'right' });
    const menu = page.getByTestId('spreadsheet-cell-menu');
    await menu.getByRole('menuitem', { name: 'Apply AutoColor to selection' }).click();

    // ONE set_cell_styles batch: the constant goes input blue, the
    // cross-sheet formula goes green; font_color only (bold/fill untouched).
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBefore + 1);
    const requests = await applyOperationCalls(page);
    const autoColor = requests[requests.length - 1];
    expect(autoColor.actor).toBe('user');
    expect(autoColor.operations).toEqual([
      {
        type: 'set_cell_styles',
        sheet_name: 'Sheet1',
        styles: [
          { cell: 'B2', font_color: '#0000FF' },
          { cell: 'C2', font_color: '#008000' },
        ],
      },
    ]);

    // The grid renders the explicit ledger styles (they beat the
    // display-layer banker classes).
    await expect(cell(main, 'B2')).toHaveCSS('color', 'rgb(0, 0, 255)');
    await expect(cell(main, 'C2')).toHaveCSS('color', 'rgb(0, 128, 0)');

    // Clearing CONTENT keeps the style row: the backend preserves
    // cell_styles and emits v:'' + st, so the AutoColor survives a Delete
    // as a style-only cell.
    await cell(main, 'B2').click();
    await page.keyboard.press('Delete');
    await expect(cell(main, 'B2')).toHaveText('');
    await expect(cell(main, 'B2')).toHaveCSS('color', 'rgb(0, 0, 255)');

    // Undo the clear (content back, color still on)...
    await page.keyboard.press('Control+z');
    await expect(cell(main, 'B2')).toHaveText(seededSpreadsheetCellValue(2, 2));
    await expect(cell(main, 'B2')).toHaveCSS('color', 'rgb(0, 0, 255)');

    // ...then ONE undo clears both LEDGER styles (pre-images restore the
    // unstyled cells). Visually the undo is a color no-op: the display-layer
    // banker classes render the SAME hexes (#0000FF input / #008000
    // cross-sheet), so the proof is the inline style attribute emptying,
    // not the computed color.
    await page.keyboard.press('Control+z');
    await expect(cell(main, 'B2')).toHaveJSProperty('style.color', '');
    await expect(cell(main, 'C2')).toHaveJSProperty('style.color', '');
  });

  // Track D: mod+Shift+N cycles the anchor's number format through the
  // banker list. Each press resends the RAW projection value (202, not the
  // display string) with the next format; the second press proves the
  // position derives from the CURRENT format the first press wrote.
  test('mod+Shift+N walks the number-format cycle two steps from live state', async ({
    page,
  }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    const applyCountBefore = (await applyOperationCalls(page)).length;
    await page.keyboard.press('Control+Shift+KeyN');

    // First press: General -> #,##0.0, content resent as the raw number.
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBefore + 1);
    let requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      {
        type: 'set_cells',
        sheet_name: 'Sheet1',
        cells: [{ cell_ref: 'B2', value: 202, number_format: { code: '#,##0.0' } }],
      },
    ]);

    // Second press: #,##0.0 -> #,##0.00, derived from the projection state
    // the first press wrote (round-tripped through spreadsheet_sql_run).
    await page.keyboard.press('Control+Shift+KeyN');
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCountBefore + 2);
    requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      {
        type: 'set_cells',
        sheet_name: 'Sheet1',
        cells: [{ cell_ref: 'B2', value: 202, number_format: { code: '#,##0.00' } }],
      },
    ]);

    // The raw read went through the read-only SQL command, not a cell fetch.
    const calls = await getTauriCalls(page);
    const sqlReads = calls.filter((call) => {
      if (call.cmd !== 'spreadsheet_sql_run') return false;
      const sql = String((call.args as any).request?.sql ?? '');
      return sql.startsWith('SELECT cell_ref, value_json, formula, number_format, value_type FROM cells');
    });
    expect(sqlReads.length).toBe(2);
  });

  // Track D slice 2: the style toolbar drives borders/alignment/bold as ONE
  // set_cell_styles batch per action (= one undo step each), and mod+Y with
  // an empty redo stack REPEATS the last style on a new selection.
  test('style toolbar: outline, center-align, bold — one batch each, undoable, repeatable', async ({
    page,
  }) => {
    await forcePlatform(
      page,
      'Win32',
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);

    // ── Outline-border B2:C3 from the Borders menu: per-EDGE entries
    // (corners carry two; the backend merges same-cell entries edge-wise).
    await cell(main, 'B2').click();
    await page.keyboard.press('Shift+ArrowRight');
    await page.keyboard.press('Shift+ArrowDown');
    await expect(selectionLabel(main)).toHaveText('B2:C3');
    let applyCount = (await applyOperationCalls(page)).length;
    await main.getByTestId('spreadsheet-style-borders').click();
    await page
      .getByTestId('spreadsheet-borders-menu')
      .getByRole('menuitem', { name: 'Outline' })
      .click();
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCount + 1);
    let requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      {
        type: 'set_cell_styles',
        sheet_name: 'Sheet1',
        styles: [
          { cell: 'B2', border: { edges: 'top', style: 'thin' } },
          { cell: 'B2', border: { edges: 'left', style: 'thin' } },
          { cell: 'C2', border: { edges: 'top', style: 'thin' } },
          { cell: 'C2', border: { edges: 'right', style: 'thin' } },
          { cell: 'B3', border: { edges: 'bottom', style: 'thin' } },
          { cell: 'B3', border: { edges: 'left', style: 'thin' } },
          { cell: 'C3', border: { edges: 'bottom', style: 'thin' } },
          { cell: 'C3', border: { edges: 'right', style: 'thin' } },
        ],
      },
    ]);
    // Perimeter edges render as explicit black borders (an explicit edge
    // replaces the sheet hairline); interior edges stay untouched.
    await expect(cell(main, 'B2')).toHaveCSS('border-top-width', '1px');
    await expect(cell(main, 'B2')).toHaveCSS('border-top-color', 'rgb(0, 0, 0)');
    await expect(cell(main, 'B2')).toHaveCSS('border-left-width', '1px');
    await expect(cell(main, 'C3')).toHaveCSS('border-bottom-color', 'rgb(0, 0, 0)');
    await expect(cell(main, 'C2')).toHaveCSS('border-left-width', '0px');

    // ONE undo collapses the whole outline back to the hairlines.
    await cell(main, 'A1').click();
    await page.keyboard.press('Control+z');
    await expect(cell(main, 'B2')).toHaveCSS('border-top-width', '0px');
    await expect(cell(main, 'C3')).not.toHaveCSS('border-bottom-color', 'rgb(0, 0, 0)');

    // ── Center-align B2: one batch; the button reflects the anchor state.
    await cell(main, 'B2').click();
    applyCount = (await applyOperationCalls(page)).length;
    await main.getByTestId('spreadsheet-style-align-center').click();
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCount + 1);
    requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      {
        type: 'set_cell_styles',
        sheet_name: 'Sheet1',
        styles: [{ cell: 'B2', align: { h: 'center' } }],
      },
    ]);
    await expect(cell(main, 'B2')).toHaveCSS('text-align', 'center');
    await expect(main.getByTestId('spreadsheet-style-align-center')).toHaveAttribute(
      'aria-pressed',
      'true'
    );
    await cell(main, 'B2').click();
    await page.keyboard.press('Control+z');
    await expect(cell(main, 'B2')).toHaveCSS('text-align', 'left');

    // ── Bold from the toolbar: toggles off the anchor's current state.
    const bold = main.getByTestId('spreadsheet-style-bold');
    await expect(bold).toHaveAttribute('aria-pressed', 'false');
    applyCount = (await applyOperationCalls(page)).length;
    await bold.click();
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCount + 1);
    requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      { type: 'set_cell_styles', sheet_name: 'Sheet1', styles: [{ cell: 'B2', bold: true }] },
    ]);
    await expect(cell(main, 'B2')).toHaveCSS('font-weight', '700');
    await expect(bold).toHaveAttribute('aria-pressed', 'true');

    // ── mod+Y (empty redo stack) repeats the LAST style — bold — on a new
    // selection, as one fresh undoable batch.
    await cell(main, 'D5').click();
    applyCount = (await applyOperationCalls(page)).length;
    await page.keyboard.press('Control+y');
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCount + 1);
    requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      { type: 'set_cell_styles', sheet_name: 'Sheet1', styles: [{ cell: 'D5', bold: true }] },
    ]);
    await expect(cell(main, 'D5')).toHaveCSS('font-weight', '700');
    // The repeat is its own undo step; the original bold survives it.
    await page.keyboard.press('Control+z');
    await expect(cell(main, 'D5')).toHaveCSS('font-weight', '400');
    await expect(cell(main, 'B2')).toHaveCSS('font-weight', '700');
  });

  test('mac formatting shortcuts toggle bold, italic, and underline', async ({ page }) => {
    await forcePlatform(
      page,
      'MacIntel',
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36'
    );
    const main = await openSpreadsheetGrid(page);
    await cell(main, 'B2').click();
    const applyCount = (await applyOperationCalls(page)).length;

    await page.keyboard.press('Meta+b');
    await page.keyboard.press('Meta+i');
    await page.keyboard.press('Meta+u');

    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCount + 3);
    const requests = await applyOperationCalls(page);
    expect(requests.slice(-3).map((request) => request.operations)).toEqual([
      [
        {
          type: 'set_cell_styles',
          sheet_name: 'Sheet1',
          styles: [{ cell: 'B2', bold: true }],
        },
      ],
      [
        {
          type: 'set_cell_styles',
          sheet_name: 'Sheet1',
          styles: [{ cell: 'B2', italic: true }],
        },
      ],
      [
        {
          type: 'set_cell_styles',
          sheet_name: 'Sheet1',
          styles: [{ cell: 'B2', underline: true }],
        },
      ],
    ]);
    await expect(cell(main, 'B2')).toHaveCSS('font-weight', '700');
    await expect(cell(main, 'B2')).toHaveCSS('font-style', 'italic');
    await expect(cell(main, 'B2')).toHaveCSS('text-decoration-line', 'underline');
  });

  // Track D slice 3: border commands carry mini-cell previews, the selected
  // line thickness feeds ordinary commands, and compound presets remain a
  // single undoable set_cell_styles batch with their fixed mixed styles.
  test('border menu previews, line style picker, and compound presets', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await cell(main, 'B2').click();
    await page.keyboard.press('Shift+ArrowRight');
    await page.keyboard.press('Shift+ArrowDown');
    await expect(selectionLabel(main)).toHaveText('B2:C3');

    await main.getByTestId('spreadsheet-style-borders').click();
    let menu = page.getByTestId('spreadsheet-borders-menu');
    await expect(menu.getByTestId('spreadsheet-border-preview-all')).toBeVisible();
    await expect(menu.getByTestId('spreadsheet-border-preview-outline')).toBeVisible();
    await expect(menu.getByTestId('spreadsheet-border-preview-bottom_double')).toBeVisible();
    await expect(menu.getByTestId('spreadsheet-border-style-thin')).toBeFocused();
    await page.keyboard.press('ArrowDown');
    await expect(menu.getByTestId('spreadsheet-border-style-medium')).toBeFocused();
    await menu.getByTestId('spreadsheet-border-style-thick').click();
    await expect(menu.getByTestId('spreadsheet-border-style-thick')).toHaveAttribute(
      'aria-checked',
      'true'
    );

    let applyCount = (await applyOperationCalls(page)).length;
    await menu.getByRole('menuitem', { name: 'Outline' }).click();
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCount + 1);
    let requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations[0].styles).toEqual([
      { cell: 'B2', border: { edges: 'top', style: 'thick' } },
      { cell: 'B2', border: { edges: 'left', style: 'thick' } },
      { cell: 'C2', border: { edges: 'top', style: 'thick' } },
      { cell: 'C2', border: { edges: 'right', style: 'thick' } },
      { cell: 'B3', border: { edges: 'bottom', style: 'thick' } },
      { cell: 'B3', border: { edges: 'left', style: 'thick' } },
      { cell: 'C3', border: { edges: 'bottom', style: 'thick' } },
      { cell: 'C3', border: { edges: 'right', style: 'thick' } },
    ]);

    await main.getByTestId('spreadsheet-style-borders').click();
    menu = page.getByTestId('spreadsheet-borders-menu');
    applyCount = (await applyOperationCalls(page)).length;
    await menu.getByRole('menuitem', { name: 'Top and Thick Bottom Border' }).click();
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCount + 1);
    requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      {
        type: 'set_cell_styles',
        sheet_name: 'Sheet1',
        styles: [
          { cell: 'B2', border: { edges: 'top', style: 'thin' } },
          { cell: 'C2', border: { edges: 'top', style: 'thin' } },
          { cell: 'B3', border: { edges: 'bottom', style: 'thick' } },
          { cell: 'C3', border: { edges: 'bottom', style: 'thick' } },
        ],
      },
    ]);
  });

  // Track D slice 2: the font/fill pickers present the BANKER_PALETTE
  // swatches (Track J groundwork) and emit one set_cell_styles batch per
  // pick; the clear entries send explicit nulls. The toolbar's # button
  // opens the canonical format catalog; the keyboard chord keeps the fast
  // banker-format cycle.
  test('font and fill pickers apply banker swatches as one styles batch each', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    let applyCount = (await applyOperationCalls(page)).length;
    await main.getByTestId('spreadsheet-style-font-color').click();
    await page
      .getByTestId('spreadsheet-font-color-menu')
      .getByTitle('Input blue', { exact: true })
      .click();
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCount + 1);
    let requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      {
        type: 'set_cell_styles',
        sheet_name: 'Sheet1',
        styles: [{ cell: 'B2', font_color: '#0000FF' }],
      },
    ]);
    await expect(cell(main, 'B2')).toHaveCSS('color', 'rgb(0, 0, 255)');

    // Fill picker: same palette, rendered as the cell background.
    applyCount = (await applyOperationCalls(page)).length;
    await main.getByTestId('spreadsheet-style-fill-color').click();
    await page
      .getByTestId('spreadsheet-fill-color-menu')
      .getByTitle('Assumption fill yellow', { exact: true })
      .click();
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCount + 1);
    requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      {
        type: 'set_cell_styles',
        sheet_name: 'Sheet1',
        styles: [{ cell: 'B2', fill_color: '#FFF2CC' }],
      },
    ]);
    await expect(cell(main, 'B2')).toHaveCSS('background-color', 'rgb(255, 242, 204)');

    // "Automatic" clears the explicit font color (font_color: null); the
    // inline style attribute empties (the fill stays).
    applyCount = (await applyOperationCalls(page)).length;
    await main.getByTestId('spreadsheet-style-font-color').click();
    await page
      .getByTestId('spreadsheet-font-color-menu')
      .getByRole('menuitem', { name: 'Automatic' })
      .click();
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCount + 1);
    requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      {
        type: 'set_cell_styles',
        sheet_name: 'Sheet1',
        styles: [{ cell: 'B2', font_color: null }],
      },
    ]);
    await expect(cell(main, 'B2')).toHaveJSProperty('style.color', '');
    await expect(cell(main, 'B2')).toHaveCSS('background-color', 'rgb(255, 242, 204)');

    // The toolbar opens the explicit catalog. Choosing Number / 1 decimal
    // resends raw content with that exact Excel-compatible code.
    applyCount = (await applyOperationCalls(page)).length;
    await main.getByTestId('spreadsheet-style-number-format').click();
    const formatMenu = page.getByTestId('spreadsheet-number-format-menu');
    await expect(formatMenu).toBeVisible();
    await formatMenu.getByTestId('spreadsheet-number-format-category').click();
    await page.getByRole('option', { name: 'Number', exact: true }).click();
    await formatMenu.getByTestId('spreadsheet-number-format-number-1').click();
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCount + 1);
    requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      {
        type: 'set_cells',
        sheet_name: 'Sheet1',
        cells: [{ cell_ref: 'B2', value: 202, number_format: { code: '#,##0.0' } }],
      },
    ]);

    // Custom uses the same typed operation and validates the code before it
    // can leave the chooser.
    applyCount = (await applyOperationCalls(page)).length;
    await main.getByTestId('spreadsheet-style-number-format').click();
    const customMenu = page.getByTestId('spreadsheet-number-format-menu');
    await customMenu.getByTestId('spreadsheet-number-format-category').click();
    await page.getByRole('option', { name: 'Custom', exact: true }).click();
    await customMenu.getByTestId('spreadsheet-custom-number-format').fill('[Blue]0.000"x"');
    await customMenu.getByTestId('spreadsheet-custom-number-format-apply').click();
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCount + 1);
    requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      {
        type: 'set_cells',
        sheet_name: 'Sheet1',
        cells: [{ cell_ref: 'B2', value: 202, number_format: { code: '[Blue]0.000"x"' } }],
      },
    ]);
  });

  // Regression (review F1): shared edges must paint exactly once. 'All
  // borders' sets every edge on every cell, so each interior line has two
  // candidate painters (upper cell's bottom + lower cell's top); the
  // resolver yields t/l to the b/r owner and suppresses the unstyled
  // neighbor's hairline beside an explicit t/l edge.
  test('all borders: every shared edge renders once, hairline seams suppressed', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    await page.keyboard.press('Shift+ArrowRight');
    await page.keyboard.press('Shift+ArrowDown');
    await expect(selectionLabel(main)).toHaveText('B2:C3');
    const applyCount = (await applyOperationCalls(page)).length;
    await main.getByTestId('spreadsheet-style-borders').click();
    await page
      .getByTestId('spreadsheet-borders-menu')
      .getByRole('menuitem', { name: 'All borders' })
      .click();
    await expect
      .poll(async () => (await applyOperationCalls(page)).length)
      .toBe(applyCount + 1);

    // Outer edges paint on the block's own cells (no styled neighbors).
    await expect(cell(main, 'B2')).toHaveCSS('border-top-width', '1px');
    await expect(cell(main, 'B2')).toHaveCSS('border-top-color', 'rgb(0, 0, 0)');
    await expect(cell(main, 'B2')).toHaveCSS('border-left-width', '1px');
    // Interior horizontal edge B2|B3: B2's bottom owns it; B3's top yields.
    await expect(cell(main, 'B2')).toHaveCSS('border-bottom-width', '1px');
    await expect(cell(main, 'B2')).toHaveCSS('border-bottom-color', 'rgb(0, 0, 0)');
    await expect(cell(main, 'B3')).toHaveCSS('border-top-width', '0px');
    // Interior vertical edge B2|C2: B2's right owns it; C2's left yields.
    await expect(cell(main, 'B2')).toHaveCSS('border-right-width', '1px');
    await expect(cell(main, 'B2')).toHaveCSS('border-right-color', 'rgb(0, 0, 0)');
    await expect(cell(main, 'C2')).toHaveCSS('border-left-width', '0px');
    // Unstyled neighbors drop their sheet hairlines beside the block's
    // explicit top/left edges (no 2px seam above or left of the block).
    await expect(cell(main, 'B1')).toHaveCSS('border-bottom-width', '0px');
    await expect(cell(main, 'A2')).toHaveCSS('border-right-width', '0px');
  });

  // Regression (review F4): bold derives its target state from the anchor's
  // RENDERED styles, so a second press while the first apply is in flight
  // must be swallowed — replayed against the stale state it would apply
  // bold twice instead of toggling.
  test('bold double-press: the in-flight guard swallows the second press', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await cell(main, 'B2').click();
    const applyCount = (await applyOperationCalls(page)).length;
    // Stall spreadsheet_apply_operations so the second click provably
    // lands while the first is in flight; the test releases it below.
    await mockTauriCommand(
      page,
      'spreadsheet_apply_operations',
      () =>
        new Promise((resolve) => {
          (window as any).__RELEASE_SPREADSHEET_APPLY__ = () =>
            resolve({ applied: true, sequence: 4242, changedCells: 1 });
        })
    );
    const bold = main.getByTestId('spreadsheet-style-bold');
    await bold.click();
    await bold.click();
    await page.evaluate(() => (window as any).__RELEASE_SPREADSHEET_APPLY__());
    // Exactly ONE apply reached the backend, carrying the toggle result.
    await expect.poll(async () => (await applyOperationCalls(page)).length).toBe(applyCount + 1);
    const requests = await applyOperationCalls(page);
    expect(requests[requests.length - 1].operations).toEqual([
      { type: 'set_cell_styles', sheet_name: 'Sheet1', styles: [{ cell: 'B2', bold: true }] },
    ]);
    // The guard releases with the apply: the next press goes through.
    await bold.click();
    await page.evaluate(() => (window as any).__RELEASE_SPREADSHEET_APPLY__());
    await expect.poll(async () => (await applyOperationCalls(page)).length).toBe(applyCount + 2);
  });

  // Regression (review F5): an open style/borders popover owns the
  // keyboard — printable keys must not start a cell edit and arrows must
  // not move the selection underneath it; Escape still closes it.
  test('open borders popover swallows grid keys; Escape closes it', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    await cell(main, 'B2').click();
    await expect(selectionLabel(main)).toHaveText('B2');
    await main.getByTestId('spreadsheet-style-borders').click();
    const menu = page.getByTestId('spreadsheet-borders-menu');
    await expect(menu).toBeVisible();

    // Printable key: no cell editor may open beneath the popover.
    await page.keyboard.press('x');
    await expect(main.locator('input[data-spreadsheet-cell]')).toHaveCount(0);
    // Arrows: the selection must not move beneath the popover.
    await page.keyboard.press('ArrowDown');
    await expect(selectionLabel(main)).toHaveText('B2');
    await expect(menu).toBeVisible();

    // Escape closes the popover (and only that — no grid side effects).
    await page.keyboard.press('Escape');
    await expect(menu).toHaveCount(0);
    await expect(selectionLabel(main)).toHaveText('B2');

    // The guard lifts with the popover: typing starts the cell edit again.
    await page.keyboard.press('x');
    const editor = main.locator('input[data-spreadsheet-cell="B2"]');
    await expect(editor).toBeVisible();
    await expect(editor).toHaveValue('x');
  });

  // Regression (review F2): the mock must REJECT a border directive
  // without a style (except edges 'none'), matching the backend's
  // validate_border_directive — it previously papered over the missing
  // style with a 'thin' default the backend does not have.
  test('mock rejects a border directive without a style, like the backend', async ({ page }) => {
    await openSpreadsheetGrid(page);
    const message = await page.evaluate(async () => {
      try {
        await (window as any).__TAURI_INTERNALS__.invoke('spreadsheet_apply_operations', {
          request: {
            modelId: 'e2e-spreadsheet-model',
            actor: 'user',
            operations: [
              {
                type: 'set_cell_styles',
                sheet_name: 'Sheet1',
                styles: [{ cell: 'B2', border: { edges: 'outline' } }],
              },
            ],
          },
        });
        return null;
      } catch (error) {
        return error instanceof Error ? error.message : String(error);
      }
    });
    expect(message).toBe(
      'Border directive with edges "outline" needs a "style": "thin", "medium", "thick", or "double".'
    );
  });

  test('entries typed faster than they save each land in their own cell', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await page.evaluate(() => {
      (window as any).__TAURI_MOCK_SLOW_APPLY_MS__ = 120;
    });
    await cell(main, 'B2').click();
    for (const entry of ['Rent', '1200', '1250', '1300']) {
      await page.keyboard.type(entry);
      await page.keyboard.press('Tab');
    }
    for (const [ref, value] of [['B2', 'Rent'], ['C2', '1200'], ['D2', '1250'], ['E2', '1300']]) {
      await expect(cell(main, ref)).toHaveText(value);
    }
    await expect.poll(async () => (await applyOperationCalls(page)).length).toBe(4);
    await expect
      .poll(() => page.evaluate(() => (window as any).__TAURI_MOCK_SPREADSHEET_STATE__().sequence))
      .toBe(4);
    await expect(page.getByText('Spreadsheet edit failed')).toHaveCount(0);
  });

  // A refused entry belongs to the sheet it was typed in. Reopening it on the
  // sheet now showing would let the next click write it there. The entry
  // contains "file" because the error toast swaps such text for generic copy.
  test('an entry refused after a sheet switch is named and never lands on the new sheet', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await applyOperations(page, 'agent', [
      { type: 'add_sheet', name: 'Sheet2' },
      { type: 'set_cells', sheet_name: 'Sheet2', cells: [{ cell_ref: 'B5', value: 'keep' }] },
    ]);
    const tabs = main.getByTestId('spreadsheet-sheet-tabs');
    const sheet2 = tabs.getByRole('button', { name: 'Sheet2', exact: true });
    await expect(sheet2).toBeVisible();
    await expect(cell(main, 'B5')).toHaveText(seededSpreadsheetCellValue(5, 2));
    const applyCount = (await applyOperationCalls(page)).length;

    await holdEdits(page);
    await editCell(main, page, 'B5', 'Rent file');
    await expect(cell(main, 'B5')).toHaveText('Rent file');
    await sheet2.click();
    await expect(cell(main, 'B5')).toHaveText('keep');
    await refuseEdit(page);

    await expect(page.getByText('"Rent file" was not saved in B5 on Sheet1. Enter it again.')).toBeVisible();
    await expect(main.locator('input[data-spreadsheet-cell]')).toHaveCount(0);
    await cell(main, 'C3').click();
    await expect(selectionLabel(main)).toHaveText('C3');
    await expect(cell(main, 'B5')).toHaveText('keep');
    expect(await applyOperationCalls(page)).toHaveLength(applyCount + 1);

    await tabs.getByRole('button', { name: 'Sheet1', exact: true }).click();
    await expect(cell(main, 'B5')).toHaveText(seededSpreadsheetCellValue(5, 2));
  });

  test('an entry refused after a workbook switch is named and never lands in the new workbook', async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('glasswork.workbenchTabs', JSON.stringify({
      state: { tabIds: ['workbench-spreadsheet-e2e', 'workbench-spreadsheet-target-e2e'] }, version: 0,
    })));
    const main = await openSpreadsheetGrid(page);
    const workbookTab = (id: string) =>
      page.locator(`[data-session-id="${id}"]`).getByTestId('workbench-title-tab');
    await expect(workbookTab('workbench-spreadsheet-e2e')).toHaveAttribute('aria-pressed', 'true');

    await holdEdits(page);
    await editCell(main, page, 'B5', 'Rent file');
    await expect(cell(main, 'B5')).toHaveText('Rent file');
    // The mock serves both workbooks from one state, so this one shows a
    // Sheet1 too: the sheet's name alone must not pass for the same sheet.
    await workbookTab('workbench-spreadsheet-target-e2e').click();
    await expect(workbookTab('workbench-spreadsheet-target-e2e')).toHaveAttribute('aria-pressed', 'true');
    await expect(
      main.getByTestId('spreadsheet-sheet-tabs').getByRole('button', { name: 'Sheet1', exact: true })
    ).toHaveClass(/bg-primary/);
    await expect(cell(main, 'B5')).toHaveText(seededSpreadsheetCellValue(5, 2));
    await refuseEdit(page);

    await expect(
      page.getByText('"Rent file" was not saved in B5 on Sheet1 of Model workbook. Enter it again.')
    ).toBeVisible();
    await expect(main.locator('input[data-spreadsheet-cell]')).toHaveCount(0);
    await cell(main, 'C3').click();
    await expect(selectionLabel(main)).toHaveText('C3');
    await expect(cell(main, 'B5')).toHaveText(seededSpreadsheetCellValue(5, 2));
    expect(await applyOperationCalls(page)).toHaveLength(1);
  });

  test('an entry refused on the sheet still showing reopens in its cell', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await holdEdits(page);
    await editCell(main, page, 'B5', 'Rent file');
    await expect(selectionLabel(main)).toHaveText('B6');
    await refuseEdit(page);

    const editor = main.locator('input[data-spreadsheet-cell="B5"]');
    await expect(editor).toHaveValue('Rent file');
    await editor.press('Enter');
    await expect.poll(async () => (await applyOperationCalls(page)).length).toBe(2);
    expect((await applyOperationCalls(page))[1].operations).toEqual([
      { type: 'set_cells', sheet_name: 'Sheet1', cells: [{ cell_ref: 'B5', value: 'Rent file' }] },
    ]);
  });

  test('a refused entry leaves the one being typed in the formula bar alone', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await holdEdits(page);
    await editCell(main, page, 'B5', 'Rent file');
    await expect(selectionLabel(main)).toHaveText('B6');
    const formulaBar = main.getByLabel('Formula');
    await formulaBar.click();
    await formulaBar.fill('next');
    await refuseEdit(page);

    await expect(page.getByText('"Rent file" was not saved in B5 on Sheet1. Enter it again.')).toBeVisible();
    await expect(formulaBar).toHaveValue('next');
    await expect(main.locator('input[data-spreadsheet-cell]')).toHaveCount(0);
    await formulaBar.press('Enter');
    await expect.poll(async () => (await applyOperationCalls(page)).length).toBe(2);
    expect((await applyOperationCalls(page))[1].operations).toEqual([
      { type: 'set_cells', sheet_name: 'Sheet1', cells: [{ cell_ref: 'B6', value: 'next' }] },
    ]);
  });

  test('export leaves the grid alone: the toast is the only surface', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await mockTauriCommand(page, 'artifact_mode_export', () => ({
      status: 'exported',
      path: '/tmp/model-project/model_v02.xlsx',
      format: 'xlsx',
      message: 'Spreadsheet exported with formulas, formatting, comments, and provenance metadata.',
    }));

    await page.getByRole('button', { name: 'Export' }).click();
    await page.getByRole('menuitem', { name: 'Export XLSX' }).click();

    // The exported filename becomes the live title-tab identity without a
    // duplicate filename row inside the spreadsheet workspace.
    await expect(
      page
        .locator('header')
        .getByTestId('workbench-title-tab')
        .filter({ hasText: 'model_v02.xlsx' })
    ).toBeVisible();
    await expect(page.getByRole('button', { name: 'v2 Current' })).toBeVisible();

    // The toast carries the affordances (Open file + Reveal in Finder)...
    await expect(page.getByText('Exported', { exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Open file' })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Reveal in Finder' })).toBeVisible();
    // ...with NO body: the export message and path stay in the response for
    // the actions, not on screen (the title says everything).
    await expect(page.getByText('Spreadsheet exported with formulas, formatting, comments, and provenance metadata.')).toHaveCount(0);
    // ...and nothing occupies grid height: no banner ribbon exists.
    await expect(main.getByText('Latest export')).toHaveCount(0);

    // "Open file" routes through the Rust-side artifact_export_open — the
    // JS shell open() scope admits only URLs and rejected every file path.
    await page.getByRole('button', { name: 'Open file' }).click();
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.filter((call) => call.cmd === 'artifact_export_open');
      })
      .toHaveLength(1);
    await expect(page.getByText('Could not open file')).toHaveCount(0);

    // The version control navigates the immutable source/export files in
    // both directions without creating a second Workbench tab.
    await page.getByRole('button', { name: 'v2 Current' }).click();
    await page.getByRole('button', { name: 'Older' }).click();
    await expect(main.getByText('/tmp/model-project/model.xlsx')).toHaveCount(0);
    await expect(main.getByText('v1 Current', { exact: true })).toHaveCount(1);
    await page.getByRole('button', { name: 'v1 Current' }).click();
    await page.getByRole('button', { name: 'Newer' }).click();
    await expect(
      page
        .locator('header')
        .getByTestId('workbench-title-tab')
        .filter({ hasText: 'model_v02.xlsx' })
    ).toBeVisible();
  });

  test('an export that would drop workbook parts asks first and only a yes re-sends it', async ({
    page,
  }) => {
    await openSpreadsheetGrid(page);
    await page.evaluate(() => {
      (window as any).__TAURI_MOCK_REBUILD_LOSES__ = ['3 charts', 'pivot table data', 'macros (VBA)'];
    });
    const exportRequests = async () =>
      (await getTauriCalls(page))
        .filter((call) => call.cmd === 'artifact_mode_export')
        .map((call) => (call.args as any).request);
    const dialog = page.getByTestId('rebuild-consent-dialog');

    await page.getByRole('button', { name: 'Export' }).click();
    await page.getByRole('menuitem', { name: 'Export XLSX' }).click();
    await expect(dialog).toBeVisible();
    await expect(dialog).toContainText(
      'This copy will not include: 3 charts, pivot table data, macros (VBA). Your original file is unchanged.'
    );
    // Cancel is the default: it holds focus.
    const cancel = dialog.getByRole('button', { name: 'Cancel' });
    await expect(cancel).toBeFocused();
    await cancel.click();
    await expect(dialog).toHaveCount(0);
    expect(await exportRequests()).toHaveLength(1);
    await expect(page.getByText('Exported', { exact: true })).toHaveCount(0);
    await expect(page.getByText('Document export failed')).toHaveCount(0);

    await page.getByRole('button', { name: 'Export' }).click();
    await page.getByRole('menuitem', { name: 'Export XLSX' }).click();
    await dialog.getByRole('button', { name: 'Export anyway' }).click();
    await expect.poll(async () => (await exportRequests()).length).toBe(3);
    const [, asked, confirmed] = await exportRequests();
    expect(asked.confirmRebuild).toBeUndefined();
    // The same export (same id, so the host reuses the chosen file), now
    // carrying the user's yes.
    expect(confirmed).toEqual({ ...asked, confirmRebuild: true });
    await expect(dialog).toHaveCount(0);
    await expect(page.getByText('Exported', { exact: true })).toBeVisible();
  });

  test('long spreadsheet exports show truthful status and a cancel control', async ({ page }) => {
    await openSpreadsheetGrid(page);
    await mockTauriCommand(page, 'artifact_mode_export', ({ request }) =>
      new Promise((_resolve, reject) => {
        (window as any).__MOCK_EXPORT_REJECT__ = reject;
        const exportId = (request as any)?.exportId;
        (window as any).__TAURI_MOCK_EMIT__('workbench:export_progress', {
          exportId,
          status: 'running',
          stage: 'exporting',
          message: 'Writing sheet Data',
          canCancel: true,
        });
      })
    );
    await mockTauriCommand(page, 'artifact_mode_export_cancel', () => {
      (window as any).__MOCK_EXPORT_REJECT__?.(
        new Error('spreadsheet_operation_cancelled: cancelled before commit')
      );
      return null;
    });

    await page.getByRole('button', { name: 'Export' }).click();
    await page.getByRole('menuitem', { name: 'Export XLSX' }).click();
    const cancel = page.getByRole('button', { name: 'Cancel export' });
    await expect(cancel).toBeVisible();
    await expect(cancel).toHaveAttribute('title', 'Writing sheet Data');
    await cancel.click();
    await expect(page.getByRole('button', { name: 'Export' })).toBeVisible();
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.filter((call) => call.cmd === 'artifact_mode_export_cancel').length;
      })
      .toBe(1);
    await expect(page.getByText('Document export failed')).toHaveCount(0);
  });

  test('exports without checkpoints show progress without a placebo cancel action', async ({
    page,
  }) => {
    await openSpreadsheetGrid(page);
    await mockTauriCommand(page, 'artifact_mode_export', ({ request }) =>
      new Promise(() => {
        const exportId = (request as any)?.exportId;
        (window as any).__TAURI_MOCK_EMIT__('workbench:export_progress', {
          exportId,
          status: 'running',
          stage: 'exporting',
          message: 'Writing buffered workbook',
          canCancel: false,
        });
      })
    );

    await page.getByRole('button', { name: 'Export' }).click();
    await page.getByRole('menuitem', { name: 'Export XLSX' }).click();
    await expect(page.getByRole('button', { name: 'Exporting…' })).toBeDisabled();
    await expect(page.getByRole('button', { name: 'Cancel export' })).toHaveCount(0);
  });

  test('CSV export sends the active sheet and keeps the live workbook identity', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    await mockTauriCommand(page, 'artifact_mode_export', () => ({
      status: 'exported',
      path: '/tmp/model-project/model-Sheet1.csv',
      format: 'csv',
      message: 'Mock CSV export complete.',
    }));

    await page.getByRole('button', { name: 'Export' }).click();
    await page.getByRole('menuitem', { name: 'Export CSV' }).click();

    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return (calls.filter((call) => call.cmd === 'artifact_mode_export').at(-1)?.args as any)
          ?.request;
      })
      .toMatchObject({
        kind: 'spreadsheet',
        format: 'csv',
        modelId: MODEL_ID,
        sheetName: 'Sheet1',
      });
    await expect(main.getByRole('button', { name: 'v1 Current' })).toBeVisible();
    await expect(page.getByText('Exported', { exact: true })).toBeVisible();
  });

  test('Code opens to the right without shrinking the grid, then chat recenters', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    await main.getByTestId('spreadsheet-ribbon-tab-developer').click();
    const toggle = main.getByTestId('workmate-code-toggle');
    const chat = main.getByTestId('workmate-composer');
    const grid = main.getByTestId('spreadsheet-grid-region');
    await expect(toggle).toBeVisible();
    await expect(toggle).toHaveText('Code');
    await expect(main.getByRole('button', { name: 'Python calc' })).toHaveCount(0);
    const [closedChatBox, closedGridBox] = await Promise.all([chat.boundingBox(), grid.boundingBox()]);
    await toggle.click();
    const code = main.getByTestId('workmate-code-panel');
    await expect(code).toBeVisible();
    await expect
      .poll(async () => {
        const [chatBox, codeBox] = await Promise.all([chat.boundingBox(), code.boundingBox()]);
        if (!chatBox || !codeBox) return -1;
        return codeBox.x - (chatBox.x + chatBox.width);
      })
      .toBeGreaterThanOrEqual(-1);
    const [openChatBox, openCodeBox, openGridBox] = await Promise.all([
      chat.boundingBox(),
      code.boundingBox(),
      grid.boundingBox(),
    ]);
    expect(closedChatBox).not.toBeNull();
    expect(closedGridBox).not.toBeNull();
    expect(openChatBox).not.toBeNull();
    expect(openCodeBox).not.toBeNull();
    expect(openGridBox).not.toBeNull();
    expect(openCodeBox!.x).toBeGreaterThanOrEqual(openChatBox!.x + openChatBox!.width - 1);
    expect(openChatBox!.x + openChatBox!.width / 2).toBeLessThan(
      closedChatBox!.x + closedChatBox!.width / 2
    );
    expect(openGridBox!.height).toBeGreaterThanOrEqual(closedGridBox!.height - 1);

    await code.getByRole('button', { name: 'Close the code panel' }).click();
    await expect(main.getByTestId('workmate-code-panel')).toHaveCount(0);
    // The dock's padding animates back after the panel is gone.
    await expect
      .poll(async () => (await chat.boundingBox())?.width ?? 0)
      .toBeGreaterThan(openChatBox!.width);
  });

  test('the GlassWork launcher gives the spreadsheet the chat space and restores a focused draft', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    const artifactRegion = main.getByTestId('workbench-artifact-region');
    const bottomWorkspace = main.getByTestId('workbench-bottom-workspace');
    const composer = main.getByTestId('workmate-composer');
    const textarea = composer.locator('textarea');
    await textarea.fill('Keep this draft ready');
    const dockedRegionBox = await artifactRegion.boundingBox();
    expect(dockedRegionBox).not.toBeNull();

    // One orb toggles both ways and never leaves the bottom-right corner.
    // Centres are compared with a pixel of slack: the hover-scale transition
    // is mid-flight right after a click.
    const orb = main.getByTestId('workmate-chat-launcher');
    const orbCentre = async (target: typeof orb) => {
      const box = await target.boundingBox();
      expect(box).not.toBeNull();
      return { x: box!.x + box!.width / 2, y: box!.y + box!.height / 2 };
    };
    const dockedOrbCentre = await orbCentre(orb);

    await main.getByRole('button', { name: 'Collapse Workmate' }).click();

    await expect(bottomWorkspace).toBeHidden();
    await expect(composer).toBeHidden();
    const launcher = main.getByRole('button', { name: 'Expand Workmate' });
    await expect(launcher).toBeVisible();
    const collapsedOrbCentre = await orbCentre(launcher);
    expect(collapsedOrbCentre.x).toBeCloseTo(dockedOrbCentre.x, 0);
    expect(collapsedOrbCentre.y).toBeCloseTo(dockedOrbCentre.y, 0);
    const expandedRegionBox = await artifactRegion.boundingBox();
    expect(expandedRegionBox).not.toBeNull();
    expect(expandedRegionBox!.height).toBeGreaterThan(dockedRegionBox!.height + 40);

    await launcher.click();

    await expect(composer).toBeVisible();
    await expect(textarea).toHaveValue('Keep this draft ready');
    await expect(textarea).toBeFocused();
    await expect(main.getByRole('button', { name: 'Collapse Workmate' })).toBeVisible();
    const restoredOrbCentre = await orbCentre(orb);
    expect(restoredOrbCentre.x).toBeCloseTo(dockedOrbCentre.x, 0);
    expect(restoredOrbCentre.y).toBeCloseTo(dockedOrbCentre.y, 0);
    const restoredRegionBox = await artifactRegion.boundingBox();
    expect(restoredRegionBox).not.toBeNull();
    expect(restoredRegionBox!.height).toBeLessThan(expandedRegionBox!.height - 40);
  });

  test('the row/column-header corner cell is blank', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);

    const corner = main.getByTestId('spreadsheet-corner-cell');
    await expect(corner).toBeVisible();
    await expect(corner).toHaveText('');
  });

  test('native context menu is suppressed across the Workbench surface, except text inputs', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    // Playwright cannot observe the webview's native menu itself, so assert
    // the suppression contract instead: dispatchEvent returns false iff a
    // handler called preventDefault on the cancelable contextmenu event.
    const nativeMenuSuppressed = (target: Locator) =>
      target.evaluate(
        (el) =>
          !el.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }))
      );

    // Chrome OUTSIDE the grid region — sheet tabs, toolbar, chat dock — used
    // to leak the webview's Reload/Inspect menu when suppression hung off the
    // grid region alone.
    expect(await nativeMenuSuppressed(main.getByTestId('spreadsheet-sheet-tabs'))).toBe(true);
    expect(await nativeMenuSuppressed(main.getByTestId('spreadsheet-toolbar'))).toBe(true);
    expect(await nativeMenuSuppressed(page.getByTestId('workmate-chat-dock'))).toBe(true);

    // The code panel sits under the ArtifactModeHost root too.
    await main.getByTestId('spreadsheet-ribbon-tab-developer').click();
    await main.getByTestId('workmate-code-toggle').click();
    await expect(main.getByTestId('workmate-code-panel')).toBeVisible();
    expect(await nativeMenuSuppressed(main.getByTestId('workmate-code-panel'))).toBe(true);

    // Text fields keep the native edit menu (spellcheck / paste): the
    // composer textarea and the formula-bar input are NOT suppressed.
    expect(
      await nativeMenuSuppressed(page.getByTestId('workmate-composer').locator('textarea'))
    ).toBe(false);
    expect(await nativeMenuSuppressed(main.locator('input[aria-label="Formula"]'))).toBe(false);
  });
  test('checks panel jumps across sheets to the anchor cell in ONE click', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    const tabs = main.getByTestId('spreadsheet-sheet-tabs');
    // The seeded check anchors on Sheet2; create it first.
    await tabs.getByRole('button', { name: 'Insert Sheet' }).click();
    await expect(tabs.getByRole('button', { name: 'Sheet2', exact: true })).toBeVisible();
    // Work from Sheet1 with a non-default selection, mirroring the reported
    // repro (start on one sheet, jump to a check on another).
    await tabs.getByRole('button', { name: 'Sheet1', exact: true }).click();
    await main.locator('[data-spreadsheet-cell="B3"]').click();
    await expect(main.getByTestId('spreadsheet-selection-label')).toHaveText('B3');

    await main.getByTestId('verification-summary').click();
    const panel = main.getByTestId('verification-panel');
    await expect(panel).toBeVisible();
    // ONE click on the anchor: the sheet switches AND the selection lands
    // on the anchor cell. (Regression: the sheet-switch selection restore
    // used to clobber the reveal, so the first click left the old cell
    // selected and only a second click landed.)
    await panel.getByRole('button', { name: 'Sheet2!C7' }).click();
    await expect(tabs.getByRole('button', { name: 'Sheet2', exact: true })).toHaveClass(/bg-primary/);
    await expect(main.getByTestId('spreadsheet-selection-label')).toHaveText('C7');
  });

});
