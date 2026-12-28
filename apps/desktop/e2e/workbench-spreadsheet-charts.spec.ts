import { test, expect, type Page } from '@playwright/test';
import {
  bypassOnboarding,
  getTauriCalls,
  installTauriMock,
  seededSpreadsheetCellValue,
} from './support/tauri-mock';

// Workbench spreadsheet chart cards (Track E): an add_chart op applied
// through the mock op ledger rides the full chart list on the
// spreadsheet_model:cells_updated event, the grid floats a card for the
// active sheet only, and the card menu's Delete dispatches a delete_chart
// op as the user. The mock seeds two sheets so sheet switching is real:
// charts anchor to Sheet1, so Sheet2 must hide the card.

const MODEL_ID = 'e2e-spreadsheet-model';

async function openSpreadsheetGrid(page: Page) {
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Model project/i }).click();
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  const main = page.locator('main');
  // A1 shows the mock's seeded value once the grid hydrates from
  // spreadsheet_grid_fetch_range instead of the imported-rows snapshot.
  await expect(main.locator('[data-spreadsheet-cell="A1"]').first()).toHaveText(
    seededSpreadsheetCellValue(1, 1)
  );
  return main;
}

/** Apply ops through the mocked invoke path, like the agent's tool would. */
async function applyOperations(page: Page, operations: unknown[]) {
  await page.evaluate(
    ({ modelId, operations }) =>
      (window as any).__TAURI_INTERNALS__.invoke('spreadsheet_apply_operations', {
        request: { modelId, actor: 'agent', operations },
      }),
    { modelId: MODEL_ID, operations }
  );
}

test.describe('Workbench spreadsheet chart cards', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    // Matches the imported sheet's frozenColumns below.
    await page.addInitScript(() => {
      (window as any).__TAURI_MOCK_FREEZE_PANES__ = { rows: 0, columns: 1 };
    });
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
        workbench_list_sessions: () => [
          {
            id: 'workbench-spreadsheet-charts-e2e',
            projectId: 'cp1',
            kind: 'spreadsheet',
            title: 'Model workbook',
            sourcePath: '/tmp/model-project/model.xlsx',
            importModel: {
              format: 'xlsx',
              summary: 'Seeded two-sheet model',
              textPreview: '',
              spreadsheet: {
                modelId: 'e2e-spreadsheet-model',
                snapshotId: null,
                duckdbPath: null,
                sheets: [
                  {
                    name: 'Sheet1',
                    rows: [],
                    formulas: {},
                    frozenRows: 0,
                    frozenColumns: 1,
                  },
                  { name: 'Sheet2', rows: [], formulas: {} },
                ],
              },
            },
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-01T00:00:00Z',
            currentVersionId: 'workbench-spreadsheet-charts-e2e:v1',
            versions: [
              {
                id: 'workbench-spreadsheet-charts-e2e:v1',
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
        ],
      },
    });
    // Pre-seed the mock spreadsheet with a SECOND sheet before the lazy
    // state getter first runs (it reuses an existing __TAURI_MOCK_SPREADSHEET__),
    // so the sheet tabs can actually switch ordinals.
    await page.addInitScript(() => {
      const cells: Record<string, { v: string }> = {};
      for (let r = 1; r <= 60; r += 1) {
        for (let c = 1; c <= 12; c += 1) {
          cells[`${r}:${c}`] = { v: String(r * 100 + c) };
        }
      }
      (window as any).__TAURI_MOCK_SPREADSHEET__ = {
        sequence: 0,
        sheets: [
          { name: 'Sheet1', cells, colWidths: {}, rowHeights: {} },
          { name: 'Sheet2', cells: { '1:1': { v: 'other sheet' } }, colWidths: {}, rowHeights: {} },
        ],
        charts: [],
        chartCounter: 0,
        undoStack: [],
        redoStack: [],
      };
    });
  });

  test('unsent Workroom and Workbench drafts survive surface switches independently', async ({
    page,
  }) => {
    await page.goto('/');
    await page.locator('aside').first().getByRole('button', { name: /Model project/i }).click();
    const main = page.locator('main');
    const workroomComposer = main.getByPlaceholder(/Ask anything, or describe a task/i);
    await workroomComposer.fill('unfinished Workroom question');

    await page.getByRole('button', { name: /^Workbench$/i }).click();
    const workbenchComposer = main.getByPlaceholder(/GlassWork can work natively in this document/i);
    await workbenchComposer.fill('unfinished Workbench edit');

    await page.getByRole('button', { name: /^Workroom$/i }).click();
    await expect(main.getByPlaceholder(/Ask anything, or describe a task/i)).toHaveValue(
      'unfinished Workroom question'
    );

    await page.getByRole('button', { name: /^Workbench$/i }).click();
    await expect(main.getByPlaceholder(/GlassWork can work natively in this document/i)).toHaveValue(
      'unfinished Workbench edit'
    );
  });

  test('add_chart renders a card on its sheet, sheet switch hides it, delete removes it', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    // The charts hook hydrates from the thin list command on mount.
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.some((call) => call.cmd === 'spreadsheet_charts_list');
      })
      .toBeTruthy();

    await applyOperations(page, [
      {
        type: 'add_chart',
        sheet_name: 'Sheet1',
        // Absolute anchor on purpose (regression): the mock stores it raw,
        // and the grid's render site must strip '$' before parsing — a
        // "$F$2" anchor used to make the card silently never render.
        anchor_cell: '$F$2',
        width: 360,
        height: 240,
        spec: {
          kind: 'bar',
          title: 'Row 2 by column',
          categories: 'Sheet1!$A$1:$D$1',
          series: [{ name: 'Row 2', values: 'Sheet1!$A$2:$D$2' }],
        },
      },
    ]);

    // The card floats over the grid; vega loads via dynamic import and
    // renders to a canvas inside the card.
    const card = main.locator('[data-testid="spreadsheet-chart-card"]');
    await expect(card).toBeVisible();
    await expect(card.locator('canvas')).toBeVisible({ timeout: 15_000 });

    // Charts belong to their sheet: Sheet2 shows no card.
    await main.getByTestId('spreadsheet-sheet-tabs').getByRole('button', { name: 'Sheet2' }).click();
    await expect(main.locator('[data-spreadsheet-cell="A1"]').first()).toHaveText('other sheet');
    await expect(card).toHaveCount(0);

    // ...and switching back restores it.
    await main.getByTestId('spreadsheet-sheet-tabs').getByRole('button', { name: 'Sheet1' }).click();
    await expect(card).toBeVisible();

    // Card menu Delete dispatches a delete_chart op as the USER (undoable
    // through the same apply path as grid edits) and unmounts the card.
    await card.getByTestId('spreadsheet-chart-menu').click();
    await page.getByTestId('spreadsheet-chart-delete').click();
    await expect(card).toHaveCount(0);
    const deleteCalls = (await getTauriCalls(page)).filter(
      (call) =>
        call.cmd === 'spreadsheet_apply_operations' &&
        ((call.args as any).request?.operations ?? []).some(
          (op: any) => op.type === 'delete_chart'
        )
    );
    expect(deleteCalls).toHaveLength(1);
    expect((deleteCalls[0].args as any).request.actor).toBe('user');
    expect((deleteCalls[0].args as any).request.operations[0].chart_id).toBe('chart-1');
  });

  test('Export PNG sends real rendered PNG bytes to native save without a browser download', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await applyOperations(page, [{
      type: 'add_chart', sheet_name: 'Sheet1', anchor_cell: 'F2', width: 360, height: 240,
      spec: { kind: 'column', title: 'Native PNG export', categories: 'Sheet1!$A$1:$D$1', series: [{ name: 'Row 2', values: 'Sheet1!$A$2:$D$2' }] },
    }]);
    const card = main.getByTestId('spreadsheet-chart-card');
    await expect(card.locator('canvas')).toBeVisible({ timeout: 15_000 });
    let downloads = 0;
    page.on('download', () => { downloads += 1; });
    await card.getByTestId('spreadsheet-chart-menu').click();
    await page.getByRole('menuitem', { name: 'Export PNG', exact: true }).click();
    await expect(page.getByText('Chart saved', { exact: true })).toBeVisible();
    const calls = (await getTauriCalls(page)).filter((call) => call.cmd === 'chart_export_png');
    expect(calls).toHaveLength(1);
    const request = (calls[0].args as { request: { title: string; pngBase64: string } }).request;
    expect(request.title).toBe('Native PNG export');
    const bytes = Buffer.from(request.pngBase64, 'base64');
    expect([...bytes.subarray(0, 8)]).toEqual([137, 80, 78, 71, 13, 10, 26, 10]);
    expect(bytes.readUInt32BE(16)).toBeGreaterThan(360);
    expect(bytes.readUInt32BE(20)).toBeGreaterThan(240);
    expect(downloads).toBe(0);
    await expect(card).toBeVisible();
  });

  test('a cell edit refreshes the chart in place: same card node, same canvas, no loading flash', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    await applyOperations(page, [
      {
        type: 'add_chart',
        sheet_name: 'Sheet1',
        anchor_cell: 'F2',
        width: 360,
        height: 240,
        spec: {
          kind: 'column',
          title: 'Row 2 by column',
          categories: 'Sheet1!$A$1:$D$1',
          series: [{ name: 'Row 2', values: 'Sheet1!$A$2:$D$2' }],
        },
      },
    ]);
    const card = main.locator('[data-testid="spreadsheet-chart-card"]');
    const canvas = card.locator('canvas');
    await expect(canvas).toBeVisible({ timeout: 15_000 });

    // Mark the live DOM nodes. Identity survives only if React neither
    // unmounts the card nor re-embeds the view — every vega-embed builds a
    // new canvas, so a re-embed (the "chart flashes on every edit" bug)
    // would drop the canvas mark.
    await card.evaluate((el) => {
      (el as HTMLElement & { __mark?: string }).__mark = 'card';
    });
    await canvas.evaluate((el) => {
      (el as HTMLElement & { __mark?: string }).__mark = 'canvas';
    });
    const pixelsBefore = await canvas.evaluate((el) => (el as HTMLCanvasElement).toDataURL());
    const fetchCallsBefore = (await getTauriCalls(page)).filter(
      (call) => call.cmd === 'spreadsheet_grid_fetch_range'
    ).length;

    // Edit a charted cell through the same apply path as a grid keystroke.
    await applyOperations(page, [{ type: 'set_cell', sheet: 'Sheet1', cell: 'B2', value: '999' }]);

    // The debounced data refresh re-resolves the chart's ranges...
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.filter((call) => call.cmd === 'spreadsheet_grid_fetch_range').length;
      })
      .toBeGreaterThan(fetchCallsBefore);
    // ...and lands on the LIVE view. Let the (hypothetical, wrong) re-embed
    // finish before checking: a swapped canvas appears slightly after the
    // fetches, so asserting immediately could pass on the buggy path.
    await page.waitForTimeout(500);
    await expect(card.getByText('Loading chart…')).toHaveCount(0);
    await expect(canvas).toHaveCount(1);
    expect(await card.evaluate((el) => (el as HTMLElement & { __mark?: string }).__mark)).toBe(
      'card'
    );
    expect(await canvas.evaluate((el) => (el as HTMLElement & { __mark?: string }).__mark)).toBe(
      'canvas'
    );
    // The SAME canvas repainted with the new data (999 rescales the bars):
    // identity checks alone would also pass if the refresh silently no-oped.
    await expect
      .poll(async () => canvas.evaluate((el) => (el as HTMLCanvasElement).toDataURL()))
      .not.toBe(pixelsBefore);
  });

  test('toolbar Insert chart infers categories and series from the selection', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    // Text labels around the seeded numbers: row 1 = category labels, col A
    // = series names (the corner A1 keeps its seeded numeric value — label
    // detection excludes the corner).
    await applyOperations(page, [
      {
        type: 'set_cells',
        sheet_name: 'Sheet1',
        cells: [
          { cell_ref: 'B1', value: 'Q1' },
          { cell_ref: 'C1', value: 'Q2' },
          { cell_ref: 'D1', value: 'Q3' },
          { cell_ref: 'A2', value: 'Revenue' },
          { cell_ref: 'A3', value: 'Margin' },
        ],
      },
    ]);
    await expect(main.locator('[data-spreadsheet-cell="B1"]').first()).toHaveText('Q1');

    // Select A1:D3 (click + shift-click), then insert from the toolbar.
    await main.locator('[data-spreadsheet-cell="A1"]').first().click();
    await main.locator('[data-spreadsheet-cell="D3"]').first().click({ modifiers: ['Shift'] });
    await expect(main.getByTestId('spreadsheet-selection-label')).toHaveText('A1:D3');
    await main.getByTestId('spreadsheet-ribbon-tab-insert').click();
    await main.getByTestId('spreadsheet-insert-bar-chart').click();

    // The inferred chart floats as a card and renders.
    const card = main.locator('[data-testid="spreadsheet-chart-card"]');
    await expect(card).toBeVisible();
    await expect(card.locator('canvas')).toBeVisible({ timeout: 15_000 });

    // ONE add_chart as the USER: label row -> categories, label col ->
    // live series-name refs, anchored right of the selection.
    const insertCalls = (await getTauriCalls(page)).filter(
      (call) =>
        call.cmd === 'spreadsheet_apply_operations' &&
        ((call.args as any).request?.operations ?? []).some((op: any) => op.type === 'add_chart')
    );
    expect(insertCalls).toHaveLength(1);
    const request = (insertCalls[0].args as any).request;
    expect(request.actor).toBe('user');
    expect(request.operations).toEqual([
      {
        type: 'add_chart',
        sheet_name: 'Sheet1',
        anchor_cell: 'E1',
        spec: {
          kind: 'bar',
          categories: 'Sheet1!$B$1:$D$1',
          series: [
            { name: 'Sheet1!$A$2', values: 'Sheet1!$B$2:$D$2' },
            { name: 'Sheet1!$A$3', values: 'Sheet1!$B$3:$D$3' },
          ],
        },
      },
    ]);

    // A second insert from the same selection must not bury the first
    // card: the anchor walk steps past the 480px card RECT (pixel-aware),
    // not just one column. E1's card spans ~4 default columns, so the
    // second lands at I1.
    await main.getByTestId('spreadsheet-insert-bar-chart').click();
    await expect(main.locator('[data-testid="spreadsheet-chart-card"]')).toHaveCount(2);
    const secondInsertCalls = (await getTauriCalls(page)).filter(
      (call) =>
        call.cmd === 'spreadsheet_apply_operations' &&
        ((call.args as any).request?.operations ?? []).some((op: any) => op.type === 'add_chart')
    );
    expect(secondInsertCalls).toHaveLength(2);
    const secondOp = (secondInsertCalls[1].args as any).request.operations[0];
    expect(secondOp.anchor_cell).toBe('I1');
  });

  test('chart v2 authors from non-contiguous ranges and edits live data refs', async ({ page }) => {
    // Pin mod() to Ctrl so the additive-selection gesture is portable.
    await page.addInitScript(() => {
      Object.defineProperty(navigator, 'platform', { get: () => 'Win32' });
      Object.defineProperty(navigator, 'userAgent', {
        get: () => 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36',
      });
    });
    const main = await openSpreadsheetGrid(page);
    await applyOperations(page, [
      {
        type: 'set_cells',
        sheet_name: 'Sheet1',
        cells: [
          { cell_ref: 'A1', value: 'Month' },
          { cell_ref: 'A2', value: 'Jan' },
          { cell_ref: 'A3', value: 'Feb' },
          { cell_ref: 'A4', value: 'Mar' },
          { cell_ref: 'C1', value: 'Gross profit' },
          { cell_ref: 'C2', value: '40' },
          { cell_ref: 'C3', value: '44' },
          { cell_ref: 'C4', value: '48' },
        ],
      },
    ]);
    await expect(main.locator('[data-spreadsheet-cell="A1"]').first()).toHaveText('Month');

    // A1:A4, then Ctrl-add C1:C4. The completed first area remains visible
    // while the second area is active and extendable.
    await main.locator('[data-spreadsheet-cell="A1"]').first().click();
    await main.locator('[data-spreadsheet-cell="A4"]').first().click({ modifiers: ['Shift'] });
    const c1 = main.locator('[data-spreadsheet-cell="C1"]').first();
    // Dispatch the Windows-style additive mousedown directly: macOS maps a
    // real Control+click to context-menu even though this test pins mod() to
    // Windows, which would test the host OS instead of the grid gesture.
    await c1.dispatchEvent('mousedown', { button: 0, ctrlKey: true });
    await c1.dispatchEvent('mouseup', { button: 0, ctrlKey: true });
    await main.locator('[data-spreadsheet-cell="C4"]').first().click({ modifiers: ['Shift'] });
    await expect(main.getByTestId('spreadsheet-selection-label')).toHaveText('A1:A4, C1:C4');
    await expect(main.getByTestId('spreadsheet-selection-area')).toHaveCount(1);

    await main.getByTestId('spreadsheet-ribbon-tab-insert').click();
    await main.getByTestId('spreadsheet-insert-bar-chart').click();
    const card = main.getByTestId('spreadsheet-chart-card');
    await expect(card).toBeVisible();
    await expect(card.locator('canvas')).toBeVisible({ timeout: 15_000 });
    const insertCalls = (await getTauriCalls(page)).filter(
      (call) =>
        call.cmd === 'spreadsheet_apply_operations' &&
        ((call.args as any).request?.operations ?? []).some((op: any) => op.type === 'add_chart')
    );
    expect((insertCalls[0].args as any).request.operations[0]).toEqual({
      type: 'add_chart',
      sheet_name: 'Sheet1',
      anchor_cell: 'D1',
      spec: {
        kind: 'bar',
        categories: 'Sheet1!$A$2:$A$4',
        series: [{ name: 'Sheet1!$C$1', values: 'Sheet1!$C$2:$C$4' }],
      },
    });

    await expect(async () => {
      await card
        .getByTestId('spreadsheet-chart-menu')
        .dispatchEvent('pointerdown', { button: 0, pointerId: 1 });
      await expect(page.getByTestId('spreadsheet-chart-edit')).toBeVisible({ timeout: 1000 });
    }).toPass({ timeout: 10_000 });
    await page.getByTestId('spreadsheet-chart-edit').click();
    await page.getByTestId('spreadsheet-chart-edit-categories').fill('A2:A3');
    await page.getByTestId('spreadsheet-chart-edit-apply').click();
    await expect(page.getByTestId('spreadsheet-chart-edit-range-error')).toContainText(
      'Category range'
    );
    await page.getByTestId('spreadsheet-chart-edit-categories').fill('Sheet1!$A$2:$A$3');
    await page.getByTestId('spreadsheet-chart-edit-series-values-0').fill('Sheet1!$C$2:$C$3');
    await page.getByTestId('spreadsheet-chart-edit-apply').click();
    await expect(page.getByTestId('spreadsheet-chart-edit-panel')).toHaveCount(0);

    const updateCalls = (await getTauriCalls(page)).filter(
      (call) =>
        call.cmd === 'spreadsheet_apply_operations' &&
        ((call.args as any).request?.operations ?? []).some(
          (op: any) => op.type === 'update_chart'
        )
    );
    expect((updateCalls[0].args as any).request.operations[0].spec).toMatchObject({
      categories: 'Sheet1!$A$2:$A$3',
      series: [{ name: 'Sheet1!$C$1', values: 'Sheet1!$C$2:$C$3' }],
    });
  });

  test('Cmd/Ctrl toggles selected cells and ranges off', async ({ page }) => {
    await page.addInitScript(() => {
      Object.defineProperty(navigator, 'platform', { get: () => 'Win32' });
      Object.defineProperty(navigator, 'userAgent', {
        get: () => 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36',
      });
    });
    const main = await openSpreadsheetGrid(page);
    const a1 = main.locator('[data-spreadsheet-cell="A1"]').first();
    const a4 = main.locator('[data-spreadsheet-cell="A4"]').first();
    const c1 = main.locator('[data-spreadsheet-cell="C1"]').first();
    const c2 = main.locator('[data-spreadsheet-cell="C2"]').first();
    const c4 = main.locator('[data-spreadsheet-cell="C4"]').first();

    await a1.click();
    await a4.click({ modifiers: ['Shift'] });
    await c1.dispatchEvent('mousedown', { button: 0, ctrlKey: true });
    await c1.dispatchEvent('mouseup', { button: 0, ctrlKey: true });
    await c4.click({ modifiers: ['Shift'] });
    await expect(main.getByTestId('spreadsheet-selection-label')).toHaveText('A1:A4, C1:C4');

    // Repeating the first range with Ctrl removes it from the union.
    await a1.dispatchEvent('mousedown', { button: 0, ctrlKey: true });
    // React synthesizes onMouseEnter from the bubbling mouseover event.
    await a4.dispatchEvent('mouseover', { button: 0, ctrlKey: true });
    await page.waitForTimeout(20);
    await a4.dispatchEvent('mouseup', { button: 0, ctrlKey: true });
    await expect(main.getByTestId('spreadsheet-selection-label')).toHaveText('C1:C4');

    // A Ctrl-click inside the remaining range removes that individual cell.
    await c2.dispatchEvent('mousedown', { button: 0, ctrlKey: true });
    await c2.dispatchEvent('mouseup', { button: 0, ctrlKey: true });
    await expect(main.getByTestId('spreadsheet-selection-label')).toHaveText('C1, C3:C4');
  });

  test('a selected chart outlines its source ranges and supports move and corner resize', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await applyOperations(page, [
      {
        type: 'add_chart',
        sheet_name: 'Sheet1',
        anchor_cell: 'F2',
        width: 360,
        height: 240,
        spec: {
          kind: 'column',
          title: 'Movable chart',
          categories: 'Sheet1!$A$1:$D$1',
          series: [{ name: 'Row 2', values: 'Sheet1!$A$2:$D$2' }],
        },
      },
    ]);
    const card = main.getByTestId('spreadsheet-chart-card');
    await expect(card.locator('canvas')).toBeVisible({ timeout: 15_000 });

    await card.locator('canvas').click({ position: { x: 80, y: 80 } });
    await expect(card).toHaveAttribute('aria-selected', 'true');
    await expect(main.getByTestId('spreadsheet-chart-range-highlight')).toHaveCount(2);
    await expect(main.getByTestId('spreadsheet-chart-range-highlight').nth(0)).toHaveAttribute(
      'data-reference',
      'Sheet1!$A$1:$D$1'
    );
    await expect(main.getByTestId('spreadsheet-chart-range-highlight').nth(1)).toHaveAttribute(
      'data-reference',
      'Sheet1!$A$2:$D$2'
    );
    // Frozen panes have their own opaque stacking layer. The source-range
    // overlays therefore repaint the portion inside frozen cells so a chart
    // with categories in column A outlines BOTH its labels and its values.
    await expect(main.locator('[data-chart-range-cell="Sheet1!$A$1:$D$1"]')).toHaveCount(1);
    await expect(main.locator('[data-chart-range-cell="Sheet1!$A$2:$D$2"]')).toHaveCount(1);
    const edge = card.getByTestId('spreadsheet-chart-drag-edge').first();
    const box = await edge.boundingBox();
    expect(box).not.toBeNull();
    await page.mouse.move(box!.x + box!.width / 2, box!.y + box!.height / 2);
    await page.mouse.down();
    await page.mouse.move(box!.x + box!.width / 2 + 180, box!.y + box!.height / 2 + 50, {
      steps: 4,
    });
    await page.mouse.up();

    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls
          .filter((call) => call.cmd === 'spreadsheet_apply_operations')
          .flatMap((call) => ((call.args as any).request?.operations ?? []))
          .find((op: any) => op.type === 'update_chart' && op.anchor_cell !== 'F2')?.anchor_cell;
      })
      .toBeTruthy();

    const resizeHandle = card.locator(
      '[data-testid="spreadsheet-chart-resize-handle"][data-corner="se"]'
    );
    const resizeBox = await resizeHandle.boundingBox();
    expect(resizeBox).not.toBeNull();
    await page.mouse.move(
      resizeBox!.x + resizeBox!.width / 2,
      resizeBox!.y + resizeBox!.height / 2
    );
    await page.mouse.down();
    await page.mouse.move(
      resizeBox!.x + resizeBox!.width / 2 + 80,
      resizeBox!.y + resizeBox!.height / 2 + 40,
      { steps: 4 }
    );
    await page.mouse.up();

    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls
          .filter((call) => call.cmd === 'spreadsheet_apply_operations')
          .flatMap((call) => ((call.args as any).request?.operations ?? []))
          .some(
            (op: any) =>
              op.type === 'update_chart' && op.width === 440 && op.height === 280
          );
      })
      .toBe(true);
  });

  test('edit panel applies ONE whole-spec update_chart; one undo reverts kind and title', async ({
    page,
  }) => {
    // Pin the platform for the undo chord: the app's mod() follows
    // navigator.platform (Cmd on macOS, Ctrl elsewhere) while Playwright's
    // ControlOrMeta follows the HOST OS — pinning keeps them agreeing on
    // every machine (the grid spec's undo tests do the same).
    await page.addInitScript(() => {
      Object.defineProperty(navigator, 'platform', { get: () => 'Win32' });
      Object.defineProperty(navigator, 'userAgent', {
        get: () => 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36',
      });
    });
    const main = await openSpreadsheetGrid(page);
    await applyOperations(page, [
      {
        type: 'add_chart',
        sheet_name: 'Sheet1',
        anchor_cell: 'F2',
        width: 360,
        height: 240,
        spec: {
          kind: 'column',
          title: 'Row 2 by column',
          categories: 'Sheet1!$A$1:$D$1',
          series: [{ name: 'Row 2', values: 'Sheet1!$A$2:$D$2' }],
        },
      },
    ]);
    const card = main.locator('[data-testid="spreadsheet-chart-card"]');
    await expect(card.locator('canvas')).toBeVisible({ timeout: 15_000 });

    // Anchor the grid selection somewhere deterministic first.
    await main.locator('[data-spreadsheet-cell="B2"]').first().click();
    await expect(main.getByTestId('spreadsheet-selection-label')).toHaveText('B2');

    // Open the panel from the card's overflow menu. The radix trigger
    // TOGGLES on pointerdown and then blankets the page in a modal
    // pointer-events:none, so a full Playwright click can lose the race
    // against the menu it already opened and retry forever. Dispatch the
    // pointerdown the trigger listens for, and retry the toggle until the
    // menu is really open.
    const openPanel = async () => {
      await expect(async () => {
        await card
          .getByTestId('spreadsheet-chart-menu')
          .dispatchEvent('pointerdown', { button: 0, pointerId: 1 });
        await expect(page.getByTestId('spreadsheet-chart-edit')).toBeVisible({ timeout: 1000 });
      }).toPass({ timeout: 10_000 });
      await page.getByTestId('spreadsheet-chart-edit').click();
      await expect(page.getByTestId('spreadsheet-chart-edit-panel')).toBeVisible();
    };
    await openPanel();

    // Popover keyboard discipline: grid keys are swallowed while open
    // (ArrowDown lands in the panel, not the selection), Escape closes,
    // and focus returns to the grid.
    await page.keyboard.press('ArrowDown');
    await expect(main.getByTestId('spreadsheet-selection-label')).toHaveText('B2');
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('spreadsheet-chart-edit-panel')).toHaveCount(0);
    await expect
      .poll(async () => page.evaluate(() => document.activeElement !== document.body))
      .toBeTruthy();
    await page.keyboard.press('ArrowDown');
    await expect(main.getByTestId('spreadsheet-selection-label')).toHaveText('B3');

    // Edit kind + title, apply.
    await openPanel();
    await page.getByTestId('spreadsheet-chart-edit-kind').selectOption('line');
    await page.getByTestId('spreadsheet-chart-edit-title').fill('Edited title');
    await page.getByTestId('spreadsheet-chart-edit-apply').click();
    await expect(page.getByTestId('spreadsheet-chart-edit-panel')).toHaveCount(0);

    // ONE update_chart as the USER, whole spec (categories/series retained).
    const updateCalls = (await getTauriCalls(page)).filter(
      (call) =>
        call.cmd === 'spreadsheet_apply_operations' &&
        ((call.args as any).request?.operations ?? []).some(
          (op: any) => op.type === 'update_chart'
        )
    );
    expect(updateCalls).toHaveLength(1);
    const request = (updateCalls[0].args as any).request;
    expect(request.actor).toBe('user');
    expect(request.operations).toEqual([
      {
        type: 'update_chart',
        chart_id: 'chart-1',
        spec: {
          kind: 'line',
          title: 'Edited title',
          categories: 'Sheet1!$A$1:$D$1',
          series: [{ name: 'Row 2', values: 'Sheet1!$A$2:$D$2' }],
        },
      },
    ]);
    await expect
      .poll(async () =>
        page.evaluate(() => (window as any).__TAURI_MOCK_SPREADSHEET__.charts[0]?.spec.kind)
      )
      .toBe('line');

    // ONE undo (the panel batched everything into one op) reverts both.
    // Refocus the grid first (the suite's undo-chord pattern): the panel's
    // focus return lands on a rAF and must not race the chord.
    await main.locator('[data-spreadsheet-cell="B2"]').first().click();
    await page.keyboard.press('Control+z');
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.some((call) => call.cmd === 'spreadsheet_undo');
      })
      .toBeTruthy();
    await expect
      .poll(async () =>
        page.evaluate(() => (window as any).__TAURI_MOCK_SPREADSHEET__.charts[0]?.spec)
      )
      .toEqual({
        kind: 'column',
        title: 'Row 2 by column',
        categories: 'Sheet1!$A$1:$D$1',
        series: [{ name: 'Row 2', values: 'Sheet1!$A$2:$D$2' }],
      });
    await expect(card).toBeVisible();
  });
});
