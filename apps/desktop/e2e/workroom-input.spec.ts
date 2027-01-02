import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock, mockTauriCommand, type MockConversationWindow } from './support/tauri-mock';

type LedgerHost = MockConversationWindow & {
  __TAURI_MOCK_EMIT__: (event: string, payload: unknown) => void;
  __TAURI_INTERNALS__: { invoke: (cmd: string, args: Record<string, unknown>) => Promise<unknown> };
};

function listConcurrentProjects() {
  return [
    {
      id: 'wp1',
      name: 'Website',
      workingDirectory: '/tmp/website',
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
      id: 'wp2',
      name: 'Finance',
      workingDirectory: '/tmp/finance',
      additionalDirectories: [],
      pinned: false,
      sortOrder: 1,
      collapsed: false,
      permissionLevel: 'standard',
      projectType: 'workroom',
      createdAt: '2026-01-01T00:00:00Z',
      lastActivityAt: '2026-01-01T00:00:00Z',
    },
  ];
}

/** The tauri-mock derives a store id from the payload the same way; the
 *  spec mirrors it so it can assert the path the agent received. */
function storedIdFor(dataBase64: string): string {
  let hash = 0;
  for (let index = 0; index < dataBase64.length; index += 1) {
    hash = (hash * 31 + dataBase64.charCodeAt(index)) >>> 0;
  }
  return `${hash.toString(16).padStart(8, '0').repeat(8)}.png`;
}

test.describe('Workroom input bar', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page);
  });

  test('a ledger read can outlive a fresh running turn before its lane starts', async ({ page }) => {
    const started = Date.UTC(2026, 0, 1);
    await page.clock.setFixedTime(started);
    await page.goto('/');
    // Block run preparation after the optimistic status turn, before addLane.
    await mockTauriCommand(page, 'conversation_start_run', () => new Promise(() => {}));
    const main = page.locator('main');
    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Prepare a workspace');
    await main.getByRole('button', { name: /^Send$/ }).click();
    const callsTo = async (cmd: string) => (await getTauriCalls(page)).filter((call) => call.cmd === cmd);
    await expect.poll(async () => (await callsTo('conversation_start_run')).length).toBe(1);
    const { threadId } = (await callsTo('conversation_start_run'))[0].args.request as { threadId: string };

    // Let the initial stale-turn recovery read finish while the turn is
    // still protected. The next ledger notification must initiate a new read.
    await page.clock.setFixedTime(started + 59_900);
    const previousOutputs = (await callsTo('conversation_list_outputs')).length;
    await page.evaluate((sessionId) => {
      (window as LedgerHost).__TAURI_MOCK_EMIT__('agent:thinking', { sessionId });
    }, threadId);
    await expect.poll(async () => (await callsTo('conversation_list_outputs')).length).toBeGreaterThan(previousOutputs);

    await mockTauriCommand(page, 'conversation_load_transcript', async ({ request }) => {
      await new Promise<void>((resolve) => window.addEventListener('finish-transcript-read', () => resolve(), { once: true }));
      return (window as MockConversationWindow).__TAURI_MOCK_CONVERSATION_STATE__().messages[(request as { threadId: string }).threadId];
    });
    const previousReads = (await callsTo('conversation_load_transcript')).length;
    await page.evaluate(async (threadId) => {
      const host = window as LedgerHost;
      await host.__TAURI_INTERNALS__.invoke('conversation_append_user_message', {
        request: { threadId, content: 'Durable follow-up', mode: 'work' },
      });
      host.__TAURI_MOCK_EMIT__('conversation:ledger_event_appended', { threadId, eventType: 'message', sequence: 1 });
    }, threadId);
    await expect.poll(async () => (await callsTo('conversation_load_transcript')).length).toBeGreaterThan(previousReads);
    await page.clock.setFixedTime(started + 60_400);
    await page.evaluate(() => window.dispatchEvent(new Event('finish-transcript-read')));
    await expect(main.getByTestId('conversation-user-turn').getByText('Durable follow-up', { exact: true })).toBeVisible();
  });

  test('numbered lists continue on Enter, exit on an empty item, and still support explicit send', async ({ page }) => {
    await page.goto('/');
    const input = page.getByPlaceholder('Ask anything, or describe a task to delegate...');
    await input.pressSequentially('1. Update the flyer');
    await input.press('Enter');
    await expect(input).toHaveValue('1. Update the flyer\n2. ');
    await input.pressSequentially('Check the PDF');
    await input.press('Enter');
    await expect(input).toHaveValue('1. Update the flyer\n2. Check the PDF\n3. ');
    await input.press('Enter');
    await expect(input).toHaveValue('1. Update the flyer\n2. Check the PDF\n');
    expect((await getTauriCalls(page)).some((call) => call.cmd === 'agent_start')).toBe(false);

    await input.fill('1. Send this list');
    await input.press('Shift+Enter');
    await expect(input).toHaveValue('1. Send this list\n');
    await input.fill('1. Send this list');
    await input.press('Control+Enter');
    await expect.poll(async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'agent_start').length).toBe(1);
  });

  test('renders the launch-ready composer controls and hides dormant product UI', async ({ page }) => {
    await page.goto('/');
    const main = page.locator('main');
    await expect(main.getByRole('heading', { name: 'What should we work on?' })).toBeVisible();
    await expect(main.getByText('No project selected')).toHaveCount(0);
    await expect(main.getByText('GlassWork / New thread')).toHaveCount(0);
    // Mode control: single cycle button showing the current mode (Work default).
    await expect(main.getByRole('button', { name: /^Agent mode: Work mode$/i })).toBeVisible();
    await expect(main.getByRole('button', { name: /^Add Folder$/i })).toHaveCount(0);
    await expect(
      main.getByRole('button', { name: /Open work tools and capabilities/i })
    ).toBeVisible();
    await expect(
      page.locator('header').getByRole('button', { name: /^Expand output sidebar$/i })
    ).toBeVisible();
    await expect(main.getByRole('button', { name: /side panel/i })).toHaveCount(0);
    await expect(page.locator('header').getByRole('button', { name: /^Expand side panel$/i })).toHaveCount(0);
    await expect(main.getByRole('button', { name: /Workroom tree tools/i })).toHaveCount(0);
    await expect(main.getByRole('button', { name: /GlassWork Credits/i })).toHaveCount(0);
    await expect(main.getByRole('button', { name: /Open routines/i })).toHaveCount(0);
    // Duplicates of the old session header must NOT be in the composer.
    for (const label of ['Add Directory', 'Add Files & More', 'Trusted Sources', 'Terminal', 'Review Changes']) {
      await expect(main.getByRole('button', { name: new RegExp(`^${label}$`, 'i') })).toHaveCount(0);
    }
  });

  test('mode button opens a menu with Work checked and every other mode available', async ({ page }) => {
    await page.goto('/');
    await page
      .locator('main')
      .getByRole('button', { name: /^Agent mode: Work mode$/i })
      .click();
    await expect(page.getByRole('menuitem', { name: /Work mode/i })).toBeVisible();
    await expect(page.getByRole('menuitem', { name: /Plan mode/i })).toBeVisible();
    await expect(page.getByRole('menuitem', { name: /Code mode/i })).toBeVisible();
    await expect(page.getByRole('menuitem', { name: /Grounded Research/i })).toBeVisible();
    await page.getByRole('menuitem', { name: /Plan mode/i }).click();
    await expect(
      page.locator('main').getByRole('button', { name: /^Agent mode: Plan mode$/i })
    ).toBeVisible();
    await expect(
      page.locator('header').getByRole('button', { name: /^Expand output sidebar$/i })
    ).toBeVisible();
    await expect(
      page.locator('main').getByRole('button', { name: /Workroom tree tools/i })
    ).toHaveCount(0);
  });

  test('Code mode retargets the empty state and states its permission boundary', async ({ page }) => {
    await page.goto('/');
    const main = page.locator('main');
    await main.getByRole('button', { name: /^Agent mode: Work mode$/i }).click();
    await page.getByRole('menuitem', { name: /Code mode/i }).click();
    await expect(main.getByRole('button', { name: /^Agent mode: Code mode$/i })).toBeVisible();

    // The gallery must offer coding prompts, not the spreadsheet chips —
    // Code mode has no spreadsheet tool to answer them with.
    await expect(main.getByRole('heading', { name: 'What should we build?' })).toBeVisible();
    await expect(main.getByRole('button', { name: /Fix a failing test/i })).toBeVisible();
    await expect(main.getByRole('button', { name: /Build a spreadsheet/i })).toHaveCount(0);

    // Auto-apply defaults on in the mock settings, so the note has to state
    // the promptless half AND the ask half.
    await main.getByRole('button', { name: /Open work tools and capabilities/i }).click();
    // The Code-mode narrowing now replaces the auto-apply description in
    // place, rather than sitting under it as a second paragraph. The switch
    // renders that string twice — once as the description, once as its
    // hover tooltip — so match the first and assert the boundary is stated.
    await expect(
      page
        .getByText(
          /asks before every shell command, and reads and edits outside the project folder; it does not ask before edits inside the project folder, or before checking or stopping a program this thread started\./i
        )
        .first()
    ).toBeVisible();
  });

  test('Code mode launches on the code profile with the accept-edits posture', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp-code',
            name: 'Code project',
            workingDirectory: '/tmp/code-project',
            additionalDirectories: [],
            pinned: false,
            sortOrder: 0,
            collapsed: false,
            permissionLevel: 'full_access',
            projectType: 'workroom',
            createdAt: '2026-01-01T00:00:00Z',
            lastActivityAt: '2026-01-01T00:00:00Z',
          },
        ],
        agent_start: () => null,
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    await page.locator('aside').first().getByRole('button', { name: /Code project/i }).click();
    await main.getByRole('button', { name: /^Agent mode: Work mode$/i }).click();
    await page.getByRole('menuitem', { name: /Code mode/i }).click();
    await expect(main.getByRole('button', { name: /^Agent mode: Code mode$/i })).toBeVisible();

    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Fix the failing test');
    await main.getByRole('button', { name: /^Send$/i }).click();

    await expect
      .poll(async () =>
        (await getTauriCalls(page)).filter((call) => call.cmd === 'agent_start').length
      )
      .toBe(1);
    const start = (await getTauriCalls(page)).find((call) => call.cmd === 'agent_start');
    const config = (start?.args.config ?? {}) as {
      profile?: string;
      permissionMode?: string;
      tools?: string[];
    };
    expect(config.profile).toBe('code');
    // The project is full_access, which lifts a Work run into promptless
    // `auto`. Code must stop at accept_edits regardless.
    expect(config.permissionMode).toBe('accept_edits');
    expect(config.tools).toEqual([
      'result_slice',
      'shell',
      'inspect',
      'search',
      'text_edit',
    ]);
  });

  test('the tools menu offers no provider search; runs search through the browser', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listConcurrentProjects,
        get_settings: () => ({
          defaultProvider: {
            providerType: 'openai', model: 'gpt-5.6-luna', apiKeyId: 'openai',
            // Accepted canonical endpoint spelling must reach the backend unchanged.
            baseUrl: 'https://api.openai.com/v1/',
          },
          agent: {}, extensions: { runTree: true },
        }),
        agent_start: () => null,
      },
    });
    await page.goto('/');
    const main = page.locator('main');
    await page.locator('aside').first().getByRole('button', { name: /Website folder/i }).click();
    await main.getByRole('button', { name: /Open work tools and capabilities/i }).click();
    await expect(page.getByRole('switch', { name: 'Auto-apply changes' })).toBeVisible();
    await expect(page.getByRole('switch', { name: /Search through/ })).toHaveCount(0);
    await expect(page.getByText('Web search', { exact: true })).toHaveCount(0);
    await page.keyboard.press('Escape');
    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Research the latest quarterly results');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect.poll(async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'agent_start').length).toBe(1);
    const start = (await getTauriCalls(page)).find((call) => call.cmd === 'agent_start');
    expect(start?.args.config).toMatchObject({
      providerType: 'openai', model: 'gpt-5.6-luna', baseUrl: 'https://api.openai.com/v1/',
    });
    // Browser search is the only route, so the run names none.
    expect(start?.args.config).not.toHaveProperty('webSearchMode');
  });

  // Glass Box: the files a run saved stay visible after a reload, whether the
  // run answered or ended without an answer. Tasks and the conversation
  // ledger persist across the reload the way the SQLite database does.
  for (const { outcome, answer } of [
    { outcome: 'answered', answer: 'Saved memo.docx.' },
    { outcome: 'ended with an empty answer', answer: '' },
  ]) {
    test(`a saved file chip survives a reload when the run ${outcome}`, async ({ page }) => {
      await installTauriMock(page, {
        defaults: {
          list_projects: listConcurrentProjects,
          list_sessions: () => JSON.parse(sessionStorage.getItem('e2e-sessions') ?? '[]'),
          create_session: ({ request }) => {
            const sessions = JSON.parse(sessionStorage.getItem('e2e-sessions') ?? '[]');
            const session = {
              id: `workroom-reload-${sessions.length + 1}`,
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
            (window as any).__TAURI_MOCK_RECORD_ARTIFACT_VERSION__({
              taskId: (config as { conversationRunId: string }).conversationRunId,
              sessionId,
              projectId: 'wp1',
              path: '/tmp/website/memo.docx',
            });
            const content = (window as any).__E2E_ANSWER__;
            setTimeout(() => (window as any).__TAURI_MOCK_EMIT__?.('agent:done', { sessionId, content }), 0);
            return null;
          },
        },
      });
      await page.addInitScript((content) => {
        (window as any).__E2E_ANSWER__ = content;
        const saved = sessionStorage.getItem('e2e-conversation');
        if (saved) (window as any).__TAURI_MOCK_CONVERSATION__ = JSON.parse(saved);
      }, answer);
      await page.goto('/');
      const main = page.locator('main');
      await page.locator('aside').first().getByRole('button', { name: /Website folder/i }).click();
      await main.getByRole('textbox', { name: /Ask anything/i }).fill('Write the memo');
      await main.getByRole('button', { name: /^Send$/i }).click();

      const chip = main.getByTitle('Open /tmp/website/memo.docx', { exact: true });
      await expect(chip).toBeVisible();
      await expect(chip).toContainText('memo.docx');

      await page.evaluate(() => sessionStorage.setItem(
        'e2e-conversation',
        JSON.stringify((window as any).__TAURI_MOCK_CONVERSATION__),
      ));
      await page.reload();

      await expect(main.getByTestId('conversation-user-turn').getByText('Write the memo', { exact: true })).toBeVisible();
      await expect(chip).toBeVisible();
      await expect(chip).toHaveCount(1);
      // The reloaded page looked its runs up in one batched query.
      const lookups = (await getTauriCalls(page)).filter((call) => call.cmd === 'artifact_version_latest_for_runs');
      expect(lookups.length).toBeGreaterThan(0);
      expect(lookups.every((call) => (call.args.request as { runIds: string[] }).runIds.length === 1)).toBe(true);
    });
  }

  test('a mode change on an open thread reaches the thread ledger', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp-mode-persist',
            name: 'Mode project',
            workingDirectory: '/tmp/mode-project',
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
        agent_start: () => null,
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    await page.locator('aside').first().getByRole('button', { name: /Mode project/i }).click();
    // A thread has to exist before its mode can be persisted; the first
    // send creates one (already carrying Work through ensure_thread).
    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Start the thread');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect
      .poll(async () =>
        (await getTauriCalls(page)).filter((call) => call.cmd === 'agent_start').length
      )
      .toBe(1);

    await main.getByRole('button', { name: /^Agent mode: Work mode$/i }).click();
    await page.getByRole('menuitem', { name: /Code mode/i }).click();

    await expect
      .poll(async () =>
        (await getTauriCalls(page)).some(
          (call) =>
            call.cmd === 'conversation_set_thread_mode' &&
            (call.args.request as { mode?: string })?.mode === 'code'
        )
      )
      .toBe(true);
  });

  test('a late thread hydration cannot change the active Code thread mode', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_sessions: () => ['slow-work', 'fast-code'].map((id, index) => ({
          id, name: id === 'slow-work' ? 'Delayed Work thread' : 'Active Code thread',
          sessionType: 'chat', surface: 'workroom', workingDirectory: '/tmp/mode-race',
          provider: { type: 'openai', model: 'gpt-4o-mini', apiKeyId: 'openai' },
          status: 'idle', starred: false, projectId: null, sortOrder: index, pinned: false,
          createdAt: '2026-08-01T00:00:00Z', lastActivityAt: '2026-08-01T00:00:00Z',
        })),
        conversation_ensure_thread: ({ request }) => {
          const thread = {
            id: request.threadId, title: request.title, projectId: null,
            mode: request.threadId === 'fast-code' ? 'code' : 'work', pinned: false, sortOrder: 0,
            createdAt: '2026-08-01T00:00:00Z', updatedAt: '2026-08-01T00:00:00Z',
          };
          if (request.threadId !== 'slow-work') return thread;
          return new Promise((resolve) => {
            ((window as any).__RELEASE_THREAD_LOADS__ ??= []).push(() => resolve(thread));
          });
        },
        conversation_load_transcript: () => [],
      },
    });
    await page.goto('/');
    const section = page.getByTestId('sidebar-unassigned-threads');
    await section.getByRole('button', { name: /Other threads/ }).click();
    await section.getByTestId('sidebar-unassigned-thread').filter({ hasText: 'Delayed Work thread' }).click();
    await expect.poll(async () => (await getTauriCalls(page)).some((call) =>
      call.cmd === 'conversation_ensure_thread' && (call.args.request as any)?.threadId === 'slow-work'
    )).toBe(true);
    await section.getByTestId('sidebar-unassigned-thread').filter({ hasText: 'Active Code thread' }).click();
    const mode = page.locator('main').getByRole('button', { name: /^Agent mode: Code mode$/i });
    await expect(mode).toBeVisible();
    await page.evaluate(async () => {
      for (const release of (window as any).__RELEASE_THREAD_LOADS__ ?? []) release();
      await new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    });
    await expect(mode).toBeVisible();
    expect((await getTauriCalls(page)).some((call) => call.cmd === 'conversation_set_thread_mode'
      && (call.args.request as any)?.threadId === 'fast-code' && (call.args.request as any)?.mode === 'work')).toBe(false);
  });

  test('"+" menu stays focused on current-work controls', async ({ page }) => {
    await page.goto('/');
    await page
      .locator('main')
      .getByRole('button', { name: /Open work tools and capabilities/i })
      .click();
    await expect(page.getByText(/Add context/i)).toHaveCount(0);
    await expect(page.getByText(/Local file/i)).toHaveCount(0);
    await expect(page.getByText(/Website \/ YouTube URL/i)).toHaveCount(0);
    await expect(page.getByText(/Extra local folder/i)).toHaveCount(0);
    await expect(page.getByText(/Use or create routine/i)).toHaveCount(0);
    await expect(page.getByText(/Create automation/i)).toHaveCount(0);
    await expect(page.getByText(/Work permissions/i)).toBeVisible();
    await expect(page.getByText(/Open terminal/i)).toBeVisible();
  });

  test('the old connector quick-links row is gone from under the composer', async ({ page }) => {
    await page.goto('/');
    const main = page.locator('main');
    await expect(main.getByText(/Add connectors:/i)).toHaveCount(0);
    await expect(main.getByRole('button', { name: /All connectors/i })).toHaveCount(0);
  });

  test('composer submits numbered lists with explicit send and adds lines with Shift+Enter', async ({
    page,
  }) => {
    await page.goto('/');
    const main = page.locator('main');
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    await expect(main.getByRole('button', { name: 'Bulleted list' })).toHaveCount(0);
    await expect(main.getByRole('button', { name: 'Numbered list' })).toHaveCount(0);

    await textarea.fill('- one');
    await textarea.press('Shift+Enter');
    await expect(textarea).toHaveValue('- one\n');
    await expect(textarea).toBeFocused();

    await textarea.fill('1) one');
    await textarea.press('Shift+Enter');
    await expect(textarea).toHaveValue('1) one\n');

    await textarea.fill('1) First item\n2) Second item');
    await main.getByRole('button', { name: 'Send', exact: true }).click();
    const submitted = main.getByTestId('conversation-user-turn').last();
    await expect(submitted.locator('ol > li')).toHaveCount(2);
    await expect(submitted.locator('ol > li').nth(0)).toHaveText('First item');
    await expect(submitted.locator('ol > li').nth(1)).toHaveText('Second item');
  });

  test('settings hides dormant cloud-account and usage-credit controls', async ({ page }) => {
    await page.goto('/');
    await page.locator('header').getByRole('button', { name: /^Settings$/ }).click();
    await expect(page.getByRole('tab', { name: 'Usage' })).toHaveCount(0);
    await expect(page.getByRole('button', { name: /Sign in with GlassWork/i })).toHaveCount(0);
    await expect(page.getByText(/GlassWork Pro|GlassRouter/i)).toHaveCount(0);
    await expect(page.getByText('GlassWork Pro AI credits')).toHaveCount(0);
    await expect(page.getByText('Usage credits')).toHaveCount(0);
    await expect(page.getByRole('heading', { name: 'About GlassWork' })).toBeVisible();
  });

  test('Send button is disabled while textarea is empty', async ({ page }) => {
    await page.goto('/');
    const send = page.locator('button[title="Send"]').first();
    await expect(send).toBeDisabled();

    const textarea = page.locator('textarea').first();
    await textarea.fill('do a thing');
    await expect(send).toBeEnabled();
  });

  test('new project selection focuses the composer for immediate typing', async ({ page }) => {
    await page.goto('/');
    await page.locator('aside').first().getByRole('button', { name: /^New Project$/i }).click();

    const textarea = page.locator('main').getByRole('textbox', { name: /Ask anything/i });
    await expect(textarea).toBeFocused();
    await page.keyboard.type('Start on the new project');
    await expect(textarea).toHaveValue('Start on the new project');
  });

  test('new thread selection focuses the composer for immediate typing', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp1',
            name: 'Website',
            workingDirectory: '/tmp/website',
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
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: /Website folder/i }).click();
    await aside.getByTitle('New thread').click();

    const textarea = page.locator('main').getByRole('textbox', { name: /Ask anything/i });
    await expect(textarea).toBeFocused();
    await page.keyboard.type('Start on the new thread');
    await expect(textarea).toHaveValue('Start on the new thread');
  });

  test('hold setup downloads on request and never opens the mic after release', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        voice_status: () => ({
          model: {
            displayName: 'Whisper Small English (Q5)',
            downloadBytes: 190_098_681,
            state: sessionStorage.getItem('installed') ? 'ready' : 'missing',
          },
          activity: 'idle',
        }),
        voice_model_install: () => { sessionStorage.setItem('installed', 'yes'); },
      },
    });
    await page.goto('/');
    const textarea = page.getByPlaceholder(/Hold Space to talk/).first();
    await textarea.focus();
    await page.keyboard.down('Space');
    const dialog = page.getByRole('dialog', { name: 'Enable local voice input' });
    await expect(dialog).toBeVisible();
    await page.keyboard.up('Space');
    await expect(dialog.getByText('~190 MB')).toBeVisible();
    expect((await getTauriCalls(page)).some(({ cmd }) => cmd === 'voice_model_install')).toBe(false);
    await dialog.getByRole('button', { name: 'Download', exact: true }).click();
    await expect(dialog).toBeHidden();
    await expect(textarea).toBeFocused();
    const calls = await getTauriCalls(page);
    expect(calls.filter(({ cmd }) => cmd === 'voice_model_install')).toHaveLength(1);
    expect(calls.some(({ cmd }) => cmd === 'voice_record_start')).toBe(false);
  });

  test.describe('hold Space to talk', () => {
    test.beforeEach(async ({ page }) => {
      await installTauriMock(page, {
        defaults: {
          voice_status: () => ({ model: { state: 'ready' }, activity: 'idle' }),
          voice_record_start: () => ({ sessionId: 'take', maxDurationSeconds: 300 }),
          voice_record_stop: () => ({ text: 'local voice' }),
          voice_record_cancel: () => null,
        },
      });
      await page.goto('/');
      await page.getByPlaceholder(/Hold Space to talk/).first().focus();
    });

    test('taps type spaces, a hold replaces the selection once and Enter sends later', async ({ page }) => {
      const textarea = page.getByPlaceholder(/Hold Space to talk/).first();
      await page.keyboard.type('Alpha beta omega');
      await expect(textarea).toHaveValue('Alpha beta omega');
      await textarea.evaluate((el: HTMLTextAreaElement) => el.setSelectionRange(6, 10));
      await page.keyboard.down('Space');
      await expect(page.getByText('Recording. Release Space to transcribe.')).toBeAttached();
      const wave = page.getByTestId('voice-waveform').locator('span').last();
      await expect.poll(async () => {
        await page.evaluate(() => {
          (window as LedgerHost).__TAURI_MOCK_EMIT__('voice:level', { sessionId: 'take', level: 1 });
        });
        return wave.evaluate((bar) => bar.clientHeight);
      }).toBe(30);
      await page.keyboard.down('Space');
      await page.keyboard.up('Space');
      await expect(textarea).toHaveValue('Alpha local voice omega');
      await expect(textarea).toBeFocused();
      const calls = await getTauriCalls(page);
      expect(calls.filter(({ cmd }) => cmd.startsWith('voice_record_')).map(({ cmd }) => cmd))
        .toEqual(['voice_record_start', 'voice_record_stop']);
      expect(calls.some(({ cmd }) => cmd === 'conversation_start_run')).toBe(false);
      await page.keyboard.press('Enter');
      await expect.poll(async () => (await getTauriCalls(page)).some(({ cmd }) => cmd === 'conversation_start_run')).toBe(true);
    });

    for (const action of ['Escape', 'Cancel', 'blur']) {
      test(`${action} discards a recording and keeps the draft`, async ({ page }) => {
        const textarea = page.getByPlaceholder(/Hold Space to talk/).first();
        await textarea.fill('Keep this');
        await page.keyboard.down('Space');
        const cancel = page.getByRole('button', { name: 'Esc Cancel' });
        await expect(cancel).toBeVisible();
        if (action === 'Cancel') await cancel.click();
        else if (action === 'blur') await textarea.blur();
        else await page.keyboard.press('Escape');
        await page.keyboard.up('Space');
        await expect(cancel).toBeHidden();
        await expect(textarea).toHaveValue('Keep this');
        const calls = await getTauriCalls(page);
        expect(calls.filter(({ cmd }) => cmd.startsWith('voice_record_')).map(({ cmd }) => cmd))
          .toEqual(['voice_record_start', 'voice_record_cancel']);
      });
    }

    test('denied microphone permission keeps the selection and draft intact', async ({ page }) => {
      await mockTauriCommand(page, 'voice_record_start', () => {
        throw { code: 'microphone_denied', message: 'Microphone access denied.' };
      });
      const textarea = page.getByPlaceholder(/Hold Space to talk/).first();
      await textarea.fill('Draft');
      await textarea.selectText();
      await page.keyboard.down('Space');
      await expect(page.getByText('Voice input could not start')).toBeVisible();
      await page.keyboard.up('Space');
      await expect(textarea).toHaveValue('Draft');
      await expect(page.getByTestId('voice-waveform')).toHaveCount(0);
      expect(await textarea.evaluate((el: HTMLTextAreaElement) => [el.selectionStart, el.selectionEnd])).toEqual([0, 5]);
    });

    test('release during microphone permission cancels a late start', async ({ page }) => {
      await mockTauriCommand(page, 'voice_record_start', () => new Promise((resolve) => {
        window.addEventListener('grant-mic', () => resolve({ sessionId: 'late' }), { once: true });
      }));
      await page.keyboard.down('Space');
      await expect.poll(async () => (await getTauriCalls(page)).some(({ cmd }) => cmd === 'voice_record_start')).toBe(true);
      await page.keyboard.up('Space');
      await page.evaluate(() => window.dispatchEvent(new Event('grant-mic')));
      await expect.poll(async () => (await getTauriCalls(page)).find(({ cmd }) => cmd === 'voice_record_cancel')?.args)
        .toEqual({ request: { sessionId: 'late' } });
    });
  });

  test('the voice model dialog links the license of the weights it downloads', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        voice_status: () => ({
          model: {
            id: 'whisper-small-en-q5-1',
            revision: 'test-revision',
            engine: 'whisper_cpp',
            capability: 'speech_recognition',
            displayName: 'Whisper Small English (Q5)',
            language: 'en',
            downloadBytes: 190_098_681,
            licenseName: 'MIT',
            licenseUrl: 'https://example.test/license',
            state: 'update_available',
          },
          activity: 'idle',
          activeSessionId: null,
          activeSpeechRequestId: null,
          synthesisAvailable: false,
        }),
      },
    });
    await page.goto('/');
    await page.locator('main').getByRole('button', { name: 'Dictate' }).click();
    const dialog = page.getByRole('dialog', { name: 'Local voice update available' });
    await dialog.getByRole('button', { name: 'License: MIT' }).click();
    await expect
      .poll(async () =>
        JSON.stringify(
          (await getTauriCalls(page)).find((call) => call.cmd === 'plugin:shell|open')?.args ?? null
        )
      )
      .toContain('https://example.test/license');
    await expect(dialog).toBeVisible();
  });

  test('dictation inserts at the caret without submitting', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        voice_status: () => ({
          model: {
            id: 'whisper-small-en-q5-1',
            revision: 'test-revision',
            engine: 'whisper_cpp',
            capability: 'speech_recognition',
            displayName: 'Whisper Small English (Q5)',
            language: 'en',
            downloadBytes: 190_098_681,
            licenseName: 'MIT',
            licenseUrl: 'https://example.test/license',
            state: 'ready',
          },
          activity: 'idle',
          activeSessionId: null,
          activeSpeechRequestId: null,
          synthesisAvailable: false,
        }),
        voice_record_start: () => ({ sessionId: 'voice-workroom', maxDurationSeconds: 300 }),
        voice_record_stop: () => ({
          text: 'local voice.',
          durationMs: 900,
          modelId: 'whisper-small-en-q5-1',
          modelRevision: 'test-revision',
        }),
      },
    });
    await page.goto('/');
    const main = page.locator('main');
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    await textarea.fill('Alpha omega');
    await textarea.evaluate((element: HTMLTextAreaElement) => element.setSelectionRange(6, 6));

    await main.getByRole('button', { name: 'Dictate' }).click();
    await main.getByRole('button', { name: 'Stop and transcribe' }).click();

    await expect(textarea).toHaveValue('Alpha local voice. omega');
    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'agent_start')).toBe(false);
    expect(calls.some((call) => call.cmd === 'voice_record_stop')).toBe(true);
  });

  test('silent dictation leaves the composer unchanged', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        voice_status: () => ({
          model: {
            id: 'whisper-small-en-q5-1',
            revision: 'test-revision',
            engine: 'whisper_cpp',
            capability: 'speech_recognition',
            displayName: 'Whisper Small English (Q5)',
            language: 'en',
            downloadBytes: 190_098_681,
            licenseName: 'MIT',
            licenseUrl: 'https://example.test/license',
            state: 'ready',
          },
          activity: 'idle',
          activeSessionId: null,
          activeSpeechRequestId: null,
          synthesisAvailable: false,
        }),
        voice_record_start: () => ({ sessionId: 'voice-silence', maxDurationSeconds: 300 }),
        voice_record_stop: () => {
          throw { code: 'no_speech', message: 'No speech was detected.' };
        },
      },
    });
    await page.goto('/');
    const main = page.locator('main');
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    await textarea.fill('Keep this draft');

    await main.getByRole('button', { name: 'Dictate' }).click();
    await main.getByRole('button', { name: 'Stop and transcribe' }).click();

    await expect(textarea).toHaveValue('Keep this draft');
    await expect(page.getByText('Voice input failed')).toHaveCount(0);
  });

  test('a deferred model update keeps the installed recognizer usable', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        voice_status: () => ({
          model: {
            id: 'whisper-small-en-q5-1',
            revision: 'recommended-revision',
            engine: 'whisper_cpp',
            capability: 'speech_recognition',
            displayName: 'Whisper Small English (Q5)',
            language: 'en',
            downloadBytes: 190_098_681,
            licenseName: 'MIT',
            licenseUrl: 'https://example.test/license',
            state: 'update_available',
          },
          activity: 'idle',
          activeSessionId: null,
          activeSpeechRequestId: null,
          synthesisAvailable: false,
        }),
        voice_record_start: () => ({ sessionId: 'voice-old-model', maxDurationSeconds: 300 }),
        voice_record_stop: () => ({
          text: 'still local.',
          durationMs: 600,
          modelId: 'whisper-base-en-q5-1',
          modelRevision: 'older-revision',
        }),
      },
    });
    await page.goto('/');
    const main = page.locator('main');
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });

    await main.getByRole('button', { name: 'Dictate' }).click();
    await page.getByRole('button', { name: 'Use current model' }).click();
    await main.getByRole('button', { name: 'Stop and transcribe' }).click();
    await expect(textarea).toHaveValue('still local.');

    await main.getByRole('button', { name: 'Dictate' }).click();
    await expect(page.getByRole('button', { name: 'Use current model' })).toHaveCount(0);
    await main.getByRole('button', { name: 'Stop and transcribe' }).click();
  });

  test('a running thread shows its status and refreshes outputs without reloading its transcript', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp1',
            name: 'Website',
            workingDirectory: '/tmp/website',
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
        agent_start: () => null,
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    await page.locator('aside').first().getByRole('button', { name: /Website/i }).click();
    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Summarize the project');
    await main.getByRole('button', { name: /^Send$/i }).click();

    await expect(
      page.locator('aside').first().getByRole('button', { name: /Summarize the project.*Working/i })
    ).toBeVisible();
    const start = () => getTauriCalls(page).then((calls) => calls.find((call) => call.cmd === 'agent_start'));
    await expect.poll(start).toBeTruthy();
    const { sessionId, config } = (await start())!.args as {
      sessionId: string; config: { conversationThreadId: string; conversationRunId: string };
    };
    const before = (await getTauriCalls(page)).length;
    await page.evaluate(({ sessionId, config }) => {
      const host = window as LedgerHost;
      host.__TAURI_MOCK_EMIT__('agent:thinking', { sessionId });
      host.__TAURI_MOCK_EMIT__('conversation:ledger_event_appended', {
        threadId: config.conversationThreadId, runId: config.conversationRunId, eventType: 'thinking', sequence: 1,
      });
    }, { sessionId, config });
    const reads = async () => (await getTauriCalls(page)).slice(before).map((call) => call.cmd);
    await expect.poll(reads).toContain('conversation_list_outputs');
    expect(await reads()).not.toContain('conversation_load_transcript');
  });

  test('consecutive runs with identical answers both finish and accept another message', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp-second-message',
            name: 'Follow-up project',
            workingDirectory: '/tmp/follow-up-project',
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
        agent_start: () => null,
        // Keep the first terminal event visible in the agent store while its
        // durable transcript projection is still finishing. A follow-up sent
        // in this window must start a new run, not enter the ended run's queue.
        conversation_load_run_trace: () =>
          new Promise((resolve) => setTimeout(() => resolve([]), 750)),
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    await page.locator('aside').first().getByRole('button', { name: /Follow-up project/i }).click();
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });

    await textarea.fill('First message');
    await textarea.press('Enter');
    await expect
      .poll(async () =>
        (await getTauriCalls(page)).filter((call) => call.cmd === 'agent_start').length
      )
      .toBe(1);
    const sessionId = String(
      (await getTauriCalls(page)).find((call) => call.cmd === 'agent_start')?.args.sessionId ?? '',
    );
    await page.evaluate((activeSessionId) => {
      (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
        sessionId: activeSessionId,
        content: 'Done.',
      });
    }, sessionId);
    await expect(main.getByRole('button', { name: /^Stop$/i })).toBeVisible();

    await textarea.fill('Second message');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect(main.getByText('Second message', { exact: true })).toBeVisible();
    await expect
      .poll(async () =>
        (await getTauriCalls(page)).filter((call) => call.cmd === 'agent_start').length
      )
      .toBe(2);
    await page.evaluate((activeSessionId) => {
      (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
        sessionId: activeSessionId,
        content: 'Done.',
      });
    }, sessionId);
    await expect(main.getByText('Done.', { exact: true })).toHaveCount(2);
    await expect(main.getByRole('button', { name: /^Stop$/i })).toHaveCount(0);
  });

  test('opening paged history shows the latest turn and prepending keeps the reader in place', async ({ page }) => {
    await installTauriMock(page, { defaults: {
      list_projects: listConcurrentProjects,
      list_sessions: () => [{
        id: 'history', name: 'Saved conversation', sessionType: 'chat', surface: 'workroom',
        workingDirectory: '/tmp/website', projectId: 'wp1', status: 'idle',
        provider: { type: 'openai', model: 'gpt-4o-mini', apiKeyId: 'openai' },
        sortOrder: 0, pinned: false, starred: false,
        createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z',
      }],
    } });
    await page.goto('/');
    await page.evaluate(() => {
      const ledger = (window as MockConversationWindow).__TAURI_MOCK_CONVERSATION_STATE__();
      ledger.messages.history = Array.from({ length: 180 }, (_, i) => ({
        id: `saved-${i}`, role: i % 2 === 0 ? 'user' : 'assistant',
        parentMessageId: i === 0 ? null : `saved-${i - 1}`,
        threadId: 'history', projectId: 'wp1', status: 'complete', metadata: {},
        content: i % 2 === 0 ? `Question ${i}` : `Answer ${i}\n\n- Revenue\n- Costs\n- Next steps`,
        createdAt: new Date(Date.UTC(2026, 0, 1, 0, 0, i)).toISOString(),
      }));
    });
    await page.getByTestId('workroom-thread-history').click();
    const transcript = page.getByTestId('workroom-transcript');
    await expect(transcript.locator('[data-message-id="saved-179"]')).toBeInViewport();
    await expect(transcript.locator('[data-message-id]')).toHaveCount(120);
    const olderReads = async () => (await getTauriCalls(page)).filter(
      (call) => call.cmd === 'conversation_load_transcript' && call.args.request.beforeMessageId,
    ).length;
    expect(await olderReads()).toBe(0);

    const first = transcript.locator('[data-message-id="saved-60"]');
    const before = await first.evaluate((node) => {
      const viewport = node.closest('[role="region"]') as HTMLElement;
      viewport.dispatchEvent(new WheelEvent('wheel', { deltaY: -500, bubbles: true }));
      viewport.scrollTop = 20;
      const offset = node.getBoundingClientRect().top - viewport.getBoundingClientRect().top;
      viewport.dispatchEvent(new Event('scroll', { bubbles: true }));
      return offset;
    });
    await expect(transcript.locator('[data-message-id]')).toHaveCount(180);
    await expect.poll(() => first.evaluate((node, initialOffset) => {
      const viewport = node.closest('[role="region"]')!;
      return Math.abs(node.getBoundingClientRect().top - viewport.getBoundingClientRect().top - initialOffset);
    }, before)).toBeLessThanOrEqual(2);
    expect(await olderReads()).toBe(1);
  });

  test('streaming stays anchored and reading position survives surface switches', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp-stream-anchor',
            name: 'Streaming project',
            workingDirectory: '/tmp/streaming-project',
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
        agent_start: () => null,
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    await page.locator('aside').first().getByRole('button', { name: /Streaming project/i }).click();
    const transcript = main.getByTestId('workroom-transcript');
    const prompt = 'Explain the complete analysis';
    await main.getByRole('textbox', { name: /Ask anything/i }).fill(prompt);
    await main.getByRole('button', { name: /^Send$/i }).click();
    const promptTurn = transcript.getByText(prompt, { exact: true });
    await expect(promptTurn).toBeVisible();

    await expect
      .poll(async () =>
        (await getTauriCalls(page)).filter((call) => call.cmd === 'agent_start').length
      )
      .toBe(1);
    const startCall = (await getTauriCalls(page)).find((call) => call.cmd === 'agent_start');
    const sessionId = String(startCall?.args.sessionId ?? '');
    const initialOffset = await promptTurn.evaluate((element) => {
      const viewport = element.closest('[data-testid="workroom-transcript"]');
      if (!(viewport instanceof HTMLElement)) throw new Error('Transcript viewport not found');
      return element.getBoundingClientRect().top - viewport.getBoundingClientRect().top;
    });

    for (let index = 1; index <= 45; index += 1) {
      await page.evaluate(
        ({ activeSessionId, line }) => {
          (window as any).__TAURI_MOCK_EMIT__?.('agent:answer_delta', {
            sessionId: activeSessionId,
            iteration: 1,
            delta: `\n\nStreaming line ${line}. ${'Detailed analysis. '.repeat(8)}`,
          });
        },
        { activeSessionId: sessionId, line: index },
      );
    }
    await expect(transcript.getByText(/Streaming line 45/).first()).toBeAttached();

    const anchoredOffset = await promptTurn.evaluate((element) => {
      const viewport = element.closest('[data-testid="workroom-transcript"]');
      if (!(viewport instanceof HTMLElement)) throw new Error('Transcript viewport not found');
      return element.getBoundingClientRect().top - viewport.getBoundingClientRect().top;
    });
    expect(Math.abs(anchoredOffset - initialOffset)).toBeLessThanOrEqual(2);
    await expect(main.getByRole('button', { name: 'Jump to latest message' })).toBeVisible();
    await main.getByRole('button', { name: 'Jump to latest message' }).click();
    await expect
      .poll(() =>
        transcript.evaluate(
          (element) => element.scrollHeight - element.scrollTop - element.clientHeight,
        )
      )
      .toBeLessThanOrEqual(2);

    await transcript.evaluate((element) => {
      element.dispatchEvent(new WheelEvent('wheel', { deltaY: -120, bubbles: true }));
      element.scrollTop = 120;
      element.dispatchEvent(new Event('scroll', { bubbles: true }));
    });
    await expect.poll(() => transcript.evaluate((element) => element.scrollTop)).toBe(120);
    await page.getByRole('button', { name: /^Workbench$/i }).click();
    await expect(page.locator('main').getByTestId('workroom-transcript')).toHaveCount(0);
    await page.getByRole('button', { name: /^Workroom$/i }).click();
    const restoredTranscript = page.locator('main').getByTestId('workroom-transcript');
    await expect
      .poll(() => restoredTranscript.evaluate((element) => element.scrollTop))
      .toBeGreaterThanOrEqual(118);
    expect(await restoredTranscript.evaluate((element) => element.scrollTop)).toBeLessThanOrEqual(122);
  });

  test('a new prompt scrolls the transcript to the live work above the fixed composer', async ({
    page,
  }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp-scroll',
            name: 'Long project',
            workingDirectory: '/tmp/long-project',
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
        agent_start: () => null,
      },
    });
    await page.goto('/');
    const main = page.locator('main');
    await page.locator('aside').first().getByRole('button', { name: /Long project/i }).click();
    const transcript = main.getByTestId('workroom-transcript');
    await transcript.evaluate((element) => {
      const content = element.firstElementChild as HTMLElement | null;
      if (content) content.style.minHeight = '2400px';
      element.scrollTop = 0;
    });

    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Continue this long thread');
    await main.getByRole('button', { name: /^Send$/i }).click();

    await expect
      .poll(() =>
        transcript.evaluate(
          (element) => element.scrollHeight - element.scrollTop - element.clientHeight
        )
      )
      .toBeLessThanOrEqual(2);
    const [transcriptBox, composerBox] = await Promise.all([
      transcript.boundingBox(),
      main.getByRole('textbox', { name: /Ask anything/i }).boundingBox(),
    ]);
    expect(transcriptBox).not.toBeNull();
    expect(composerBox).not.toBeNull();
    expect(transcriptBox!.y + transcriptBox!.height).toBeLessThanOrEqual(composerBox!.y + 1);
  });

  test('pasted images become removable chips and ship native attachments on send', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp1',
            name: 'Website',
            workingDirectory: '/tmp/website',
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
        agent_start: () => null,
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    await page.locator('aside').first().getByRole('button', { name: /Website/i }).click();
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    await textarea.focus();

    // Paste a 1x1 PNG into the composer (ClipboardEvent with a File item).
    const pasteImage = () =>
      page.evaluate(() => {
        const target = document.querySelector('textarea');
        const bytes = atob(
          'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=='
        );
        const buffer = new Uint8Array(bytes.length);
        for (let i = 0; i < bytes.length; i += 1) buffer[i] = bytes.charCodeAt(i);
        const dataTransfer = new DataTransfer();
        dataTransfer.items.add(new File([buffer], 'tiny.png', { type: 'image/png' }));
        target?.dispatchEvent(
          new ClipboardEvent('paste', { clipboardData: dataTransfer, bubbles: true, cancelable: true })
        );
      });

    await pasteImage();
    // A pasted image is shown as the image: a thumbnail that opens full
    // size, with its generated name only in the tooltip, and a remove X.
    const firstChip = main.getByTestId('composer-attachment-image');
    await expect(firstChip).toBeVisible();
    await expect(firstChip.locator('img')).toHaveAttribute('src', /^data:image\/png;base64,/);
    await main.getByRole('button', { name: 'View pasted-image-1.png' }).click();
    // The viewer is a dialog portal on document.body, outside <main>.
    await expect(page.getByTestId('attachment-image-viewer').locator('img')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('attachment-image-viewer')).toHaveCount(0);

    // Removing the chip works.
    await main.getByRole('button', { name: /Remove attachment pasted-image-1.png/i }).click();
    await expect(main.getByTestId('composer-attachment-image')).toHaveCount(0);

    // Paste again and send: agent_start carries the image natively AND the
    // durable store path, so the model can also find it on disk.
    await pasteImage();
    await expect(main.getByRole('button', { name: 'View pasted-image-2.png' })).toBeVisible();
    await textarea.fill('Describe this image');
    await main.getByRole('button', { name: /^Send$/i }).click();

    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        const start = calls.find((call) => call.cmd === 'agent_start');
        if (!start) return false;
        const config = start.args.config as {
          attachments?: Array<{ kind?: string; dataBase64?: string; path?: string }>;
        };
        const attachment = config?.attachments?.[0];
        return (
          attachment?.kind === 'image' &&
          Boolean(attachment.dataBase64) &&
          attachment.path === '/mock/attachment_blobs/' + storedIdFor(attachment.dataBase64!)
        );
      })
      .toBeTruthy();
    expect(
      (await getTauriCalls(page)).filter((call) => call.cmd === 'attachment_store_put')
    ).toHaveLength(1);

    // The sent user message shows the image itself in the transcript,
    // served from the durable store, and it opens full size...
    const sentImage = main.getByTestId('turn-attachment-image');
    await expect(sentImage).toBeVisible();
    await expect(sentImage.locator('img')).toHaveAttribute('src', /^blob:/);
    await sentImage.getByRole('button', { name: 'View pasted-image-2.png' }).click();
    await expect(page.getByTestId('attachment-image-viewer').locator('img')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('attachment-image-viewer')).toHaveCount(0);
    // ...while the composer chip (with its remove button) clears after the send.
    await expect(
      main.getByRole('button', { name: /Remove attachment pasted-image-2.png/i })
    ).toHaveCount(0);

    // The raw image bytes stay out of the persisted ledger metadata; the
    // durable reference (id + store path) goes in instead.
    const calls = await getTauriCalls(page);
    const appended = calls.find((call) => call.cmd === 'conversation_append_user_message');
    expect(appended).toBeTruthy();
    const request = appended?.args.request as {
      attachments?: Array<Record<string, unknown>>;
    };
    const persistedImage = request?.attachments?.find((entry) => entry.kind === 'image');
    expect(persistedImage).toMatchObject({ label: 'pasted-image-2.png', mime: 'image/png' });
    expect(persistedImage?.dataBase64).toBeUndefined();
    expect(String(persistedImage?.attachmentId)).toMatch(/^[0-9a-f]{64}\.png$/);
    expect(String(persistedImage?.locator)).toMatch(/^\/mock\/attachment_blobs\//);
  });

  test('a pasted image over the 5MB inline limit is shrunk to fit, not dropped', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp1',
            name: 'Website',
            workingDirectory: '/tmp/website',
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
        agent_start: () => null,
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    await page.locator('aside').first().getByRole('button', { name: /Website/i }).click();
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    await textarea.focus();

    // A full-screen Retina screenshot's size (3024x1964). Noise defeats PNG
    // compression, so even the 2048px PNG is over 5MB and JPEG is the fit.
    const pastedBytes = await page.evaluate(async () => {
      const canvas = document.createElement('canvas');
      canvas.width = 3024;
      canvas.height = 1964;
      const context = canvas.getContext('2d')!;
      // Opaque xorshift noise: random alpha would lose entropy to the
      // canvas's premultiplied storage, and WebKit's PNG would then fit.
      const pixels = context.createImageData(canvas.width, canvas.height);
      let state = 2463534242;
      for (let i = 0; i < pixels.data.length; i += 1) {
        state ^= state << 13;
        state ^= state >>> 17;
        state ^= state << 5;
        pixels.data[i] = i % 4 === 3 ? 255 : state & 255;
      }
      context.putImageData(pixels, 0, 0);
      const blob = await new Promise<Blob>((resolve) => canvas.toBlob((b) => resolve(b!), 'image/png'));
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(new File([blob], 'image.png', { type: 'image/png' }));
      document.querySelector('textarea')?.dispatchEvent(
        new ClipboardEvent('paste', { clipboardData: dataTransfer, bubbles: true, cancelable: true })
      );
      return blob.size;
    });
    expect(pastedBytes).toBeGreaterThan(5 * 1024 * 1024);

    await expect(main.getByRole('button', { name: 'View pasted-image-1.jpg' })).toBeVisible();
    await textarea.fill('What is on this screen?');
    await main.getByRole('button', { name: /^Send$/i }).click();

    await expect
      .poll(async () => {
        const start = (await getTauriCalls(page)).find((call) => call.cmd === 'agent_start');
        const attachment = (start?.args.config as {
          attachments?: Array<{ kind?: string; mime?: string; dataBase64?: string }>;
        } | undefined)?.attachments?.[0];
        if (attachment?.kind !== 'image' || !attachment.dataBase64) return null;
        return { mime: attachment.mime, fits: (attachment.dataBase64.length * 3) / 4 <= 5 * 1024 * 1024 };
      })
      .toEqual({ mime: 'image/jpeg', fits: true });
  });

  test('Cmd+V with no text field focused attaches the image to the composer', async ({ page }) => {
    await installTauriMock(page);
    await page.goto('/');
    const main = page.locator('main');
    await expect(main.getByRole('textbox', { name: /Ask anything/i })).toBeVisible();
    await page.evaluate(() => {
      (document.activeElement as HTMLElement | null)?.blur();
      const bytes = atob(
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=='
      );
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(
        new File([Uint8Array.from(bytes, (c) => c.charCodeAt(0))], 'tiny.png', { type: 'image/png' })
      );
      document.body.dispatchEvent(
        new ClipboardEvent('paste', { clipboardData: dataTransfer, bubbles: true, cancelable: true })
      );
    });
    await expect(main.getByRole('button', { name: 'View pasted-image-1.png' })).toBeVisible();
    await expect(main.getByRole('textbox', { name: /Ask anything/i })).toBeFocused();
  });

  test('an image the webview hands over as an empty file list is read from the native clipboard', async ({ page }) => {
    // WKWebView's paste of an HEIC clipboard image: types ["Files"], no files.
    await installTauriMock(page, {
      defaults: {
        attachment_clipboard_image: () =>
          'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==',
      },
    });
    await page.goto('/');
    const main = page.locator('main');
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    await textarea.focus();
    await page.evaluate(() => {
      const event = new Event('paste', { bubbles: true, cancelable: true });
      Object.defineProperty(event, 'clipboardData', {
        value: { types: ['Files'], files: [], items: [] },
      });
      document.querySelector('textarea')?.dispatchEvent(event);
    });
    await expect(main.getByRole('button', { name: 'View pasted-image-1.png' })).toBeVisible();
    expect((await getTauriCalls(page)).some((call) => call.cmd === 'attachment_clipboard_image')).toBe(true);
  });

  test('a pasted image in a type providers refuse is sent as PNG', async ({ page }) => {
    await installTauriMock(page, { defaults: { agent_start: () => null } });
    await page.goto('/');
    const main = page.locator('main');
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    await textarea.focus();
    // A 1x1 BMP: decodable in every engine, refused by the attachment store.
    await page.evaluate(() => {
      const bmp = new Uint8Array(58);
      const view = new DataView(bmp.buffer);
      bmp.set([0x42, 0x4d]);
      view.setUint32(2, 58, true);
      view.setUint32(10, 54, true);
      view.setUint32(14, 40, true);
      view.setInt32(18, 1, true);
      view.setInt32(22, 1, true);
      view.setUint16(26, 1, true);
      view.setUint16(28, 24, true);
      bmp.set([0x20, 0x80, 0xe0], 54);
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(new File([bmp], 'image.bmp', { type: 'image/bmp' }));
      document.querySelector('textarea')?.dispatchEvent(
        new ClipboardEvent('paste', { clipboardData: dataTransfer, bubbles: true, cancelable: true })
      );
    });
    await expect(main.getByRole('button', { name: 'View pasted-image-1.png' })).toBeVisible();
    await textarea.fill('What color is this?');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect
      .poll(async () => {
        const start = (await getTauriCalls(page)).find((call) => call.cmd === 'agent_start');
        return (start?.args.config as { attachments?: Array<{ mime?: string }> } | undefined)?.attachments?.[0]?.mime ?? null;
      })
      .toBe('image/png');
  });

  test('a stopped message can be edited and re-sent, attachments intact', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp1',
            name: 'Website',
            workingDirectory: '/tmp/website',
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
        agent_start: ({ sessionId }) => {
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:turn_start', { sessionId, iteration: 1 });
            (window as any).__TAURI_MOCK_EMIT__?.('agent:thinking', { sessionId });
          }, 0);
          return null;
        },
        // The backend unwinds a stopped run through agent:error; without it
        // the lane never clears and the composer stays in its running state.
        agent_stop: ({ sessionId }) => {
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:error', {
              sessionId,
              error: 'SimpleLoop run failed: Run stopped by user',
            });
          }, 0);
          return null;
        },
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    await page.locator('aside').first().getByRole('button', { name: /Website/i }).click();
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    await textarea.focus();

    const pasteImage = () =>
      page.evaluate(() => {
        const target = document.querySelector('textarea');
        const bytes = atob(
          'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=='
        );
        const buffer = new Uint8Array(bytes.length);
        for (let i = 0; i < bytes.length; i += 1) buffer[i] = bytes.charCodeAt(i);
        const dataTransfer = new DataTransfer();
        dataTransfer.items.add(new File([buffer], 'tiny.png', { type: 'image/png' }));
        target?.dispatchEvent(
          new ClipboardEvent('paste', { clipboardData: dataTransfer, bubbles: true, cancelable: true })
        );
      });

    await pasteImage();
    await pasteImage();
    await expect(main.getByRole('button', { name: 'View pasted-image-1.png' })).toBeVisible();
    await expect(main.getByRole('button', { name: 'View pasted-image-2.png' })).toBeVisible();
    await textarea.fill('Compare these charts for Q3');
    await main.getByRole('button', { name: /^Send$/i }).click();

    // Stop the run: the sent message is stranded in the transcript.
    const stop = main
      .locator('button[title="Stop"], button[data-instant-tooltip-title="Stop"]')
      .first();
    await expect(stop).toBeVisible();
    await stop.click();
    await expect(main.getByRole('button', { name: /^Send$/i })).toBeVisible();

    // A stopped run's Edit control is the way to retry it, so it shows
    // without hover. Playwright counts opacity 0 as visible: read it.
    await page.mouse.move(0, 0);
    const edit = main.getByTestId('edit-user-turn');
    await expect(edit).toHaveCSS('opacity', '1');

    // Edit pulls it back, with both images still attached and removable.
    await edit.click();
    await expect(main.getByTestId('workroom-editing-banner')).toContainText(
      'Editing your last message'
    );
    await expect(main.getByTestId('editing-attachments-lost')).toHaveCount(0);
    await expect(textarea).toHaveValue('Compare these charts for Q3');
    await expect(
      main.getByRole('button', { name: /Remove attachment pasted-image-1.png/i })
    ).toBeVisible();
    await expect(
      main.getByRole('button', { name: /Remove attachment pasted-image-2.png/i })
    ).toBeVisible();

    const sentBefore = (await getTauriCalls(page)).filter(
      (call) => call.cmd === 'conversation_append_user_message'
    ).length;

    await textarea.fill('Compare these charts for Q4, not Q3');
    await main.getByRole('button', { name: /^Send$/i }).click();

    // The re-send replaces the original rather than following it, and the
    // image bytes still reach the agent.
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        const appends = calls.filter(
          (call) => call.cmd === 'conversation_append_user_message'
        );
        if (appends.length <= sentBefore) return null;
        return (appends.at(-1)?.args.request as { editOfMessageId?: string | null })
          ?.editOfMessageId;
      })
      .toBeTruthy();
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        const starts = calls.filter((call) => call.cmd === 'agent_start');
        const config = starts.at(-1)?.args.config as {
          attachments?: Array<{ kind?: string; dataBase64?: string }>;
        };
        return (config?.attachments ?? []).filter(
          (attachment) => attachment.kind === 'image' && Boolean(attachment.dataBase64)
        ).length;
      })
      .toBe(2);

    // The transcript shows the reworded message once; the original is gone.
    const userTurns = main.getByTestId('conversation-user-turn');
    await expect(userTurns.getByText('Compare these charts for Q4, not Q3')).toBeVisible();
    await expect(userTurns).toHaveCount(1);
    await expect(main.getByTestId('workroom-editing-banner')).toHaveCount(0);
  });

  test('cancelling an edit restores nothing and leaves the original message alone', async ({
    page,
  }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp1',
            name: 'Website',
            workingDirectory: '/tmp/website',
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
        agent_start: ({ sessionId }) => {
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:done', { sessionId, content: 'Done.' });
          }, 50);
          return null;
        },
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    await page.locator('aside').first().getByRole('button', { name: /Website/i }).click();
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    await textarea.fill('Original wording');
    await main.getByRole('button', { name: /^Send$/i }).click();
    const userTurn = main.getByTestId('conversation-user-turn');
    await expect(userTurn.getByText('Original wording')).toBeVisible();

    // A finished run keeps Edit behind hover.
    await expect(main.getByText('Done.', { exact: true })).toBeVisible();
    await page.mouse.move(0, 0);
    const edit = main.getByTestId('edit-user-turn');
    await expect(edit).toHaveCSS('opacity', '0');
    await userTurn.hover();
    await expect(edit).toHaveCSS('opacity', '1');

    await edit.click();
    await expect(textarea).toHaveValue('Original wording');
    await main.getByRole('button', { name: /Cancel editing/i }).click();

    await expect(main.getByTestId('workroom-editing-banner')).toHaveCount(0);
    await expect(textarea).toHaveValue('');
    await expect(userTurn.getByText('Original wording')).toBeVisible();
  });

  test('warns when the selected model cannot view attached images', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        // GLM-5.2 is supports_vision=false in the catalog; the composer
        // must say so as soon as an image is attached.
        get_settings: () => ({
          defaultProvider: { providerType: 'zai', model: 'glm-5.2', apiKeyId: 'zai' },
          agent: {},
          extensions: { runTree: true },
        }),
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    await textarea.focus();
    await page.evaluate(() => {
      const target = document.querySelector('textarea');
      const bytes = atob(
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=='
      );
      const buffer = new Uint8Array(bytes.length);
      for (let i = 0; i < bytes.length; i += 1) buffer[i] = bytes.charCodeAt(i);
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(new File([buffer], 'tiny.png', { type: 'image/png' }));
      target?.dispatchEvent(
        new ClipboardEvent('paste', { clipboardData: dataTransfer, bubbles: true, cancelable: true })
      );
    });

    await expect(main.getByRole('button', { name: 'View pasted-image-1.png' })).toBeVisible();
    const warning = main.getByText(/can’t view images/);
    await expect(warning).toBeVisible();

    // Removing the image clears the warning.
    await main.getByRole('button', { name: /Remove attachment pasted-image-1.png/i }).click();
    await expect(warning).toHaveCount(0);
  });

  test('no vision warning before a model is chosen', async ({ page }) => {
    // A fresh install's managed default shows as "Choose model" and cannot
    // run, and the catalog marks it text-only: warning about it would blame
    // a model the user never picked.
    await installTauriMock(page, {
      defaults: {
        get_settings: () => ({
          defaultProvider: { providerType: 'glasswork_pro', model: 'glassrouter/auto' },
          agent: {},
          extensions: { runTree: true },
        }),
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    await expect(main.getByRole('button', { name: /Choose model/ })).toBeVisible();
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    await textarea.focus();
    await page.evaluate(() => {
      const bytes = atob(
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=='
      );
      const buffer = new Uint8Array(bytes.length);
      for (let i = 0; i < bytes.length; i += 1) buffer[i] = bytes.charCodeAt(i);
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(new File([buffer], 'tiny.png', { type: 'image/png' }));
      document.querySelector('textarea')?.dispatchEvent(
        new ClipboardEvent('paste', { clipboardData: dataTransfer, bubbles: true, cancelable: true })
      );
    });

    await expect(main.getByRole('button', { name: 'View pasted-image-1.png' })).toBeVisible();
    await expect(main.getByText(/can’t view images/)).toHaveCount(0);
  });

  test('activity keeps chronological Thinking runs and nests rich and raw action detail', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp1',
            name: 'Website',
            workingDirectory: '/tmp/website',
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
        agent_start: ({ sessionId }) => {
          setTimeout(() => {
            const emit = (window as any).__TAURI_MOCK_EMIT__;
            emit?.('agent:turn_start', { sessionId, iteration: 1 });
            emit?.('agent:progress', {
              sessionId,
              iteration: 1,
              phase: 'model_waiting',
              content: 'OpenAI accepted the request; waiting for the first model output...',
            });
            emit?.('agent:thinking', { sessionId });
            emit?.('agent:reasoning_delta', {
              sessionId,
              iteration: 1,
              delta:
                'I need to reconcile the cash flow sheet first. Then I will check every tie-out on the balance sheet before drafting the answer.',
            });
          }, 100);
          setTimeout(() => {
            const emit = (window as any).__TAURI_MOCK_EMIT__;
            emit?.('agent:tool_execution_start', {
              sessionId,
              toolName: 'inspect',
              toolInput: JSON.stringify({
                target: '4ac89f71fd78467c89f42cd053ca55e9',
                request: { type: 'summary', sheet: 'BS YTD 2026 Aug' },
              }),
            });
            emit?.('agent:tool_execution_end', {
              sessionId,
              toolName: 'inspect',
              result: JSON.stringify({
                resourceId: '4ac89f71fd78467c89f42cd053ca55e9',
                sheet: 'BS YTD 2026 Aug',
              }),
              activity: {
                kind: 'user_action',
                action: 'review',
                subject: 'BS YTD 2026 Aug',
                summary: 'Reviewed values, formulas, formatting, and workbook structure.',
                details: [
                  'Compared the balance-sheet formulas with the source schedule and reviewed the full selected range for hardcoded values and inconsistent dependencies.',
                ],
                failed: false,
              },
              isError: false,
              durationMs: 840,
            });
          }, 350);
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:progress', {
              sessionId,
              iteration: 1,
              phase: 'diagnosing',
              content: 'The cause is confirmed: BS_YTD_2026_Aug!F15 is hardcoded to zero, while IS_YTD_2026_Aug!F9 points to the annual full-year schedule and must be reconciled before handoff.',
            });
          }, 600);
          setTimeout(() => {
            const emit = (window as any).__TAURI_MOCK_EMIT__;
            emit?.('agent:turn_start', { sessionId, iteration: 2 });
            emit?.('agent:thinking', { sessionId });
            emit?.('agent:reasoning_delta', {
              sessionId,
              iteration: 2,
              delta: 'The first review is complete. I will now repair the formula and verify every affected balance.',
            });
          }, 1_000);
          return null;
        },
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    await page.locator('aside').first().getByRole('button', { name: /Website/i }).click();
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    await textarea.fill('Build the model');
    await main.getByRole('button', { name: /^Send$/i }).click();

    // Each contiguous reasoning run stays where it happened in the timeline.
    const toggles = main.getByTestId('run-thinking-toggle');
    await expect(toggles).toHaveCount(1);
    await expect(toggles.first()).toContainText('I need to reconcile the cash flow sheet first.');
    await expect(main.getByText(/check every tie-out on the balance sheet/)).toHaveCount(0);
    await expect(main.getByTestId('run-current-activity')).toHaveCount(0);
    await expect(main.getByText(/OpenAI accepted the request/)).toHaveCount(0);

    await toggles.first().click();
    await expect(main.getByText(/check every tie-out on the balance sheet/)).toBeVisible();

    await expect(toggles).toHaveCount(2);
    const secondThinking = toggles.nth(1);
    await expect(secondThinking).toContainText('The cause is confirmed: BS_YTD_2026_Aug!F15');
    await secondThinking.click();
    const longProgress = main.getByText(/The cause is confirmed: BS_YTD_2026_Aug!F15/).last();
    await expect(longProgress).toBeVisible();
    await expect(longProgress).toHaveCSS('white-space', 'pre-wrap');
    await expect(main.getByText(/I will now repair the formula and verify every affected balance/))
      .toBeVisible();

    const action = main.getByRole('button', {
      name: 'Details for Reviewed the BS YTD 2026 Aug',
    });
    await expect(action).toBeVisible();
    const timelineItems = main.locator('ol > li');
    await expect(timelineItems.nth(0)).toContainText('Thinking');
    await expect(timelineItems.nth(1)).toContainText('Reviewed the BS YTD 2026 Aug');
    await expect(timelineItems.nth(2)).toContainText('Thinking');
    await action.click();
    const actionItem = action.locator('xpath=ancestor::li');
    const narrative = actionItem.getByTestId('run-activity-detail').first();
    await expect(narrative).toContainText('Reviewed values, formulas, formatting, and workbook structure.');
    await expect(actionItem.getByTestId('run-technical-details')).toHaveCount(0);

    await actionItem.getByTestId('run-technical-toggle').click();
    const technical = actionItem.getByTestId('run-technical-details');
    await expect(technical).toContainText('Spreadsheet inspection');
    await expect(technical).toContainText('BS YTD 2026 Aug');
    await expect(actionItem.getByTestId('run-raw-evidence')).toHaveCount(0);
    await actionItem.getByTestId('run-raw-evidence-toggle').click();
    const rawEvidence = actionItem.getByTestId('run-raw-evidence');
    await expect(rawEvidence).toContainText('inspect');
    await expect(rawEvidence).toContainText('4ac89f71fd78467c89f42cd053ca55e9');

    // Service charges are host receipts, not model Thinking or retry status.
    const start = (await getTauriCalls(page)).find((call) => call.cmd === 'agent_start');
    await page.evaluate((sessionId) => {
      const emit = (window as any).__TAURI_MOCK_EMIT__;
      emit?.('agent:service_usage', { sessionId, toolName: 'search', usage: {
        provider: 'kimi', service: 'search_pro', usageStatus: 'estimated', estimatedCostUsd: 0.003,
      } });
      emit?.('agent:service_usage', { sessionId, toolName: 'search', usage: {
        provider: 'zai', service: 'search-prime', usageStatus: 'unknown', estimatedCostUsd: null,
      } });
    }, start?.args.sessionId);
    await expect(main.getByRole('button', { name: 'Details for kimi search_pro: $0.003 estimated', exact: true })).toBeVisible();
    await expect(main.getByRole('button', { name: 'Details for zai search-prime: cost unknown', exact: true })).toBeVisible();
    await expect(main.getByRole('button', { name: 'Details for Service subtotal: cost unknown; partial estimate $0.003', exact: true })).toBeVisible();
    await expect(main.getByText('Recovered from a temporary model issue', { exact: true })).toHaveCount(0);
  });

  test('running composer swaps to Stop, steers on Enter, and queues on Alt+Enter', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp1',
            name: 'Website',
            workingDirectory: '/tmp/website',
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
        agent_start: ({ sessionId }) => {
          // Long enough that the run is still live through every queue
          // assertion below; the test drives its own Stop at the end.
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:done', { sessionId, content: 'All done.' });
          }, 20000);
          return null;
        },
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    await page.locator('aside').first().getByRole('button', { name: /Website/i }).click();
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    await textarea.fill('First task');
    await main.getByRole('button', { name: /^Send$/i }).click();

    // Run active + empty draft: the send button becomes Stop. The instant
    // tooltip system moves `title` into a data attribute after interaction,
    // so match either form.
    const stop = main.locator('button[title="Stop"], button[data-instant-tooltip-title="Stop"]').first();
    await expect(stop).toBeVisible();
    await expect(main.getByTestId('run-current-activity')).toBeVisible();
    await expect(main.getByTestId('run-current-activity')).not.toBeEmpty();

    // On a numbered line plain Enter continues the list, so the hint names
    // the explicit steer chord instead of promising that Enter steers.
    await textarea.fill('1. Also check the PDF');
    await expect(main.getByTestId('run-queue-chords')).toHaveText(/^(⌘⏎|Ctrl\+Enter) steers this run/);

    // Typing turns the primary action into Steer, and prints both chords so
    // the deferred one is discoverable.
    await textarea.fill('Queued follow-up');
    await expect(
      main
        .locator('button[title="Steer run"], button[data-instant-tooltip-title="Steer run"]')
        .first()
    ).toBeVisible();
    await expect(main.getByTestId('run-queue-chords')).toContainText('Enter steers this run');

    // Alt/Option+Enter defers: the message waits for the run to finish.
    await textarea.press('Alt+Enter');
    await expect(main.getByText('Queued', { exact: true })).toBeVisible();
    await expect(main.getByText('Queued follow-up')).toBeVisible();
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.some(
          (call) => call.cmd === 'agent_runtime_queue_message' && call.args.mode === 'follow_up'
        );
      })
      .toBeTruthy();

    // Identical pending prompts still represent separate deliveries. The
    // app listener and mounted composer must consume only one chip per event.
    await textarea.fill('Queued follow-up');
    await textarea.press('Alt+Enter');
    await expect(main.getByTitle('Deliver at the next tool-call boundary')).toHaveCount(2);
    const activeSessionId = (await getTauriCalls(page)).find((call) => call.cmd === 'agent_start')?.args.sessionId;
    await page.evaluate((sessionId) => {
      (window as any).__TAURI_MOCK_EMIT__?.('agent:queued_message', {
        sessionId, mode: 'follow_up', prompt: 'Queued follow-up',
      });
    }, activeSessionId);
    await expect(main.getByTitle('Deliver at the next tool-call boundary')).toHaveCount(1);

    // Steer converts the chip at the next tool-call boundary.
    await main.getByTitle('Deliver at the next tool-call boundary').click();
    await expect(main.getByTitle('Deliver at the next tool-call boundary')).toHaveCount(0);
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return (
          calls.some((call) => call.cmd === 'agent_runtime_queue_remove') &&
          calls.some(
            (call) => call.cmd === 'agent_runtime_queue_message' && call.args.mode === 'steer'
          )
        );
      })
      .toBeTruthy();

    // Plain Enter steers directly, without a trip through the chip.
    await textarea.fill('Use last year figures');
    await textarea.press('Enter');
    await expect(main.getByText('Use last year figures')).toBeVisible();
    await expect(main.getByText('Queued', { exact: true })).toHaveCount(0);
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return (
          calls.filter(
            (call) => call.cmd === 'agent_runtime_queue_message' && call.args.mode === 'steer'
          ).length === 2
        );
      })
      .toBeTruthy();

    // Stop clears the chips, restores the text into the draft, and stops the run.
    await stop.click();
    await expect(main.getByText('Steer', { exact: true })).toHaveCount(0);
    await expect(textarea).toHaveValue(/Queued follow-up/);
    await expect(textarea).toHaveValue(/Use last year figures/);
    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'agent_stop')).toBeTruthy();
  });

  test('a run that ends before taking a queued message hands its text back to the draft', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp1',
            name: 'Website',
            workingDirectory: '/tmp/website',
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
        agent_start: () => null,
      },
    });

    await page.goto('/');
    const main = page.locator('main');
    await page.locator('aside').first().getByRole('button', { name: /Website/i }).click();
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });
    await textarea.fill('First task');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect(
      main.locator('button[title="Stop"], button[data-instant-tooltip-title="Stop"]').first()
    ).toBeVisible();

    await textarea.fill('Then export a PDF');
    await textarea.press('Alt+Enter');
    await expect(main.getByText('Queued', { exact: true })).toBeVisible();
    await expect(textarea).toHaveValue('');

    // The run answers without draining the follow-up; the backend drops its
    // queue with it, so the chip's text is the only copy left.
    const sessionId = (await getTauriCalls(page)).find((call) => call.cmd === 'agent_start')?.args.sessionId;
    await page.evaluate((id) => {
      (window as any).__TAURI_MOCK_EMIT__?.('agent:done', { sessionId: id, content: 'All done.' });
    }, sessionId);

    await expect(main.getByText('Queued', { exact: true })).toHaveCount(0);
    await expect(textarea).toHaveValue('Then export a PDF');
  });

  test('a running project does not block starting work in another project', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listConcurrentProjects,
        agent_start: () => null,
      },
    });

    await page.goto('/');
    const aside = page.locator('aside').first();
    const main = page.locator('main');
    const textarea = main.getByRole('textbox', { name: /Ask anything/i });

    await aside.getByRole('button', { name: /Website folder/i }).click();
    await textarea.fill('Build the website');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect(
      main.locator('button[title="Stop"], button[data-instant-tooltip-title="Stop"]').first()
    ).toBeVisible();

    await aside.getByRole('button', { name: /Finance folder/i }).click();
    await expect(textarea).toBeEnabled();
    await textarea.fill('Build the finance model');
    await main.getByRole('button', { name: /^Send$/i }).click();

    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.filter((call) => call.cmd === 'agent_start').length;
      })
      .toBe(2);
  });
});
