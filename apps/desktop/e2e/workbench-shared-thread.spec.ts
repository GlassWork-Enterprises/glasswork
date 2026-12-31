import { test, expect, type Page } from '@playwright/test';
import {
  bypassOnboarding,
  getTauriCalls,
  installTauriMock,
  seededSpreadsheetCellValue,
} from './support/tauri-mock';

// A Workbench chat dock can continue a Workroom conversation. The two
// surfaces then hold ONE ledger thread: the dock reads the Workroom's
// history, its own sends land on that thread under a runtime id derived
// from it, and the Workroom shows what the dock sent when the user goes
// back. The thread itself is never re-ensured (that would rename it).

async function seed(page: Page, holdRuns = false) {
  await page.addInitScript((hold) => { (window as any).__HOLD_SHARED_RUNS__ = hold; }, holdRuns);
  await bypassOnboarding(page);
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
      ],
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
      ],
      // Only the Workbench run (ledger mode 'workmate') exports the workbook.
      // The record has the shape the agent loop's file watch writes: every
      // profile records under surface 'workroom', and the export's provenance
      // names the open model, so the session promotes it.
      artifact_version_latest_for_runs: ({ request }) =>
        (window as any).__HOLD_SHARED_RUNS__
          ? (request?.runIds ?? [])
            .filter((taskId: string) => (window as any).__TAURI_MOCK_CONVERSATION_STATE__().runs[taskId]?.mode === 'workmate')
            .map((taskId: string) => ({ id: 'hidden-export', sessionId: null, taskId, surface: 'workroom', artifactType: 'xlsx',
              versionType: 'draft', title: 'Model exported', path: '/tmp/model-project/exported.xlsx', versionNumber: 1,
              metadataJson: JSON.stringify({ source: 'simple_loop_file_watch', changeType: 'created', toolName: 'spreadsheet_edit',
                spreadsheetModelId: 'e2e-spreadsheet-model' }),
              createdAt: 1_752_600_000 }))
          : [],
      // The reply names the loop that produced it, so the transcript proves
      // which surface's runtime answered each message.
      agent_start: ({ sessionId }) => {
        if ((window as any).__HOLD_SHARED_RUNS__) return null;
        setTimeout(() => {
          (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
            sessionId,
            content: String(sessionId).startsWith('workmate-run:')
              ? 'Charted by segment from the workbook.'
              : 'Q3 revenue grew 12% on services.',
          });
        }, 0);
        return null;
      },
    },
  });
}

test('the Workbench dock continues a Workroom thread and the Workroom sees the reply', async ({
  page,
}) => {
  await seed(page);
  await page.goto('/');
  const main = page.locator('main');
  const aside = page.locator('aside').first();

  // 1. A Workroom conversation on the project.
  await aside.getByRole('button', { name: /Model project/i }).click();
  const workroomComposer = main.getByRole('textbox', { name: /Ask anything/i });
  await workroomComposer.fill('Summarise Q3 revenue');
  await main.getByRole('button', { name: /^Send$/i }).click();
  await expect(main.getByTestId('conversation-user-turn').getByText('Summarise Q3 revenue')).toBeVisible();
  await expect(main.getByRole('button', { name: /^Send$/i })).toBeVisible();
  const workroomThreadId = (await getTauriCalls(page)).find(
    (call) => call.cmd === 'conversation_append_user_message'
  )?.args.request as { threadId: string };
  expect(workroomThreadId.threadId).toBe('workroom-mock-session-1');

  // 2. Open the project's workbook in the Workbench.
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
    seededSpreadsheetCellValue(1, 1)
  );

  // 3. Adopt the Workroom conversation. Its history appears in the dock.
  await main.getByTestId('workmate-thread-picker').click();
  await page.getByRole('menuitemradio', { name: /Summarise Q3 revenue/ }).click();
  await main.getByRole('button', { name: 'Show conversation history' }).click();
  const dockTranscript = main.getByTestId('workmate-chat-transcript');
  await expect(dockTranscript.getByText('Summarise Q3 revenue')).toBeVisible();
  await expect(dockTranscript.getByText('Q3 revenue grew 12% on services.')).toBeVisible();
  const ensuresBefore = (await getTauriCalls(page)).filter(
    (call) => call.cmd === 'conversation_ensure_thread'
  ).length;

  // 4. A send from the dock lands on the adopted thread, under the dock's
  //    own runtime id, and never re-ensures (renames) the thread.
  const dockComposer = main.getByPlaceholder(/GlassWork can work natively in this document/i);
  await dockComposer.fill('Now chart it by segment');
  await dockComposer.press('Enter');
  await expect
    .poll(async () => {
      const calls = await getTauriCalls(page);
      const appends = calls.filter((call) => call.cmd === 'conversation_append_user_message');
      const last = appends.at(-1)?.args.request as { threadId?: string; content?: string };
      return last?.content === 'Now chart it by segment' ? last.threadId : null;
    })
    .toBe('workroom-mock-session-1');
  await expect
    .poll(async () => {
      const calls = await getTauriCalls(page);
      return calls.filter((call) => call.cmd === 'agent_start').at(-1)?.args.sessionId;
    })
    .toBe('workmate-run:workroom-mock-session-1');
  expect(
    (await getTauriCalls(page)).filter((call) => call.cmd === 'conversation_ensure_thread').length
  ).toBe(ensuresBefore);
  await expect(dockTranscript.getByText('Charted by segment from the workbook.')).toBeVisible();

  // 5. Back in the Workroom, the same thread shows the dock's message.
  await page.getByRole('button', { name: /^Workroom$/i }).click();
  await expect(
    main.getByTestId('conversation-user-turn').getByText('Now chart it by segment')
  ).toBeVisible();
});

test('switching back to the document’s own chat keeps the Workroom thread intact', async ({
  page,
}) => {
  await seed(page);
  await page.goto('/');
  const main = page.locator('main');
  const aside = page.locator('aside').first();

  await aside.getByRole('button', { name: /Model project/i }).click();
  await main.getByRole('textbox', { name: /Ask anything/i }).fill('Keep this thread');
  await main.getByRole('button', { name: /^Send$/i }).click();
  await expect(main.getByRole('button', { name: /^Send$/i })).toBeVisible();

  await page.getByRole('button', { name: /^Workbench$/i }).click();
  await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
    seededSpreadsheetCellValue(1, 1)
  );
  await main.getByTestId('workmate-thread-picker').click();
  await page.getByRole('menuitemradio', { name: /Keep this thread/ }).click();
  await main.getByRole('button', { name: 'Show conversation history' }).click();
  await expect(main.getByTestId('workmate-chat-transcript').getByText('Keep this thread')).toBeVisible();

  await main.getByTestId('workmate-thread-picker').click();
  await page.getByRole('menuitemradio', { name: /Just this document/ }).click();
  await expect(main.getByTestId('workmate-chat-transcript')).toHaveCount(0);

  // Adoption and un-adoption only touch the artifact's session record.
  const calls = await getTauriCalls(page);
  const upserts = calls
    .filter((call) => call.cmd === 'workbench_upsert_session')
    .map((call) => (call.args.request as { session: { threadId?: string | null } }).session.threadId);
  expect(upserts).toEqual(['workroom-mock-session-1', null]);
  expect(calls.some((call) => call.cmd === 'conversation_delete_thread')).toBe(false);
});


test('both surfaces finish hidden runs and Workbench promotes the exported workbook', async ({ page }) => {
  await seed(page, true);
  await page.goto('/');
  const main = page.locator('main');
  await page.locator('aside').first().getByRole('button', { name: /Model project/i }).click();
  await main.getByRole('textbox', { name: /Ask anything/i }).fill('Run while I inspect the workbook');
  await main.getByRole('button', { name: /^Send$/i }).click();
  await expect.poll(async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'agent_start').length).toBe(1);
  const firstRun = (await getTauriCalls(page)).find((call) => call.cmd === 'agent_start')!;
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  await expect(main.getByTestId('workroom-transcript')).toHaveCount(0);
  await page.evaluate((sessionId) => (window as any).__TAURI_MOCK_EMIT__('agent:done', { sessionId, content: 'Workroom finished while hidden.' }), firstRun.args.sessionId);
  // Completion was processed before mounting its originating surface again.
  await expect.poll(async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'artifact_version_latest_for_runs' && (call.args.request as any)?.runIds?.includes((firstRun.args.config as any)?.conversationRunId)).length).toBeGreaterThan(0);
  await page.getByRole('button', { name: /^Workroom$/i }).click();
  await expect(main.getByText('Workroom finished while hidden.', { exact: true })).toBeVisible();
  await expect(main.getByRole('button', { name: /^Stop$/i })).toHaveCount(0);

  await page.getByRole('button', { name: /^Workbench$/i }).click();
  const composer = main.getByPlaceholder(/GlassWork can work natively in this document/i);
  await composer.fill('Export this workbook while I read Workroom');
  await composer.press('Enter');
  await expect.poll(async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'agent_start').length).toBe(2);
  const secondRun = (await getTauriCalls(page)).filter((call) => call.cmd === 'agent_start').at(-1)!;
  await page.getByRole('button', { name: /^Workroom$/i }).click();
  await expect(main.getByTestId('workmate-chat-dock')).toHaveCount(0);
  await page.evaluate((sessionId) => (window as any).__TAURI_MOCK_EMIT__('agent:done', { sessionId, content: 'Workbench finished while hidden.' }), secondRun.args.sessionId);
  await expect.poll(async () => (await getTauriCalls(page)).some((call) =>
    call.cmd === 'workbench_upsert_session' && (call.args.request as any)?.eventType === 'workbench.artifact_exported'
  )).toBe(true);
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  await main.getByRole('button', { name: 'Show conversation history' }).click();
  await expect(main.getByTestId('workmate-chat-transcript').getByText('Workbench finished while hidden.', { exact: true })).toBeVisible();
  await expect(main.getByRole('button', { name: /^Stop$/i })).toHaveCount(0);
});


test('the picker is a Project › Chat tree: own project inline, others as submenus, adoption from another project keeps this document’s sandbox', async ({
  page,
}) => {
  await page.addInitScript(() => { (window as any).__HOLD_SHARED_RUNS__ = false; });
  await bypassOnboarding(page);
  await installTauriMock(page, {
    defaults: {
      list_projects: () => [
        { id: 'cp1', name: 'Model project', workingDirectory: '/tmp/model-project', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' },
        { id: 'cp2', name: 'Research notes', workingDirectory: '/tmp/research', additionalDirectories: [], pinned: false, sortOrder: 1, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' },
      ],
      workbench_list_sessions: () => [
        { id: 'workbench-spreadsheet-e2e', projectId: 'cp1', kind: 'spreadsheet', title: 'Model workbook', sourcePath: '/tmp/model-project/model.xlsx', importModel: { format: 'xlsx', summary: 'Seeded', textPreview: '', spreadsheet: { modelId: 'e2e-spreadsheet-model', snapshotId: null, duckdbPath: null, sheets: [{ name: 'Sheet1', rows: [], formulas: {} }] } }, createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z', currentVersionId: 'workbench-spreadsheet-e2e:v1', versions: [{ id: 'workbench-spreadsheet-e2e:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Opened.' }], patches: [], comments: [], links: [], provenance: [], commands: [] },
      ],
      agent_start: ({ sessionId }) => {
        setTimeout(() => {
          (window as any).__TAURI_MOCK_EMIT__?.('agent:done', { sessionId, content: 'Done.' });
        }, 0);
        return null;
      },
    },
  });
  await page.goto('/');
  const main = page.locator('main');
  const aside = page.locator('aside').first();

  // A chat in each project.
  await aside.getByRole('button', { name: /Model project/i }).click();
  await main.getByRole('textbox', { name: /Ask anything/i }).fill('Own-project chat');
  await main.getByRole('button', { name: /^Send$/i }).click();
  await expect(main.getByRole('button', { name: /^Send$/i })).toBeVisible();
  await aside.getByRole('button', { name: /Research notes/i }).click();
  await main.getByRole('textbox', { name: /Ask anything/i }).fill('Munger checklist for the SaaS screen');
  await main.getByRole('button', { name: /^Send$/i }).click();
  await expect(main.getByRole('button', { name: /^Send$/i })).toBeVisible();

  // The Workbench opens the active project's workbook; make that cp1 again.
  await aside.getByRole('button', { name: /Model project/i }).click();
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
    seededSpreadsheetCellValue(1, 1)
  );

  // Closed: says what it does, not what the default is.
  const picker = main.getByTestId('workmate-thread-picker');
  await expect(picker).toContainText('Continue a chat…');
  await expect(picker).not.toContainText('own chat');
  const batchCalls = async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'conversation_list_threads_for_projects');
  expect(await batchCalls()).toHaveLength(0);

  // Open: this document's project is inline under its own header; the
  // other project is a submenu; no Unfiled node because nothing is orphaned.
  await picker.click();
  const menu = page.getByRole('menu').first();
  await expect(menu.getByText('Model project')).toBeVisible();
  await expect(menu.getByRole('menuitemradio', { name: /Own-project chat/ })).toBeVisible();
  const requests = (await batchCalls()).map((call) => call.args.request as { projectIds: (string | null)[] });
  expect(requests).toHaveLength(1);
  expect(requests[0].projectIds).toHaveLength(3);
  expect(requests[0].projectIds).toEqual(expect.arrayContaining(['cp1', 'cp2', null]));
  await expect(menu.getByRole('menuitemradio', { name: /Munger checklist/ })).toHaveCount(0);
  await expect(page.getByTestId('workmate-thread-scope-cp2')).toBeVisible();
  await expect(page.getByTestId(`workmate-thread-scope-__unfiled__`)).toHaveCount(0);

  // Adopt from the other project through its submenu.
  await page.getByTestId('workmate-thread-scope-cp2').hover();
  const sub = page.getByRole('menu').nth(1);
  await expect(sub.getByText('Runs use this document’s project folder.')).toBeVisible();
  await sub.getByRole('menuitemradio', { name: /Munger checklist/ }).click();

  // The trigger names the foreign project first.
  await expect(picker).toContainText('Research notes ›');
  await expect(picker).toContainText('Munger checklist');
  await main.getByRole('button', { name: 'Show conversation history' }).click();
  await expect(main.getByTestId('workmate-chat-transcript').getByText('Munger checklist for the SaaS screen')).toBeVisible();

  // A send lands on the adopted thread but keeps this document's project
  // (sandbox) — the rule the submenu footer states.
  const dockComposer = main.getByPlaceholder(/GlassWork can work natively in this document/i);
  await dockComposer.fill('Apply it to the model');
  await dockComposer.press('Enter');
  await expect
    .poll(async () => {
      const calls = await getTauriCalls(page);
      const start = calls.filter((call) => call.cmd === 'agent_start').at(-1);
      const config = start?.args.config as { projectId?: string | null; conversationThreadId?: string } | undefined;
      return config ? `${config.projectId}|${config.conversationThreadId}` : null;
    })
    .toBe('cp1|workroom-mock-session-2');
});

test('a document with no project shows Unfiled inline and every project as a submenu; orphaned chats appear only when they exist', async ({
  page,
}) => {
  await page.addInitScript(() => { (window as any).__HOLD_SHARED_RUNS__ = false; });
  await bypassOnboarding(page);
  await installTauriMock(page, {
    defaults: {
      list_projects: () => [
        { id: 'cp1', name: 'Model project', workingDirectory: '/tmp/model-project', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' },
      ],
      workbench_list_sessions: () => [
        { id: 'workbench-spreadsheet-e2e', projectId: null, kind: 'spreadsheet', title: 'Loose workbook', sourcePath: '/tmp/loose.xlsx', importModel: { format: 'xlsx', summary: 'Seeded', textPreview: '', spreadsheet: { modelId: 'e2e-spreadsheet-model', snapshotId: null, duckdbPath: null, sheets: [{ name: 'Sheet1', rows: [], formulas: {} }] } }, createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z', currentVersionId: 'workbench-spreadsheet-e2e:v1', versions: [{ id: 'workbench-spreadsheet-e2e:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Opened.' }], patches: [], comments: [], links: [], provenance: [], commands: [] },
      ],
      // A thread with no project: an orphan of a deleted project, or a send
      // whose Scratchpad could not be provisioned. The picker must show it
      // without inventing a folder for it.
      conversation_list_threads_for_projects: () => [
        { projectId: null, threads: [{ id: 'orphan-1', projectId: null, title: 'Orphaned analysis', mode: 'work', pinned: false, sortOrder: 0, createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z', archivedAt: null }] },
        { projectId: 'cp1', threads: [] },
      ],
    },
  });
  await page.goto('/');
  const main = page.locator('main');
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
    seededSpreadsheetCellValue(1, 1)
  );

  const picker = main.getByTestId('workmate-thread-picker');
  await picker.click();
  const menu = page.getByRole('menu').first();
  // Unfiled is this document's own scope, so the orphan sits inline...
  await expect(menu.getByText('Unfiled')).toBeVisible();
  await expect(menu.getByRole('menuitemradio', { name: /Orphaned analysis/ })).toBeVisible();
  // ...and the one real project is a submenu, not a second Unfiled node.
  await expect(page.getByTestId('workmate-thread-scope-cp1')).toBeVisible();
  await expect(page.getByTestId('workmate-thread-scope-__unfiled__')).toHaveCount(0);

  // A project-less document has no project folder; the note must not claim one.
  await page.getByTestId('workmate-thread-scope-cp1').hover();
  await expect(page.getByTestId('workmate-thread-sandbox-note')).toHaveText(
    'Runs use this document’s own workspace, not the chat’s project folder.'
  );
  await page.keyboard.press('ArrowLeft');

  await menu.getByRole('menuitemradio', { name: /Orphaned analysis/ }).click();
  await expect(picker).toContainText('Orphaned analysis');
  await expect(picker).not.toContainText('›');
  // The adopted row is exposed as checked, not just drawn with a tick.
  await picker.click();
  await expect(menu.getByRole('menuitemradio', { name: /Orphaned analysis/ })).toHaveAttribute('aria-checked', 'true');
  await expect(menu.getByRole('menuitemradio', { name: /Just this document/ })).toHaveAttribute('aria-checked', 'false');
  await page.keyboard.press('Escape');
  // Adopting never files the chat anywhere: no project is created or ensured.
  const calls = await getTauriCalls(page);
  expect(calls.some((call) => call.cmd === 'create_project' || call.cmd === 'ensure_scratchpad_project')).toBe(false);
  expect(calls.filter((call) => call.cmd === 'conversation_ensure_thread')).toHaveLength(0);
});
