import { test, expect, type Page } from '@playwright/test';
import { bypassOnboarding, installTauriMock, seededSpreadsheetCellValue } from './support/tauri-mock';

// Glass Box: every file a run saved stays reachable as a chip, whatever the
// run's outcome, live and after a reload, in the Workroom and in the
// Workbench dock. A continued run keeps the first run's chips and adds its
// own. The mock run below plays the host's part: it records the saved file
// the way the loop's file watch does and finishes the ledger run the way
// `end_run` does before the terminal event, so the reload reads what a real
// database would hold.

type Outcome = 'answered' | 'failed' | 'limit' | 'stopped';

const PROJECT = {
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
};

const WORKBOOK_SESSION = {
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
    { id: 'workbench-spreadsheet-e2e:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Opened from project file.' },
  ],
  patches: [],
  comments: [],
  links: [],
  provenance: [],
  commands: [],
};

/** Each send takes the next outcome and saved file from `__E2E_RUNS__`. The
 *  conversation ledger and the Workroom sessions persist in sessionStorage,
 *  as the SQLite database persists across an app restart. */
async function seed(page: Page, runs: Array<{ outcome: Outcome; path: string }>) {
  await bypassOnboarding(page);
  await page.addInitScript(({ runs, project, workbook }) => {
    (window as any).__E2E_PROJECT__ = project;
    (window as any).__E2E_WORKBOOK__ = workbook;
    const consumed = Number(sessionStorage.getItem('e2e-runs-consumed') ?? '0');
    (window as any).__E2E_RUNS__ = runs.slice(consumed);
    const saved = sessionStorage.getItem('e2e-conversation');
    if (saved) (window as any).__TAURI_MOCK_CONVERSATION__ = JSON.parse(saved);
  }, { runs, project: PROJECT, workbook: WORKBOOK_SESSION });
  await installTauriMock(page, {
    defaults: {
      list_projects: () => [(window as any).__E2E_PROJECT__],
      workbench_list_sessions: () => [(window as any).__E2E_WORKBOOK__],
      list_sessions: () => JSON.parse(sessionStorage.getItem('e2e-sessions') ?? '[]'),
      create_session: ({ request }) => {
        const sessions = JSON.parse(sessionStorage.getItem('e2e-sessions') ?? '[]');
        const session = {
          id: `workroom-chips-${sessions.length + 1}`,
          name: request?.name ?? 'Task',
          sessionType: request?.sessionType ?? 'chat',
          surface: request?.surface ?? 'workroom',
          workingDirectory: request?.workingDirectory ?? null,
          provider: request?.provider,
          providerPinned: Boolean(request?.providerPinned),
          status: 'idle',
          starred: false,
          projectId: request?.projectId ?? null,
          sortOrder: 0,
          pinned: false,
          createdAt: '2026-01-01T00:00:00.000Z',
          lastActivityAt: '2026-01-01T00:00:00.000Z',
        };
        sessionStorage.setItem('e2e-sessions', JSON.stringify([...sessions, session]));
        return session;
      },
      update_session: ({ session }) => {
        const sessions = JSON.parse(sessionStorage.getItem('e2e-sessions') ?? '[]');
        sessionStorage.setItem('e2e-sessions', JSON.stringify(
          sessions.map((entry: { id: string }) => (entry.id === (session as { id: string }).id ? session : entry)),
        ));
        return session;
      },
      agent_start: ({ sessionId, config }) => {
        const w = window as any;
        const run = w.__E2E_RUNS__.shift();
        sessionStorage.setItem('e2e-runs-consumed', String(Number(sessionStorage.getItem('e2e-runs-consumed') ?? '0') + 1));
        const runId = (config as { conversationRunId: string }).conversationRunId;
        w.__TAURI_MOCK_RECORD_ARTIFACT_VERSION__({ taskId: runId, sessionId, projectId: 'cp1', path: run.path });
        // The host finishes an unanswered ledger run before its terminal
        // event (`end_run`); finalize_run is first-writer-wins.
        const finish = (status: string, errorCode: string, errorMessage: string) => {
          const ledgerRun = w.__TAURI_MOCK_CONVERSATION_STATE__().runs[runId];
          if (!ledgerRun || ledgerRun.finishedAt) return;
          Object.assign(ledgerRun, { status, errorCode, errorMessage, finishedAt: new Date().toISOString(), durationMs: 5 });
        };
        w.__E2E_STOP__ = () => {
          finish('cancelled', 'user_stop', 'Run stopped by user');
          w.__TAURI_MOCK_EMIT__('agent:run_stopped', { sessionId, reason: 'user_stop', message: 'Run stopped by user' });
          w.__TAURI_MOCK_EMIT__('agent:error', { sessionId, error: 'SimpleLoop run failed: Run stopped by user' });
        };
        setTimeout(() => {
          w.__TAURI_MOCK_EMIT__('agent:turn_start', { sessionId, iteration: 1 });
          if (run.outcome === 'answered') {
            w.__TAURI_MOCK_EMIT__('agent:done', { sessionId, content: `Saved ${run.path.split('/').pop()}.` });
          } else if (run.outcome === 'failed') {
            finish('failed', 'run_failed', 'provider exploded');
            w.__TAURI_MOCK_EMIT__('agent:error', { sessionId, error: 'SimpleLoop run failed: OpenAI API error: provider exploded' });
          } else if (run.outcome === 'limit') {
            const message = 'The run reached its 30-turn limit before it finished. Send a follow-up in this thread to continue.';
            finish('failed', 'max_iterations', message);
            w.__TAURI_MOCK_EMIT__('agent:error', { sessionId, error: `SimpleLoop run failed: ${message}` });
          }
        }, 0);
        return null;
      },
      agent_stop: () => {
        setTimeout(() => (window as any).__E2E_STOP__?.(), 0);
        return null;
      },
    },
  });
}

async function reload(page: Page) {
  await page.evaluate(() => sessionStorage.setItem(
    'e2e-conversation',
    JSON.stringify((window as any).__TAURI_MOCK_CONVERSATION__),
  ));
  await page.reload();
}

const OUTCOMES: Outcome[] = ['answered', 'failed', 'limit', 'stopped'];

test.describe('Workroom saved-file chips', () => {
  async function openProject(page: Page) {
    await page.locator('aside').first().getByRole('button', { name: /Model project/i }).click();
  }

  async function send(page: Page, text: string, outcome: Outcome) {
    const main = page.locator('main');
    await main.getByRole('textbox', { name: /Ask anything/i }).fill(text);
    await main.getByRole('button', { name: /^Send$/i }).click();
    if (outcome === 'stopped') {
      const stop = main.locator('button[title="Stop"], button[data-instant-tooltip-title="Stop"]').first();
      await expect(stop).toBeVisible();
      await stop.click();
    }
    await expect(main.getByRole('button', { name: /^Send$/i })).toBeVisible();
  }

  for (const outcome of OUTCOMES) {
    test(`a run that ${outcome === 'limit' ? 'hits its turn limit' : outcome} keeps its chip, live and after a reload`, async ({ page }) => {
      await seed(page, [{ outcome, path: '/tmp/model-project/memo.docx' }]);
      await page.goto('/');
      await openProject(page);
      await send(page, 'Write the memo', outcome);
      const main = page.locator('main');
      const chip = main.getByTitle('Open /tmp/model-project/memo.docx', { exact: true });
      await expect(chip).toBeVisible();
      await expect(chip).toHaveCount(1);

      await reload(page);
      await expect(main.getByTestId('conversation-user-turn').getByText('Write the memo', { exact: true })).toBeVisible();
      await expect(chip).toBeVisible();
      await expect(chip).toHaveCount(1);
    });
  }

  test('a run that continues a failed run keeps both runs\' chips, live and after a reload', async ({ page }) => {
    await seed(page, [
      { outcome: 'failed', path: '/tmp/model-project/draft.docx' },
      { outcome: 'answered', path: '/tmp/model-project/final.docx' },
    ]);
    await page.goto('/');
    await openProject(page);
    await send(page, 'Write the memo', 'failed');
    await send(page, 'Continue', 'answered');
    const main = page.locator('main');
    const first = main.getByTitle('Open /tmp/model-project/draft.docx', { exact: true });
    const second = main.getByTitle('Open /tmp/model-project/final.docx', { exact: true });
    await expect(first).toHaveCount(1);
    await expect(second).toHaveCount(1);

    await reload(page);
    await expect(main.getByTestId('conversation-user-turn').getByText('Continue', { exact: true })).toBeVisible();
    await expect(first).toHaveCount(1);
    await expect(second).toHaveCount(1);
  });
});

test.describe('Workbench dock saved-file chips', () => {
  async function openWorkbook(page: Page) {
    await page.locator('aside').first().getByRole('button', { name: /Model project/i }).click();
    await page.getByRole('button', { name: /^Workbench$/i }).click();
    await expect(page.locator('main [data-spreadsheet-cell="A1"]')).toHaveText(seededSpreadsheetCellValue(1, 1));
    await page.getByRole('button', { name: 'Show conversation history' }).click();
  }

  async function send(page: Page, text: string, outcome: Outcome) {
    const main = page.locator('main');
    const composer = main.getByPlaceholder(/GlassWork can work natively in this document/i);
    await composer.fill(text);
    await composer.press('Enter');
    if (outcome === 'stopped') {
      const stop = main.getByRole('button', { name: 'Stop Workbench run' });
      await expect(stop).toBeVisible();
      await stop.click();
    }
    await expect(main.getByRole('button', { name: 'Send to Workbench' })).toBeVisible();
  }

  for (const outcome of OUTCOMES) {
    test(`a run that ${outcome === 'limit' ? 'hits its turn limit' : outcome} keeps its chip, live and after a reload`, async ({ page }) => {
      await seed(page, [{ outcome, path: '/tmp/model-project/memo_v02.docx' }]);
      await page.goto('/');
      await openWorkbook(page);
      await send(page, 'Write the memo', outcome);
      const transcript = page.locator('main').getByTestId('workmate-chat-transcript');
      const chip = transcript.getByTitle('Open /tmp/model-project/memo_v02.docx', { exact: true });
      await expect(chip).toBeVisible();
      await expect(chip).toHaveCount(1);

      // The app reopens on the Workbench surface it was showing.
      await reload(page);
      await expect(page.locator('main [data-spreadsheet-cell="A1"]')).toHaveText(seededSpreadsheetCellValue(1, 1));
    await page.getByRole('button', { name: 'Show conversation history' }).click();
      await expect(transcript.getByText('Write the memo', { exact: true })).toBeVisible();
      await expect(chip).toBeVisible();
      await expect(chip).toHaveCount(1);
    });
  }

  test('a run that continues a stopped run keeps both runs\' chips, live and after a reload', async ({ page }) => {
    await seed(page, [
      { outcome: 'stopped', path: '/tmp/model-project/memo_v02.docx' },
      { outcome: 'answered', path: '/tmp/model-project/memo_v03.docx' },
    ]);
    await page.goto('/');
    await openWorkbook(page);
    await send(page, 'Write the memo', 'stopped');
    await send(page, 'Continue', 'answered');
    const transcript = page.locator('main').getByTestId('workmate-chat-transcript');
    const first = transcript.getByTitle('Open /tmp/model-project/memo_v02.docx', { exact: true });
    const second = transcript.getByTitle('Open /tmp/model-project/memo_v03.docx', { exact: true });
    await expect(first).toHaveCount(1);
    await expect(second).toHaveCount(1);

    await reload(page);
    await expect(page.locator('main [data-spreadsheet-cell="A1"]')).toHaveText(seededSpreadsheetCellValue(1, 1));
    await page.getByRole('button', { name: 'Show conversation history' }).click();
    await expect(transcript.getByText('Continue', { exact: true })).toBeVisible();
    await expect(first).toHaveCount(1);
    await expect(second).toHaveCount(1);
  });
});
