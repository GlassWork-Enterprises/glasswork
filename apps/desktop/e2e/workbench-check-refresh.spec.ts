import { expect, test, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock, mockTauriCommand, type CommandHandler } from './support/tauri-mock';
import type { SpreadsheetCheckRowWire } from '../src/lib/ipc/spreadsheet';

const MODEL_A = 'e2e-spreadsheet-model';
const MODEL_B = 'archive-model';

type ChecksWindow = Window & {
  __TAURI_INTERNALS__: { invoke(cmd: string, args: Record<string, unknown>): Promise<unknown> };
  __TAURI_MOCK_EMIT__(event: string, payload: unknown): void;
  __TAURI_MOCK_OVERRIDE__(cmd: string, handler: CommandHandler): void;
  pendingChecks: { modelId: string; resolve(rows: SpreadsheetCheckRowWire[]): void; reject(): void }[];
  heldSubscriptions: (() => void)[];
  rejectedSubscriptions: number;
  eventBridgeAvailable: boolean;
};

async function openTab(page: Page, id: string) {
  await page.locator(`[data-session-id="${id}"] [data-testid="workbench-title-tab"]`).click();
}

async function holdCheckReads(page: Page) {
  await page.evaluate(() => {
    const host = window as ChecksWindow;
    host.pendingChecks = [];
    host.__TAURI_MOCK_OVERRIDE__('spreadsheet_checks_list', ({ request }) => new Promise((resolve, reject) => {
      host.pendingChecks.push({ modelId: (request as { modelId: string }).modelId, resolve, reject });
    }));
  });
}

function readModels(page: Page) {
  return page.evaluate(() => (window as ChecksWindow).pendingChecks.map((read) => read.modelId));
}

async function finishRead(page: Page, index: number, status: 'pass' | 'fail' | 'error') {
  await page.evaluate(({ index, status }) => {
    const read = (window as ChecksWindow).pendingChecks[index];
    if (status === 'error') read.reject();
    else read.resolve([{
      assertionId: read.modelId, label: read.modelId, formula: '=1=1', status, message: status,
    }]);
  }, { index, status });
}

async function emitBatches(page: Page, modelId: string, count = 1) {
  await page.evaluate(({ modelId, count }) => {
    for (let index = 0; index < count; index++) {
      (window as ChecksWindow).__TAURI_MOCK_EMIT__('spreadsheet_model:cells_updated', {
        modelId, actor: 'agent', sequence: index + 1, refetch: false,
        sheets: [], sheetNames: ['Sheet1'], columnWidths: [], rowHeights: [],
      });
    }
  }, { modelId, count });
}

test.beforeEach(async ({ page }) => {
  await bypassOnboarding(page);
  await installTauriMock(page, {
    defaults: {
      workbench_list_sessions: () => ['checks-a', 'checks-b'].map((id) => ({
        id, projectId: null, kind: 'spreadsheet', title: id, sourcePath: `/tmp/${id}.xlsx`,
        importModel: {
          format: 'xlsx', summary: '', textPreview: '',
          spreadsheet: {
            modelId: id === 'checks-a' ? 'e2e-spreadsheet-model' : 'archive-model',
            sheets: [{ name: 'Sheet1', rows: [], formulas: {} }],
          },
        },
        createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z',
        currentVersionId: `${id}:v1`,
        versions: [{ id: `${id}:v1`, label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: '' }],
        patches: [], comments: [], links: [], provenance: [], commands: [],
      })),
    },
  });
  await page.addInitScript(() => localStorage.setItem('glasswork.workbenchTabs', JSON.stringify({
    state: { tabIds: ['checks-a', 'checks-b'] }, version: 0,
  })));
  await page.goto('/');
});

test('hydrates checks after the cell listener is registered', async ({ page }) => {
  // Hold the native registrations themselves, so the event sent below is lost
  // to every pending listener. The initial read must still see its new verdict.
  await page.evaluate(() => {
    const host = window as ChecksWindow;
    host.heldSubscriptions = [];
    const invoke = host.__TAURI_INTERNALS__.invoke;
    host.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === 'plugin:event|listen' && args.event === 'spreadsheet_model:cells_updated') {
        await new Promise<void>((resolve) => host.heldSubscriptions.push(resolve));
      }
      return invoke(cmd, args);
    };
  });
  await openTab(page, 'checks-a');
  await expect.poll(() => page.evaluate(() => (window as ChecksWindow).heldSubscriptions.length)).toBeGreaterThan(0);
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'spreadsheet_checks_list')).toHaveLength(0);
  await mockTauriCommand(page, 'spreadsheet_checks_list', () => [{
    assertionId: 'reserve', label: 'Reserve', formula: '=1=0', status: 'fail', message: 'Reserve shortfall',
  }]);
  await emitBatches(page, MODEL_A);
  await page.evaluate(() => (window as ChecksWindow).heldSubscriptions.splice(0).forEach((resume) => resume()));
  await expect(page.getByTestId('verification-summary')).toHaveAttribute('title', /1 failed/);
});

test('recovers when the native event bridge initially refuses the listener', async ({ page }) => {
  await page.evaluate(() => {
    const host = window as ChecksWindow;
    host.rejectedSubscriptions = 0;
    host.eventBridgeAvailable = false;
    const invoke = host.__TAURI_INTERNALS__.invoke;
    host.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (!host.eventBridgeAvailable && cmd === 'plugin:event|listen' && args.event === 'spreadsheet_model:cells_updated') {
        host.rejectedSubscriptions++;
        throw new Error('Event bridge temporarily unavailable');
      }
      return invoke(cmd, args);
    };
  });
  await openTab(page, 'checks-a');
  await expect.poll(() => page.evaluate(() => (window as ChecksWindow).rejectedSubscriptions)).toBeGreaterThan(0);
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'spreadsheet_checks_list')).toHaveLength(0);
  await page.evaluate(() => { (window as ChecksWindow).eventBridgeAvailable = true; });
  await expect(page.getByTestId('verification-summary')).toHaveAttribute('title', /1 passed/);
});

test('a burst shares one trailing read and a failed read recovers on the next batch', async ({ page }) => {
  await openTab(page, 'checks-a');
  const summary = page.getByTestId('verification-summary');
  await expect(summary).toHaveAttribute('title', /1 passed/);
  await holdCheckReads(page);
  await emitBatches(page, MODEL_B);
  await emitBatches(page, MODEL_A, 20);
  expect(await readModels(page)).toEqual([MODEL_A]);
  await finishRead(page, 0, 'fail');
  await expect.poll(() => readModels(page)).toEqual([MODEL_A, MODEL_A]);
  await expect(summary).toHaveAttribute('title', /1 failed/);
  await finishRead(page, 1, 'pass');
  await expect(summary).toHaveAttribute('title', /1 passed/);
  await emitBatches(page, MODEL_A);
  await finishRead(page, 2, 'error');
  await expect(summary).toHaveCount(0);
  await emitBatches(page, MODEL_A);
  await finishRead(page, 3, 'pass');
  await expect(summary).toHaveAttribute('title', /1 passed/);
  expect(await readModels(page)).toEqual(Array(4).fill(MODEL_A));
});

test('changing workbooks clears the previous rows and edit form while a read is pending', async ({ page }) => {
  await openTab(page, 'checks-a');
  const summary = page.getByTestId('verification-summary');
  await summary.click();
  await page.getByRole('button', { name: 'Tie check', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Save check' })).toBeVisible();
  await holdCheckReads(page);
  await emitBatches(page, MODEL_A, 2);
  await openTab(page, 'checks-b');
  await expect.poll(() => readModels(page)).toEqual([MODEL_A, MODEL_B]);
  await expect(summary).toHaveCount(0);
  await finishRead(page, 1, 'fail');
  await finishRead(page, 0, 'pass');
  await expect(summary).toHaveAttribute('title', /1 failed/);
  await summary.click();
  await expect(page.getByRole('button', { name: 'Save check' })).toHaveCount(0);
  await page.getByRole('button', { name: `Remove check: ${MODEL_B}` }).click();
  await expect.poll(async () => (await getTauriCalls(page))
    .filter((call) => call.cmd === 'spreadsheet_apply_operations')
    .map((call) => call.args.request)).toEqual([expect.objectContaining({
    modelId: MODEL_B, operations: [{ type: 'remove_assertion', assertion_id: MODEL_B }],
  })]);
  // The old subscription had a trailing refresh queued before the switch.
  expect((await readModels(page)).filter((model) => model === MODEL_A)).toHaveLength(1);
});
