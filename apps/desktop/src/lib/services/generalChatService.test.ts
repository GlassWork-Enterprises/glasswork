import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  queueAgentRun: vi.fn(async () => undefined),
  stopAgent: vi.fn(async () => undefined),
  workroomToolsForProduct: vi.fn(async () => [
    'tool_search',
    'calculator',
    'web_research',
    'url_fetch',
  ]),
  tauriInvoke: vi.fn(),
  tauriListen: vi.fn(async (_name: string, _callback: (payload: Record<string, unknown>) => void) => () => undefined),
  settings: {
    defaultProvider: { providerType: 'openai', model: 'workroom-model' },
    chat: {
      defaultProvider: { providerType: 'anthropic', model: 'chat-model' },
    },
    agent: {},
  } as Record<string, unknown>,
  sessions: {} as Record<string, { isRunning: boolean; steps: unknown[] }>,
}));

vi.mock('@/lib/tauri', () => ({
  api: {
    workroomToolsForProduct: mocks.workroomToolsForProduct,
  },
  tauriInvoke: mocks.tauriInvoke,
  tauriListen: mocks.tauriListen,
}));

vi.mock('@/stores/agentStore', () => ({
  useAgentStore: {
    getState: () => ({
      sessions: mocks.sessions,
      queueAgentRun: mocks.queueAgentRun,
      stopAgent: mocks.stopAgent,
    }),
  },
}));

vi.mock('@/stores/settingsStore', () => ({
  DEFAULT_PROVIDER: {
    providerType: 'glasswork_pro',
    model: 'glassrouter/auto',
  },
  useSettingsStore: {
    getState: () => ({
      settings: mocks.settings,
    }),
    // surfaceSessionStore subscribes at module load to sync the Glass Box
    // switch; the sync itself is exercised in surfaceSessionStore.test.ts.
    subscribe: () => () => {},
  },
}));

vi.mock('@/lib/services/workroomRunService', () => ({
  runCitationsFromAgentSteps: vi.fn(() => []),
}));

type LedgerRequest = Record<string, unknown>;

function ledgerImplementation() {
  return async (command: string, payload?: Record<string, unknown>) => {
    const request = (payload?.request ?? {}) as LedgerRequest;
    switch (command) {
      case 'conversation_create_thread':
        return {
          id: 'chat-thread-1',
          projectId: request.projectId ?? null,
          title: request.title,
          mode: request.mode,
          pinned: false,
          sortOrder: 0,
          createdAt: '2026-01-01T00:00:00Z',
          updatedAt: '2026-01-01T00:00:00Z',
        };
      case 'conversation_select_thread':
        return {
          thread: {
            id: request.threadId,
            projectId: null,
            title: 'Existing chat',
            mode: 'chat',
            pinned: false,
            sortOrder: 0,
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-01T00:00:00Z',
          },
          messages: [],
        };
      case 'conversation_append_user_message':
        return {
          id: 'user-message-1',
          threadId: request.threadId,
          role: 'user',
          mode: request.mode,
          content: request.content,
          contentFormat: 'markdown',
          status: 'complete',
          source: 'user',
          createdAt: '2026-01-01T00:00:01Z',
        };
      case 'conversation_finalize_run':
        return {
          run: {
            id: request.runId,
            threadId: 'chat-thread-1',
            userMessageId: 'user-message-1',
            mode: 'chat',
            status: request.status,
            startedAt: '2026-01-01T00:00:01Z',
          },
          message: request.message
            ? {
                id: 'assistant-error-1',
                threadId: 'chat-thread-1',
                role: 'assistant',
                mode: 'chat',
                content: (request.message as LedgerRequest).content,
                contentFormat: 'markdown',
                status: request.status,
                source: 'agent',
                createdAt: '2026-01-01T00:00:02Z',
              }
            : null,
          citations: [],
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
        return { snapshot: {}, prompt: `<chat-context>${request.currentPrompt}` };
      case 'conversation_list_threads':
        return [
          {
            id: 'chat-thread-1',
            projectId: null,
            title: 'Chat',
            mode: 'chat',
            pinned: false,
            sortOrder: 0,
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-03T00:00:00Z',
          },
          {
            id: 'scratch-thread',
            projectId: null,
            title: 'Scratch work',
            mode: 'work',
            pinned: false,
            sortOrder: 0,
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-04T00:00:00Z',
          },
          {
            id: 'archived-chat',
            projectId: null,
            title: 'Archived',
            mode: 'chat',
            archivedAt: '2026-01-05T00:00:00Z',
            pinned: false,
            sortOrder: 0,
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-05T00:00:00Z',
          },
        ];
      case 'conversation_list_thread_runs':
        return [];
      case 'conversation_delete_thread':
        return {
          id: request.threadId,
          projectId: null,
          title: 'Existing chat',
          mode: 'chat',
          pinned: false,
          sortOrder: 0,
          createdAt: '2026-01-01T00:00:00Z',
          updatedAt: '2026-01-01T00:00:00Z',
        };
      case 'conversation_rename_thread':
        return {
          id: request.threadId,
          projectId: null,
          title: request.title,
          mode: 'chat',
          pinned: false,
          sortOrder: 0,
          createdAt: '2026-01-01T00:00:00Z',
          updatedAt: '2026-01-02T00:00:00Z',
        };
      default:
        throw new Error(`Unexpected Tauri command: ${command}`);
    }
  };
}

function requestsFor(command: string): LedgerRequest[] {
  return mocks.tauriInvoke.mock.calls
    .filter(([called]) => called === command)
    .map(([, payload]) => ((payload as Record<string, unknown>).request ?? {}) as LedgerRequest);
}

import { useGeneralChatStore } from '@/stores/generalChatStore';
import {
  generalChatAgentSessionId,
  generalChatTitle,
  deleteGeneralChatThread,
  initGeneralChatRunListeners,
  isGeneralChatAgentSession,
  listGeneralChatThreads,
  renameGeneralChatThread,
  startGeneralChatTurn,
  stopGeneralChatRun,
} from './generalChatService';

describe('generalChatService', () => {
  beforeEach(() => {
    mocks.tauriListen.mockResolvedValue(() => undefined);
    mocks.queueAgentRun.mockResolvedValue(undefined);
    mocks.stopAgent.mockResolvedValue(undefined);
    mocks.workroomToolsForProduct.mockResolvedValue([
      'tool_search',
      'calculator',
      'web_research',
      'url_fetch',
    ]);
    mocks.tauriInvoke.mockImplementation(ledgerImplementation());
    mocks.settings = {
      defaultProvider: { providerType: 'openai', model: 'workroom-model' },
      chat: {
        defaultProvider: { providerType: 'anthropic', model: 'chat-model' },
      },
      agent: {},
    };
    mocks.sessions = {};
    useGeneralChatStore.setState({
      open: false,
      activeThreadId: null,
      showRecents: true,
      activeRuns: {},
    });
  });

  it('builds a compact deterministic title from the first message', () => {
    expect(generalChatTitle('  Explain   compound interest  ')).toBe('Explain compound interest');
    expect(generalChatTitle('x'.repeat(100))).toBe(`${'x'.repeat(64)}...`);
  });

  it('identifies only General Chat runtime sessions', () => {
    expect(isGeneralChatAgentSession(generalChatAgentSessionId('chat-thread-1'))).toBe(true);
    expect(isGeneralChatAgentSession('workmate-run:artifact-1')).toBe(false);
    expect(isGeneralChatAgentSession('workroom-session-1')).toBe(false);
  });

  it('filters null-project ledger results to active Chat threads only', async () => {
    const threads = await listGeneralChatThreads();

    expect(threads.map((thread) => thread.id)).toEqual(['chat-thread-1']);
    expect(requestsFor('conversation_list_threads')[0]).toEqual({ projectId: null, mode: 'chat' });
  });

  it('recovers Chat history from transient startup ledger failures', async () => {
    vi.useFakeTimers();
    const ledger = ledgerImplementation();
    let failures = 2;
    mocks.tauriInvoke.mockImplementation(async (command, payload) => {
      if (command === 'conversation_list_threads' && failures > 0) {
        failures -= 1;
        throw new Error('database is busy');
      }
      return ledger(command, payload);
    });

    const pending = listGeneralChatThreads();
    await vi.runAllTimersAsync();
    const threads = await pending;
    vi.useRealTimers();

    expect(threads.map((thread) => thread.id)).toEqual(['chat-thread-1']);
    expect(requestsFor('conversation_list_threads')).toHaveLength(3);
  });

  it('renames a project-independent Chat in the durable conversation ledger', async () => {
    const renamed = await renameGeneralChatThread('chat-thread-1', '  Daily   changes  ');

    expect(requestsFor('conversation_select_thread')).toEqual([
      { threadId: 'chat-thread-1', limit: 1 },
    ]);
    expect(requestsFor('conversation_rename_thread')).toEqual([
      { threadId: 'chat-thread-1', title: 'Daily changes' },
    ]);
    expect(renamed.title).toBe('Daily changes');
  });

  it('starts a ledger-backed project-independent agent with the Chat-scoped model', async () => {
    const started = await startGeneralChatTurn({ threadId: null, content: 'What changed today?' });

    expect(started.agentSessionId).toBe(generalChatAgentSessionId('chat-thread-1'));
    expect(requestsFor('conversation_create_thread')[0]).toMatchObject({
      projectId: null,
      mode: 'chat',
      title: 'What changed today?',
    });
    expect(requestsFor('conversation_append_user_message')[0]).toMatchObject({
      threadId: 'chat-thread-1',
      mode: 'chat',
      content: 'What changed today?',
    });
    expect(requestsFor('conversation_build_context')[0]).toMatchObject({
      mode: 'chat',
      currentPrompt: 'What changed today?',
    });
    const [sessionId, prompt, config] = mocks.queueAgentRun.mock.calls[0] as unknown as [
      string,
      string,
      Record<string, unknown>,
    ];
    expect(sessionId).toBe('general-chat:chat-thread-1');
    expect(prompt).toContain('<chat-context>');
    expect(config).toMatchObject({
      providerType: 'anthropic',
      model: 'chat-model',
      projectId: null,
      profile: 'chat',
      permissionMode: 'dont_ask',
      maxIterations: 0,
      maxToolCalls: 4,
      conversationThreadId: 'chat-thread-1',
      conversationRunId: 'run-1',
    });
    expect(config).not.toHaveProperty('workingDirectory');
    expect(config.tools).toEqual(['tool_search', 'calculator', 'web_research', 'url_fetch']);
  });

  it('falls back to the app default without mutating it when Chat has no override', async () => {
    mocks.settings = {
      defaultProvider: { providerType: 'openai', model: 'workroom-model' },
      chat: {},
      agent: {},
    };

    await startGeneralChatTurn({ threadId: null, content: 'Hello' });

    const [, , config] = mocks.queueAgentRun.mock.calls[0] as unknown as [
      string,
      string,
      Record<string, unknown>,
    ];
    expect(config.providerType).toBe('openai');
    expect(config.model).toBe('workroom-model');
    expect(mocks.settings.defaultProvider).toEqual({
      providerType: 'openai',
      model: 'workroom-model',
    });
  });

  it('finishes the ledger run and records a durable error when launch fails', async () => {
    mocks.queueAgentRun.mockRejectedValue(new Error('provider unavailable'));

    await expect(
      startGeneralChatTurn({ threadId: null, content: 'Hello' }),
    ).rejects.toThrow('provider unavailable');

    expect(requestsFor('conversation_finalize_run')[0]).toMatchObject({
      runId: 'run-1',
      status: 'failed',
      message: { content: expect.stringContaining('provider unavailable') },
      errorCode: 'start_failed',
    });
    expect(useGeneralChatStore.getState().activeRuns).toEqual({});
  });

  it('stops the keyed agent and cancels its active ledger run', async () => {
    mocks.tauriInvoke.mockImplementation(async (command: string, payload?: Record<string, unknown>) => {
      if (command === 'conversation_list_thread_runs') {
        return [
          {
            id: 'run-1',
            threadId: 'chat-thread-1',
            userMessageId: 'user-message-1',
            mode: 'chat',
            status: 'running',
            startedAt: '2026-01-01T00:00:01Z',
          },
        ];
      }
      return ledgerImplementation()(command, payload);
    });
    useGeneralChatStore.getState().setActiveRun('chat-thread-1', {
      runId: 'run-1',
      startedAt: Date.parse('2026-01-01T00:00:01Z'),
      providerType: 'glasswork_pro',
      model: 'glassrouter/auto',
    });

    await stopGeneralChatRun('chat-thread-1');

    expect(mocks.stopAgent).toHaveBeenCalledWith('general-chat:chat-thread-1');
    expect(requestsFor('conversation_finalize_run')[0]).toMatchObject({
      runId: 'run-1',
      status: 'cancelled',
      errorCode: 'user_stop',
    });
    expect(useGeneralChatStore.getState().activeRuns).toEqual({});
  });

  it.each([
    ['no_progress', 'failed', 'no_progress'],
    ['user_stop', 'cancelled', 'user_stop'],
    [undefined, 'failed', 'agent_failed'],
  ])('persists a Chat error event with cause %s', async (errorCode, status, expectedCode) => {
    mocks.tauriInvoke.mockImplementation(async (command: string, payload?: Record<string, unknown>) =>
      command === 'conversation_list_thread_runs'
        ? [{ id: 'run-1', status: 'running' }]
        : ledgerImplementation()(command, payload));
    const cleanup = initGeneralChatRunListeners();
    const onError = mocks.tauriListen.mock.calls.find(([name]) => name === 'agent:error')?.[1];
    expect(onError).toBeDefined();
    const error = 'Run incomplete: the review stopped.\n\nPartial answer:\nFixture finding.';
    onError!({ sessionId: 'general-chat:chat-thread-1', errorCode, error });
    await vi.waitFor(() => expect(requestsFor('conversation_finalize_run')).toHaveLength(1));
    const [request] = requestsFor('conversation_finalize_run');
    expect(request).toMatchObject({ runId: 'run-1', status, errorCode: expectedCode, errorMessage: error });
    if (status === 'cancelled') expect(request.message).toBeNull();
    else expect(request.message).toMatchObject({ content: expect.stringContaining(error) });
    cleanup();
  });

  it('stops and permanently deletes a Chat thread and clears its UI state', async () => {
    mocks.sessions = {
      'general-chat:chat-thread-1': { isRunning: true, steps: [] },
    };
    useGeneralChatStore.setState({
      open: true,
      activeThreadId: 'chat-thread-1',
      showRecents: false,
      activeRuns: {
        'chat-thread-1': {
          runId: 'run-1',
          startedAt: Date.parse('2026-01-01T00:00:01Z'),
          providerType: 'glasswork_pro',
          model: 'glassrouter/auto',
        },
      },
    });

    await deleteGeneralChatThread('chat-thread-1');

    expect(mocks.stopAgent).toHaveBeenCalledWith('general-chat:chat-thread-1');
    expect(requestsFor('conversation_delete_thread')).toEqual([
      { threadId: 'chat-thread-1' },
    ]);
    expect(useGeneralChatStore.getState()).toMatchObject({
      activeThreadId: null,
      showRecents: true,
      activeRuns: {},
    });
  });
});
