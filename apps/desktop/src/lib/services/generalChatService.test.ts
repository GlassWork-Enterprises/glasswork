import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  stopAgent: vi.fn(async () => undefined),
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
  tauriInvoke: mocks.tauriInvoke,
  tauriListen: mocks.tauriListen,
}));

vi.mock('@/stores/agentStore', () => ({
  useAgentStore: {
    getState: () => ({
      sessions: mocks.sessions,
      // As startRunAction: live before the engine answers, not live after a
      // refusal.
      startRun: async (sessionId: string, _task: string, start: () => Promise<unknown>) => {
        mocks.sessions[sessionId] = { isRunning: true, steps: [] };
        try {
          return await start();
        } catch (error) {
          mocks.sessions[sessionId].isRunning = false;
          throw error;
        }
      },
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
      case 'general_chat_start':
        return {
          thread: {
            id: request.threadId,
            projectId: null,
            title: 'Chat',
            mode: 'chat',
            pinned: false,
            sortOrder: 0,
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-01T00:00:00Z',
          },
          run: {
            id: 'run-1',
            threadId: request.threadId,
            userMessageId: 'user-message-1',
            mode: 'chat',
            status: 'running',
            startedAt: '2026-01-01T00:00:01Z',
          },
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
    mocks.stopAgent.mockResolvedValue(undefined);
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

  it('asks the engine once, for a thread the page names, with the Chat-scoped model', async () => {
    const started = await startGeneralChatTurn({ threadId: null, content: ' What changed today? ' });

    expect(mocks.tauriInvoke).toHaveBeenCalledTimes(1);
    const [request] = requestsFor('general_chat_start');
    expect(request).toEqual({
      threadId: expect.stringMatching(/^thread_[0-9a-f-]{36}$/),
      newThread: true,
      content: 'What changed today?',
      editOfMessageId: null,
      providerType: 'anthropic',
      model: 'chat-model',
      baseUrl: null,
    });
    expect(started.thread.id).toBe(request.threadId);
    expect(started.agentSessionId).toBe(`general-chat:${String(request.threadId)}`);
    expect(useGeneralChatStore.getState()).toMatchObject({
      activeThreadId: request.threadId,
      activeRuns: {
        [String(request.threadId)]: {
          runId: 'run-1',
          startedAt: Date.parse('2026-01-01T00:00:01Z'),
          providerType: 'anthropic',
          model: 'chat-model',
        },
      },
    });
  });

  it('continues a thread, and names the message an edit replaces', async () => {
    await startGeneralChatTurn({
      threadId: 'chat-thread-1',
      content: 'Better wording',
      editOfMessageId: 'user-message-0',
    });

    expect(requestsFor('general_chat_start')[0]).toMatchObject({
      threadId: 'chat-thread-1',
      newThread: false,
      editOfMessageId: 'user-message-0',
    });
  });

  it('falls back to the app default without mutating it when Chat has no override', async () => {
    mocks.settings = {
      defaultProvider: { providerType: 'openai', model: 'workroom-model' },
      chat: {},
      agent: {},
    };

    await startGeneralChatTurn({ threadId: null, content: 'Hello' });

    expect(requestsFor('general_chat_start')[0]).toMatchObject({
      providerType: 'openai',
      model: 'workroom-model',
    });
    expect(mocks.settings.defaultProvider).toEqual({
      providerType: 'openai',
      model: 'workroom-model',
    });
  });

  it('shows the thread and the reason when the engine could not start the run', async () => {
    mocks.tauriInvoke.mockResolvedValue({
      thread: { id: 'chat-thread-1' },
      run: { id: 'run-1', status: 'failed', errorMessage: 'the disk is full' },
    });

    await expect(
      startGeneralChatTurn({ threadId: 'chat-thread-1', content: 'Hello' }),
    ).rejects.toThrow('the disk is full');

    expect(mocks.sessions['general-chat:chat-thread-1'].isRunning).toBe(false);
    expect(useGeneralChatStore.getState()).toMatchObject({
      activeThreadId: 'chat-thread-1',
      activeRuns: {},
    });
    // The engine recorded the failure; the page does not write it again.
    expect(requestsFor('conversation_finalize_run')).toEqual([]);
  });

  it('leaves no live run behind when the run ends before the engine answers', async () => {
    const ledger = ledgerImplementation();
    mocks.tauriInvoke.mockImplementation(async (command: string, payload?: Record<string, unknown>) => {
      mocks.sessions['general-chat:chat-thread-1'].isRunning = false;
      return ledger(command, payload);
    });

    await startGeneralChatTurn({ threadId: 'chat-thread-1', content: 'Hello' });

    expect(useGeneralChatStore.getState().activeRuns).toEqual({});
  });

  it('refuses a second message while the thread is running', async () => {
    mocks.sessions = { 'general-chat:chat-thread-1': { isRunning: true, steps: [] } };

    await expect(
      startGeneralChatTurn({ threadId: 'chat-thread-1', content: 'Hello' }),
    ).rejects.toThrow('already responding');
    expect(mocks.tauriInvoke).not.toHaveBeenCalled();
  });

  it('stops a run only once the engine has it', async () => {
    const ledger = ledgerImplementation();
    let answer!: () => void;
    mocks.tauriInvoke.mockImplementation(async (command: string, payload?: Record<string, unknown>) => {
      if (command === 'general_chat_start') await new Promise<void>((resolve) => { answer = resolve; });
      return ledger(command, payload);
    });
    const start = startGeneralChatTurn({ threadId: 'chat-thread-1', content: 'Hello' });
    const stop = stopGeneralChatRun('chat-thread-1');
    await new Promise((resolve) => setTimeout(resolve));
    expect(mocks.stopAgent).not.toHaveBeenCalled();

    answer();
    await Promise.all([start, stop]);
    expect(mocks.stopAgent).toHaveBeenCalledWith('general-chat:chat-thread-1');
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
