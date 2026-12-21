import { test, expect, type Locator, type Page } from '@playwright/test';
import {
  bypassOnboarding,
  getTauriCalls,
  installTauriMock,
  seededSpreadsheetCellValue,
} from './support/tauri-mock';

// Drives the Workbench code panel (Track M v0) against the Tauri mock:
// the SQL tab runs spreadsheet_sql_run (the mock serves a deterministic
// slice of the seeded 60x12 sheet) and "Insert at selection" materializes
// the result grid through ONE spreadsheet_apply_operations set_cells batch
// at the active cell; the Python tab runs spreadsheet_script_run with a
// mocked script result and renders stdout in the output box.

const MODEL_ID = 'e2e-spreadsheet-model';

async function openSpreadsheetGrid(page: Page) {
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Model project/i }).click();
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  const main = page.locator('main');
  if (await main.getByTestId('workbench-home').isVisible().catch(() => false)) {
    await main.getByTestId('workbench-home-session').filter({ hasText: 'Model workbook' }).click();
  }
  await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
    seededSpreadsheetCellValue(1, 1)
  );
  return main;
}

function cell(main: ReturnType<Page['locator']>, ref: string) {
  return main.locator(`[data-spreadsheet-cell="${ref}"]`).first();
}

async function openCodePanel(main: ReturnType<Page['locator']>) {
  await main.getByTestId('spreadsheet-ribbon-tab-developer').click();
  await main.getByTestId('workmate-code-toggle').click();
  await expect(main.getByTestId('workmate-code-panel')).toBeVisible();
}

test.describe('Workbench code panel', () => {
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
        workbench_list_sessions: () => [
          {
            id: 'workmate-code-panel-e2e',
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
            currentVersionId: 'workmate-code-panel-e2e:v1',
            versions: [
              {
                id: 'workmate-code-panel-e2e:v1',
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
  });

  test('is collapsed by default; the toolbar Code button expands it next to the chat dock', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    await expect(main.getByTestId('workmate-code-panel')).toHaveCount(0);
    await expect(main.getByTestId('workmate-chat-dock')).toBeVisible();
    // Code lives in the Developer ribbon tab.
    await main.getByTestId('spreadsheet-ribbon-tab-developer').click();
    await expect(main.getByTestId('workmate-code-toggle')).toBeVisible();
    await openCodePanel(main);
    await expect(main.getByTestId('workmate-sql-input')).toBeVisible();

    await main.getByTestId('workmate-code-collapse').click();
    await expect(main.getByTestId('workmate-code-panel')).toHaveCount(0);
    await expect(main.getByTestId('workmate-code-toggle')).toBeVisible();
  });

  test('opening it from a collapsed chat brings the chat back and clears the GlassWork orb', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);

    // Collapse the chat first: the code panel shares that row, so opening it
    // from here has to restore the dock or the click looks like a no-op.
    await main.getByRole('button', { name: 'Collapse Workmate' }).click();
    await expect(main.getByTestId('workmate-chat-dock')).toBeHidden();

    await openCodePanel(main);
    await expect(main.getByTestId('workmate-chat-dock')).toBeVisible();

    // The docked panel must stop short of the orb, not slide under it.
    const panelBox = await main.getByTestId('workmate-code-panel').boundingBox();
    const orbBox = await main.getByTestId('workmate-chat-launcher').boundingBox();
    expect(panelBox).not.toBeNull();
    expect(orbBox).not.toBeNull();
    expect(panelBox!.x + panelBox!.width).toBeLessThanOrEqual(orbBox!.x);
  });

  test('SQL tab runs a query and inserts the result as one set_cells batch at the active cell', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    await openCodePanel(main);

    await main
      .getByTestId('workmate-sql-input')
      .fill('SELECT cell_ref, display_value FROM cells LIMIT 3');
    await main.getByTestId('workmate-sql-run').click();

    // Results table renders the mock's slice of the seeded sheet.
    const results = main.getByTestId('workmate-sql-results');
    await expect(results).toBeVisible();
    await expect(results.getByText('cell_ref')).toBeVisible();
    await expect(results.getByText(seededSpreadsheetCellValue(1, 1))).toBeVisible();
    await expect(results.getByText('3 rows')).toBeVisible();
    await expect(results.getByText('DuckDB 1.3 ms')).toBeVisible();

    const sqlCalls = (await getTauriCalls(page)).filter((call) => {
      if (call.cmd !== 'spreadsheet_sql_run') return false;
      return (
        (call.args as any).request?.sql ===
        'SELECT cell_ref, display_value FROM cells LIMIT 3'
      );
    });
    expect(sqlCalls).toHaveLength(1);
    expect((sqlCalls[0].args as any).request).toEqual({
      modelId: MODEL_ID,
      sql: 'SELECT cell_ref, display_value FROM cells LIMIT 3',
    });

    // Move the active cell to F1, then materialize the result grid there.
    await cell(main, 'F1').click();
    await main.getByTestId('workmate-sql-insert').click();

    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls
          .filter((call) => call.cmd === 'spreadsheet_apply_operations')
          .map((call) => (call.args as any).request);
      })
      .toHaveLength(1);
    const [request] = (await getTauriCalls(page))
      .filter((call) => call.cmd === 'spreadsheet_apply_operations')
      .map((call) => (call.args as any).request);
    expect(request.modelId).toBe(MODEL_ID);
    expect(request.actor).toBe('user');
    // ONE set_cells batch: header row at the anchor, 3 data rows below.
    expect(request.operations).toHaveLength(1);
    expect(request.operations[0].type).toBe('set_cells');
    expect(request.operations[0].sheet_name).toBe('Sheet1');
    expect(request.operations[0].cells).toHaveLength(8);
    expect(request.operations[0].cells[0]).toMatchObject({ cell_ref: 'F1', value: 'cell_ref' });
    expect(request.operations[0].cells[2]).toMatchObject({ cell_ref: 'F2', value: 'A1' });

    // The grid repaints from the mock's cells_updated event.
    await expect(cell(main, 'F1')).toHaveText('cell_ref');
    await expect(cell(main, 'G2')).toHaveText(seededSpreadsheetCellValue(1, 1));
  });

  test('expands a long SQL block and restores the side panel', async ({ page }) => {
    const main = await openSpreadsheetGrid(page);
    await openCodePanel(main);
    const panel = main.getByTestId('workmate-code-panel');
    const input = main.getByTestId('workmate-sql-input');
    await input.fill([
      'SELECT sheet_name, cell_ref, display_value, formula',
      'FROM cells',
      "WHERE sheet_name = 'Sheet1'",
      'ORDER BY cell_ref',
      'LIMIT 100',
    ].join('\n'));
    const compactBox = await panel.boundingBox();

    await panel.getByRole('button', { name: 'Expand the code panel' }).click();
    await expect(panel.getByRole('button', { name: 'Restore the code panel' })).toBeVisible();
    const expandedBox = await panel.boundingBox();
    const inputBox = await input.boundingBox();
    expect(compactBox).not.toBeNull();
    expect(expandedBox).not.toBeNull();
    expect(inputBox).not.toBeNull();
    expect(expandedBox!.width).toBeGreaterThan(compactBox!.width);
    expect(expandedBox!.height).toBeGreaterThan(compactBox!.height);
    expect(inputBox!.height).toBeGreaterThanOrEqual(150);

    await panel.getByRole('button', { name: 'Restore the code panel' }).click();
    await expect(panel.getByRole('button', { name: 'Expand the code panel' })).toBeVisible();
  });

  // The webview trap, code-panel edition: the panel stops keydown
  // propagation (typing SQL must never move the grid selection), which
  // starves the ArtifactModeHost root forwarder — the grid's mod+D/mod+R
  // swallow never sees chords pressed inside the panel. The panel must
  // preventDefault them itself, or Ctrl+R run-query muscle memory in the
  // SQL box RELOADS the webview.
  test('mod+R / mod+D inside the code panel are swallowed, never reload or fill', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    await openCodePanel(main);
    // A reload would wipe this in-memory marker.
    await page.evaluate(() => {
      (window as any).__WORKBENCH_NO_RELOAD_MARKER__ = 'alive';
    });

    const applyCount = async () =>
      (await getTauriCalls(page)).filter((call) => call.cmd === 'spreadsheet_apply_operations')
        .length;
    const applyCountBefore = await applyCount();

    const sqlInput = main.getByTestId('workmate-sql-input');
    await sqlInput.click();
    await expect(sqlInput).toBeFocused();
    await page.keyboard.press('ControlOrMeta+r');
    await page.keyboard.press('ControlOrMeta+d');
    expect(await page.evaluate(() => (window as any).__WORKBENCH_NO_RELOAD_MARKER__)).toBe('alive');
    // stopPropagation still holds: the grid never fills from the panel.
    expect(await applyCount()).toBe(applyCountBefore);

    // The suppression contract itself: dispatchEvent returns false iff a
    // handler called preventDefault on the cancelable keydown.
    const chordSwallowed = (target: Locator, key: string) =>
      target.evaluate(
        (el, k) =>
          !el.dispatchEvent(
            new KeyboardEvent('keydown', {
              key: k,
              // Real chords carry the platform modifier; setting both means
              // the check passes on the mac (metaKey) and non-mac (ctrlKey)
              // paths of the app's mod() helper alike.
              ctrlKey: true,
              metaKey: true,
              bubbles: true,
              cancelable: true,
            })
          ),
        key
      );
    expect(await chordSwallowed(sqlInput, 'r')).toBe(true);
    expect(await chordSwallowed(sqlInput, 'd')).toBe(true);

    await main.getByTestId('workmate-code-tab-python').click();
    const pythonInput = main.getByTestId('workmate-python-input');
    await pythonInput.click();
    expect(await chordSwallowed(pythonInput, 'r')).toBe(true);
    expect(await chordSwallowed(pythonInput, 'd')).toBe(true);
    expect(await page.evaluate(() => (window as any).__WORKBENCH_NO_RELOAD_MARKER__)).toBe('alive');
    expect(await applyCount()).toBe(applyCountBefore);
  });

  test('Python tab runs a script through spreadsheet_script_run and shows the output', async ({
    page,
  }) => {
    const main = await openSpreadsheetGrid(page);
    await openCodePanel(main);
    await main.getByTestId('workmate-code-tab-python').click();

    const code = 'import glasswork_sheet as gs\ngs.set("A1", 42)';
    await main.getByTestId('workmate-python-input').fill(code);
    await main.getByTestId('workmate-python-run').click();

    // Output box renders the mocked stdout; the applied note names the
    // actor so script edits stay attributable.
    await expect(main.getByTestId('workmate-python-output')).toContainText(
      'mock script output for e2e-spreadsheet-model'
    );
    await expect(main.getByTestId('workmate-python-applied')).toContainText(
      'Applied 2 cell edits as one undoable batch (actor "script").'
    );

    const scriptCalls = (await getTauriCalls(page)).filter(
      (call) => call.cmd === 'spreadsheet_script_run'
    );
    expect(scriptCalls).toHaveLength(1);
    expect((scriptCalls[0].args as any).request).toEqual({
      modelId: MODEL_ID,
      sheetName: 'Sheet1',
      code,
    });
  });
});
