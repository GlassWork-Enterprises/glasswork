import { expect, test, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock, mockTauriCommand } from './support/tauri-mock';

// Save, the unsaved mark and the close question. The mock host tracks what
// each file holds the way the real one does: edits after its last write are
// unsaved. Handlers are serialized via toString() — inline literals only.

const NAME = 'Budget.xlsx';

function defaults() {
  return {
    list_projects: () => [
      {
        id: 'sp1',
        name: 'Save project',
        workingDirectory: '/tmp/save-project',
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
        id: 'save-e2e',
        projectId: 'sp1',
        kind: 'spreadsheet',
        title: 'Budget.xlsx',
        sourcePath: '/tmp/save-project/Budget.xlsx',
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
        updatedAt: '2026-01-02T00:00:00Z',
        currentVersionId: 'save-e2e:v1',
        versions: [
          {
            id: 'save-e2e:v1',
            label: 'v1 Current',
            createdAt: '2026-01-01T00:00:00Z',
            author: 'user',
            summary: 'Opened from project file.',
            path: '/tmp/save-project/Budget.xlsx',
          },
        ],
        patches: [],
        comments: [],
        links: [],
        provenance: [],
        commands: [],
      },
    ],
  };
}

async function openBudget(page: Page) {
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Save project/i }).click();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  const main = page.locator('main');
  await main.getByTestId('workbench-home-session').filter({ hasText: NAME }).click();
  await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText('101');
  return main;
}

const tab = (page: Page) => page.locator('header').getByTestId('workbench-title-tab');
const mark = (page: Page) => page.locator('header').getByTestId('workbench-tab-unsaved');
const question = (page: Page) => page.getByTestId('unsaved-close-dialog');
const closeTab = (page: Page) =>
  page.locator('header').getByRole('button', { name: `Close tab ${NAME}`, exact: true }).click();
const saves = async (page: Page) =>
  (await getTauriCalls(page))
    .filter((call) => call.cmd === 'artifact_mode_export')
    .map((call) => (call.args as { request: Record<string, unknown> }).request);

async function type(page: Page, ref: string, value: string, commit = true) {
  const main = page.locator('main');
  await main.locator(`[data-spreadsheet-cell="${ref}"]`).first().dblclick();
  await main.locator(`input[data-spreadsheet-cell="${ref}"]`).fill(value);
  if (commit) await page.keyboard.press('Enter');
}

test.describe('Saving a spreadsheet', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page, { defaults: defaults() });
  });

  test('Cmd/Ctrl+S writes the file, the entry being typed included', async ({ page }) => {
    await openBudget(page);
    await expect(mark(page)).toHaveCount(0);
    await type(page, 'B2', '777', false);
    // Playwright resolves ControlOrMeta on the host, which can differ
    // from the platform the emulated browser reports to GlassWork.
    const mac = await page.evaluate(async () => {
      const keyboard = '/src/lib/keyboard.ts';
      return (await import(/* @vite-ignore */ keyboard)).isMac;
    });
    await page.keyboard.press(mac ? 'Meta+s' : 'Control+s');

    await expect(page.getByText(`Saved ${NAME}`, { exact: true })).toBeVisible();
    expect(await saves(page)).toMatchObject([
      { saveInPlace: true, sourcePath: '/tmp/save-project/Budget.xlsx', format: 'xlsx' },
    ]);
    const order = (await getTauriCalls(page))
      .map((call) => call.cmd)
      .filter((cmd) => cmd === 'spreadsheet_apply_operations' || cmd === 'artifact_mode_export');
    expect(order).toEqual(['spreadsheet_apply_operations', 'artifact_mode_export']);
    await expect(page.locator('main [data-spreadsheet-cell="B2"]').first()).toHaveText('777');
    await expect(mark(page)).toHaveCount(0);
    await expect(tab(page)).toHaveText(NAME);
  });

  test('an edit marks the tab until the Save button is used', async ({ page }) => {
    const main = await openBudget(page);
    await type(page, 'B2', '5');
    await expect(mark(page)).toBeVisible();
    await main.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(mark(page)).toHaveCount(0);
  });

  test('closing an unsaved tab offers Save, Don’t save and Cancel', async ({ page }) => {
    await openBudget(page);
    await type(page, 'B2', '5');
    await expect(mark(page)).toBeVisible();

    await closeTab(page);
    await expect(question(page)).toContainText(`Save changes to “${NAME}”?`);
    await question(page).getByRole('button', { name: 'Cancel' }).click();
    await expect(question(page)).toHaveCount(0);
    await expect(tab(page)).toHaveCount(1);
    expect(await saves(page)).toHaveLength(0);

    await closeTab(page);
    await question(page).getByRole('button', { name: 'Don’t save' }).click();
    await expect(tab(page)).toHaveCount(0);
    expect(await saves(page)).toHaveLength(0);

    // The edits are still in GlassWork, and still not in the file.
    await page.locator('main').getByTestId('workbench-home-session').filter({ hasText: NAME }).click();
    await expect(page.locator('main [data-spreadsheet-cell="B2"]').first()).toHaveText('5');
    await expect(mark(page)).toBeVisible();
    await closeTab(page);
    await question(page).getByRole('button', { name: 'Save', exact: true }).click();
    await expect(tab(page)).toHaveCount(0);
    expect(await saves(page)).toHaveLength(1);
  });

  test('a saved tab closes without a question', async ({ page }) => {
    await openBudget(page);
    await closeTab(page);
    await expect(tab(page)).toHaveCount(0);
    await expect(question(page)).toHaveCount(0);
  });

  test('a save that fails keeps the tab and its mark', async ({ page }) => {
    await openBudget(page);
    await mockTauriCommand(page, 'artifact_mode_export', () => {
      throw new Error('The disk is full.');
    });
    await type(page, 'B2', '5');
    await expect(mark(page)).toBeVisible();
    await closeTab(page);
    await question(page).getByRole('button', { name: 'Save', exact: true }).click();
    await expect(page.getByText('Could not save the spreadsheet')).toBeVisible();
    await expect(tab(page)).toHaveCount(1);
    await expect(mark(page)).toBeVisible();
  });
});

test('mock Save preserves the workbook path for mixed case and macro files', async ({ page }) => {
  await installTauriMock(page);
  await page.goto('/');
  for (const sourcePath of ['/tmp/Budget.XLSX', '/tmp/Budget.Xlsm']) {
    const result = await page.evaluate(async (sourcePath) => {
      const host = (window as unknown as {
        __TAURI_INTERNALS__: { invoke: (name: string, args: unknown) => Promise<{path: string}> };
      }).__TAURI_INTERNALS__;
      return host.invoke('artifact_mode_export', {
        request: { kind: 'spreadsheet', sourcePath, saveInPlace: true, format: 'xlsx' },
      });
    }, sourcePath);
    expect(result.path).toBe(sourcePath);
  }
});
