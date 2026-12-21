import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { WorkbenchSession } from '@/lib/workbench';
import type { WorkroomTurn } from '@/stores/surfaceSessionStore';

const mocks = vi.hoisted(() => ({
  queueAgentRun: vi.fn(async () => undefined),
  getApiKey: vi.fn(async () => 'test-key'),
  workroomToolsForProduct: vi.fn(async () => ['inspect', 'spreadsheet_edit']),
  tauriInvoke: vi.fn(),
  settings: {
    defaultProvider: { providerType: 'anthropic', model: 'test-model' },
  } as Record<string, unknown> | null,
  projects: [] as Array<Record<string, unknown>>,
  fullAccess: true,
  sessions: {} as Record<string, WorkbenchSession>,
  listSessions: vi.fn(),
  deleteSession: vi.fn(),
  agentStop: vi.fn(async () => undefined),
  latestForRuns: vi.fn(),
}));

vi.mock('@/lib/tauri', () => ({
  api: {
    workroomToolsForProduct: mocks.workroomToolsForProduct,
    attachmentStorePut: (request: { dataBase64: string; mime: string }) => ({
      attachmentId: 'abc.png',
      path: '/data/attachment_blobs/abc.png',
      mime: request.mime,
      sizeBytes: 3,
    }),
    workbenchListSessions: mocks.listSessions,
    workbenchDeleteSession: mocks.deleteSession,
    agentStop: mocks.agentStop,
    workbenchUpsertSession: vi.fn(),
    workbenchAppendCommand: vi.fn(),
    artifactVersionLatestForRuns: mocks.latestForRuns,
  },
  tauriInvoke: mocks.tauriInvoke,
  tauriListen: vi.fn(async () => () => undefined),
}));

type LedgerRequest = Record<string, string | number | boolean | null | undefined>;

/** In-memory stand-in for the conversation ledger commands the Workmate run
 *  path exercises; per-test overrides swap individual command results. */
function ledgerInvokeImplementation(
  overrides: Record<string, (request: LedgerRequest) => unknown> = {}
) {
  return async (command: string, payload?: Record<string, unknown>) => {
    const request = (payload?.request ?? {}) as LedgerRequest;
    if (overrides[command]) return overrides[command](request);
    switch (command) {
      case 'conversation_ensure_thread':
        return {
          id: request.threadId,
          projectId: request.projectId ?? null,
          title: request.title,
          mode: request.mode,
          pinned: false,
          sortOrder: 0,
          createdAt: '2026-01-01T00:00:00Z',
          updatedAt: '2026-01-01T00:00:00Z',
        };
      case 'conversation_append_user_message':
        return {
          id: 'msg-user-1',
          threadId: request.threadId,
          role: 'user',
          mode: request.mode,
          content: request.content,
          contentFormat: 'markdown',
          status: 'complete',
          source: 'user',
          createdAt: '2026-01-01T00:00:01Z',
        };
      case 'conversation_start_run':
        return {
          id: 'run-1',
          threadId: request.threadId,
          userMessageId: request.userMessageId,
          mode: request.mode,
          status: 'running',
          startedAt: '2026-01-01T00:00:01Z',
        };
      case 'conversation_build_context':
        return { snapshot: {}, prompt: `<context>\n${request.currentPrompt}` };
      case 'conversation_finalize_run':
        return {
          run: {
            id: request.runId,
            threadId: 'workmate-run:cs1',
            userMessageId: 'msg-user-1',
            mode: 'workmate',
            status: request.status,
            startedAt: '2026-01-01T00:00:01Z',
          },
          message: null,
          citations: [],
        };
      default:
        throw new Error(`unexpected tauri command: ${command}`);
    }
  };
}

function invokedRequests(command: string): LedgerRequest[] {
  return mocks.tauriInvoke.mock.calls
    .filter(([called]) => called === command)
    .map(([, payload]) => ((payload as Record<string, unknown>)?.request ?? {}) as LedgerRequest);
}

vi.mock('@/stores/agentStore', () => ({
  useAgentStore: { getState: () => ({ queueAgentRun: mocks.queueAgentRun }) },
}));

vi.mock('@/stores/settingsStore', () => ({
  useSettingsStore: {
    getState: () => ({ settings: mocks.settings, getApiKey: mocks.getApiKey }),
  },
}));

vi.mock('@/stores/projectStore', () => ({
  useProjectStore: { getState: () => ({ projects: mocks.projects }) },
}));

vi.mock('@/stores/surfaceSessionStore', () => ({
  useSurfaceSessionStore: { getState: () => ({ fullAccess: mocks.fullAccess, workbenchSessions: mocks.sessions, turns: [] }) },
}));

import {
  latestSavedSibling,
  workbenchAgentSessionId,
  workbenchDisplayCommand,
  workbenchRunTask,
  workbenchRuntimeIdFor,
  workbenchThreadIdFor,
  isWorkbenchAgentSession,
  listAdoptableThreads,
  listWorkbenchSessions,
  peekWorkbenchSessions,
  deleteWorkbenchSession,
  loadWorkbenchChatTranscript,
  startWorkbenchAgentRun,
} from './workbenchService';

function spreadsheetSession(): WorkbenchSession {
  return {
    id: 'cs1',
    projectId: 'p1',
    kind: 'spreadsheet',
    title: 'Model workbook',
    sourcePath: '/tmp/model.xlsx',
    importModel: {
      format: 'xlsx',
      summary: 'imported',
      textPreview: '',
      spreadsheet: {
        modelId: 'model-123',
        snapshotId: null,
        duckdbPath: null,
        sheets: [
          { name: 'Sheet1', rows: [] },
          { name: 'Assumptions', rows: [] },
        ],
      },
    },
    createdAt: '2026-01-01T00:00:00Z',
    updatedAt: '2026-01-01T00:00:00Z',
    currentVersionId: 'cs1:v1',
    versions: [],
    patches: [],
    comments: [],
    links: [],
    provenance: [],
    commands: [],
  };
}

describe('Workbench list reconciliation', () => {
  beforeEach(() => { mocks.sessions = {}; });

  it('keeps a saved version when an older list snapshot finishes afterward, even at the same timestamp', async () => {
    const original = spreadsheetSession();
    mocks.sessions = { [original.id]: original };
    let finish!: (sessions: WorkbenchSession[]) => void;
    mocks.listSessions.mockReturnValueOnce(new Promise<WorkbenchSession[]>((resolve) => { finish = resolve; }));
    const pending = listWorkbenchSessions({ projectId: 'p1' });
    const saved = { ...original, sourcePath: '/tmp/model_v02.xlsx', currentVersionId: 'cs1:v2' };
    mocks.sessions = { [saved.id]: saved };
    finish([original]);
    expect(await pending).toEqual([saved]);
    expect(peekWorkbenchSessions({ projectId: 'p1' })).toEqual([saved]);
  });

  it.each([true, false])('does not resurrect a document deleted while a list snapshot is pending (hydrated: %s)', async (hydrated) => {
    const original = { ...spreadsheetSession(), id: `deleted-during-list-${hydrated}`, threadId: 'adopted-thread' };
    mocks.sessions = hydrated ? { [original.id]: original } : {};
    let finish!: (sessions: WorkbenchSession[]) => void;
    mocks.listSessions.mockReturnValueOnce(new Promise<WorkbenchSession[]>((resolve) => { finish = resolve; }));
    const pending = listWorkbenchSessions({});
    mocks.deleteSession.mockResolvedValueOnce(original);
    mocks.agentStop.mockResolvedValue(undefined);
    await deleteWorkbenchSession(original);
    // A run on the document is stopped before its rows are deleted.
    // The run is keyed by the adopted thread, not by the document.
    expect(mocks.agentStop).toHaveBeenLastCalledWith('workmate-run:adopted-thread');
    expect(mocks.agentStop.mock.invocationCallOrder.at(-1)!).toBeLessThan(mocks.deleteSession.mock.invocationCallOrder.at(-1)!);
    mocks.sessions = {};
    finish([original]);
    expect(await pending).toEqual([]);
    expect(peekWorkbenchSessions({})).toEqual([]);
  });

  it('keeps a document created during a list request and respects the requested scope', async () => {
    let finish!: (sessions: WorkbenchSession[]) => void;
    mocks.listSessions.mockReturnValueOnce(new Promise<WorkbenchSession[]>((resolve) => { finish = resolve; }));
    const pending = listWorkbenchSessions({ projectId: 'p1', kind: 'spreadsheet' });
    const created = { ...spreadsheetSession(), id: 'created-during-list' };
    const other = { ...created, id: 'other-project', projectId: 'p2' };
    mocks.sessions = { [created.id]: created, [other.id]: other };
    finish([]);
    expect(await pending).toEqual([created]);
  });
});

describe('workbenchRunTask', () => {
  it('binds the run to one explicit active target without teaching operation internals', () => {
    const task = workbenchRunTask(spreadsheetSession(), 'Enter 10 into cell J156');
    expect(task).toBe(
      'Active workbook target: model-123. Use this exact target to inspect or edit the current workbook; it is already open in Workbench. Use a new path when the user requests a separate workbook.\n' +
      'Workbook source path: /tmp/model.xlsx.\n\n' +
      'User request:\nEnter 10 into cell J156'
    );
    expect(task).not.toContain('Example');
    expect(task).not.toContain('SELECT ');
    expect(task).not.toContain('spreadsheet_model_');
    expect(task).not.toContain('spreadsheet_edit(');
    expect(task.endsWith('User request:\nEnter 10 into cell J156')).toBe(true);
  });

  it('distinguishes a sibling output beside the source from a relative project path', () => {
    const task = workbenchRunTask(
      spreadsheetSession(),
      'Create a separate QA amounts.xlsx beside this workbook',
      '/tmp/project'
    );
    expect(task).toContain(
      'Project folder: /tmp/project. Relative paths resolve against this project folder, not the open document\'s folder.'
    );
    expect(task).toContain('Workbook source path: /tmp/model.xlsx.');
    expect(task).toContain('Use a new path when the user requests a separate workbook.');
    expect(task).toContain('To save beside the open document, use its full source path and a full output path in the same folder.');
    expect(task).toContain('Inspect the project folder to discover supporting document paths');
  });

  it('describes an open PNG or JPEG as an image, not a word document', () => {
    const image: WorkbenchSession = {
      ...spreadsheetSession(),
      kind: 'word',
      sourcePath: '/tmp/flyer/flyer.png',
      importModel: { format: 'png', summary: 'Image preview', textPreview: '' },
    };
    const task = workbenchRunTask(image, 'What does the headline say?');
    expect(task).toContain('The open image is the file /tmp/flyer/flyer.png.');
    expect(task).not.toContain('document');
  });

  it('names an open PDF a PDF document, not a word document', () => {
    const pdf: WorkbenchSession = {
      ...spreadsheetSession(),
      kind: 'word',
      sourcePath: '/tmp/w9-form.pdf',
      importModel: { format: 'pdf', summary: 'PDF', textPreview: '' },
    };
    const task = workbenchRunTask(pdf, 'Fill in the form');
    expect(task).toContain('The open PDF document is the file /tmp/w9-form.pdf.');
    expect(task).not.toContain('word document');
  });

  it.each([
    ['word', 'docx', '/tmp/memo.docx', 'The open Word document is the file /tmp/memo.docx.'],
    ['slides', 'pptx', '/tmp/deck.pptx', 'The open Slides document is the file /tmp/deck.pptx.'],
  ] as const)('names an open %s session by its mode label', (kind, format, sourcePath, line) => {
    const session: WorkbenchSession = {
      ...spreadsheetSession(),
      kind,
      sourcePath,
      importModel: { format, summary: 'Document', textPreview: '' },
    };
    expect(workbenchRunTask(session, 'Tighten it')).toContain(line);
  });

  it.each([
    ['word', 'The open Word document has no saved file yet.'],
    ['slides', 'The open Slides document has no saved file yet.'],
  ] as const)('tells a pathless %s session which surface it is in', (kind, line) => {
    // A legacy or demo session from newWorkbenchSession has no sourcePath;
    // the system prompt still calls the open artifact the primary surface.
    const session: WorkbenchSession = { ...spreadsheetSession(), kind, sourcePath: null, importModel: null };
    expect(workbenchRunTask(session, 'Draft it')).toBe(`${line}\n\nUser request:\nDraft it`);
  });

  it('names the latest version this conversation saved beside the open document', () => {
    const pdf: WorkbenchSession = {
      ...spreadsheetSession(),
      kind: 'word',
      sourcePath: '/tmp/w9-form.pdf',
      importModel: { format: 'pdf', summary: 'PDF', textPreview: '' },
    };
    const task = workbenchRunTask(pdf, 'Check the fill', null, '/tmp/w9-form_v03.pdf');
    expect(task).toContain(
      'The open PDF document is the file /tmp/w9-form.pdf.\nThe latest saved version from this conversation is /tmp/w9-form_v03.pdf.'
    );
    expect(workbenchRunTask(pdf, 'Check the fill')).not.toContain('latest saved version');
  });

  it('falls back to the source file when no model is linked', () => {
    const session = { ...spreadsheetSession(), importModel: null };
    const task = workbenchRunTask(session, 'Summarize it');
    expect(task).toContain('the file /tmp/model.xlsx');
    expect(task).not.toContain('spreadsheet model');
    expect(task).toContain('User request:\nSummarize it');
  });
});

describe('latestSavedSibling', () => {
  const chips = (threadKey: string, paths: string[]): WorkroomTurn => ({
    id: `artifacts:${paths[0]}`, runId: 'run', threadKey, role: 'agent', content: '', createdAt: 1,
    result: {
      kind: 'artifact_versions', projectId: null,
      versions: paths.map((path) => ({ id: path, surface: 'workroom', artifactType: 'pdf', versionType: 'auto', title: path, path, metadataJson: '{}', createdAt: 1 })),
    },
  });
  const turns = [
    chips('workmate:t1', ['/tmp/w9-form_v02.pdf', '/tmp/notes.docx']),
    chips('workmate:t1', ['/tmp/w9-form_v03.pdf']),
    chips('workmate:other', ['/tmp/w9-form_v09.pdf']),
  ];

  it('returns this conversation\'s highest saved sibling of the open file', () => {
    expect(latestSavedSibling(turns, 'workmate:t1', '/tmp/w9-form.pdf')).toBe('/tmp/w9-form_v03.pdf');
  });

  it('never names a non-sibling the run saved, whatever its ordinal', () => {
    // Same thread, higher ordinals, but another stem, extension or folder:
    // the run's other deliverables, not versions of the open file.
    const withOthers = [
      ...turns,
      chips('workmate:t1', ['/tmp/report_v05.pdf', '/tmp/w9-form_v06.docx', '/tmp/archive/w9-form_v07.pdf']),
    ];
    expect(latestSavedSibling(withOthers, 'workmate:t1', '/tmp/w9-form.pdf')).toBe('/tmp/w9-form_v03.pdf');
    expect(latestSavedSibling(withOthers, 'workmate:t1', '/tmp/w9-form_v03.pdf')).toBeNull();
  });

  it('returns null when the open file is already the latest, or the user\'s own newer fork', () => {
    expect(latestSavedSibling(turns, 'workmate:t1', '/tmp/w9-form_v03.pdf')).toBeNull();
    expect(latestSavedSibling(turns, 'workmate:t1', '/tmp/w9-form_v04.pdf')).toBeNull();
  });
});

describe('startWorkbenchAgentRun', () => {
  beforeEach(() => {
    // vitest.config.ts sets mockReset: true, which strips hoisted
    // implementations — restore them per test.
    mocks.queueAgentRun.mockResolvedValue(undefined);
    mocks.getApiKey.mockResolvedValue('test-key');
    mocks.workroomToolsForProduct.mockResolvedValue(['inspect', 'spreadsheet_edit']);
    mocks.tauriInvoke.mockImplementation(ledgerInvokeImplementation());
    mocks.settings = {
      defaultProvider: { providerType: 'anthropic', model: 'test-model' },
      agent: { maxBudgetUsd: 2 },
    };
    mocks.projects = [
      { id: 'p1', permissionLevel: 'standard', workingDirectory: '/tmp/project' },
    ];
    mocks.fullAccess = true;
  });

  it('starts an agent run with the workmate profile and the model-bound task', async () => {
    const started = await startWorkbenchAgentRun({
      session: spreadsheetSession(),
      command: 'Enter 10 into cell J156',
    });

    expect(started.agentSessionId).toBe(workbenchAgentSessionId('cs1'));
    expect(started.ledgerRunId).toBe('run-1');
    expect(mocks.queueAgentRun).toHaveBeenCalledTimes(1);
    const [sessionId, task, config] = mocks.queueAgentRun.mock.calls[0] as unknown as [
      string,
      string,
      Record<string, unknown>,
    ];
    expect(sessionId).toBe('workmate-run:cs1');
    expect(task).toContain('model-123');
    expect(task).toContain('Project folder: /tmp/project');
    expect(config.profile).toBe('workbench');
    // Native admission applies the saved default only for a new conversation.
    expect(config).not.toHaveProperty('maxBudgetUsd');
    expect(config.projectId).toBe('p1');
    expect(config.workingDirectory).toBe('/tmp/project');
    expect(config.tools).toEqual(['inspect', 'spreadsheet_edit']);
    // Trust-scope binding: the backend gate only auto-trusts
    // model-backed inspect/spreadsheet_edit calls inside this scope.
    expect(config.spreadsheetModelScope).toBe('model-123');
    // The open file sits outside the project folder; the backend lets the
    // run read it without asking because the user opened it.
    expect(config.workbenchFiles).toEqual(['/tmp/model.xlsx']);
  });

  it('backs the run with a per-session conversation thread and ledger run', async () => {
    const started = await startWorkbenchAgentRun({
      session: spreadsheetSession(),
      command: 'Enter 10 into cell J156',
    });

    // One thread per Workbench session: the thread id IS the agent-runtime
    // session id, so pre-ledger history imports into it.
    const [ensure] = invokedRequests('conversation_ensure_thread');
    expect(ensure).toMatchObject({
      threadId: 'workmate-run:cs1',
      projectId: 'p1',
      title: 'Model workbook',
      mode: 'workmate',
      importSessionHistory: true,
    });
    // The ledger stores the raw command; the workbook teaching preamble
    // travels only in the built context prompt.
    const [userMessage] = invokedRequests('conversation_append_user_message');
    expect(userMessage).toMatchObject({
      threadId: 'workmate-run:cs1',
      content: 'Enter 10 into cell J156',
      mode: 'workmate',
    });
    const [run] = invokedRequests('conversation_start_run');
    expect(run).toMatchObject({
      threadId: 'workmate-run:cs1',
      userMessageId: 'msg-user-1',
      mode: 'workmate',
      provider: 'anthropic',
      model: 'test-model',
    });
    const [context] = invokedRequests('conversation_build_context');
    expect(context.runId).toBe('run-1');
    expect(context.currentPrompt).toContain('User request:\nEnter 10 into cell J156');

    const [, prompt, config] = mocks.queueAgentRun.mock.calls[0] as unknown as [
      string,
      string,
      Record<string, unknown>,
    ];
    expect(prompt).toContain('<context>');
    expect(config.conversationThreadId).toBe('workmate-run:cs1');
    expect(config.conversationRunId).toBe(started.ledgerRunId);
  });

  it('continues an adopted Workroom thread under its own runtime id without touching the thread', async () => {
    const session = { ...spreadsheetSession(), threadId: 'workroom-thread-9' };
    const started = await startWorkbenchAgentRun({ session, command: 'Chart column D' });

    // Runtime id derived FROM the thread, the way Chat does it, so the
    // Workroom's own loop (the bare thread id) and this one never collide.
    expect(started.agentSessionId).toBe('workmate-run:workroom-thread-9');
    // Never ensured: ensure would rewrite the Workroom thread's title with
    // the artifact's and hard-fail on a project mismatch.
    expect(invokedRequests('conversation_ensure_thread')).toEqual([]);
    expect(invokedRequests('conversation_append_user_message')[0]).toMatchObject({
      threadId: 'workroom-thread-9',
      content: 'Chart column D',
      mode: 'workmate',
    });
    expect(invokedRequests('conversation_start_run')[0]).toMatchObject({
      threadId: 'workroom-thread-9',
      mode: 'workmate',
    });
    expect(invokedRequests('conversation_build_context')[0]).toMatchObject({
      threadId: 'workroom-thread-9',
    });
    const [sessionId, , config] = mocks.queueAgentRun.mock.calls[0] as unknown as [
      string,
      string,
      Record<string, unknown>,
    ];
    expect(sessionId).toBe('workmate-run:workroom-thread-9');
    expect(config.conversationThreadId).toBe('workroom-thread-9');
    // The artifact binding is unchanged: the run still targets this workbook.
    expect(config.spreadsheetModelScope).toBe('model-123');
  });

  it('sends pasted images natively and records their durable reference', async () => {
    await startWorkbenchAgentRun({
      session: spreadsheetSession(),
      command: 'What does this chart show?',
      attachments: [
        { id: 'a', kind: 'image', label: 'pasted-image-1.png', locator: '', mime: 'image/png', dataBase64: 'aGk=' },
      ],
    });
    const [userMessage] = invokedRequests('conversation_append_user_message');
    expect(userMessage.attachments).toEqual([
      {
        kind: 'image',
        label: 'pasted-image-1.png',
        mime: 'image/png',
        attachmentId: 'abc.png',
        locator: '/data/attachment_blobs/abc.png',
        sizeBytes: 3,
      },
    ]);
    const [, , config] = mocks.queueAgentRun.mock.calls[0] as unknown as [string, string, Record<string, unknown>];
    expect(config.attachments).toEqual([
      { kind: 'image', label: 'pasted-image-1.png', mime: 'image/png', path: '/data/attachment_blobs/abc.png', dataBase64: 'aGk=' },
    ]);
  });

  it('finishes the ledger run as failed when the agent cannot start', async () => {
    mocks.queueAgentRun.mockRejectedValue(new Error('provider exploded'));

    await expect(
      startWorkbenchAgentRun({ session: spreadsheetSession(), command: 'go' })
    ).rejects.toThrow('provider exploded');

    const [finish] = invokedRequests('conversation_finalize_run');
    expect(finish).toMatchObject({
      runId: 'run-1',
      status: 'failed',
      errorCode: 'start_failed',
      errorMessage: 'provider exploded',
    });
  });

  it('maps the auto position to auto mode, like Workroom', async () => {
    mocks.fullAccess = true;
    await startWorkbenchAgentRun({ session: spreadsheetSession(), command: 'go' });
    const [, , config] = mocks.queueAgentRun.mock.calls[0] as unknown as [
      string,
      string,
      Record<string, unknown>,
    ];
    expect(config.permissionMode).toBe('auto');
  });

  it('maps a full-access project to auto mode when the surface toggle is off', async () => {
    mocks.fullAccess = false;
    mocks.projects = [
      { id: 'p1', permissionLevel: 'full_access', workingDirectory: '/tmp/project' },
    ];
    await startWorkbenchAgentRun({ session: spreadsheetSession(), command: 'go' });
    const [, , config] = mocks.queueAgentRun.mock.calls[0] as unknown as [
      string,
      string,
      Record<string, unknown>,
    ];
    expect(config.permissionMode).toBe('auto');
  });

  it('leaves permission mode unset when the project is unknown', async () => {
    mocks.fullAccess = false;
    mocks.projects = [];
    await startWorkbenchAgentRun({ session: spreadsheetSession(), command: 'go' });
    const [, , config] = mocks.queueAgentRun.mock.calls[0] as unknown as [
      string,
      string,
      Record<string, unknown>,
    ];
    expect(config.permissionMode).toBeUndefined();
    expect(config.workingDirectory).toBeUndefined();
  });

  it('refuses to start without a configured default model', async () => {
    mocks.settings = {};
    await expect(
      startWorkbenchAgentRun({ session: spreadsheetSession(), command: 'do it' })
    ).rejects.toThrow(/default model/i);
    expect(mocks.queueAgentRun).not.toHaveBeenCalled();
  });
});

describe('workbenchDisplayCommand', () => {
  it('returns new-style ledger messages unchanged', () => {
    expect(workbenchDisplayCommand('Enter 10 into cell J156')).toBe('Enter 10 into cell J156');
  });

  it('strips the agent-task preamble from imported pre-ledger messages', () => {
    const imported = workbenchRunTask(spreadsheetSession(), 'Enter 10 into cell J156');
    expect(workbenchDisplayCommand(imported)).toBe('Enter 10 into cell J156');
  });
});

describe('loadWorkbenchChatTranscript', () => {
  beforeEach(() => {
    mocks.latestForRuns.mockResolvedValue([]);
    mocks.tauriInvoke.mockImplementation(
      ledgerInvokeImplementation({
        conversation_load_transcript: () => [
          {
            id: 'msg-1',
            threadId: 'workmate-run:cs1',
            role: 'user',
            mode: 'workmate',
            content: workbenchRunTask(spreadsheetSession(), 'Sum column B'),
            contentFormat: 'markdown',
            status: 'complete',
            source: 'simple_loop_import',
            createdAt: '2026-01-01T00:00:01Z',
          },
          {
            id: 'msg-2',
            threadId: 'workmate-run:cs1',
            role: 'assistant',
            mode: 'workmate',
            content: 'Done — the total is in B10.',
            contentFormat: 'markdown',
            status: 'complete',
            source: 'agent',
            createdAt: '2026-01-01T00:01:00Z',
          },
        ],
        conversation_list_thread_runs: () => [
          {
            id: 'run-hydrate-1',
            threadId: 'workmate-run:cs1',
            userMessageId: 'msg-1',
            mode: 'workmate',
            status: 'complete',
            startedAt: '2026-01-01T00:00:02Z',
            finishedAt: '2026-01-01T00:00:40Z',
            durationMs: 38_000,
          },
        ],
        conversation_load_run_trace: () => [
          {
            id: 'evt-1',
            runId: 'run-hydrate-1',
            threadId: 'workmate-run:cs1',
            sequence: 1,
            eventType: 'tool_call',
            summary: 'Applied spreadsheet changes',
            detail: { toolName: 'spreadsheet_edit' },
            startedAt: '2026-01-01T00:00:05Z',
            status: 'complete',
          },
        ],
        conversation_list_citations: (request) => request.assistantMessageId === 'msg-2'
          ? [
              {
                id: 'cite-anchor-1',
                assistantMessageId: 'msg-2',
                displayNumber: 1,
                quote: 'Sheet1!B10',
                metadata: {
                  anchorSurface: true,
                  anchorKind: 'val',
                  anchorRef: 'Sheet1!B10',
                  modelId: 'model-123',
                  sheetName: 'Sheet1',
                  cellRef: 'B10',
                  alive: true,
                  role: 'output',
                  liveValueSnapshot: '42',
                  formula: '=SUM(B1:B9)',
                },
              },
            ]
          : [],
      })
    );
  });

  it('rebuilds turns and their live anchors from the ledger', async () => {
    const { turns } = await loadWorkbenchChatTranscript(workbenchAgentSessionId('cs1'), 'workmate:cs1');

    expect(turns.map((turn) => turn.role)).toEqual(['user', 'system', 'agent']);
    expect(turns.every((turn) => turn.threadKey === 'workmate:cs1')).toBe(true);
    // Imported pre-ledger user messages display the raw command, not the
    // workbook teaching preamble.
    expect(turns[0].content).toBe('Sum column B');
    // Every surface renders the same ledger-backed completion line.
    expect(turns[1].content).toBe('Worked for 38s');
    expect(turns[1].status).toBe('done');
    expect(turns[1].runId).toBe('run-hydrate-1');
    expect(turns[1].runLog?.events.length).toBeGreaterThan(0);
    expect(turns[2].content).toBe('Done — the total is in B10.');
    expect(turns[2].anchors).toEqual([
      expect.objectContaining({
        kind: 'val',
        reference: 'Sheet1!B10',
        modelId: 'model-123',
        alive: true,
        role: 'output',
        liveValueSnapshot: '42',
        formula: '=SUM(B1:B9)',
      }),
    ]);
  });

  it('rebuilds a finished run\'s saved-file chips after its status turn', async () => {
    mocks.latestForRuns.mockResolvedValue([{
      id: 'version-1', taskId: 'run-hydrate-1', surface: 'workroom', artifactType: 'xlsx',
      versionType: 'auto', title: 'model_v02.xlsx', path: '/tmp/model_v02.xlsx',
      metadataJson: '{}', createdAt: 1,
    }]);
    const { turns, unresolvedArtifactRuns } = await loadWorkbenchChatTranscript(workbenchAgentSessionId('cs1'), 'workmate:cs1');

    expect(mocks.latestForRuns).toHaveBeenCalledWith({ runIds: ['run-hydrate-1'], files: 'chips' });
    const runIndex = turns.findIndex((turn) => turn.role === 'system' && turn.runId === 'run-hydrate-1');
    const chipIndex = turns.findIndex((turn) => turn.id === 'artifacts:run-hydrate-1');
    expect(turns[chipIndex]?.result?.kind).toBe('artifact_versions');
    expect(turns[chipIndex]?.threadKey).toBe('workmate:cs1');
    expect(chipIndex).toBeGreaterThan(runIndex);
    expect(unresolvedArtifactRuns).toEqual([]);

    // A failed lookup is not "no files": the dock keeps any chip it holds.
    mocks.latestForRuns.mockRejectedValue(new Error('ledger busy'));
    const failed = await loadWorkbenchChatTranscript(workbenchAgentSessionId('cs1'), 'workmate:cs1');
    expect(failed.turns.some((turn) => turn.result?.kind === 'artifact_versions')).toBe(false);
    expect(failed.unresolvedArtifactRuns).toEqual(['run-hydrate-1']);
  });

  it('rebuilds a user-stopped run as a quiet done "Stopped." turn', async () => {
    // The live dock closes a user stop as a done "Stopped." turn while the
    // ledger persists the run as failed with errorCode 'user_stop';
    // rehydration must not repaint it as a red "Run failed after Xs".
    mocks.tauriInvoke.mockImplementation(
      ledgerInvokeImplementation({
        conversation_load_transcript: () => [],
        conversation_list_thread_runs: () => [
          {
            id: 'run-user-stop-1',
            threadId: 'workmate-run:cs1',
            userMessageId: 'msg-1',
            mode: 'workmate',
            status: 'failed',
            errorCode: 'user_stop',
            errorMessage: 'Run stopped by user.',
            startedAt: '2026-01-01T00:00:02Z',
            finishedAt: '2026-01-01T00:00:10Z',
            durationMs: 8_000,
          },
          {
            id: 'run-agent-fail-1',
            threadId: 'workmate-run:cs1',
            userMessageId: 'msg-1',
            mode: 'workmate',
            status: 'failed',
            errorCode: 'agent_error',
            errorMessage: 'provider exploded',
            startedAt: '2026-01-01T00:01:02Z',
            finishedAt: '2026-01-01T00:01:10Z',
            durationMs: 8_000,
          },
        ],
        conversation_load_run_trace: (request) => [
          {
            id: `evt-${request.runId}`,
            runId: request.runId,
            threadId: 'workmate-run:cs1',
            sequence: 1,
            eventType: 'tool_call',
            summary: 'Applied spreadsheet changes',
            detail: { toolName: 'spreadsheet_edit' },
            startedAt: '2026-01-01T00:00:05Z',
            status: 'complete',
          },
        ],
      })
    );

    const { turns } = await loadWorkbenchChatTranscript(workbenchAgentSessionId('cs1'), 'workmate:cs1');

    const stopped = turns.find((turn) => turn.runId === 'run-user-stop-1');
    expect(stopped?.content).toBe('Stopped.');
    expect(stopped?.status).toBe('done');
    expect(stopped?.runLog?.status).toBe('done');
    // A genuine failure still reads as one.
    const failed = turns.find((turn) => turn.runId === 'run-agent-fail-1');
    expect(failed?.content).toBe('Run failed after 8s');
    expect(failed?.status).toBe('failed');
  });

  it('rebuilds an app-quit run as a neutral interrupted turn with its partial work', async () => {
    // The startup sweep marks runs orphaned by an app quit as failed with
    // errorCode 'app_quit'; rehydration must show the durable partial work
    // under a neutral interrupted line, not a red "Run failed after Xs".
    mocks.tauriInvoke.mockImplementation(
      ledgerInvokeImplementation({
        conversation_load_transcript: () => [],
        conversation_list_thread_runs: () => [
          {
            id: 'run-app-quit-1',
            threadId: 'workmate-run:cs1',
            userMessageId: 'msg-1',
            mode: 'workmate',
            status: 'failed',
            errorCode: 'app_quit',
            errorMessage: 'The app quit before the run finished.',
            startedAt: '2026-01-01T00:00:02Z',
            finishedAt: '2026-01-01T00:00:44Z',
            durationMs: 42_000,
          },
        ],
        conversation_load_run_trace: () => [
          {
            id: 'evt-app-quit-1',
            runId: 'run-app-quit-1',
            threadId: 'workmate-run:cs1',
            sequence: 1,
            eventType: 'tool_call',
            summary: 'Applied spreadsheet changes',
            detail: { toolName: 'spreadsheet_edit' },
            startedAt: '2026-01-01T00:00:05Z',
            status: 'complete',
          },
        ],
      })
    );

    const { turns } = await loadWorkbenchChatTranscript(workbenchAgentSessionId('cs1'), 'workmate:cs1');

    const interrupted = turns.find((turn) => turn.runId === 'run-app-quit-1');
    expect(interrupted?.content).toBe('Run interrupted — the app quit before it finished.');
    expect(interrupted?.status).toBe('done');
    expect(interrupted?.runLog?.status).toBe('done');
    // The work that made it to the ledger stays visible.
    expect(interrupted?.runLog?.events.length).toBeGreaterThan(0);
  });

  it('returns an empty transcript for sessions that never chatted', async () => {
    mocks.tauriInvoke.mockImplementation(
      ledgerInvokeImplementation({
        conversation_load_transcript: () => {
          throw new Error('thread not found');
        },
        conversation_list_thread_runs: () => {
          throw new Error('thread not found');
        },
      })
    );

    await expect(loadWorkbenchChatTranscript(workbenchAgentSessionId('cs-none'), 'workmate:cs-none'))
      .resolves.toEqual({ turns: [], unresolvedArtifactRuns: [] });
  });
});

describe('isWorkbenchAgentSession', () => {
  it('matches only workmate-run agent session ids', () => {
    expect(isWorkbenchAgentSession(workbenchAgentSessionId('cs1'))).toBe(true);
    expect(isWorkbenchAgentSession('workroom-session-1')).toBe(false);
  });
});

describe('adopted threads', () => {
  it('derives the thread and runtime ids from the adopted thread, not the artifact', () => {
    const own = spreadsheetSession();
    expect(workbenchThreadIdFor(own)).toBe('workmate-run:cs1');
    expect(workbenchRuntimeIdFor(own)).toBe('workmate-run:cs1');
    const adopted = { ...own, threadId: 'workroom-thread-9' };
    expect(workbenchThreadIdFor(adopted)).toBe('workroom-thread-9');
    expect(workbenchRuntimeIdFor(adopted)).toBe('workmate-run:workroom-thread-9');
    // An empty string is "no adoption", not a thread called "".
    expect(workbenchThreadIdFor({ ...own, threadId: '' })).toBe('workmate-run:cs1');
  });

  it('loads all requested scopes once and keeps failed scopes distinct from empty ones', async () => {
    mocks.tauriInvoke.mockImplementation(
      ledgerInvokeImplementation({
        conversation_list_threads_for_projects: () => [
          { projectId: 'p1', threads: [
            { id: 't-work', mode: 'work', title: 'Q3 revenue' },
            { id: 'workmate-run:cs2', mode: 'workmate', title: 'Another workbook' },
            { id: 't-chat', mode: 'chat', title: 'General chat' },
            { id: 't-plan', mode: 'plan', title: 'Launch plan' },
          ] },
          { projectId: 'p2', threads: null },
          { projectId: null, threads: [] },
        ],
      })
    );
    const projectIds = ['p1', 'p2', null];
    const listings = await listAdoptableThreads(projectIds);
    expect(listings[0].threads?.map((thread) => thread.id)).toEqual(['t-work', 't-plan']);
    expect(listings.slice(1)).toEqual([{ projectId: 'p2', threads: null }, { projectId: null, threads: [] }]);
    expect(invokedRequests('conversation_list_threads_for_projects')).toEqual([{ projectIds }]);
  });
});
