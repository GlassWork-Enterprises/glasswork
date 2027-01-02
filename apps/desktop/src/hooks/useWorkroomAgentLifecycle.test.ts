import type { Session } from '@/lib/ipc/core';
import type { AgentSession } from '@/stores/agentStore';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  agentState: { sessions: {} as Record<string, AgentSession> },
  subscribe: vi.fn(),
  artifactVersionLatestForRuns: vi.fn(),
  listeners: {} as Record<string, (payload: unknown) => void>,
}));

const session: Session = {
  id: 'stopped-task', name: 'Build the model', sessionType: 'chat', surface: 'workroom',
  provider: { type: 'openai', model: 'gpt-5.6-luna' }, status: 'idle', starred: false,
  projectId: null, sortOrder: 0, pinned: false,
  createdAt: '2026-09-21T00:00:00Z', lastActivityAt: '2026-09-21T00:00:00Z',
};

vi.mock('@/lib/tauri', () => ({
  api: {
    artifactVersionLatestForRuns: mocks.artifactVersionLatestForRuns,
  },
  tauriInvoke: async () => [],
  tauriListen: async (event: string, handler: (payload: unknown) => void) => {
    mocks.listeners[event] = handler;
    return () => undefined;
  },
}));
vi.mock('@/stores/agentStore', () => ({
  useAgentStore: { getState: () => mocks.agentState, subscribe: mocks.subscribe },
}));
vi.mock('@/stores/sessionStore', () => ({
  bindWorkroomRunProvider: vi.fn(),
  useSessionStore: { getState: () => ({ getSession: (id: string) => (id === session.id ? session : undefined) }) },
}));

const { emptyAgentSession } = await import('@/stores/agent/types');
const { useSurfaceSessionStore } = await import('@/stores/surfaceSessionStore');
const { useWorkroomRuntimeStore } = await import('@/stores/workroomRuntimeStore');
const { initWorkroomRunListeners } = await import('./useWorkroomAgentLifecycle');
const runPresentation = await import('@/lib/runPresentation');

describe('Workroom run lifecycle', () => {
  beforeEach(() => {
    useSurfaceSessionStore.getState().reset();
    mocks.subscribe.mockReturnValue(() => undefined);
  });
  afterEach(() => { vi.restoreAllMocks(); });

  function startRunningSession() {
    useSurfaceSessionStore.setState({ turns: [{
      id: 'status-running', role: 'system', content: 'Working', status: 'running',
      threadKey: `session:${session.id}`, createdAt: 1000,
    }] });
    useWorkroomRuntimeStore.setState({ activeLanes: [{
      sessionId: session.id, label: 'Build', startedAt: 1000, statusTurnId: 'status-running',
    }] });
    mocks.agentState.sessions = { [session.id]: {
      ...emptyAgentSession(), isRunning: true,
      steps: [{ type: 'turn_start', iteration: 1, timestamp: 2000 }],
    } };
    return initWorkroomRunListeners();
  }

  it('keeps the live run below a steer it took mid-run', () => {
    const dispose = startRunningSession();
    useWorkroomRuntimeStore.getState().addQueuedMessage(`session:${session.id}`, { text: 'also add the ranking', mode: 'steer' });
    mocks.listeners['agent:queued_message']({ sessionId: session.id, prompt: 'also add the ranking', mode: 'steer' });

    const turns = useSurfaceSessionStore.getState().turns;
    expect(turns.map((turn) => turn.role === 'user' ? turn.content : turn.id)).toEqual([
      'also add the ranking',
      'status-running',
    ]);
    expect(useWorkroomRuntimeStore.getState().queuedMessages[`session:${session.id}`] ?? []).toEqual([]);
    dispose();
  });

  it('removes the chip a dock run drained while no composer is mounted', () => {
    const dispose = startRunningSession();
    const runtime = useWorkroomRuntimeStore.getState();
    const dock = 'workmate-run:doc-1';
    runtime.addQueuedMessage('dock-thread', { text: 'use the FY25 tab', mode: 'steer', runtimeId: dock });
    runtime.addQueuedMessage('dock-thread', { text: 'use the FY25 tab', mode: 'steer', runtimeId: dock });
    runtime.addQueuedMessage('other-thread', { text: 'use the FY25 tab', mode: 'steer', runtimeId: 'workmate-run:doc-2' });

    mocks.listeners['agent:queued_message']({ sessionId: dock, prompt: 'use the FY25 tab', mode: 'steer' });

    // One event takes one chip, and only from the run that drained it.
    const queued = useWorkroomRuntimeStore.getState().queuedMessages;
    expect(queued['dock-thread']).toHaveLength(1);
    expect(queued['other-thread']).toHaveLength(1);
    expect(useSurfaceSessionStore.getState().turns.some((turn) => turn.content === 'use the FY25 tab')).toBe(false);
    dispose();
  });

  function emitSessionUpdate(patch: Partial<AgentSession>) {
    const previous = { ...mocks.agentState };
    mocks.agentState.sessions = {
      ...mocks.agentState.sessions,
      [session.id]: { ...mocks.agentState.sessions[session.id], ...patch },
    };
    mocks.subscribe.mock.calls.at(-1)![0](mocks.agentState, previous);
  }

  it('projects the answer headline once rather than rebuilding activity for every delta', () => {
    const project = vi.spyOn(runPresentation, 'presentAgentRun');
    const dispose = startRunningSession();
    expect(project).toHaveBeenCalledOnce();

    emitSessionUpdate({ streamingAnswer: ' ', streamingAnswerIteration: 1 });
    expect(project).toHaveBeenCalledOnce();
    emitSessionUpdate({ streamingAnswer: 'The answer', streamingAnswerIteration: 1 });
    expect(useSurfaceSessionStore.getState().turns[0].content).toBe('Writing response...');

    for (let index = 0; index < 500; index += 1) {
      emitSessionUpdate({ streamingAnswer: `The answer ${'continues '.repeat(index + 1)}` });
    }
    expect(project).toHaveBeenCalledTimes(2);
    expect(mocks.agentState.sessions[session.id].streamingAnswer).toContain('continues '.repeat(500));

    emitSessionUpdate({ streamingAnswer: '' });
    expect(project).toHaveBeenCalledTimes(3);
    expect(useSurfaceSessionStore.getState().turns[0].content).toBe('Thinking...');
    dispose();
  });

  it('continues projecting reasoning, archived turns, checklist changes and tool events', () => {
    const project = vi.spyOn(runPresentation, 'presentAgentRun');
    const dispose = startRunningSession();
    emitSessionUpdate({ streamingReasoning: 'Inspect the existing files.', streamingReasoningIteration: 1 });
    expect(useSurfaceSessionStore.getState().turns[0].runLog?.events).toContainEqual(
      expect.objectContaining({ fullText: 'Inspect the existing files.' }),
    );
    emitSessionUpdate({ streamingReasoning: 'Inspect the existing files. Then run the checks.' });
    expect(useSurfaceSessionStore.getState().turns[0].runLog?.events).toContainEqual(
      expect.objectContaining({ fullText: 'Inspect the existing files. Then run the checks.' }),
    );
    emitSessionUpdate({ turnReasoning: [{ iteration: 0, text: 'Earlier thought.' }] });
    emitSessionUpdate({ steps: [
      ...mocks.agentState.sessions[session.id].steps,
      { type: 'progress', phase: 'drafting_tool_call', timestamp: 2001 },
    ] });
    emitSessionUpdate({ todos: [{ content: 'Run checks', activeForm: 'Running checks', status: 'in_progress' }] });
    expect(useSurfaceSessionStore.getState().turns[0].content).toBe('Running checks...');
    expect(project).toHaveBeenCalledTimes(6);
    dispose();
  });

  it('shows the files a user-stopped run saved', async () => {
    const version = {
      id: 'av-stopped', sessionId: session.id, taskId: 'run-stopped', surface: 'workroom',
      artifactType: 'xlsx', versionType: 'draft', title: 'Model.xlsx', path: '/tmp/Model.xlsx',
      metadataJson: '{}', createdAt: 2,
    };
    mocks.artifactVersionLatestForRuns.mockResolvedValue([version]);
    const threadKey = `session:${session.id}`;
    useSurfaceSessionStore.setState({ turns: [{
      id: 'status-stopped', role: 'system', content: 'Working', status: 'running', threadKey, createdAt: 1000,
    }] });
    useWorkroomRuntimeStore.setState({ activeLanes: [{
      sessionId: session.id, threadKey, label: 'Build', startedAt: 1000,
      statusTurnId: 'status-stopped', ledgerRunId: 'run-stopped',
    }] });
    mocks.agentState.sessions = { [session.id]: {
      ...emptyAgentSession(),
      steps: [{ type: 'run_stopped', reason: 'user_stop', content: 'Run stopped by user.', timestamp: 2000 }],
    } };

    const dispose = initWorkroomRunListeners();

    await vi.waitFor(() => expect(useSurfaceSessionStore.getState().turns).toContainEqual(
      expect.objectContaining({ id: 'artifacts:run-stopped', result: expect.objectContaining({ versions: [version] }) }),
    ));
    dispose();
  });

  // A chip still queued when its run ends is text the run never took. It
  // used to be deleted here, so what the user typed silently vanished; the
  // composer now hands it back to the draft once nothing is live.
  it.each([
    ['answers', { type: 'response' as const, content: 'Done.', timestamp: 3000 }],
    ['fails', { type: 'error' as const, content: 'Provider failed.', timestamp: 3000 }],
  ])('keeps undelivered queue text for the composer when a run %s', (_outcome, terminal) => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const dispose = startRunningSession();
    const threadKey = `session:${session.id}`;
    useWorkroomRuntimeStore.getState().addQueuedMessage(threadKey, { text: 'Then export a PDF', mode: 'follow_up' });

    emitSessionUpdate({ isRunning: false, steps: [...mocks.agentState.sessions[session.id].steps, terminal] });

    expect(useWorkroomRuntimeStore.getState().queuedMessages[threadKey]).toEqual([
      expect.objectContaining({ text: 'Then export a PDF', mode: 'follow_up' }),
    ]);
    dispose();
  });
});
