import { test, expect, type Page } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import {
  bypassOnboarding,
  getTauriCalls,
  installTauriMock,
  mockTauriCommand,
  seededSpreadsheetCellValue,
} from './support/tauri-mock';

// The transactions the reader facade composes, shared with the vitest
// builder test and the Rust parity test — one fixture, three readers.
const FACADE_TRANSACTIONS = JSON.parse(
  readFileSync(
    fileURLToPath(new URL('../src-tauri/fixtures/docx/facade_transactions.json', import.meta.url)),
    'utf8'
  )
) as Record<string, unknown>;

// Workbench Home: the no-session view lists the project's recent Workbench
// sessions (workbench_list_sessions, newest-first) next to the Add Sources
// import affordance. The mount effect auto-activates the newest session per
// kind, so the Home chrome button is the way in; clicking a row rebinds the
// workspace to that session through the same path the mount effect uses.

async function openWorkbench(page: Page) {
  await page.goto('/');
  // Select the project in the Workroom sidebar first — the Workbench surface
  // reuses the Workroom's active project.
  await page.locator('aside').first().getByRole('button', { name: /Model project/i }).click();
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  return page.locator('main');
}

// How many existence checks the readers have asked the host for so far.
async function fileStatusChecks(page: Page) {
  return (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_file_status').length;
}

// Inline literals only inside handlers — they are serialized via toString()
// and must not close over module-scope variables.
const PROJECT_DEFAULTS = {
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
};

async function forceWindowsModifier(page: Page) {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'platform', { get: () => 'Win32' });
    Object.defineProperty(navigator, 'userAgent', {
      get: () => 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36',
    });
  });
}

test.describe('Workbench home', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
  });

  test('lists sessions newest-first and reopens an older one', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        // Two spreadsheet sessions, newest first (the backend orders by
        // updated_at DESC). Empty imported rows force both grids onto the
        // windowed-fetch path so the clicked session's modelId shows up in
        // spreadsheet_grid_fetch_range calls.
        workbench_list_sessions: () => [
          {
            id: 'workbench-home-newest',
            projectId: 'cp1',
            kind: 'spreadsheet',
            title: 'Model workbook',
            sourcePath: '/tmp/model-project/model.xlsx',
            importModel: {
              format: 'xlsx',
              summary: 'Seeded model',
              textPreview: '',
              spreadsheet: {
                modelId: 'e2e-spreadsheet-model',
                snapshotId: null,
                duckdbPath: null,
                sheets: [{ name: 'Sheet1', rows: [], formulas: {} }],
              },
            },
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-02T00:00:00Z',
            currentVersionId: 'workbench-home-newest:v1',
            versions: [
              {
                id: 'workbench-home-newest:v1',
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
            id: 'workbench-home-older',
            projectId: 'cp1',
            kind: 'spreadsheet',
            title: 'Budget workbook',
            sourcePath: '/tmp/model-project/budget.xlsx',
            importModel: {
              format: 'xlsx',
              summary: 'Seeded budget',
              textPreview: '',
              spreadsheet: {
                modelId: 'e2e-budget-model',
                snapshotId: null,
                duckdbPath: null,
                sheets: [{ name: 'Sheet1', rows: [], formulas: {} }],
              },
            },
            createdAt: '2025-12-01T00:00:00Z',
            updatedAt: '2026-01-01T00:00:00Z',
            currentVersionId: 'workbench-home-older:v1',
            versions: [
              {
                id: 'workbench-home-older:v1',
                label: 'v1 Current',
                createdAt: '2025-12-01T00:00:00Z',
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
    const main = await openWorkbench(page);

    // The mount effect activates the newest session — the spreadsheet
    // workspace opens rather than home. Its title now lives only in the
    // title-bar tab, so grid hydration is the stable workspace signal.
    await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
      seededSpreadsheetCellValue(1, 1)
    );
    await expect(main.getByTestId('workbench-home')).toHaveCount(0);

    // Home is reachable through the chrome button.
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await expect(main.getByTestId('workbench-home')).toBeVisible();

    // The import affordance survives on home.
    await expect(main.getByRole('button', { name: /Add Sources/i })).toBeVisible();

    // Both sessions, newest first, with source filename. No sheet count:
    // the import-time list goes stale once a run adds a sheet.
    const rows = main.getByTestId('workbench-home-session');
    await expect(rows).toHaveCount(2);
    await expect(rows.nth(0)).toContainText('Model workbook');
    await expect(rows.nth(0)).toContainText('model.xlsx');
    await expect(rows.nth(1)).toContainText('Budget workbook');
    await expect(rows.nth(1)).toContainText('budget.xlsx');
    await expect(rows.nth(1)).not.toContainText(/\d+ sheets?/);

    // Clicking the older session rebinds the workspace to it.
    await rows.nth(1).click();
    await expect(main.getByTestId('workbench-home')).toHaveCount(0);
    await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
      seededSpreadsheetCellValue(1, 1)
    );
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.some(
          (call) =>
            call.cmd === 'spreadsheet_grid_fetch_range' &&
            (call.args as { request?: { modelId?: string } }).request?.modelId ===
              'e2e-budget-model'
        );
      })
      .toBeTruthy();
  });

  // Switching projects in Workroom must not make Workbench history vanish:
  // home lists sessions across every project (labeled with the project
  // name), while mount auto-activation stays scoped to the active project.
  test('lists other projects’ sessions and only auto-activates the active project’s', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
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
          {
            id: 'cp2',
            name: 'Rentals project',
            workingDirectory: '/tmp/rentals-project',
            additionalDirectories: [],
            pinned: false,
            sortOrder: 1,
            collapsed: false,
            permissionLevel: 'standard',
            projectType: 'workroom',
            createdAt: '2026-01-01T00:00:00Z',
            lastActivityAt: '2026-01-01T00:00:00Z',
          },
        ],
        // The mock FILTERS on projectId like the real backend: a regression
        // back to a project-scoped home fetch must fail this test, not be
        // masked by a mock that returns everything regardless.
        workbench_list_sessions: ({ request }) => [
          {
            id: 'workbench-foreign-newest',
            projectId: 'cp2',
            kind: 'spreadsheet',
            title: 'Rentals workbook',
            sourcePath: '/tmp/rentals-project/rentals.xlsx',
            importModel: {
              format: 'xlsx',
              summary: 'Seeded rentals',
              textPreview: '',
              spreadsheet: {
                modelId: 'e2e-rentals-model',
                snapshotId: null,
                duckdbPath: null,
                sheets: [{ name: 'Sheet1', rows: [], formulas: {} }],
              },
            },
            createdAt: '2026-01-03T00:00:00Z',
            updatedAt: '2026-01-04T00:00:00Z',
            currentVersionId: 'workbench-foreign-newest:v1',
            versions: [],
            patches: [],
            comments: [],
            links: [],
            provenance: [],
            commands: [],
          },
          {
            id: 'workbench-active-older',
            projectId: 'cp1',
            kind: 'spreadsheet',
            title: 'Model workbook',
            sourcePath: '/tmp/model-project/model.xlsx',
            importModel: {
              format: 'xlsx',
              summary: 'Seeded model',
              textPreview: '',
              spreadsheet: {
                modelId: 'e2e-spreadsheet-model',
                snapshotId: null,
                duckdbPath: null,
                sheets: [{ name: 'Sheet1', rows: [], formulas: {} }],
              },
            },
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-02T00:00:00Z',
            currentVersionId: 'workbench-active-older:v1',
            versions: [],
            patches: [],
            comments: [],
            links: [],
            provenance: [],
            commands: [],
          },
        ].filter((session) => {
          const projectId = (request as { projectId?: string | null } | undefined)?.projectId;
          return projectId == null || session.projectId === projectId;
        }),
      },
    });
    const main = await openWorkbench(page);

    // Auto-activation is project-scoped: the active project's session opens
    // even though another project's session is newer.
    await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
      seededSpreadsheetCellValue(1, 1)
    );
    await expect(main.getByTestId('workbench-home')).toHaveCount(0);

    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    const rows = main.getByTestId('workbench-home-session');
    await expect(rows).toHaveCount(2);
    // Cross-project recency ordering: the foreign session is newest.
    await expect(rows.nth(0)).toContainText('Rentals workbook');
    await expect(rows.nth(0)).toContainText('Rentals project');
    await expect(rows.nth(1)).toContainText('Model workbook');
    await expect(rows.nth(1)).toContainText('Model project');
  });

  test('returning home paints the hydrated recent-session cache immediately', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => {
          const item = {
            id: 'cached-home-session', projectId: 'cp1', kind: 'spreadsheet', title: 'Cached workbook',
            sourcePath: '/tmp/model-project/cached.xlsx',
            importModel: { format: 'xlsx', summary: '', textPreview: '', spreadsheet: {
              modelId: 'cached-model', snapshotId: null, duckdbPath: null,
              sheets: [{ name: 'Sheet1', rows: [], formulas: {} }],
            } },
            createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-02T00:00:00Z',
            currentVersionId: 'cached-home-session:v1', versions: [], patches: [], comments: [],
            links: [], provenance: [], commands: [],
          };
          const calls = ((window as any).__WORKBENCH_LIST_CALLS__ ?? 0) + 1;
          (window as any).__WORKBENCH_LIST_CALLS__ = calls;
          return calls === 1
            ? [item]
            : new Promise((resolve) => window.setTimeout(() => resolve([item]), 750));
        },
      },
    });
    const main = await openWorkbench(page);
    await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
      seededSpreadsheetCellValue(1, 1)
    );

    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    // The background revalidation is intentionally still in flight here.
    await expect(main.getByTestId('workbench-home-session')).toBeVisible({ timeout: 150 });
    await expect(main.getByText('Loading sessions...')).toHaveCount(0);
  });

  test('shows the empty state when the project has no sessions', async ({ page }) => {
    // Default mock: workbench_list_sessions returns [].
    await installTauriMock(page, { defaults: { ...PROJECT_DEFAULTS } });
    const main = await openWorkbench(page);

    await expect(main.getByTestId('workbench-home')).toBeVisible();
    await expect(main.getByText('No Workbench sessions yet.')).toBeVisible();
    await expect(main.getByTestId('workbench-home-session')).toHaveCount(0);
    await expect(main.getByRole('button', { name: /Add Sources/i })).toBeVisible();
  });

  for (const format of ['docx', 'pdf'] as const) {
    test(`Add Sources opens a blank ${format} as a document`, async ({ page }) => {
      await installTauriMock(page, { defaults: {
        artifact_mode_create: ({ request }) => {
          const kind = (request as { kind: string }).kind;
          return { kind: 'word', path: '/tmp/blank.' + kind, title: 'Blank', format: kind, summary: '', textPreview: '',
            document: { paragraphs: [] }, spreadsheet: null, slides: null };
        },
        document_table_list: () => ({ sourceHash: 'revision', tables: [{
          id: 'table', label: 'Sales', anchor: { pageNumber: 1 }, confidence: 0.8, rowCount: 4, columnCount: 3,
        }] }),
        document_table_export: () => ({ export: { status: 'cancelled' } }),
      } });
      await page.goto('/');
      await page.getByRole('button', { name: /^Workbench$/i }).click();
      await page.locator('main').getByRole('button', { name: /Add Sources/i }).click();
      await page.getByRole('dialog').getByRole('button', { name: format === 'pdf' ? 'Blank PDF' : 'Blank Docx' }).click();
      await expect(page.getByTestId(`glass-${format}-reader`)).toBeVisible();
      if (format === 'pdf') {
        await page.getByTestId('document-page').first().click({ button: 'right' });
        await page.getByRole('spinbutton', { name: 'New column position' }).fill('2');
        await page.getByRole('button', { name: 'Insert column at position' }).click();
        await expect.poll(async () => (await getTauriCalls(page)).find((call) => call.cmd === 'document_table_export')?.args)
          .toMatchObject({ request: { tableId: 'table', expectedSourceHash: 'revision', insert: { column: 1 } } });
      }
    });
  }

  test('adds Workbench sources without a Workroom project', async ({ page }) => {
    await installTauriMock(page);
    await page.goto('/');
    await page.getByRole('button', { name: /^Workbench$/i }).click();
    const main = page.locator('main');

    await expect(main.getByTestId('workbench-home')).toBeVisible();
    await expect(main.getByRole('button', { name: /Add Sources/i })).toBeEnabled();
    await expect(
      main.getByText('Select or create a Workroom project before adding Workbench sources.')
    ).toHaveCount(0);

    await main.getByRole('button', { name: /Add Sources/i }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Blank spreadsheet' }).click();

    await expect(main.locator('[data-spreadsheet-cell="A1"]')).toBeVisible();
    const calls = await getTauriCalls(page);
    const createCall = calls.find((call) => call.cmd === 'artifact_mode_create');
    expect((createCall?.args as { request?: { projectId?: string | null } }).request?.projectId).toBeNull();
    const upsertCall = calls.find((call) => call.cmd === 'workbench_upsert_session');
    expect(
      (upsertCall?.args as { request?: { session?: { projectId?: string | null } } }).request
        ?.session?.projectId
    ).toBeNull();
  });

  test('deletes a recent document from GlassWork without opening it', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => [{
          id: 'delete-me', projectId: 'cp1', kind: 'spreadsheet', title: 'Old workbook',
          sourcePath: '/tmp/model-project/old.xlsx',
          importModel: { format: 'xlsx', summary: '', textPreview: '', spreadsheet: {
            modelId: 'old-model', snapshotId: null, duckdbPath: null,
            sheets: [{ name: 'Sheet1', rows: [], formulas: {} }],
          } },
          createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z',
          currentVersionId: 'delete-me:v1', versions: [], patches: [], comments: [],
          links: [], provenance: [], commands: [],
        }],
      },
    });
    const main = await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    let asked = '';
    page.once('dialog', (dialog) => {
      asked = dialog.message();
      void dialog.accept();
    });
    await main.getByTestId('workbench-home-session').hover();
    await main.getByTestId('workbench-home-session-actions').click();
    await page.getByRole('menuitem', { name: 'Delete document…' }).click();
    await expect(main.getByText('No Workbench sessions yet.')).toBeVisible();
    expect(asked).toContain('The original file on disk will not be deleted.');
    await expect.poll(async () => {
      const calls = await getTauriCalls(page);
      return calls.some((call) => call.cmd === 'workbench_delete_session');
    }).toBeTruthy();
  });

  test('creates a blank spreadsheet from Add Source', async ({ page }) => {
    await installTauriMock(page, { defaults: { ...PROJECT_DEFAULTS } });
    const main = await openWorkbench(page);

    await main.getByRole('button', { name: /Add Sources/i }).click();
    const dialog = page.getByRole('dialog');
    const dialogCompositing = await dialog.evaluate((element) => {
      const style = window.getComputedStyle(element);
      return { transform: style.transform, backdropFilter: style.backdropFilter };
    });
    expect(dialogCompositing).toEqual({ transform: 'none', backdropFilter: 'none' });
    await expect(page.locator('[data-slot="dialog-overlay"]')).toHaveCSS('backdrop-filter', 'none');
    await dialog.getByRole('button', { name: 'Blank spreadsheet' }).click();

    await expect(dialog).toHaveCount(0);
    await expect(main.locator('[data-spreadsheet-cell="A1"]')).toBeVisible();
    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'artifact_mode_create')).toBeTruthy();
  });

  test('keeps imported frozen rows and columns pinned while scrolling', async ({ page }) => {
    await page.addInitScript(() => {
      (window as any).__TAURI_MOCK_FREEZE_PANES__ = { rows: 1, columns: 1 };
    });
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => [{
          id: 'workbench-frozen-panes', projectId: 'cp1', kind: 'spreadsheet', title: 'Frozen model',
          sourcePath: '/tmp/model-project/frozen.xlsx',
          importModel: {
            format: 'xlsx', summary: 'Imported frozen workbook', textPreview: '',
            document: null, slides: null,
            spreadsheet: {
              modelId: 'e2e-spreadsheet-model', snapshotId: null, duckdbPath: null,
              sheets: [{ name: 'Sheet1', rows: [], formulas: {}, frozenRows: 1, frozenColumns: 1 }],
              namedRanges: [],
            },
          },
          createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z',
          currentVersionId: 'workbench-frozen-panes:v1',
          versions: [{ id: 'workbench-frozen-panes:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }],
          patches: [], comments: [], links: [], provenance: [], commands: [],
        }],
      },
    });
    const main = await openWorkbench(page);
    const scroll = main.getByTestId('spreadsheet-model-scroll');
    const intersection = main.locator('[data-spreadsheet-cell="A1"]');
    const frozenRowOnly = main.locator('[data-spreadsheet-cell="B1"]');
    const frozenColumnOnly = main.locator('[data-spreadsheet-cell="A2"]');
    const columnHeaderA = main.locator('[data-spreadsheet-col-header="A"]');
    const columnHeaderB = main.locator('[data-spreadsheet-col-header="B"]');
    const rowHeader1 = main.locator('[data-spreadsheet-row-header="1"]');
    await expect(intersection).toBeVisible();
    const before = {
      intersection: await intersection.boundingBox(),
      frozenRowOnly: await frozenRowOnly.boundingBox(),
      frozenColumnOnly: await frozenColumnOnly.boundingBox(),
      columnHeaderA: await columnHeaderA.boundingBox(),
      columnHeaderB: await columnHeaderB.boundingBox(),
      rowHeader1: await rowHeader1.boundingBox(),
    };
    expect(before.columnHeaderA?.y).toBeCloseTo(before.columnHeaderB?.y ?? 0, 0);
    expect(before.rowHeader1?.y).toBeCloseTo(before.intersection?.y ?? 0, 0);
    const columnBoundary = main.getByTestId('spreadsheet-freeze-column-boundary');
    const rowBoundary = main.getByTestId('spreadsheet-freeze-row-boundary');
    await expect(columnBoundary).toBeVisible();
    await expect(rowBoundary).toBeVisible();
    expect((await columnBoundary.boundingBox())?.width).toBeCloseTo(1, 0);
    expect((await rowBoundary.boundingBox())?.height).toBeCloseTo(1, 0);

    for (const cell of ['A1', 'A2', 'B1', 'B2']) {
      const selected = main.locator(`[data-spreadsheet-cell="${cell}"]`);
      await selected.click();
      await expect(selected).toHaveCSS('box-shadow', /inset/);
    }
    await intersection.click();
    await expect(intersection.locator('[data-cell-freeze-column-boundary]')).toHaveCount(1);
    await expect(intersection.locator('[data-cell-freeze-row-boundary]')).toHaveCount(1);
    await main.locator('[data-spreadsheet-cell="B2"]').click();
    await expect(intersection.locator('[data-cell-freeze-column-boundary]')).toHaveCount(1);
    await expect(intersection.locator('[data-cell-freeze-row-boundary]')).toHaveCount(1);

    // A cell partially scrolled under both frozen panes is masked by those
    // panes; its active ring must not paint through them.
    const partiallyCovered = main.locator('[data-spreadsheet-cell="B2"]');
    await scroll.evaluate((element) => {
      element.scrollTop = 20;
      element.scrollLeft = 50;
      element.dispatchEvent(new Event('scroll'));
    });
    await page.waitForTimeout(50);
    const coveredBox = await partiallyCovered.boundingBox();
    expect(coveredBox).not.toBeNull();
    const coveringCell = await page.evaluate(({ x, y }) => {
      return document
        .elementFromPoint(x, y)
        ?.closest('[data-spreadsheet-cell]')
        ?.getAttribute('data-spreadsheet-cell');
    }, { x: (coveredBox?.x ?? 0) + 2, y: (coveredBox?.y ?? 0) + 2 });
    expect(coveringCell).not.toBe('B2');

    const zoomCanvas = main.getByTestId('spreadsheet-zoom-canvas');
    const gridRegion = main.getByTestId('spreadsheet-grid-region');
    const zoomValue = main.getByTestId('spreadsheet-zoom-value');
    await expect(zoomValue).toHaveText('100%');
    await expect(zoomValue).toHaveAttribute('title', 'Zoom level: Click to edit');
    await expect(main.getByRole('button', { name: 'Zoom out' })).toHaveAttribute(
      'title',
      'Zoom out'
    );
    const zoomIn = main.getByRole('button', { name: 'Zoom in' });
    await expect(zoomIn).toHaveAttribute('title', 'Zoom in');
    await zoomIn.click();
    await expect(main.getByTestId('spreadsheet-zoom-value')).toHaveText('110%');
    await expect(zoomCanvas).toHaveCSS('zoom', '1.1');
    await main.getByTestId('spreadsheet-zoom-value').click();
    const zoomInput = main.getByTestId('spreadsheet-zoom-input');
    await expect(zoomInput).toBeFocused();
    await expect(zoomInput).toHaveAttribute('min', '10');
    await expect(zoomInput).toHaveAttribute('max', '400');
    await expect(zoomInput).toHaveAttribute('step', '10');
    await zoomInput.fill('400');
    await zoomInput.press('Enter');
    await expect(main.getByTestId('spreadsheet-zoom-value')).toHaveText('400%');

    // High zoom must keep the scroll viewport covering the sheet region;
    // the previous inverse width reduced it to the top-left quadrant.
    const [regionAt400, scrollAt400] = await Promise.all([
      gridRegion.boundingBox(),
      main.getByTestId('spreadsheet-model-scroll').boundingBox(),
    ]);
    expect(scrollAt400?.width ?? 0).toBeGreaterThanOrEqual((regionAt400?.width ?? 0) - 2);
    expect(scrollAt400?.height ?? 0).toBeGreaterThanOrEqual((regionAt400?.height ?? 0) - 2);

    // At Excel's 10% floor the grid switches to its sparse overview instead
    // of mounting tens of thousands of full interactive cell controls.
    const overviewStartedAt = Date.now();
    await main.getByTestId('spreadsheet-zoom-value').click();
    await main.getByTestId('spreadsheet-zoom-input').fill('10');
    await main.getByTestId('spreadsheet-zoom-input').press('Enter');
    await expect(main.getByTestId('spreadsheet-zoom-value')).toHaveText('10%');
    await expect(main.getByTestId('spreadsheet-model-scroll')).toHaveAttribute(
      'data-render-detail',
      'overview'
    );
    expect(Date.now() - overviewStartedAt).toBeLessThan(10_000);
    expect(await main.locator('[data-spreadsheet-cell]').count()).toBe(0);
    await scroll.click({ position: { x: 300, y: 180 } });
    await expect(main.getByTestId('spreadsheet-selection-label')).not.toHaveText('B2');

    // Ordinary values and overflow labels use the same centered row path at
    // low zoom, so the normal numeric cell's text remains inside its row.
    await main.getByTestId('spreadsheet-zoom-value').click();
    await main.getByTestId('spreadsheet-zoom-input').fill('50');
    await main.getByTestId('spreadsheet-zoom-input').press('Enter');
    await expect(main.getByTestId('spreadsheet-zoom-value')).toHaveText('50%');
    const textBounds = await main.locator('[data-spreadsheet-cell="B9"]').evaluate((element) => {
      const cellBox = element.getBoundingClientRect();
      const range = document.createRange();
      range.selectNodeContents(element);
      const textBox = range.getBoundingClientRect();
      return {
        cellTop: cellBox.top,
        cellBottom: cellBox.bottom,
        textTop: textBox.top,
        textBottom: textBox.bottom,
        alignItems: getComputedStyle(element).alignItems,
      };
    });
    expect(textBounds.alignItems).toBe('center');
    expect(textBounds.textTop).toBeGreaterThanOrEqual(textBounds.cellTop - 1);
    expect(textBounds.textBottom).toBeLessThanOrEqual(textBounds.cellBottom + 1);

    await main.getByTestId('spreadsheet-zoom-value').click();
    await main.getByTestId('spreadsheet-zoom-input').fill('100');
    await main.getByTestId('spreadsheet-zoom-input').press('Enter');
    await expect(main.getByTestId('spreadsheet-zoom-value')).toHaveText('100%');

    await scroll.evaluate((element) => {
      element.scrollTop = 600;
      element.scrollLeft = 600;
      element.dispatchEvent(new Event('scroll'));
    });
    await page.waitForTimeout(100);
    const after = {
      intersection: await intersection.boundingBox(),
      frozenRowOnly: await frozenRowOnly.boundingBox(),
      bodySameColumn: await main.locator('[data-spreadsheet-cell="B18"]').boundingBox(),
      visibleFrozenColumn: await main.locator('[data-spreadsheet-cell="A18"]').boundingBox(),
      columnHeaderA: await columnHeaderA.boundingBox(),
      rowHeader1: await rowHeader1.boundingBox(),
    };
    expect(after.intersection?.x).toBeCloseTo(before.intersection?.x ?? 0, 0);
    expect(after.intersection?.y).toBeCloseTo(before.intersection?.y ?? 0, 0);
    expect(after.frozenRowOnly?.y).toBeCloseTo(before.frozenRowOnly?.y ?? 0, 0);
    // A frozen ROW is vertical-only: its B column must share the exact x
    // geometry of B in the scrolling body. Pinning the row wrapper at
    // left:0 made imported widths appear different above/below the pane.
    expect(after.frozenRowOnly?.x).toBeCloseTo(after.bodySameColumn?.x ?? 0, 0);
    expect(after.visibleFrozenColumn?.x).toBeCloseTo(before.frozenColumnOnly?.x ?? 0, 0);
    expect(after.columnHeaderA?.x).toBeCloseTo(before.columnHeaderA?.x ?? 0, 0);
    expect(after.columnHeaderA?.y).toBeCloseTo(before.columnHeaderA?.y ?? 0, 0);
    expect(after.rowHeader1?.x).toBeCloseTo(before.rowHeader1?.x ?? 0, 0);
    expect(after.rowHeader1?.y).toBeCloseTo(before.rowHeader1?.y ?? 0, 0);
    const visibleRowHeader = await page.evaluate(({ x, y }) =>
      document
        .elementFromPoint(x, y)
        ?.closest('[data-spreadsheet-row-header]')
        ?.getAttribute('data-spreadsheet-row-header'), {
      x: (after.rowHeader1?.x ?? 0) + 8,
      y: (after.rowHeader1?.y ?? 0) + 8,
    });
    expect(visibleRowHeader).toBe('1');
  });

  test('XLS upload opens the returned XLSX copy and retains conversion provenance', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        'plugin:dialog|open': () => ['/tmp/model-project/legacy.XLS'],
        artifact_mode_import: () => ({
          kind: 'spreadsheet', path: '/tmp/model-project/legacy_v02.xlsx',
          title: 'legacy_v02.xlsx', format: 'xlsx', convertedFrom: '/tmp/model-project/legacy.XLS',
          summary: 'Converted XLS to XLSX. The original XLS is unchanged.', textPreview: '',
          spreadsheet: { modelId: 'converted-model', sheets: [{ name: 'Sheet1', rows: [] }] },
        }),
      },
    });
    const main = await openWorkbench(page);
    await main.getByRole('button', { name: /Add Sources/i }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Upload files' }).click();
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expect(main.getByTestId('spreadsheet-legacy-xls-notice')).toContainText('Converted from XLS');
    await expect(page.getByRole('button', { name: 'Close tab legacy_v02.xlsx', exact: true })).toBeVisible();
    const calls = await getTauriCalls(page);
    const saved = calls.filter((call) => call.cmd === 'workbench_upsert_session')
      .map((call) => (call.args.request as { session: { sourcePath: string; importModel: { format: string; convertedFrom?: string } } }).session);
    expect(saved).toContainEqual(expect.objectContaining({
      sourcePath: '/tmp/model-project/legacy_v02.xlsx',
      importModel: expect.objectContaining({ format: 'xlsx', convertedFrom: '/tmp/model-project/legacy.XLS' }),
    }));
  });

  test('shows file import progress instead of a frozen upload button', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        artifact_mode_import: ({ request }) =>
          new Promise((resolve) => {
            const importRequest = request as { importId?: string; path?: string } | undefined;
            const path = importRequest?.path ?? '/tmp/mock-source.pdf';
            window.setTimeout(() => {
              (window as any).__TAURI_MOCK_EMIT__?.('workbench:import_progress', {
                importId: importRequest?.importId,
                path,
                status: 'running',
                stage: 'sheet-values',
                message: 'Reading cell values — sheet 2 of 4: Forecast',
                processedItems: 2,
                totalItems: 4,
                canCancel: true,
              });
            }, 100);
            window.setTimeout(() => {
              resolve({
                kind: 'word',
                path,
                title: 'mock-source.pdf',
                format: 'pdf',
                summary: 'Imported mock-source.pdf.',
                textPreview: 'Mock PDF',
                spreadsheet: null,
                document: null,
                slides: null,
              });
            }, 750);
          }),
      },
    });
    const main = await openWorkbench(page);

    await main.getByRole('button', { name: /Add Sources/i }).click();
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('button', { name: 'Upload files' }).click();

    await expect(dialog.getByRole('button', { name: 'Importing…' })).toBeDisabled();
    await expect(dialog.getByTestId('source-import-spinner')).toBeVisible();
    // The first native progress event may arrive before Playwright observes
    // the initial filename status; both states prove the dialog stayed live.
    await expect(dialog.getByRole('status')).toHaveText(
      /Importing mock-source\.pdf…|Reading cell values — sheet 2 of 4: Forecast/
    );
    await expect(dialog.getByRole('status')).toHaveText(
      'Reading cell values — sheet 2 of 4: Forecast'
    );
    await expect(dialog).toHaveCount(0);
    await expect(main.getByTestId('glass-pdf-reader')).toBeVisible();
    await expect(main.getByRole('button', { name: 'Page 1' })).toBeVisible();
    await expect(main.getByLabel('Page number')).toHaveValue('1');
    await main.getByLabel('Search document').fill('forecast');
    await main.getByLabel('Search document').press('Enter');
    await expect(main.getByLabel('Page number')).toHaveValue('2');
    await expect(main.getByTestId('document-anchor-highlight')).toBeVisible();

    // Annotations ride on page_content: the mocked sticky note renders a box
    // carrying its author and comment, and the markup over the text span
    // stays out of the way of selection.
    const note = main.locator('[data-testid="document-annotation"][data-annotation-kind="sticky_note"]').first();
    await expect(note).toBeVisible();
    await expect(note).toHaveAttribute('title', 'Reviewer: Check this figure');
    const markup = main.locator('[data-testid="document-annotation"][data-annotation-kind="highlight"]').first();
    await expect(markup).toHaveCSS('pointer-events', 'none');
    await expect(main.locator('.document-text-span').first()).toHaveText('Mock selectable PDF text');

    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'artifact_mode_import')).toBeTruthy();

    // The reader speaks to the host by the handle id `glass_pdf_open` minted,
    // never by path: a path would bypass the registry's revision check and
    // reopen the document through PDFium on every call.
    const pageCalls = calls.filter(
      (call) => call.cmd === 'glass_pdf_render_page' || call.cmd === 'glass_pdf_page_content'
    );
    expect(pageCalls.length).toBeGreaterThan(0);
    for (const call of pageCalls) {
      const request = call.args.request as { pdf_id?: string; path?: string };
      expect(request.pdf_id).toBe('pdf_mock_1');
      expect(request).not.toHaveProperty('path');
    }
    const closesOf = (recorded: typeof calls) =>
      recorded
        .filter((call) => call.cmd === 'glass_pdf_close')
        .map((call) => (call.args.request as { pdf_id?: string }).pdf_id);
    const opensOf = (recorded: typeof calls) =>
      recorded.filter((call) => call.cmd === 'glass_pdf_open').length;
    // While the reader is up it holds its handle (StrictMode's double mount
    // opens twice and closes the copy it discards, so count, not zero).
    expect(closesOf(calls).length).toBeLessThan(opensOf(calls));

    // Leaving the reader releases every handle it opened.
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await expect(main.getByTestId('glass-pdf-reader')).toHaveCount(0);
    await expect
      .poll(async () => {
        const afterLeaving = await getTauriCalls(page);
        return { opens: opensOf(afterLeaving), closes: closesOf(afterLeaving) };
      })
      .toEqual(
        expect.objectContaining({
          closes: expect.arrayContaining(['pdf_mock_1']),
        })
      );
    const afterLeaving = await getTauriCalls(page);
    expect(closesOf(afterLeaving)).toHaveLength(opensOf(afterLeaving));
    expect(new Set(closesOf(afterLeaving))).toEqual(new Set(['pdf_mock_1']));
  });

  // Two verdicts judge the file: every page call is stat-checked by the host
  // (size and mtime), the 15 s / focus poll hashes. A touch that keeps the
  // bytes makes them disagree — the handle is retired for good, the hash says
  // unchanged — and the reader must not be left with a dead handle and no
  // Reload. It reloads once, quietly; the caches key on the hash and hit.
  const PDF_IMPORT_DEFAULTS = {
    ...PROJECT_DEFAULTS,
    artifact_mode_import: ({ request }: { request?: unknown }) => {
      const path = (request as { path?: string } | undefined)?.path ?? '/tmp/mock-source.pdf';
      return {
        kind: 'word',
        path,
        title: 'mock-source.pdf',
        format: 'pdf',
        summary: 'Imported mock-source.pdf.',
        textPreview: 'Mock PDF',
        spreadsheet: null,
        document: null,
        slides: null,
      };
    },
    glass_pdf_open: ({ request }: { request?: unknown }) => {
      const path = (request as { path?: string } | undefined)?.path ?? '/tmp/mock-source.pdf';
      const opens = ((window as any).__pdfMockOpens = ((window as any).__pdfMockOpens ?? 0) + 1);
      return {
        path,
        title: 'mock-source.pdf',
        format: 'pdf',
        capabilities: {
          renders_pages: true,
          text_selection: true,
          search: true,
          links: true,
          stable_citations: true,
          annotations: false,
          edits: false,
        },
        host_capabilities: { versioned_saving: false },
        permissions: {
          encrypted: false,
          modify_contents: true,
          annotate: true,
          fill_forms: true,
          assemble: true,
          extract: true,
          print: true,
        },
        limits: {
          min_render_width_px: 160,
          max_render_width_px: 3200,
          max_render_pixels: 20_480_000,
          max_search_results: 500,
          max_transaction_edits: 128,
          max_drawn_text_chars: 2000,
          max_inserted_pages: 1000,
          max_redact_areas: 1000,
          max_image_bytes: 8388608,
          max_image_pixels: 25000000,
        },
        revision: { byte_size: 1024, modified_millis: 1, content_hash: 'mock-pdf-v1' },
        pages: [1, 2].map((pageNumber) => ({
          page_number: pageNumber,
          label: String(pageNumber),
          width_points: 612,
          height_points: 792,
          intrinsic_rotation_degrees: 0,
        })),
        pdf_id: `pdf_mock_${opens}`,
        preferred_external_app: null,
        history: { can_undo: false, can_redo: false, limit: null },
      };
    },
    // The first render is refused the way the host refuses a call whose
    // stat check failed; every later one paints.
    glass_pdf_render_page: () => {
      const renders = ((window as any).__pdfMockRenders = ((window as any).__pdfMockRenders ?? 0) + 1);
      if (renders === 1) {
        throw Object.assign(new Error('The source file changed outside GlassWork.'), { kind: 'changed' });
      }
      return Uint8Array.from(
        atob(
          'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR42mP4' +
            '//8/AAX+Av4zEpUUAAAAAElFTkSuQmCC',
        ),
        (character) => character.charCodeAt(0),
      ).buffer;
    },
  };

  async function openImportedPdf(page: Page) {
    const main = await openWorkbench(page);
    await main.getByRole('button', { name: /Add Sources/i }).click();
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('button', { name: 'Upload files' }).click();
    await expect(dialog).toHaveCount(0);
    await expect(main.getByTestId('glass-pdf-reader')).toBeVisible();
    return main;
  }

  // `capabilities.edits` turns on the reader's edit mode (the host permits
  // annotating or filling forms); notes, highlights and the comments panel
  // also need `annotations`, and the text tool `permissions.modify_contents`.
  // A fill-only PDF (permission bit 9 alone) gets the form panel and no tool
  // the host would refuse; an annotatable one gets the annotation tools and
  // a modify-permitted one the text tool, which keeps each refusal from
  // passing vacuously. Window flags pick the permission set: handlers are
  // serialized and cannot close over test scope.
  const EDITABLE_PDF_DEFAULTS = {
    ...PROJECT_DEFAULTS,
    artifact_mode_import: PDF_IMPORT_DEFAULTS.artifact_mode_import,
    glass_pdf_open: ({ request }: { request?: unknown }) => {
      const path = (request as { path?: string } | undefined)?.path ?? '/tmp/mock-source.pdf';
      const annotate = (window as any).__pdfMockAnnotate === true;
      const modify = (window as any).__pdfMockModify === true;
      return {
        path,
        title: 'mock-source.pdf',
        format: 'pdf',
        capabilities: {
          renders_pages: true,
          text_selection: true,
          search: true,
          links: true,
          stable_citations: true,
          annotations: annotate,
          edits: true,
        },
        host_capabilities: { versioned_saving: true },
        permissions: {
          encrypted: true,
          modify_contents: modify,
          annotate,
          fill_forms: true,
          assemble: false,
          extract: true,
          print: true,
        },
        limits: {
          min_render_width_px: 160,
          max_render_width_px: 3200,
          max_render_pixels: 20_480_000,
          max_search_results: 500,
          max_transaction_edits: 128,
          max_drawn_text_chars: 2000,
          max_inserted_pages: 1000,
          max_redact_areas: 1000,
          max_image_bytes: 8388608,
          max_image_pixels: 25000000,
        },
        revision: { byte_size: 1024, modified_millis: 1, content_hash: 'mock-pdf-v1' },
        pages: [1].map((pageNumber) => ({
          page_number: pageNumber,
          label: String(pageNumber),
          width_points: 612,
          height_points: 792,
          intrinsic_rotation_degrees: 0,
        })),
        pdf_id: 'pdf_mock_1',
        preferred_external_app: null,
        history: { can_undo: false, can_redo: false, limit: null },
      };
    },
  };

  for (const { annotate, modify } of [
    { annotate: false, modify: false },
    { annotate: true, modify: false },
    { annotate: false, modify: true },
  ]) {
    test(`edit mode offers only the tools the PDF permits (annotations: ${annotate}, modify contents: ${modify})`, async ({
      page,
    }) => {
      await page.addInitScript((flags) => {
        (window as any).__pdfMockAnnotate = flags.annotate;
        (window as any).__pdfMockModify = flags.modify;
      }, { annotate, modify });
      await installTauriMock(page, { defaults: EDITABLE_PDF_DEFAULTS });
      const main = await openImportedPdf(page);

      const toggle = main.getByTestId('glass-pdf-edit-toggle');
      await expect(toggle).toBeEnabled();
      await expect(toggle).toHaveAttribute(
        'aria-label',
        annotate ? 'Annotate and edit' : modify ? 'Fill forms and add text' : 'Fill form fields',
      );
      await toggle.click();
      await expect(main.getByTestId('glass-pdf-fill-form')).toBeVisible();
      await expect(main.getByTestId('glass-pdf-comments')).toHaveCount(annotate ? 1 : 0);
      await expect(main.getByTestId('glass-pdf-text-tool')).toHaveCount(modify ? 1 : 0);

      await main.locator('.document-text-span').first().selectText();
      await expect(main.getByTestId('glass-pdf-highlight-selection')).toHaveCount(annotate ? 1 : 0);

      // A click inside the selection already there places a note: WebKit and
      // current Chrome clear that selection only after the click.
      await main.getByTestId('document-page').first().click({ position: { x: 24, y: 24 } });
      await expect(main.getByTestId('glass-pdf-note-composer')).toHaveCount(annotate ? 1 : 0);
      if (annotate) {
        // A drag that selects text places nothing.
        await main.getByTestId('glass-pdf-note-cancel').click();
        const span = await main.locator('.document-text-span').first().boundingBox();
        if (!span) throw new Error('text span has no box');
        await page.mouse.move(span.x + 2, span.y + span.height / 2);
        await page.mouse.down();
        await page.mouse.move(span.x + span.width - 2, span.y + span.height / 2, { steps: 5 });
        await page.mouse.up();
        await expect(main.getByTestId('glass-pdf-highlight-selection')).toHaveCount(1);
        await expect(main.getByTestId('glass-pdf-note-composer')).toHaveCount(0);
      }
      if (modify) {
        await main.getByTestId('glass-pdf-text-tool').click();
        await main.getByTestId('document-page').first().click({ position: { x: 24, y: 24 } });
        await expect(main.getByTestId('glass-pdf-text-composer')).toBeVisible();
      }
    });
  }

  const pdfIdOf = (call: { args: Record<string, unknown> }) =>
    (call.args.request as { pdf_id?: string } | undefined)?.pdf_id;

  test('a refused call whose bytes still hash the same reloads the handle instead of stranding the reader', async ({
    page,
  }) => {
    await installTauriMock(page, { defaults: PDF_IMPORT_DEFAULTS });
    const main = await openImportedPdf(page);

    // The refused handle is closed and a fresh one takes over every page call.
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        const refused = calls.find((call) => call.cmd === 'glass_pdf_render_page');
        if (!refused) return null;
        const refusedId = pdfIdOf(refused);
        const later = calls
          .filter((call) => call.cmd === 'glass_pdf_render_page' && pdfIdOf(call) !== refusedId)
          .map(pdfIdOf);
        const closed = calls
          .filter((call) => call.cmd === 'glass_pdf_close')
          .map(pdfIdOf)
          .includes(refusedId);
        return { closed, laterHandles: new Set(later).size };
      })
      .toEqual({ closed: true, laterHandles: 1 });
    await expect(main.getByRole('button', { name: 'Page 1' })).toBeVisible();
    // No banner for a change that was not one, and no dead handle behind it.
    await expect(main.getByText(/changed outside GlassWork/)).toHaveCount(0);
    await expect(main.getByRole('button', { name: 'Reload' })).toHaveCount(0);
    // A status tick after the recovery finds nothing to do.
    const opensBefore = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_pdf_open').length;
    await page.evaluate(() => window.dispatchEvent(new Event('focus')));
    await expect
      .poll(async () =>
        (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_pdf_file_status').length
      )
      .toBeGreaterThan(0);
    await page.waitForTimeout(200);
    expect((await getTauriCalls(page)).filter((call) => call.cmd === 'glass_pdf_open')).toHaveLength(opensBefore);
    await expect(main.getByRole('button', { name: 'Reload' })).toHaveCount(0);
  });

  test('a real external change keeps the Reload banner through the status poll', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...PDF_IMPORT_DEFAULTS,
        glass_pdf_file_status: ({ request }: { request?: unknown }) => ({
          status: 'changed',
          current_revision: {
            ...((request as { expected_revision?: Record<string, unknown> } | undefined)?.expected_revision ?? {}),
            content_hash: 'mock-pdf-v2',
          },
        }),
      },
    });
    const main = await openImportedPdf(page);

    const banner = main.getByText(
      'The source file changed outside GlassWork. Reload to view the external version.'
    );
    const reload = main.getByRole('button', { name: 'Reload' });
    await expect(banner).toBeVisible();
    await expect(reload).toBeVisible();
    const opensBefore = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_pdf_open').length;

    // The poll agrees the file changed: the banner stays and nothing reloads
    // on its own — the user decides when to view the external version.
    await page.evaluate(() => window.dispatchEvent(new Event('focus')));
    await expect
      .poll(async () =>
        (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_pdf_file_status').length
      )
      .toBeGreaterThan(0);
    await page.waitForTimeout(200);
    await expect(reload).toBeVisible();
    expect((await getTauriCalls(page)).filter((call) => call.cmd === 'glass_pdf_open')).toHaveLength(opensBefore);

    await reload.click();
    await expect
      .poll(async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_pdf_open').length)
      .toBe(opensBefore + 1);
    await expect(main.getByRole('button', { name: 'Page 1' })).toBeVisible();
  });

  test('the Add Sources picker offers the files Workbench opens', async ({ page }) => {
    await installTauriMock(page, { defaults: PROJECT_DEFAULTS });
    const main = await openWorkbench(page);
    await main.getByRole('button', { name: /Add Sources/i }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Upload files' }).click();

    await expect.poll(async () => (await getTauriCalls(page)).some((call) => call.cmd === 'plugin:dialog|open')).toBe(true);
    const picker = (await getTauriCalls(page)).find((call) => call.cmd === 'plugin:dialog|open');
    const filters = (picker?.args as { options?: { filters?: Array<{ name: string; extensions: string[] }> } }).options?.filters;
    // Grounded Research's list hid PPTX, XLSM and DOC and offered TXT and MD.
    expect(filters?.[0]?.name).toBe('Workbench files');
    expect(filters?.[0]?.extensions).toEqual(expect.arrayContaining(['pptx', 'xlsm', 'doc']));
    expect(filters?.[0]?.extensions).not.toContain('txt');
  });

  for (const [format, failure, diagnostic] of [
    ['XLSX', 'Could not create spreadsheet model database: Could not read spreadsheet package: invalid Zip archive: Could not find EOCD', 'GW-IMPORT-XLSX-ZIP-END'],
    ['DOCX', 'Could not import document model: Could not read DOCX archive: invalid Zip archive: Could not find EOCD', 'GW-IMPORT-DOCX-ZIP-END'],
    ['PDF', 'Could not open PDF in Workbench: Could not open PDF with pdfium: PdfiumLibraryInternalError( FormatError, )', 'GW-IMPORT-PDF-FORMAT'],
  ]) {
    test(`invalid ${format} import gives repair guidance and opens a new picker`, async ({ page }) => {
      await page.addInitScript((value) => { (window as any).__INVALID_IMPORT_ERROR__ = value; }, failure);
      await installTauriMock(page, { defaults: {
        ...PROJECT_DEFAULTS,
        artifact_mode_import: () => { throw new Error((window as any).__INVALID_IMPORT_ERROR__); },
      } });
      const main = await openWorkbench(page);
      await main.getByRole('button', { name: /Add Sources/i }).click();
      const dialog = page.getByRole('dialog');
      await dialog.getByRole('button', { name: 'Upload files' }).click();
      await expect(dialog).toContainText(`saving a new ${format} copy`);
      await expect(dialog).not.toContainText('EOCD');
      await expect(dialog).not.toContainText('PdfiumLibraryInternalError');
      await expect(dialog.getByRole('button', { name: 'Retry import' })).toHaveCount(0);
      await dialog.getByText('Import details', { exact: true }).click();
      await expect(dialog).toContainText(diagnostic);
      await mockTauriCommand(page, 'plugin:dialog|open', () => null);
      await dialog.getByRole('button', { name: 'Choose another file' }).click();
      await expect.poll(async () => (await getTauriCalls(page)).filter(c => c.cmd === 'plugin:dialog|open').length).toBe(2);
      await expect(dialog).toContainText(`saving a new ${format} copy`);
      expect((await getTauriCalls(page)).filter(c => c.cmd === 'artifact_mode_import')).toHaveLength(1);
      await mockTauriCommand(page, 'plugin:dialog|open', () => ['/tmp/synthetic-replacement.xlsx']);
      await dialog.getByRole('button', { name: 'Choose another file' }).click();
      await expect.poll(async () => (await getTauriCalls(page)).filter(c => c.cmd === 'artifact_mode_import').length).toBe(2);
      await expect(dialog).not.toContainText('/tmp/');
      await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
      await expect(dialog).toHaveCount(0);
    });
  }

  test('a failed Workbench import retries the same selected file without reopening the picker', async ({
    page,
  }) => {
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        artifact_mode_import: ({ request }) => {
          const attempt = Number((window as any).__WORKBENCH_IMPORT_ATTEMPT__ ?? 0) + 1;
          (window as any).__WORKBENCH_IMPORT_ATTEMPT__ = attempt;
          if (attempt === 1) throw new Error('Workbook package was temporarily unavailable.');
          const path =
            (request as { path?: string } | undefined)?.path ?? '/tmp/mock-source.xlsx';
          return {
            kind: 'spreadsheet',
            path,
            title: 'mock-source.xlsx',
            format: 'xlsx',
            summary: 'Imported mock-source.xlsx.',
            textPreview: '',
            spreadsheet: {
              modelId: 'retry-model',
              snapshotId: 'retry-model-snapshot',
              duckdbPath: '/tmp/retry-model.duckdb',
              sheets: [{ name: 'Sheet1', rows: [['Recovered']], formulas: {} }],
            },
            document: null,
            slides: null,
          };
        },
      },
    });
    const main = await openWorkbench(page);

    await main.getByRole('button', { name: /Add Sources/i }).click();
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('button', { name: 'Upload files' }).click();
    await expect(dialog).toContainText('Could not add this source. Try selecting it again, or check that it opens in its original app.');
    await expect(dialog).not.toContainText('Workbook package was temporarily unavailable.');
    await dialog.getByRole('button', { name: 'Retry import' }).click();
    await expect(dialog).toHaveCount(0);

    const calls = await getTauriCalls(page);
    expect(calls.filter((call) => call.cmd === 'artifact_mode_import')).toHaveLength(2);
    expect(
      calls.filter((call) => call.cmd === 'plugin:dialog|open')
    ).toHaveLength(1);
  });

  for (const [error, expected] of [
    ['Could not create spreadsheet model database: GW-IMPORT-XLSX-MISSING-WORKBOOK: The package is missing xl/workbook.xml.', 'This spreadsheet is missing its main workbook part.'],
    ['No such file or directory', 'The file or folder was not found.'],
  ]) {
    test(`withholds namespace repair when the import reports "${expected}"`, async ({ page }) => {
      await page.addInitScript((value) => { (window as any).__INVALID_IMPORT_ERROR__ = value; }, error);
      await installTauriMock(page, { defaults: {
        ...PROJECT_DEFAULTS,
        'plugin:dialog|open': () => ['/tmp/incomplete.xlsx'],
        artifact_mode_import: () => { throw new Error((window as any).__INVALID_IMPORT_ERROR__); },
      } });
      const main = await openWorkbench(page);
      await main.getByRole('button', { name: /Add Sources/i }).click();
      const dialog = page.getByRole('dialog');
      await dialog.getByRole('button', { name: 'Upload files' }).click();
      await expect(dialog).toContainText(expected);
      await expect(dialog.getByRole('button', { name: 'Recover a copy' })).toHaveCount(0);
    });
  }

  test('explicit workbook recovery saves a copy without automatically importing it', async ({ page }) => {
    await installTauriMock(page, { defaults: {
      ...PROJECT_DEFAULTS,
      'plugin:dialog|open': () => ['/tmp/synthetic-legacy.xlsx'],
      artifact_mode_import: () => { throw new Error('Synthetic unbound workbook relationship prefix.'); },
      workbook_recover_copy: () => ({ path: '/tmp/mock-source-recovered.xlsx', changedParts: ['xl/workbook.xml'], sourceSha256: 'a'.repeat(64), disclosure: 'Synthetic recovery receipt', durabilityUncertain: false }),
    } });
    const main = await openWorkbench(page);
    await main.getByRole('button', { name: /Add Sources/i }).click();
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('button', { name: 'Upload files' }).click();
    await expect(dialog.getByRole('button', { name: 'Recover a copy', exact: true })).toBeVisible();
    expect((await getTauriCalls(page)).filter(c => c.cmd === 'workbook_recover_copy')).toHaveLength(0);
    await dialog.getByRole('button', { name: 'Recover a copy', exact: true }).click();
    await expect(dialog.getByRole('status')).toContainText('The original was not changed.');
    await expect(dialog.getByRole('button', { name: 'Import recovered copy' })).toBeVisible();
    const calls = await getTauriCalls(page);
    expect(calls.filter(c => c.cmd === 'artifact_mode_import')).toHaveLength(1);
    expect(calls.filter(c => c.cmd === 'workbook_recover_copy')).toHaveLength(1);
    expect(calls.find(c => c.cmd === 'workbook_recover_copy')?.args).toEqual({ request: { path: '/tmp/synthetic-legacy.xlsx', confirmRecovery: true } });
    expect(calls.filter(c => c.cmd === 'plugin:dialog|open')).toHaveLength(1);
    await expect(dialog.getByRole('status')).toContainText('compression and container metadata were rewritten');
  });

  for (const uncertain of [false, true]) {
    test(`recovery ${uncertain ? 'uncertain publication' : 'save cancellation'} does not offer automatic import`, async ({ page }) => {
      await installTauriMock(page, { defaults: {
        ...PROJECT_DEFAULTS,
        'plugin:dialog|open': () => ['/tmp/synthetic-legacy.xlsx'],
        artifact_mode_import: () => { throw new Error('Synthetic workbook failure.'); },
        workbook_recover_copy: uncertain
          ? () => ({ path: '/tmp/mock-source-recovered.xlsx', changedParts: ['xl/workbook.xml'], sourceSha256: 'a'.repeat(64), disclosure: 'Synthetic receipt', durabilityUncertain: true })
          : () => null,
      } });
      const main = await openWorkbench(page);
      await main.getByRole('button', { name: /Add Sources/i }).click();
      const dialog = page.getByRole('dialog');
      await dialog.getByRole('button', { name: 'Upload files' }).click();
      await dialog.getByRole('button', { name: 'Recover a copy', exact: true }).click();
      await expect(dialog.getByRole('status')).toContainText(uncertain ? 'was saved' : 'No recovery copy was saved');
      await expect(dialog.getByRole('button', { name: 'Import recovered copy' })).toHaveCount(0);
      const calls = await getTauriCalls(page);
      expect(calls.filter(c => c.cmd === 'artifact_mode_import')).toHaveLength(1);
      expect(calls.filter(c => c.cmd === 'workbook_recover_copy')).toHaveLength(1);
      expect(calls.find(c => c.cmd === 'workbook_recover_copy')?.args).toEqual({ request: { path: '/tmp/synthetic-legacy.xlsx', confirmRecovery: true } });
    });
  }

  test('cancels an in-flight Workbench import without closing the retryable dialog', async ({
    page,
  }) => {
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        artifact_mode_import: () =>
          new Promise((_resolve, reject) => {
            (window as any).__WORKBENCH_IMPORT_REJECT__ = reject;
          }),
        artifact_mode_import_cancel: () => {
          (window as any).__WORKBENCH_IMPORT_REJECT__?.(
            new Error('Workbench import cancelled.')
          );
          return null;
        },
      },
    });
    const main = await openWorkbench(page);

    await main.getByRole('button', { name: /Add Sources/i }).click();
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('button', { name: 'Upload files' }).click();
    await dialog.getByRole('button', { name: 'Cancel import' }).click();

    await expect(dialog).toContainText(
      'Cancellation requested. Some sources may already have been added; check your sources before retrying.'
    );
    await expect(dialog).not.toContainText('Import cancelled. The source file was not changed.');
    await expect(dialog.getByRole('button', { name: 'Retry import' })).toBeVisible();
    const calls = await getTauriCalls(page);
    expect(calls.filter((call) => call.cmd === 'artifact_mode_import')).toHaveLength(1);
    expect(calls.filter((call) => call.cmd === 'plugin:dialog|open')).toHaveLength(1);
    expect(
      calls.filter((call) => call.cmd === 'artifact_mode_import_cancel')
    ).toHaveLength(1);
  });

  test('renders and navigates a real paginated DOCX surface', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => [{
          id: 'workbench-docx-reader', projectId: 'cp1', kind: 'word', title: 'Quarterly memo',
          sourcePath: '/tmp/model-project/memo.docx',
          importModel: {
            format: 'docx', summary: 'Imported memo', textPreview: '', spreadsheet: null, slides: null,
            document: { paragraphs: ['This extracted model is not the rendered surface.'] },
          },
          createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z',
          currentVersionId: 'workbench-docx-reader:v1',
          versions: [{ id: 'workbench-docx-reader:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }],
          patches: [], comments: [], links: [], provenance: [], commands: [],
        }],
      },
    });
    const main = await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await main.getByTestId('workbench-home-session').filter({ hasText: 'Quarterly memo' }).click();

    const reader = main.getByTestId('glass-docx-reader');
    await expect(reader).toBeVisible();
    await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);
    await expect(reader.getByTestId('glass-docx-render-root').getByText('Board materials').first()).toBeVisible();
    await expect(reader.getByTestId('glass-docx-render-root').getByText('Confidential').first()).toBeVisible();
    await expect(reader.getByText('This extracted model is not the rendered surface.')).toHaveCount(0);
    await expect(reader.getByTestId('document-thumbnail')).toHaveCount(2);

    await reader.getByRole('textbox', { name: 'Search document' }).fill('cash generation');
    await reader.getByRole('textbox', { name: 'Search document' }).press('Enter');
    await expect(reader.locator('.glass-docx-anchor-highlight')).toContainText(
      'Cash generation remained strong.'
    );
    await expect(reader.getByRole('textbox', { name: 'Page number' })).toHaveValue('2');

    const renderedText = await reader.getByTestId('glass-docx-render-root').innerText();
    expect(renderedText).toContain('Quarterly performance improved.');
    expect(renderedText).toContain('Cash generation remained strong.');
    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'glass_docx_open')).toBeTruthy();
    expect(calls.some((call) => call.cmd === 'glass_docx_search')).toBeTruthy();
    expect(calls.some((call) => call.cmd === 'glass_docx_resolve_anchor')).toBeTruthy();
  });

  test('the DOCX reader follows the external-change lifecycle: banner, reload, open in Word', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => [{
          id: 'workbench-docx-lifecycle', projectId: 'cp1', kind: 'word', title: 'Quarterly memo',
          sourcePath: '/tmp/model-project/memo.docx',
          importModel: {
            format: 'docx', summary: 'Imported memo', textPreview: '', spreadsheet: null, slides: null,
            document: { paragraphs: [] },
          },
          createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z',
          currentVersionId: 'workbench-docx-lifecycle:v1',
          versions: [{ id: 'workbench-docx-lifecycle:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }],
          patches: [], comments: [], links: [], provenance: [], commands: [],
        }],
        // The file changes underneath the reader after it opened: the
        // status poll reports it, and the banner offers a reload.
        glass_docx_file_status: () => ({
          status: 'changed',
          current_revision: { byte_size: 2400, modified_millis: 2, content_hash: 'mock-docx-hash-2' },
        }),
      },
    });
    const main = await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await main.getByTestId('workbench-home-session').filter({ hasText: 'Quarterly memo' }).click();
    const reader = main.getByTestId('glass-docx-reader');
    await expect(reader).toBeVisible();
    await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);

    // The status check runs on window focus; the banner names the change.
    await page.evaluate(() => window.dispatchEvent(new Event('focus')));
    await expect(reader.getByText('The source file changed outside GlassWork', { exact: false })).toBeVisible();
    const opensBefore = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_open').length;
    await reader.getByRole('button', { name: 'Reload' }).click();
    await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);
    await expect.poll(async () =>
      (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_open').length
    ).toBeGreaterThan(opensBefore);

    // The File action asks the host for Word; the host falls back to the
    // default application when Word is unavailable.
    await reader.getByRole('tab', { name: 'File', exact: true }).click();
    await reader.getByRole('button', { name: 'Open in Microsoft Word' }).click();
    const externalCalls = (await getTauriCalls(page))
      .filter((call) => call.cmd === 'glass_docx_open_external')
      .map((call) => (call.args as { request?: { app?: string; path?: string } })?.request);
    expect(externalCalls).toEqual([
      { path: '/tmp/model-project/memo.docx', app: 'preferred' },
    ]);
    // A reader session never asks the backend to write.
    expect((await getTauriCalls(page)).some((call) =>
      call.cmd === 'docx_edit' || call.cmd === 'glass_docx_apply'
    )).toBe(false);
  });

  // A session promoted to `_v02` whose file was then deleted outside the app.
  // The reader must say the FILE is gone (not that rendering failed), prove an
  // earlier version is on disk before offering it, and move the whole session
  // — current version, title, tab — to the version it opens.
  test('a missing current version offers the surviving earlier version and moves the session to it', async ({ page }) => {
    // The only file the mock treats as absent: the promoted v2.
    await page.addInitScript(() => {
      (window as unknown as { __TAURI_MOCK_MISSING_FILES__: string[] })
        .__TAURI_MOCK_MISSING_FILES__ = ['/tmp/model-project/review_v02.docx'];
    });
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => [{
          id: 'workbench-docx-recovery', projectId: 'cp1', kind: 'word', title: 'review_v02.docx',
          sourcePath: '/tmp/model-project/review_v02.docx',
          importModel: {
            format: 'docx', summary: 'Accepted all by Reviewer', textPreview: '', spreadsheet: null, slides: null,
            document: { paragraphs: [] },
          },
          createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z',
          currentVersionId: 'workbench-docx-recovery:v2',
          versions: [
            {
              id: 'workbench-docx-recovery:v1', label: 'v1', createdAt: '2026-01-01T00:00:00Z',
              author: 'user', summary: 'Imported.', path: '/tmp/model-project/review.docx',
              title: 'review.docx', format: 'docx',
            },
            {
              id: 'workbench-docx-recovery:v2', label: 'v2 Current', createdAt: '2026-01-02T00:00:00Z',
              author: 'user', summary: 'Accepted all tracked changes by Reviewer.',
              path: '/tmp/model-project/review_v02.docx', title: 'review_v02.docx', format: 'docx',
            },
          ],
          patches: [], comments: [], links: [], provenance: [], commands: [],
        }],
        // Switching versions reimports the file it moves to; a docx model is
        // what keeps the reader mounted on the restored version.
        artifact_mode_import: ({ request }) => {
          const path = String((request as { path?: string } | undefined)?.path ?? '');
          return {
            kind: 'word', path, title: path.split('/').pop() ?? path, format: 'docx',
            summary: 'Imported review.docx.', textPreview: '',
            spreadsheet: null, document: { paragraphs: [] }, slides: null,
          };
        },
      },
    });
    const main = await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await main.getByTestId('workbench-home-session').filter({ hasText: 'review_v02.docx' }).click();

    // The dead end is named for what it is, by basename, and the action that
    // cannot work on a file that is not there is gone.
    const missing = main.getByTestId('glass-docx-missing-file');
    await expect(missing).toContainText('review_v02.docx is missing');
    await expect(main.getByRole('button', { name: 'Open in default app' })).toHaveCount(0);
    await expect(main.getByRole('button', { name: 'Retry' })).toBeVisible();

    // The surviving version is offered only after the host was asked whether
    // that file is on disk.
    const recover = missing.getByTestId('glass-docx-open-earlier-version');
    await expect(recover).toContainText('review.docx');
    expect((await getTauriCalls(page)).some((call) =>
      call.cmd === 'glass_docx_file_status'
      && (call.args as { request?: { path?: string } }).request?.path === '/tmp/model-project/review.docx'
    )).toBe(true);

    await recover.click();

    // The surviving version renders...
    const reader = main.getByTestId('glass-docx-reader');
    await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);
    await expect(main.getByTestId('glass-docx-missing-file')).toHaveCount(0);

    // ...and the session moved through the ordinary version-switch path.
    await expect.poll(async () =>
      (await getTauriCalls(page)).some((call) => call.cmd === 'workbench_upsert_session')
    ).toBe(true);
    const upsert = (await getTauriCalls(page)).find((call) => call.cmd === 'workbench_upsert_session');
    const upsertRequest = (upsert?.args as {
      request?: {
        session?: { sourcePath?: string; title?: string; currentVersionId?: string };
        eventType?: string;
        payload?: { path?: string; versionId?: string };
      };
    }).request;
    expect(upsertRequest?.eventType).toBe('workbench.version_selected');
    expect(upsertRequest?.session?.sourcePath).toBe('/tmp/model-project/review.docx');
    expect(upsertRequest?.session?.currentVersionId).toBe('workbench-docx-recovery:v1');
    expect(upsertRequest?.session?.title).toBe('review.docx');
    await expect(page.getByTestId('workbench-title-tab').first()).toContainText('review.docx');
  });

  // A dead end is acceptable when it is the truth. With every version's file
  // gone, the reader must say so rather than offer a button that would fail.
  test('a missing current version says so plainly when no other version is on disk', async ({ page }) => {
    await page.addInitScript(() => {
      (window as unknown as { __TAURI_MOCK_MISSING_FILES__: string[] })
        .__TAURI_MOCK_MISSING_FILES__ = [
          '/tmp/model-project/review.docx',
          '/tmp/model-project/review_v02.docx',
        ];
    });
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => [{
          id: 'workbench-docx-lost', projectId: 'cp1', kind: 'word', title: 'review_v02.docx',
          sourcePath: '/tmp/model-project/review_v02.docx',
          importModel: {
            format: 'docx', summary: 'Accepted all by Reviewer', textPreview: '', spreadsheet: null, slides: null,
            document: { paragraphs: [] },
          },
          createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z',
          currentVersionId: 'workbench-docx-lost:v2',
          versions: [
            {
              id: 'workbench-docx-lost:v1', label: 'v1', createdAt: '2026-01-01T00:00:00Z',
              author: 'user', summary: 'Imported.', path: '/tmp/model-project/review.docx',
              title: 'review.docx', format: 'docx',
            },
            {
              id: 'workbench-docx-lost:v2', label: 'v2 Current', createdAt: '2026-01-02T00:00:00Z',
              author: 'user', summary: 'Accepted all tracked changes by Reviewer.',
              path: '/tmp/model-project/review_v02.docx', title: 'review_v02.docx', format: 'docx',
            },
          ],
          patches: [], comments: [], links: [], provenance: [], commands: [],
        }],
      },
    });
    const main = await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await main.getByTestId('workbench-home-session').filter({ hasText: 'review_v02.docx' }).click();

    const missing = main.getByTestId('glass-docx-missing-file');
    await expect(missing).toContainText('review_v02.docx is missing');
    await expect(missing.getByTestId('glass-docx-missing-file-recovery'))
      .toHaveText('No other version of this document is on disk either.');
    await expect(missing.getByTestId('glass-docx-open-earlier-version')).toHaveCount(0);
    // Retry survives — a remounted drive brings the file back.
    await expect(missing.getByRole('button', { name: 'Retry' })).toBeVisible();
    // v1 was checked before the claim was made.
    expect((await getTauriCalls(page)).some((call) =>
      call.cmd === 'glass_docx_file_status'
      && (call.args as { request?: { path?: string } }).request?.path === '/tmp/model-project/review.docx'
    )).toBe(true);
  });

  // The PDF reader takes the same way out as the docx reader: the host
  // refuses the open as `missing` (typed, not a message), the reader proves
  // an earlier version is on disk before offering it, and opening it moves
  // the session through the ordinary version switch.
  test('a missing PDF version offers the surviving earlier version and moves the session to it', async ({ page }) => {
    await page.addInitScript(() => {
      (window as unknown as { __TAURI_MOCK_MISSING_FILES__: string[] })
        .__TAURI_MOCK_MISSING_FILES__ = ['/tmp/model-project/report_v02.pdf'];
    });
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => [{
          id: 'workbench-pdf-recovery', projectId: 'cp1', kind: 'word', title: 'report_v02.pdf',
          sourcePath: '/tmp/model-project/report_v02.pdf',
          importModel: {
            format: 'pdf', summary: 'Annotated report', textPreview: '', spreadsheet: null, slides: null, document: null,
          },
          createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z',
          currentVersionId: 'workbench-pdf-recovery:v2',
          versions: [
            {
              id: 'workbench-pdf-recovery:v1', label: 'v1', createdAt: '2026-01-01T00:00:00Z',
              author: 'user', summary: 'Imported.', path: '/tmp/model-project/report.pdf',
              title: 'report.pdf', format: 'pdf',
            },
            {
              id: 'workbench-pdf-recovery:v2', label: 'v2 Current', createdAt: '2026-01-02T00:00:00Z',
              author: 'user', summary: 'Added a sticky note.',
              path: '/tmp/model-project/report_v02.pdf', title: 'report_v02.pdf', format: 'pdf',
            },
          ],
          patches: [], comments: [], links: [], provenance: [], commands: [],
        }],
        artifact_mode_import: ({ request }) => {
          const path = String((request as { path?: string } | undefined)?.path ?? '');
          return {
            kind: 'word', path, title: path.split('/').pop() ?? path, format: 'pdf',
            summary: 'Imported report.pdf.', textPreview: '',
            spreadsheet: null, document: null, slides: null,
          };
        },
      },
    });
    const main = await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await main.getByTestId('workbench-home-session').filter({ hasText: 'report_v02.pdf' }).click();

    const missing = main.getByTestId('glass-pdf-missing-file');
    await expect(missing).toContainText('report_v02.pdf is missing');
    await expect(main.getByText('GlassWork could not open this document')).toHaveCount(0);
    await expect(main.getByRole('button', { name: 'Open in default app' })).toHaveCount(0);
    const recover = missing.getByTestId('glass-pdf-open-earlier-version');
    await expect(recover).toContainText('Open v1 · report.pdf');
    expect((await getTauriCalls(page)).some((call) =>
      call.cmd === 'glass_docx_file_status'
      && (call.args as { request?: { path?: string } }).request?.path === '/tmp/model-project/report.pdf'
    )).toBe(true);
    const checksBeforeRecovery = await fileStatusChecks(page);

    await recover.click();

    await expect(main.getByTestId('glass-pdf-reader')).toBeVisible();
    await expect(main.getByTestId('glass-pdf-missing-file')).toHaveCount(0);
    await expect.poll(async () =>
      (await getTauriCalls(page)).some((call) => call.cmd === 'workbench_upsert_session')
    ).toBe(true);
    const upsert = (await getTauriCalls(page)).find((call) => call.cmd === 'workbench_upsert_session');
    const upsertRequest = (upsert?.args as {
      request?: { session?: { sourcePath?: string; currentVersionId?: string }; eventType?: string };
    }).request;
    expect(upsertRequest?.eventType).toBe('workbench.version_selected');
    expect(upsertRequest?.session?.sourcePath).toBe('/tmp/model-project/report.pdf');
    expect(upsertRequest?.session?.currentVersionId).toBe('workbench-pdf-recovery:v1');
    // The refusal belongs to the path it was made for: the recovered file is
    // open, so no render may treat it as missing and probe for a version.
    expect(await fileStatusChecks(page)).toBe(checksBeforeRecovery);
  });

  // The deck reader, too: a gone `_v02` is a missing file with a way back to
  // v1, not a red error over an empty stage that never stops loading.
  test('a missing deck version offers the surviving earlier version and moves the session to it', async ({ page }) => {
    await page.addInitScript(() => {
      (window as unknown as { __TAURI_MOCK_MISSING_FILES__: string[] })
        .__TAURI_MOCK_MISSING_FILES__ = ['/tmp/model-project/board_v02.pptx'];
    });
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => [{
          id: 'workbench-deck-recovery', projectId: 'cp1', kind: 'slides', title: 'board_v02.pptx',
          sourcePath: '/tmp/model-project/board_v02.pptx',
          importModel: {
            format: 'pptx', summary: 'Edited deck', textPreview: '', spreadsheet: null, document: null,
            slides: { slides: [{ number: 1, title: 'Actual quarterly results', body: '' }] },
          },
          createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z',
          currentVersionId: 'workbench-deck-recovery:v2',
          versions: [
            {
              id: 'workbench-deck-recovery:v1', label: 'v1', createdAt: '2026-01-01T00:00:00Z',
              author: 'user', summary: 'Imported.', path: '/tmp/model-project/board.pptx',
              title: 'board.pptx', format: 'pptx',
            },
            {
              id: 'workbench-deck-recovery:v2', label: 'v2 Current', createdAt: '2026-01-02T00:00:00Z',
              author: 'user', summary: 'GlassSlides: set text',
              path: '/tmp/model-project/board_v02.pptx', title: 'board_v02.pptx', format: 'pptx',
            },
          ],
          patches: [], comments: [], links: [], provenance: [], commands: [],
        }],
        artifact_mode_import: ({ request }) => {
          const path = String((request as { path?: string } | undefined)?.path ?? '');
          return {
            kind: 'slides', path, title: path.split('/').pop() ?? path, format: 'pptx',
            summary: 'Imported board.pptx.', textPreview: '', spreadsheet: null, document: null,
            slides: { slides: [{ number: 1, title: 'Actual quarterly results', body: '' }] },
          };
        },
      },
    });
    const main = await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await main.getByTestId('workbench-home-session').filter({ hasText: 'board_v02.pptx' }).click();

    const missing = main.getByTestId('glass-slides-missing-file');
    await expect(missing).toContainText('board_v02.pptx is missing');
    await expect(main.getByTestId('glass-slides-reader')).toHaveCount(0);
    const recover = missing.getByTestId('glass-slides-open-earlier-version');
    await expect(recover).toContainText('Open v1 · board.pptx');
    expect((await getTauriCalls(page)).some((call) =>
      call.cmd === 'glass_docx_file_status'
      && (call.args as { request?: { path?: string } }).request?.path === '/tmp/model-project/board.pptx'
    )).toBe(true);
    const checksBeforeRecovery = await fileStatusChecks(page);

    await recover.click();

    await expect(main.getByTestId('glass-slides-shape').first()).toBeVisible();
    await expect(main.getByTestId('glass-slides-missing-file')).toHaveCount(0);
    await expect.poll(async () =>
      (await getTauriCalls(page)).some((call) => call.cmd === 'workbench_upsert_session')
    ).toBe(true);
    const upsert = (await getTauriCalls(page)).find((call) => call.cmd === 'workbench_upsert_session');
    const upsertRequest = (upsert?.args as {
      request?: { session?: { sourcePath?: string; currentVersionId?: string }; eventType?: string };
    }).request;
    expect(upsertRequest?.eventType).toBe('workbench.version_selected');
    expect(upsertRequest?.session?.sourcePath).toBe('/tmp/model-project/board.pptx');
    expect(upsertRequest?.session?.currentVersionId).toBe('workbench-deck-recovery:v1');
    // The refusal belongs to the path it was made for: the recovered file is
    // open, so no render may treat it as missing and probe for a version.
    expect(await fileStatusChecks(page)).toBe(checksBeforeRecovery);
  });

  // The reader's comment control compiles to the SAME transaction the agent's
  // docx_edit sends (the fixture pins the wire shape); the host writes a
  // _vNN sibling, the session moves to it, and the reader reopens that file.
  test('commenting on selected text applies the fixture transaction and moves the session to the new version', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => [{
          id: 'workbench-docx-comment', projectId: 'cp1', kind: 'word', title: 'Quarterly memo',
          sourcePath: '/tmp/model-project/memo.docx',
          importModel: {
            format: 'docx', summary: 'Imported memo', textPreview: '', spreadsheet: null, slides: null,
            document: { paragraphs: [] },
          },
          createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z',
          currentVersionId: 'workbench-docx-comment:v1',
          versions: [{ id: 'workbench-docx-comment:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }],
          patches: [], comments: [], links: [], provenance: [], commands: [],
        }],
      },
    });
    const main = await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await main.getByTestId('workbench-home-session').filter({ hasText: 'Quarterly memo' }).click();
    const reader = main.getByTestId('glass-docx-reader');
    await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);

    // Comment is on Insert and Review, not Home.
    await reader.getByRole('tab', { name: 'Review', exact: true }).click();
    const commentButton = reader.getByTestId('glass-docx-comment');
    await expect(commentButton).toBeDisabled();
    await expect(commentButton).toHaveAttribute('title', 'Select text in a paragraph to comment on it');

    // Select part of the rendered paragraph the descriptor knows as AAAA0003.
    await expect(reader.locator('[data-docx-paragraph-id="AAAA0003"]').first()).toBeVisible();
    await page.evaluate(() => {
      const paragraph = document.querySelector('[data-docx-paragraph-id="AAAA0003"]');
      if (!paragraph) throw new Error('paragraph AAAA0003 is not stamped');
      const walker = document.createTreeWalker(paragraph, NodeFilter.SHOW_TEXT);
      let node = walker.nextNode();
      while (node && !(node.textContent ?? '').trim()) node = walker.nextNode();
      if (!node) throw new Error('paragraph AAAA0003 has no text node');
      const range = document.createRange();
      range.setStart(node, 0);
      range.setEnd(node, Math.min(15, node.textContent?.length ?? 0));
      const selection = window.getSelection();
      selection?.removeAllRanges();
      selection?.addRange(range);
    });
    await expect(commentButton).toBeEnabled();
    await commentButton.click();
    const popover = page.getByTestId('glass-docx-comment-popover');
    await expect(popover).toBeVisible();
    await expect(popover.locator('blockquote')).toContainText('Cash generation');
    await popover.getByRole('textbox', { name: 'Comment text' }).fill('Check against the ledger.');
    await popover.getByRole('button', { name: 'Add comment' }).click();

    await expect.poll(async () =>
      (await getTauriCalls(page)).some((call) => call.cmd === 'glass_docx_apply')
    ).toBe(true);
    const applyCall = (await getTauriCalls(page)).find((call) => call.cmd === 'glass_docx_apply');
    const applyRequest = (applyCall?.args as { request?: { path?: string; transaction?: unknown } }).request;
    expect(applyRequest?.path).toBe('/tmp/model-project/memo.docx');
    expect(applyRequest?.transaction).toEqual(FACADE_TRANSACTIONS.comment_text_range);

    // The session moved to the written version with the applied
    // transaction (author stamped by the host) in its ledger row.
    await expect.poll(async () =>
      (await getTauriCalls(page)).some((call) => call.cmd === 'workbench_upsert_session')
    ).toBe(true);
    const upsert = (await getTauriCalls(page)).find((call) => call.cmd === 'workbench_upsert_session');
    const upsertRequest = (upsert?.args as {
      request?: {
        session?: { sourcePath?: string; title?: string };
        eventType?: string;
        payload?: {
          transaction?: unknown;
          receipt?: { base_revision_guarded?: boolean; verification?: { passed?: boolean } };
        };
      };
    }).request;
    expect(upsertRequest?.session?.sourcePath).toBe('/tmp/model-project/memo_v02.docx');
    expect(upsertRequest?.session?.title).toBe('memo_v02.docx');
    expect(upsertRequest?.eventType).toBe('workbench.docx_applied');
    // The row holds the wire (snake_case) transaction exactly as the command
    // returned it — the fixture entry with the host's stamps — because the
    // core refuses camelCase keys by name and the row must replay.
    expect(upsertRequest?.payload?.transaction).toEqual({
      ...FACADE_TRANSACTIONS.comment_text_range,
      author: 'mock-user',
      date: '2026-09-07T00:00:00Z',
    });
    expect(upsertRequest?.payload?.receipt?.base_revision_guarded).toBe(true);
    expect(upsertRequest?.payload?.receipt?.verification?.passed).toBe(true);

    // The reader reopened the new file, and the toast names it.
    await expect.poll(async () =>
      (await getTauriCalls(page)).some((call) =>
        call.cmd === 'glass_docx_open'
        && (call.args as { request?: { path?: string } }).request?.path === '/tmp/model-project/memo_v02.docx'
      )
    ).toBe(true);
    await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);
    await expect(page.getByText('Saved memo_v02.docx')).toBeVisible();
    await expect(popover).toHaveCount(0);
  });

  test('native table authoring validates cells and retries a failed ledger save without writing twice', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => [{
          id: 'workbench-docx-table', projectId: 'cp1', kind: 'word', title: 'Table report',
          sourcePath: '/tmp/model-project/memo.docx',
          importModel: {
            format: 'docx', summary: 'Imported memo', textPreview: '', spreadsheet: null, slides: null,
            document: { paragraphs: [] },
          },
          createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z',
          currentVersionId: 'workbench-docx-table:v1',
          versions: [{ id: 'workbench-docx-table:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }],
          patches: [], comments: [], links: [], provenance: [], commands: [],
        }],
      },
    });
    const main = await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await main.getByTestId('workbench-home-session').filter({ hasText: 'Table report' }).click();
    const reader = main.getByTestId('glass-docx-reader');
    await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);
    await reader.getByRole('tab', { name: 'Insert', exact: true }).click();
    await reader.getByTestId('glass-docx-insert-table').click();
    const cells = page.getByRole('textbox', { name: 'Table cells' });
    const insert = page.getByRole('button', { name: 'Insert table', exact: true }).last();
    await cells.fill('Metric\tValue\nRevenue');
    await insert.click();
    expect((await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_apply')).toHaveLength(0);
    await expect(cells).toBeVisible();

    await mockTauriCommand(page, 'workbench_upsert_session', () => { throw new Error('ledger temporarily unavailable'); });
    await cells.fill('Metric\tValue\nRevenue\t125');
    await insert.click();
    await expect(page.getByText('DOCX version could not be recorded', { exact: true })).toBeVisible();
    await expect(page.getByText('Saved memo_v02.docx', { exact: true })).toHaveCount(0);
    const applies = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_apply');
    expect(applies).toHaveLength(1);
    expect((applies[0]?.args as { request: { transaction: unknown } }).request.transaction).toEqual(FACADE_TRANSACTIONS.table);

    await mockTauriCommand(page, 'workbench_upsert_session', ({ request }) => (request as { session: unknown }).session);
    await insert.click();
    await expect(page.getByText('Saved memo_v02.docx', { exact: true })).toBeVisible();
    expect((await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_apply')).toHaveLength(1);
    await expect.poll(async () => (await getTauriCalls(page)).some((call) =>
      call.cmd === 'glass_docx_open'
      && (call.args as { request?: { path?: string } }).request?.path === '/tmp/model-project/memo_v02.docx'
    )).toBe(true);
    const commits = (await getTauriCalls(page)).filter((call) => call.cmd === 'workbench_upsert_session');
    expect((commits.at(-1)?.args as { request?: { eventType?: string; payload?: { transaction?: unknown } } }).request).toMatchObject({
      eventType: 'workbench.docx_applied',
      payload: { transaction: { ...FACADE_TRANSACTIONS.table, author: 'mock-user', date: '2026-09-07T00:00:00Z' } },
    });
  });

  test('accept all sends the fixture review transaction; a refused edit toasts and saves nothing', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => [{
          id: 'workbench-docx-review', projectId: 'cp1', kind: 'word', title: 'Quarterly memo',
          sourcePath: '/tmp/model-project/memo.docx',
          importModel: {
            format: 'docx', summary: 'Imported memo', textPreview: '', spreadsheet: null, slides: null,
            document: { paragraphs: [] },
          },
          createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z',
          currentVersionId: 'workbench-docx-review:v1',
          versions: [{ id: 'workbench-docx-review:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }],
          patches: [], comments: [], links: [], provenance: [], commands: [],
        }],
      },
    });
    const main = await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await main.getByTestId('workbench-home-session').filter({ hasText: 'Quarterly memo' }).click();
    const reader = main.getByTestId('glass-docx-reader');
    await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);
    await expect(reader.getByText('24 tracked changes')).toBeVisible();

    await reader.getByRole('tab', { name: 'Review', exact: true }).click();
    await reader.getByTestId('glass-docx-accept-all').click();
    await expect.poll(async () =>
      (await getTauriCalls(page)).some((call) => call.cmd === 'glass_docx_apply')
    ).toBe(true);
    const applyCall = (await getTauriCalls(page)).find((call) => call.cmd === 'glass_docx_apply');
    expect(
      (applyCall?.args as { request?: { transaction?: unknown } }).request?.transaction
    ).toEqual(FACADE_TRANSACTIONS.accept);
    await expect(page.getByText('Saved memo_v02.docx')).toBeVisible();
    await expect.poll(async () =>
      (await getTauriCalls(page)).filter((call) => call.cmd === 'workbench_upsert_session').length
    ).toBe(1);

    // The core refuses a stale revision with its own message; the reader
    // shows it verbatim and the session is not touched.
    await mockTauriCommand(page, 'glass_docx_apply', () => {
      throw new Error('transaction refused: it was composed against revision mock-docx-hash-2 (2400 bytes) but the document is revision other (2500 bytes). Inspect again and recompose.');
    });
    await expect(reader.getByTestId('glass-docx-reject-all')).toBeEnabled();
    await reader.getByTestId('glass-docx-reject-all').click();
    await expect(page.getByText('DOCX edit refused')).toBeVisible();
    await expect(page.getByText('transaction refused: it was composed against revision mock-docx-hash', { exact: false })).toBeVisible();
    const rejectCall = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_apply').at(-1);
    expect(
      (rejectCall?.args as { request?: { transaction?: unknown } }).request?.transaction
    ).toEqual({
      ...(FACADE_TRANSACTIONS.reject as object),
      // Composed against the version accept-all wrote, not the one it opened.
      base_revision: { byte_size: 2400, content_hash: 'mock-docx-hash-2' },
    });
    expect(
      (await getTauriCalls(page)).filter((call) => call.cmd === 'workbench_upsert_session')
    ).toHaveLength(1);
  });

  // A review the core PLANNED and rejected is not a crash: nothing was
  // written, the source is untouched, and `by_author` is a real next step.
  // The reader must show all three, without the part name or the XPath in
  // the headline.
  test('a refused accept-all says nothing was written and offers the by-author filter', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => [{
          id: 'workbench-docx-refusal', projectId: 'cp1', kind: 'word', title: 'Quarterly memo',
          sourcePath: '/tmp/model-project/memo.docx',
          importModel: {
            format: 'docx', summary: 'Imported memo', textPreview: '', spreadsheet: null, slides: null,
            document: { paragraphs: [] },
          },
          createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z',
          currentVersionId: 'workbench-docx-refusal:v1',
          versions: [{ id: 'workbench-docx-refusal:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }],
          patches: [], comments: [], links: [], provenance: [], commands: [],
        }],
      },
    });
    const main = await openWorkbench(page);
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await main.getByTestId('workbench-home-session').filter({ hasText: 'Quarterly memo' }).click();
    const reader = main.getByTestId('glass-docx-reader');
    await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);

    // review.docx's actual refusal: one deletion holds a comment reference,
    // so the whole document refuses. A narrowed review still applies.
    await mockTauriCommand(page, 'glass_docx_apply', ({ request }) => {
      const transaction = (request as { transaction: { edits: Array<{ by_author?: string | null }> } }).transaction;
      if (!transaction.edits[0]?.by_author) {
        throw new Error(
          'edit 1 of 1 (accept_changes): refused, 1 change(s) cannot be resolved: '
          + '[1] word/document.xml: w:del by Commenter (id 241, 2026-09-09T00:00:00Z) '
          + 'at w:document/w:body/w:p/w:del: dropping its content would remove comment '
          + 'reference 0; delete the comment in Word first'
        );
      }
      return {
        output_path: '/tmp/model-project/memo_v02.docx',
        revision: { byte_size: 2400, modified_millis: 2, content_hash: 'mock-docx-hash-2' },
        transaction: { ...transaction, author: 'mock-user', date: '2026-09-07T00:00:00Z' },
        receipt: {
          base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' },
          output_revision: { byte_size: 2400, content_hash: 'mock-docx-hash-2' },
          base_revision_guarded: true,
          steps: [{
            op: 'accept_changes', part: 'word/document.xml', anchor: null, tracked: false,
            warnings: [], verified: true, detail: 'mock: one author resolved',
            changes: { remaining: 12 },
          }],
          preservation: {
            parts_patched: ['word/document.xml'], parts_added: [], parts_removed: [],
            parts_copied: 9, untouched_parts_byte_identical: true, mismatched_parts: [],
          },
          verification: { reopened: true, structure: {}, checks_run: 1, checks_failed: [], passed: true },
        },
      };
    });

    await reader.getByRole('tab', { name: 'Review', exact: true }).click();
    await reader.getByTestId('glass-docx-accept-all').click();
    const refusal = reader.getByTestId('glass-docx-refusal');
    await expect(refusal).toBeVisible();
    // A refusal is not an error: no red error toast anywhere.
    await expect(page.getByText('DOCX edit refused')).toHaveCount(0);
    await expect(refusal).toContainText('Nothing was changed');
    await expect(refusal).toContainText('memo.docx is untouched');
    await expect(refusal).toContainText('1 of 24 tracked changes cannot be accepted here');
    await expect(refusal).toContainText('Commenter');
    await expect(refusal).toContainText('delete the comment in Word first');

    // The headline names no part the user cannot see and no XPath; the raw
    // core message stays available in the disclosure.
    const summary = await reader.getByTestId('glass-docx-refusal-summary').textContent() ?? '';
    expect(summary).not.toContain('word/document.xml');
    expect(summary).not.toContain('w:document/w:body');
    expect(await reader.getByTestId('glass-docx-refusal-raw').textContent()).toContain(
      'at w:document/w:body/w:p/w:del'
    );

    // Nothing was written, so the session was not moved or recorded.
    expect((await getTauriCalls(page)).filter((call) => call.cmd === 'workbench_upsert_session')).toHaveLength(0);

    // The next step is offered, not described — one button per author whose
    // changes are not the ones that refused.
    await expect(refusal.getByTestId('glass-docx-refusal-author')).toHaveText([
      'Accept all by Editor (1)',
      'Accept all by Reviewer (1)',
    ]);
    await refusal.getByRole('button', { name: 'Accept all by Reviewer (1)' }).click();

    const applied = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_apply').at(-1);
    expect((applied?.args as { request?: { transaction?: unknown } }).request?.transaction)
      .toEqual(FACADE_TRANSACTIONS.accept_by_author);
    await expect(page.getByText('Saved memo_v02.docx')).toBeVisible();
    await expect(reader.getByTestId('glass-docx-refusal')).toHaveCount(0);
  });

  test('mod+A selects only the active Word document or all slide thumbnails', async ({ page }) => {
    await forceWindowsModifier(page);
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => [
          {
            id: 'workbench-word-e2e', projectId: 'cp1', kind: 'word', title: 'Quarterly memo',
            sourcePath: '/tmp/model-project/memo.docx',
            importModel: {
              format: 'docx', summary: 'Imported memo', textPreview: 'Quarterly performance',
              spreadsheet: null, slides: null,
              document: { paragraphs: ['Quarterly performance improved.', 'Cash generation remained strong.'] },
            },
            createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z',
            currentVersionId: 'workbench-word-e2e:v1',
            versions: [{ id: 'workbench-word-e2e:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }],
            patches: [], comments: [], links: [], provenance: [], commands: [],
          },
          {
            id: 'workbench-slides-e2e', projectId: 'cp1', kind: 'slides', title: 'Board deck',
            sourcePath: '/tmp/model-project/board.pptx',
            importModel: {
              format: 'pptx', summary: 'Imported deck', textPreview: '', spreadsheet: null, document: null,
              slides: { slides: [
                { id: 'slide-1', title: 'Title' },
                { id: 'slide-2', title: 'Model drivers' },
                { id: 'slide-3', title: 'Revenue bridge' },
              ] },
            },
            createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-02T00:00:00Z',
            currentVersionId: 'workbench-slides-e2e:v1',
            versions: [{ id: 'workbench-slides-e2e:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }],
            patches: [], comments: [], links: [], provenance: [], commands: [],
          },
        ],
      },
    });
    const main = await openWorkbench(page);
    const rows = main.getByTestId('workbench-home-session');

    await rows.filter({ hasText: 'Quarterly memo' }).click();
    await page.locator('header').getByRole('button', { name: /^Workbench$/i }).focus();
    await page.keyboard.press('Control+a');
    expect(await page.evaluate(() => String(window.getSelection() ?? ''))).toContain(
      'Quarterly performance improved.'
    );

    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await main.getByTestId('workbench-home-session').filter({ hasText: 'Board deck' }).click();
    const thumbnails = main.getByTestId('workbench-slide-thumbnail');
    await expect(thumbnails).toHaveCount(3);
    await page.locator('header').getByRole('button', { name: /^Workbench$/i }).focus();
    await page.keyboard.press('Control+a');
    for (let index = 0; index < 3; index += 1) {
      await expect(thumbnails.nth(index)).toHaveAttribute('aria-selected', 'true');
    }
  });

  // A failed list is NOT an empty project: rendering the 'No Workbench
  // sessions yet.' empty state on error would tell the user their work is
  // gone. The error copy names the failure instead.
  test('a failing session list shows the load error, not the empty state', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        ...PROJECT_DEFAULTS,
        workbench_list_sessions: () => {
          throw new Error('database is locked');
        },
      },
    });
    const main = await openWorkbench(page);

    await expect(main.getByTestId('workbench-home')).toBeVisible();
    await expect(main.getByText('Could not load sessions.')).toBeVisible();
    await expect(main.getByText('No Workbench sessions yet.')).toHaveCount(0);
    await expect(main.getByTestId('workbench-home-session')).toHaveCount(0);
    // The import affordance stays usable despite the failed list.
    await expect(main.getByRole('button', { name: /Add Sources/i })).toBeVisible();
  });
});
