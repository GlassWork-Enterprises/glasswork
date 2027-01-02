import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Session } from '@/lib/ipc/core';
import type { LiveRun, PendingApproval } from '@/lib/ipc/liveRuns';
import type { WorkbenchSession } from '@/lib/workbench';
import type {
  ConversationMessage,
  ConversationRun,
  ConversationRunEvent,
} from '@/lib/services/conversationService';

const mocks = vi.hoisted(() => ({
  handlers: new Map<string, Set<(payload: unknown) => void>>(),
  api: {
    agentLiveRuns: vi.fn(),
    agentApprove: vi.fn(),
    listSessions: vi.fn(),
    workbenchListSessions: vi.fn(),
    artifactVersionLatestForRuns: vi.fn(),
  },
  ledger: {
    listThreadRuns: vi.fn(),
    loadRunTrace: vi.fn(),
    loadThreadTranscript: vi.fn(),
    loadTranscriptWindow: vi.fn(),
    listCitations: vi.fn(),
    finalizeRun: vi.fn(),
  },
}));

vi.mock('@/lib/tauri', () => ({
  api: mocks.api,
  tauriInvoke: async () => [],
  tauriListen: async (event: string, handler: (payload: unknown) => void) => {
    const handlers = mocks.handlers.get(event) ?? new Set();
    mocks.handlers.set(event, handlers.add(handler));
    return () => handlers.delete(handler);
  },
}));
vi.mock('@/lib/completionSound', () => ({ playCompletionChime: () => undefined }));
vi.mock('@/lib/services/conversationService', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./conversationService')>()),
  ...mocks.ledger,
}));

const { initWorkroomRunListeners } = await import('@/hooks/useWorkroomAgentLifecycle');
const { initLiveRuns } = await import('./liveRuns');
const { initWorkbenchRunListeners } = await import('./workbenchService');
const { useAgentStore } = await import('@/stores/agentStore');
const { useGeneralChatStore } = await import('@/stores/generalChatStore');
const { useSessionStore } = await import('@/stores/sessionStore');
const { useSurfaceSessionStore } = await import('@/stores/surfaceSessionStore');
const { useWorkroomRuntimeStore } = await import('@/stores/workroomRuntimeStore');

const STARTED = Date.now() - 60_000;
const at = (seconds: number) => new Date(STARTED + seconds * 1000).toISOString();

/** The engine: the record it holds, and what it tells the page. */
let engine: { number: number; runs: LiveRun[] };
/** The ledger, by thread and by run. */
let ledgerRuns: Record<string, ConversationRun[]>;
let messages: Record<string, ConversationMessage[]>;
let traces: Record<string, ConversationRunEvent[]>;
let cleanups: (() => void)[];

function emit(event: string, payload: unknown): void {
  mocks.handlers.get(event)?.forEach((handler) => handler(payload));
}

function change(runs: LiveRun[]): void {
  engine = { number: engine.number + 1, runs };
  emit('agent:live_runs_changed', { number: engine.number });
}

const card = (requestId: string): PendingApproval => ({
  requestId,
  toolName: 'shell',
  toolInput: { command: `echo ${requestId}` },
  sideEffects: 'Runs a command',
  category: 'destructive',
  reason: 'Every shell command asks first.',
});

function liveRun(sessionId: string, patch: Partial<LiveRun> = {}): LiveRun {
  const waits = Boolean(patch.pendingApproval);
  return {
    sessionId,
    threadId: sessionId,
    runId: `run-${sessionId}`,
    surface: 'workroom',
    mode: 'work',
    startedAt: STARTED,
    state: waits ? 'waiting_for_approval' : 'working',
    pendingApproval: null,
    ...patch,
  };
}

/** Put a thread with one question and its running run in the ledger. */
function seedThread(threadId: string, patch: Partial<ConversationRun> = {}): void {
  const run = {
    id: `run-${threadId}`,
    threadId,
    userMessageId: `question-${threadId}`,
    mode: 'work',
    provider: 'openai',
    model: 'gpt-5.6-luna',
    status: 'running',
    startedAt: at(0),
    finishedAt: null,
    ...patch,
  } as ConversationRun;
  ledgerRuns[threadId] = [run];
  messages[threadId] = [
    {
      id: `question-${threadId}`,
      threadId,
      role: 'user',
      content: `Question for ${threadId}`,
      createdAt: at(0),
      runId: null,
      metadata: {},
    } as unknown as ConversationMessage,
  ];
  useSessionStore.setState((state) => ({
    sessions: [
      ...state.sessions,
      { id: threadId, name: threadId, surface: 'workroom', sessionType: 'chat', projectId: null } as Session,
    ],
  }));
}

function finish(threadId: string, content: string): string {
  const id = `answer-${threadId}`;
  Object.assign(ledgerRuns[threadId][0], {
    status: 'complete',
    finishedAt: at(50),
    assistantMessageId: id,
  });
  messages[threadId].push({
    ...messages[threadId][0],
    id,
    role: 'assistant',
    content,
    status: 'complete',
  } as ConversationMessage);
  return id;
}

/** What App mounts, in its order: a page that has just loaded. */
function loadPage(): void {
  cleanups.push(
    useAgentStore.getState().initListeners(),
    initWorkbenchRunListeners(),
    initWorkroomRunListeners(),
    initLiveRuns()
  );
}

const agent = (sessionId: string) => useAgentStore.getState().sessions[sessionId];
const lanes = () => useWorkroomRuntimeStore.getState().activeLanes;
const turns = (threadKey: string) =>
  useSurfaceSessionStore.getState().turns.filter((turn) => turn.threadKey === threadKey);

describe('live runs after a reload', () => {
  beforeEach(() => {
    mocks.handlers.clear();
    engine = { number: 1, runs: [] };
    ledgerRuns = {};
    messages = {};
    traces = {};
    cleanups = [];
    useAgentStore.setState({ sessions: {} });
    useSessionStore.setState({ sessions: [] });
    useSurfaceSessionStore.getState().reset();
    useWorkroomRuntimeStore.getState().reset();
    useGeneralChatStore.setState(useGeneralChatStore.getInitialState(), true);
    mocks.api.agentLiveRuns.mockImplementation(async () => structuredClone(engine));
    mocks.api.agentApprove.mockResolvedValue(undefined);
    mocks.api.workbenchListSessions.mockResolvedValue([]);
    mocks.api.artifactVersionLatestForRuns.mockResolvedValue([]);
    mocks.ledger.listThreadRuns.mockImplementation(async (id: string) =>
      structuredClone(ledgerRuns[id] ?? [])
    );
    mocks.ledger.loadRunTrace.mockImplementation(
      async ({ runId }: { runId: string }) => traces[runId] ?? []
    );
    mocks.ledger.loadThreadTranscript.mockImplementation(
      async ({ threadId }: { threadId: string }) => messages[threadId] ?? []
    );
    mocks.ledger.loadTranscriptWindow.mockImplementation(
      async ({ threadId, threadKey }: { threadId: string; threadKey: string }) => ({
        turns: (messages[threadId] ?? []).map(({ id, content }) => ({
          id,
          content,
          threadKey,
          role: id.startsWith('question') ? 'user' : 'agent',
          createdAt: STARTED,
        })),
        window: { oldestMessageId: null, windowStart: null, hasMore: false },
        unresolvedArtifactRuns: [],
      })
    );
    mocks.ledger.listCitations.mockResolvedValue([]);
    mocks.ledger.finalizeRun.mockResolvedValue({ run: {}, message: null, citations: [] });
  });
  afterEach(() => cleanups.forEach((cleanup) => cleanup()));

  it('shows approvals in a detached editor without taking ownership of the original run', async () => {
    const sessionId = 'workmate-run:slides';
    engine.runs = [liveRun(sessionId, {
      surface: 'workbench', mode: 'workmate', pendingApproval: card('save'),
    })];
    mocks.ledger.listThreadRuns.mockClear();
    mocks.ledger.finalizeRun.mockClear();
    cleanups.push(
      useAgentStore.getState().initListeners(),
      initWorkbenchRunListeners(),
      initLiveRuns({ observeOnly: true })
    );
    await vi.waitFor(() => expect(agent(sessionId)?.pendingApproval?.requestId).toBe('save'));
    expect(agent(sessionId)?.isRunning).toBe(true);
    emit('agent:done', { sessionId, content: 'Saved the deck.' });
    change([]);
    await vi.waitFor(() => expect(agent(sessionId)?.isRunning).toBe(false));
    expect(mocks.ledger.listThreadRuns).not.toHaveBeenCalled();
    expect(mocks.ledger.finalizeRun).not.toHaveBeenCalled();
  });

  it('brings back the lane, the thread, the activity so far and the same card', async () => {
    seedThread('a', { mode: 'plan' });
    traces['run-a'] = [
      { eventType: 'web_research', summary: 'Read three filings', startedAt: at(5) },
      { eventType: 'approval_requested', summary: 'shell needs approval', startedAt: at(9) },
    ].map((event, index) => ({
      id: `event-${index}`,
      runId: 'run-a',
      threadId: 'a',
      sequence: index + 1,
      detail: {},
      status: 'complete',
      ...event,
    })) as unknown as ConversationRunEvent[];
    engine.runs = [liveRun('a', { mode: 'plan', pendingApproval: card('request-1') })];
    loadPage();

    await vi.waitFor(() => expect(lanes()).toHaveLength(1));
    expect(lanes()[0]).toMatchObject({
      sessionId: 'a',
      threadKey: 'session:a',
      runMode: 'plan',
      startedAt: Date.parse(at(0)),
      ledgerRunId: 'run-a',
      ledgerUserMessageId: 'question-a',
      statusTurnId: 'run:run-a',
    });
    expect(agent('a')).toMatchObject({
      isRunning: true,
      pendingApproval: {
        requestId: 'request-1',
        toolName: 'shell',
        toolInput: '{"command":"echo request-1"}',
        reason: 'Every shell command asks first.',
      },
    });
    const [question, status] = turns('session:a');
    expect(question.content).toBe('Question for a');
    expect(status).toMatchObject({ status: 'running', content: 'Waiting for your approval' });
    const labels = () =>
      turns('session:a').at(-1)?.runLog?.events.map((event) => event.label) ?? [];
    expect(labels()).toEqual(['Searched the web', 'Waiting for approval: shell']);

    // What the run does next joins what it did before the reload.
    await useAgentStore.getState().approveAction('a', true);
    expect(mocks.api.agentApprove.mock.calls).toEqual([['a', 'request-1', true, null]]);
    emit('agent:progress', { sessionId: 'a', phase: 'work', content: 'Building', iteration: 2 });
    expect(labels()).toContain('Searched the web');
    expect(labels()).toContain('Building');
  });

  it('keeps the cards of three runs apart', async () => {
    const sessions = ['a', 'b', 'c'];
    sessions.forEach((id) => seedThread(id));
    engine.runs = sessions.map((id) => liveRun(id, { pendingApproval: card(`for-${id}`) }));
    loadPage();

    await vi.waitFor(() => expect(lanes()).toHaveLength(3));
    for (const id of sessions) {
      expect(agent(id).pendingApproval?.requestId).toBe(`for-${id}`);
      expect(turns(`session:${id}`).map((turn) => turn.status)).toEqual([undefined, 'running']);
    }
    await useAgentStore.getState().approveAction('b', false);
    expect(mocks.api.agentApprove).toHaveBeenCalledWith('b', 'for-b', false, null);
    change([engine.runs[0], liveRun('b'), engine.runs[2]]);
    await vi.waitFor(() => expect(mocks.api.agentLiveRuns).toHaveBeenCalledTimes(2));
    expect(sessions.map((id) => agent(id).pendingApproval?.requestId)).toEqual([
      'for-a',
      undefined,
      'for-c',
    ]);
  });

  it('shows no lane for a run that ended before the page read the record', async () => {
    seedThread('a');
    finish('a', 'The answer');
    loadPage();
    await vi.waitFor(() => expect(mocks.api.agentLiveRuns).toHaveBeenCalledOnce());
    await Promise.resolve();
    expect(lanes()).toEqual([]);
    expect(agent('a')).toBeUndefined();
  });

  it('finishes once a run that ends while its lane is drawn', async () => {
    seedThread('a');
    engine.runs = [liveRun('a')];
    let historyArrives!: () => void;
    const loaded = mocks.ledger.loadTranscriptWindow.getMockImplementation()!;
    mocks.ledger.loadTranscriptWindow.mockImplementation(async (args) => {
      await new Promise<void>((resolve) => { historyArrives = resolve; });
      return loaded(args);
    });
    loadPage();
    await vi.waitFor(() => expect(historyArrives).toBeTypeOf('function'));
    expect(agent('a').isRunning).toBe(true);

    const assistantMessageId = finish('a', 'The answer');
    emit('agent:done', { sessionId: 'a', content: 'The answer', assistantMessageId });
    change([]);
    historyArrives();

    await vi.waitFor(() =>
      expect(turns('session:a').find((turn) => turn.id === 'run:run-a')?.status).toBe('done')
    );
    expect(lanes()).toEqual([]);
    expect(turns('session:a').filter((turn) => turn.content === 'The answer')).toHaveLength(1);
    expect(agent('a').steps.filter((step) => step.type === 'response')).toHaveLength(1);
  });

  it.each([
    ['answered', () => finish('a', 'The answer'), 'done', 'The answer'],
    [
      'failed',
      () => Object.assign(ledgerRuns.a[0], { status: 'failed', errorCode: 'run_failed', errorMessage: 'Provider exploded' }),
      'failed',
      'Run failed: Provider exploded',
    ],
    [
      'stopped',
      () => Object.assign(ledgerRuns.a[0], { status: 'cancelled', errorCode: 'user_stop', errorMessage: 'Run stopped by user' }),
      'done',
      'Stopped.',
    ],
  ])('reads from the ledger the end of a run that %s unheard', async (_how, end, status, text) => {
    seedThread('a');
    engine.runs = [liveRun('a')];
    loadPage();
    await vi.waitFor(() => expect(lanes()).toHaveLength(1));

    end();
    change([]);
    await vi.waitFor(() => expect(lanes()).toEqual([]));
    await vi.waitFor(() =>
      expect(turns('session:a').map((turn) => turn.content).join('\n')).toContain(text)
    );
    expect(agent('a').isRunning).toBe(false);
    expect(turns('session:a').find((turn) => turn.id === 'run:run-a')?.status).toBe(status);
  });

  it('does not bring back a run this page started and saw end', async () => {
    seedThread('a');
    engine.runs = [liveRun('a')];
    // Its last event is in; the engine has not dropped the record yet.
    useAgentStore.setState({
      sessions: {
        a: { ...(await import('@/stores/agent/types')).emptyAgentSession(), runtimeGeneration: 'this-page' },
      },
    });
    loadPage();
    await vi.waitFor(() => expect(mocks.api.agentLiveRuns).toHaveBeenCalledOnce());
    await Promise.resolve();
    expect(agent('a').isRunning).toBe(false);
    expect(lanes()).toEqual([]);
  });

  it('takes the record over a card it missed and over one that timed out', async () => {
    seedThread('a');
    engine.runs = [liveRun('a')];
    loadPage();
    await vi.waitFor(() => expect(lanes()).toHaveLength(1));

    change([liveRun('a', { pendingApproval: card('missed') })]);
    await vi.waitFor(() => expect(agent('a').pendingApproval?.requestId).toBe('missed'));
    const shown = agent('a').pendingApproval;
    // The event of the same card changes nothing about it.
    emit('agent:approval_needed', { sessionId: 'a', ...card('missed') });
    expect(agent('a').pendingApproval).toEqual(shown);
    change([liveRun('a')]);
    await vi.waitFor(() => expect(agent('a').pendingApproval).toBeNull());
  });

  it('drops a change it has and reads again a record older than one it heard of', async () => {
    seedThread('a');
    engine.runs = [liveRun('a')];
    loadPage();
    await vi.waitFor(() => expect(lanes()).toHaveLength(1));
    emit('agent:live_runs_changed', { number: engine.number });
    expect(mocks.api.agentLiveRuns).toHaveBeenCalledOnce();

    // A read starts, a card is asked meanwhile, and the read's answer, taken
    // before the card, arrives last. It must not take the card away.
    let answer!: (record: typeof engine) => void;
    mocks.api.agentLiveRuns.mockImplementationOnce(
      () => new Promise((resolve) => { answer = resolve; })
    );
    change([liveRun('a')]);
    const older = structuredClone(engine);
    change([liveRun('a', { pendingApproval: card('new') })]);
    emit('agent:approval_needed', { sessionId: 'a', ...card('new') });
    answer(older);
    await vi.waitFor(() => expect(mocks.api.agentLiveRuns).toHaveBeenCalledTimes(3));
    expect(agent('a').pendingApproval?.requestId).toBe('new');
  });

  it('gives a Workbench run back to its document and a Chat run to its thread', async () => {
    const dock = 'workmate-run:doc';
    seedThread(dock);
    seedThread('chat-1');
    mocks.api.workbenchListSessions.mockResolvedValue([
      { id: 'doc', kind: 'word', title: 'Memo', threadId: null, updatedAt: at(0) } as WorkbenchSession,
    ]);
    engine.runs = [
      liveRun(dock, { surface: 'workbench', mode: 'workmate', pendingApproval: card('dock') }),
      liveRun('general-chat:chat-1', {
        threadId: 'chat-1', runId: 'run-chat-1', surface: 'chat', mode: 'chat',
      }),
    ];
    loadPage();

    await vi.waitFor(() => expect(turns(`workmate:${dock}`)).toHaveLength(2));
    await vi.waitFor(() =>
      expect(useGeneralChatStore.getState().activeRuns['chat-1']).toEqual({
        runId: 'run-chat-1',
        startedAt: Date.parse(at(0)),
        providerType: 'openai',
        model: 'gpt-5.6-luna',
      })
    );
    expect(agent(dock).pendingApproval?.requestId).toBe('dock');
    expect(agent('general-chat:chat-1').isRunning).toBe(true);
    expect(lanes()).toEqual([]);

    const assistantMessageId = finish(dock, 'Saved the memo.');
    emit('agent:done', { sessionId: dock, content: 'Saved the memo.', assistantMessageId });
    await vi.waitFor(() =>
      expect(turns(`workmate:${dock}`).map((turn) => [turn.id, turn.status])).toEqual([
        [`question-${dock}`, undefined],
        [`run:run-${dock}`, 'done'],
        [assistantMessageId, undefined],
      ])
    );
  });

  it('saves the answer of a Grounded Research run with the sources it cites', async () => {
    seedThread('a', { mode: 'grounded_research' });
    // The engine does not know this run's ledger row.
    engine.runs = [liveRun('a', { threadId: null, runId: 'engine-id', mode: 'grounded_research' })];
    loadPage();
    await vi.waitFor(() => expect(lanes()).toHaveLength(1));
    expect(lanes()[0].ledgerRunId).toBe('run-a');

    emit('agent:citations_resolved', {
      sessionId: 'a',
      citations: [{ number: 1, citation: { id: 'c1', sourceTitle: '10-K', quote: 'Revenue rose', metadata: {} } }],
    });
    emit('agent:done', { sessionId: 'a', content: 'Revenue rose [1].' });
    await vi.waitFor(() => expect(mocks.ledger.finalizeRun).toHaveBeenCalledOnce());
    expect(mocks.ledger.finalizeRun).toHaveBeenCalledWith(
      expect.objectContaining({
        runId: 'run-a',
        status: 'complete',
        citationSourceType: 'knowledge',
        citations: [expect.objectContaining({ id: 'c1', displayNumber: 1 })],
        message: {
          content: 'Revenue rose [1].',
          metadata: expect.objectContaining({
            outputKind: 'grounded_answer',
            analysis: expect.objectContaining({ query: 'Question for a' }),
          }),
        },
      })
    );
    expect(lanes()).toEqual([]);
  });

  it('records the Stop of a restored Grounded Research run', async () => {
    seedThread('a', { mode: 'grounded_research' });
    engine.runs = [liveRun('a', { threadId: null, runId: 'engine-id', mode: 'grounded_research' })];
    loadPage();
    await vi.waitFor(() => expect(lanes()).toHaveLength(1));
    emit('agent:run_stopped', { sessionId: 'a', reason: 'user_stop', message: 'Run stopped by user' });
    emit('agent:error', { sessionId: 'a', error: 'Run stopped by user', errorCode: 'user_stop' });
    await vi.waitFor(() => expect(lanes()).toEqual([]));
    expect(mocks.ledger.finalizeRun.mock.calls).toEqual([
      [expect.objectContaining({ runId: 'run-a', status: 'cancelled', errorCode: 'user_stop' })],
    ]);
  });
});
