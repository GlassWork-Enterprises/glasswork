import { test, expect, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

// A run belongs to the engine and goes on while the page reloads. The engine
// below keeps its record of live runs in sessionStorage, as the real one keeps
// it in the memory of a process the reload does not touch, and answers a card
// by the same rules: the first answer to a request id counts. The database
// persists the same way.

const PROJECT = {
  id: 'p1',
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

const session = (id: string, name: string) => ({
  id,
  name,
  sessionType: 'chat',
  surface: 'workroom',
  workingDirectory: null,
  provider: { type: 'openai', model: 'gpt-4o-mini', apiKeyId: 'openai' },
  status: 'idle',
  starred: false,
  projectId: 'p1',
  sortOrder: 0,
  pinned: false,
  createdAt: '2026-01-01T00:00:00.000Z',
  lastActivityAt: '2026-01-01T00:00:00.000Z',
});

/** Load the app over an engine and a database that outlive the page. Each
 *  name in `running` is a thread whose run was live before the page was. */
async function openApp(page: Page, running: string[] = []) {
  await bypassOnboarding(page);
  await page.addInitScript(
    ({ project, sessions }) => {
      const w = window as any;
      const stored = (key: string, initial: unknown) => ({
        read: () => JSON.parse(sessionStorage.getItem(key) ?? JSON.stringify(initial)),
        write: (value: unknown) => sessionStorage.setItem(key, JSON.stringify(value)),
      });
      const engine = stored('e2e-engine', { number: 0, runs: [], answered: [] });
      w.__E2E_PROJECT__ = project;
      w.__E2E_SESSIONS__ = stored('e2e-sessions', sessions);
      w.__ENGINE__ = {
        read: engine.read,
        /** `LiveRuns::change`: one number, one announcement. */
        change: (change: (record: any) => void, announce = true) => {
          const record = engine.read();
          change(record);
          record.number += 1;
          engine.write(record);
          if (announce) w.__TAURI_MOCK_EMIT__('agent:live_runs_changed', { number: record.number });
        },
      };
      const saved = sessionStorage.getItem('e2e-conversation');
      if (saved) {
        w.__TAURI_MOCK_CONVERSATION__ = JSON.parse(saved);
        return;
      }
      if (sessions.length === 0) return;
      const now = new Date(Date.now() - 30_000).toISOString();
      const database: any = {
        sequence: 100, threads: {}, messages: {}, runs: {}, outputs: {},
        sources: {}, citations: {}, events: {}, artifactVersions: [],
      };
      const runs = sessions.map(({ id, name }: { id: string; name: string }) => {
        const runId = `run-${id}`;
        const messageId = `question-${id}`;
        database.threads[id] = {
          id, projectId: project.id, title: name, mode: 'work', pinned: false, sortOrder: 0,
          createdAt: now, updatedAt: now, archivedAt: null, activeLeafMessageId: messageId, lastRunId: runId,
        };
        database.messages[id] = [{
          id: messageId, threadId: id, projectId: project.id, parentMessageId: null, role: 'user',
          mode: 'work', content: `Question for ${name}`, contentFormat: 'markdown', status: 'complete',
          source: 'user', createdAt: now, runId: null, retryOfMessageId: null, metadata: {},
        }];
        database.runs[runId] = {
          id: runId, threadId: id, projectId: project.id, userMessageId: messageId,
          assistantMessageId: null, mode: 'work', provider: 'openai', model: 'gpt-4o-mini',
          status: 'running', startedAt: now, finishedAt: null, durationMs: null, errorCode: null,
          errorMessage: null, retryOfRunId: null, contextSnapshotId: null, metadata: {},
        };
        return {
          sessionId: id, threadId: id, runId, surface: 'workroom', mode: 'work',
          startedAt: Date.parse(now), state: 'working', pendingApproval: null,
        };
      });
      w.__TAURI_MOCK_CONVERSATION__ = database;
      engine.write({ number: runs.length, runs, answered: [] });
    },
    { project: PROJECT, sessions: running.map((name) => session(`thread-${name}`, name)) }
  );
  await installTauriMock(page, {
    defaults: {
      list_projects: () => [(window as any).__E2E_PROJECT__],
      list_sessions: () => (window as any).__E2E_SESSIONS__.read(),
      create_session: ({ request }) => {
        const sessions = (window as any).__E2E_SESSIONS__.read();
        const created = {
          id: `thread-${sessions.length + 1}`,
          name: request?.name ?? 'Task',
          sessionType: request?.sessionType ?? 'chat',
          surface: request?.surface ?? 'workroom',
          workingDirectory: request?.workingDirectory ?? null,
          provider: request?.provider,
          status: 'idle',
          starred: false,
          projectId: request?.projectId ?? null,
          sortOrder: 0,
          pinned: false,
          createdAt: '2026-01-01T00:00:00.000Z',
          lastActivityAt: '2026-01-01T00:00:00.000Z',
        };
        (window as any).__E2E_SESSIONS__.write([...sessions, created]);
        return created;
      },
      agent_start: ({ sessionId, config }) => {
        const { conversationThreadId, conversationRunId } = config as Record<string, string>;
        (window as any).__ENGINE__.change((record: any) =>
          record.runs.push({
            sessionId, threadId: conversationThreadId, runId: conversationRunId, surface: 'workroom',
            mode: 'work', startedAt: Date.now(), state: 'working', pendingApproval: null,
          })
        );
        return null;
      },
      agent_live_runs: () => {
        const { number, runs } = (window as any).__ENGINE__.read();
        return { number, runs };
      },
      agent_approve: ({ sessionId, requestId, approved }) => {
        const engine = (window as any).__ENGINE__;
        const { runs, answered } = engine.read();
        if (answered.some((answer: any) => answer.requestId === requestId)) {
          throw new Error('This approval was already answered. The first answer counts.');
        }
        const run = runs.find((entry: any) => entry.sessionId === sessionId);
        if (run?.pendingApproval?.requestId !== requestId) {
          throw new Error('No run waits for this approval any more, so nothing was approved.');
        }
        const { toolName } = run.pendingApproval;
        engine.change((record: any) => {
          record.answered.push({ requestId, approved });
          const waiting = record.runs.find((entry: any) => entry.sessionId === sessionId);
          Object.assign(waiting, { state: 'working', pendingApproval: null });
        });
        (window as any).__TAURI_MOCK_EMIT__('agent:approval_resolved', { sessionId, toolName, approved });
        return null;
      },
    },
  });
  await page.goto('/');
  const project = page.locator('aside').first().getByRole('button', { name: /Model project/i });
  await project.click();
}

/** What the page does not keep, the reload must not lose: only the engine and
 *  the database survive it. */
async function reload(page: Page, meanwhile?: () => Promise<void>) {
  await page.evaluate(() =>
    sessionStorage.setItem(
      'e2e-conversation',
      JSON.stringify((window as any).__TAURI_MOCK_CONVERSATION_STATE__())
    )
  );
  await meanwhile?.();
  await page.reload();
}

/** The engine asks for approval. `heard: false` is a page that is gone, which
 *  no event reaches. */
async function ask(page: Page, sessionId: string, requestId: string, heard = true) {
  await page.evaluate(
    ({ sessionId, requestId, heard }) => {
      const w = window as any;
      const card = {
        requestId,
        toolName: 'shell',
        toolInput: { command: `echo ${requestId}` },
        sideEffects: 'Runs a command',
        category: 'destructive',
        reason: 'Every shell command asks first.',
      };
      w.__ENGINE__.change((record: any) => {
        const run = record.runs.find((entry: any) => entry.sessionId === sessionId);
        Object.assign(run, { state: 'waiting_for_approval', pendingApproval: card });
      }, heard);
      if (heard) w.__TAURI_MOCK_EMIT__('agent:approval_needed', { sessionId, ...card });
    },
    { sessionId, requestId, heard }
  );
}

/** The engine answers, saves the answer, says so and drops the run, in the
 *  order of `end_run` and `RunRegistration::release`. */
async function finish(page: Page, sessionId: string, answer: string, heard = true) {
  await page.evaluate(
    async ({ sessionId, answer, heard }) => {
      const w = window as any;
      const run = w.__ENGINE__.read().runs.find((entry: any) => entry.sessionId === sessionId);
      const { message } = await w.__TAURI_INTERNALS__.invoke('conversation_finalize_run', {
        request: { runId: run.runId, status: 'complete', message: { content: answer } },
      });
      if (heard) {
        w.__TAURI_MOCK_EMIT__('agent:done', { sessionId, content: answer, assistantMessageId: message.id });
      } else {
        sessionStorage.setItem('e2e-conversation', JSON.stringify(w.__TAURI_MOCK_CONVERSATION_STATE__()));
      }
      w.__ENGINE__.change((record: any) => {
        record.runs = record.runs.filter((entry: any) => entry.sessionId !== sessionId);
      }, heard);
    },
    { sessionId, answer, heard }
  );
}

const answered = (page: Page) =>
  page.evaluate(() => (window as any).__ENGINE__.read().answered);
const main = (page: Page) => page.locator('main');
const card = (page: Page) => main(page).getByTestId('workroom-approval-prompt');
const working = (page: Page) => main(page).getByText(/Working for/i);
const thread = (page: Page, name: string) => page.getByTestId(`workroom-thread-thread-${name}`);

async function send(page: Page, text: string) {
  await main(page).getByRole('textbox', { name: /Ask anything/i }).fill(text);
  await main(page).getByRole('button', { name: /^Send$/i }).click();
  await expect
    .poll(async () => (await getTauriCalls(page)).some((call) => call.cmd === 'agent_start'))
    .toBe(true);
}

test('a run goes on over a reload: its lane comes back and its answer lands once', async ({ page }) => {
  await openApp(page);
  await send(page, 'Build the model');
  await expect(working(page).first()).toBeVisible();

  await reload(page);
  await expect(working(page).first()).toBeVisible();
  await expect(
    main(page).getByTestId('conversation-user-turn').getByText('Build the model', { exact: true })
  ).toHaveCount(1);
  await expect(
    page.locator('aside').first().getByRole('button', { name: /Build the model.*Working/i })
  ).toBeVisible();

  await finish(page, 'thread-1', 'The model is built.');
  await expect(main(page).getByText('The model is built.', { exact: true })).toHaveCount(1);
  await expect(working(page)).toHaveCount(0);
  await expect(main(page).getByRole('button', { name: /^Send$/i })).toBeVisible();

  // Nor does the next load bring any of it back.
  await reload(page);
  await expect(main(page).getByText('The model is built.', { exact: true })).toHaveCount(1);
  await expect(working(page)).toHaveCount(0);
});

for (const [when, asks] of [
  ['that was on screen', async (page: Page) => {
    await ask(page, 'thread-1', 'request-1');
    await expect(card(page)).toBeVisible();
    await reload(page);
  }],
  ['asked while no page listened', async (page: Page) => {
    await reload(page, () => ask(page, 'thread-1', 'request-1', false));
  }],
] as const) {
  test(`the card ${when} comes back after a reload, and Approve works once`, async ({ page }, testInfo) => {
    await openApp(page);
    await send(page, 'Build the model');
    await asks(page);

    await expect(card(page)).toContainText('Approval needed: shell');
    await expect(card(page)).toContainText('echo request-1');
    await expect(card(page).getByTestId('workroom-approval-prompt-reason')).toHaveText(
      'Why it asks: Every shell command asks first.'
    );
    await page.screenshot({ path: testInfo.outputPath('card-after-reload.png') });
    await card(page).getByRole('button', { name: 'Approve' }).click();
    await expect(card(page)).toHaveCount(0);
    expect(await answered(page)).toEqual([{ requestId: 'request-1', approved: true }]);

    // A second answer to the same card is refused and changes nothing.
    const second = await page.evaluate(() =>
      (window as any).__TAURI_INTERNALS__
        .invoke('agent_approve', { sessionId: 'thread-1', requestId: 'request-1', approved: false })
        .then(() => 'taken', (error: Error) => error.message)
    );
    expect(second).toContain('already answered');
    expect(await answered(page)).toEqual([{ requestId: 'request-1', approved: true }]);
    await expect(working(page).first()).toBeVisible();
  });
}

test('a run that ends during the reload leaves no lane', async ({ page }) => {
  await openApp(page);
  await send(page, 'Build the model');
  await ask(page, 'thread-1', 'request-1');
  await expect(card(page)).toBeVisible();
  await reload(page, () => finish(page, 'thread-1', 'The model is built.', false));

  await expect(main(page).getByText('The model is built.', { exact: true })).toHaveCount(1);
  await expect(working(page)).toHaveCount(0);
  await expect(card(page)).toHaveCount(0);
  await expect(thread(page, '1').getByLabel('Working')).toHaveCount(0);
  await expect(main(page).getByRole('button', { name: /^Send$/i })).toBeVisible();
});

test('a run whose end no event told still leaves its lane and shows its answer', async ({ page }) => {
  await openApp(page);
  await send(page, 'Build the model');
  await reload(page);
  await expect(working(page).first()).toBeVisible();

  await finish(page, 'thread-1', 'The model is built.', false);
  await page.evaluate(() => (window as any).__ENGINE__.change(() => undefined));
  await expect(main(page).getByText('The model is built.', { exact: true })).toHaveCount(1);
  await expect(working(page)).toHaveCount(0);
});

test('three runs at once keep their own cards over a reload', async ({ page }) => {
  const names = ['alpha', 'beta', 'gamma'];
  await openApp(page, names);
  for (const name of names) await ask(page, `thread-${name}`, `for-${name}`);
  await reload(page);

  for (const name of names) {
    await expect(thread(page, name).getByLabel('Working')).toBeVisible();
    await thread(page, name).click();
    await expect(main(page).getByText(`Question for ${name}`, { exact: true })).toBeVisible();
    await expect(card(page)).toHaveCount(1);
    await expect(card(page)).toContainText(`echo for-${name}`);
  }
  await thread(page, 'beta').click();
  await card(page).getByRole('button', { name: 'Deny' }).click();
  await expect(card(page)).toHaveCount(0);
  expect(await answered(page)).toEqual([{ requestId: 'for-beta', approved: false }]);
  for (const name of ['alpha', 'gamma']) {
    await thread(page, name).click();
    await expect(card(page)).toContainText(`echo for-${name}`);
  }
});
