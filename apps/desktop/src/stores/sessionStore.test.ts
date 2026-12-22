import type { Session } from '@/lib/ipc/core';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { bindWorkroomRunProvider, researchFollowsAppModel, useSessionStore, workroomThreadProvider } from './sessionStore';
import { api } from '@/lib/tauri';
import { forkThread } from '@/lib/services/conversationService';

vi.mock('@/lib/tauri', () => ({
  api: {
    createSession: vi.fn(),
    deleteSession: vi.fn(),
    agentStop: vi.fn(),
    updateSession: vi.fn(),
    listSessions: vi.fn(),
  },
}));

vi.mock('@/lib/services/conversationService', () => ({
  forkThread: vi.fn(),
}));

const sourceSession: Session = {
  id: 'source-session',
  name: 'Fix auth bug',
  sessionType: 'terminal',
  surface: 'workroom',
  workingDirectory: '/tmp/project',
  provider: { type: 'anthropic', model: 'claude-sonnet-4-5-20250929', apiKeyId: 'anthropic' },
  status: 'idle',
  starred: false,
  projectId: 'project-1',
  sortOrder: 0,
  pinned: false,
  createdAt: '2026-01-01T00:00:00.000Z',
  lastActivityAt: '2026-01-01T00:00:00.000Z',
};

const forkedSession: Session = {
  ...sourceSession,
  id: 'forked-session',
  name: 'Fix auth bug (fork)',
};

describe('session activity during a run', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it('coalesces repeated statuses for 30 seconds and applies a transition immediately', () => {
    vi.useFakeTimers();
    const started = Date.parse(sourceSession.lastActivityAt);
    vi.setSystemTime(started);
    useSessionStore.setState({ sessions: [sourceSession, forkedSession] });
    const { updateSessionStatus } = useSessionStore.getState();
    updateSessionStatus(sourceSession.id, 'running');
    const running = useSessionStore.getState().sessions;
    expect(running[0].status).toBe('running');

    vi.setSystemTime(started + 29_999);
    updateSessionStatus(sourceSession.id, 'running');
    expect(useSessionStore.getState().sessions).toBe(running);

    vi.setSystemTime(started + 30_000);
    updateSessionStatus(sourceSession.id, 'running');
    const refreshed = useSessionStore.getState().sessions;
    expect(refreshed[0].lastActivityAt).toBe(new Date(started + 30_000).toISOString());
    expect(refreshed[1]).toBe(forkedSession);

    vi.setSystemTime(started + 30_001);
    updateSessionStatus(sourceSession.id, 'waiting');
    expect(useSessionStore.getState().sessions[0]).toMatchObject({
      status: 'waiting', lastActivityAt: new Date(started + 30_001).toISOString(),
    });

    vi.setSystemTime(started);
    updateSessionStatus(sourceSession.id, 'waiting');
    expect(useSessionStore.getState().sessions[0].lastActivityAt).toBe(sourceSession.lastActivityAt);
  });
});

describe('session store thread forking', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useSessionStore.setState({
      sessions: [sourceSession],
      loading: false,
      error: null,
    });
  });

  it('creates a sibling session and copies agent history into it', async () => {
    vi.mocked(api.createSession).mockResolvedValue(forkedSession);
    vi.mocked(forkThread).mockResolvedValue({
      id: 'forked-session',
      projectId: 'project-1',
      title: 'Fix auth bug (fork)',
      mode: 'work',
      pinned: false,
      sortOrder: 0,
      createdAt: '2026-01-01T00:00:00.000Z',
      updatedAt: '2026-01-01T00:00:00.000Z',
      archivedAt: null,
      activeLeafMessageId: null,
      lastRunId: null,
    });

    const result = await useSessionStore.getState().forkAgentSession(sourceSession.id);

    expect(result).toEqual(forkedSession);
    expect(api.createSession).toHaveBeenCalledWith(
      'Fix auth bug (fork)',
      'terminal',
      '/tmp/project',
      sourceSession.provider,
      'workroom',
      'project-1',
      false,
      false
    );
    expect(forkThread).toHaveBeenCalledWith({
      threadId: 'source-session',
      targetThreadId: 'forked-session',
      title: 'Fix auth bug (fork)',
    });
    expect(useSessionStore.getState().sessions[0]).toEqual(forkedSession);
  });

  it('cleans up the new session if ledger forking fails', async () => {
    vi.mocked(api.createSession).mockResolvedValue(forkedSession);
    vi.mocked(forkThread).mockRejectedValue(new Error('No conversation thread'));

    await expect(useSessionStore.getState().forkAgentSession(sourceSession.id)).rejects.toThrow('No conversation thread');

    expect(api.deleteSession).toHaveBeenCalledWith('forked-session');
    expect(useSessionStore.getState().sessions).toEqual([sourceSession]);
  });

  it('stops a Workbench dock run on the thread before deleting it', async () => {
    vi.mocked(api.agentStop).mockResolvedValue(undefined);
    vi.mocked(api.deleteSession).mockResolvedValue(undefined);

    await useSessionStore.getState().deleteSession(sourceSession.id, 'purge');

    expect(api.agentStop).toHaveBeenCalledWith('workmate-run:source-session');
    expect(vi.mocked(api.agentStop).mock.invocationCallOrder.at(-1)!)
      .toBeLessThan(vi.mocked(api.deleteSession).mock.invocationCallOrder.at(-1)!);
  });

  it('can fork from a specific message sequence', async () => {
    vi.mocked(api.createSession).mockResolvedValue({
      ...forkedSession,
      name: 'Fix auth bug (from 4)',
    });
    vi.mocked(forkThread).mockResolvedValue({
      id: 'forked-session',
      projectId: 'project-1',
      title: 'Fix auth bug (from 4)',
      mode: 'work',
      pinned: false,
      sortOrder: 0,
      createdAt: '2026-01-01T00:00:00.000Z',
      updatedAt: '2026-01-01T00:00:00.000Z',
      archivedAt: null,
      activeLeafMessageId: null,
      lastRunId: null,
    });

    const result = await useSessionStore.getState().forkAgentSessionAt(sourceSession.id, 4, 'before retry');

    expect(result.id).toBe('forked-session');
    expect(forkThread).toHaveBeenCalledWith({
      threadId: 'source-session',
      targetThreadId: 'forked-session',
      fromMessageSequence: 4,
      title: 'Fix auth bug (from 4)',
    });
  });
});


describe('task model persistence', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useSessionStore.setState({ sessions: [sourceSession, forkedSession], error: null });
  });

  it('preserves a pinned legacy OpenRouter choice on load and lets unpinned research use the app model', async () => {
    const model = 'google/gemini-2.0-flash-exp:free';
    const provider = { type: 'openrouter', model };
    vi.mocked(api.listSessions).mockResolvedValue([
      { ...sourceSession, provider, providerPinned: true },
      { ...forkedSession, provider, providerPinned: false },
    ]);
    const defaults = { defaultProvider: { providerType: 'openai', model: 'gpt-5.6-sol' } };

    await useSessionStore.getState().fetchSessions();
    const { getSession } = useSessionStore.getState();
    expect(workroomThreadProvider(getSession(sourceSession.id), defaults, 'grounded_research'))
      .toMatchObject({ providerType: 'openrouter', model });
    expect(workroomThreadProvider(getSession(forkedSession.id), defaults, 'grounded_research'))
      .toEqual(defaults.defaultProvider);
    expect(api.updateSession).not.toHaveBeenCalled();
  });

  it('updates the task immediately and persists rapid picks in order', async () => {
    let finishFirst!: (session: Session) => void;
    vi.mocked(api.updateSession)
      .mockImplementationOnce(() => new Promise((resolve) => { finishFirst = resolve; }))
      .mockImplementationOnce(async (session) => session);
    const kimi = { type: 'kimi', model: 'kimi-k3' };
    const luna = { type: 'openai', model: 'gpt-5.6-luna' };
    const first = useSessionStore.getState().updateSessionProvider(sourceSession.id, kimi);
    const second = useSessionStore.getState().updateSessionProvider(sourceSession.id, luna);
    expect(useSessionStore.getState().getSession(sourceSession.id)?.provider).toEqual(luna);
    expect(useSessionStore.getState().getSession(forkedSession.id)?.provider).toEqual(forkedSession.provider);
    await vi.waitFor(() => expect(api.updateSession).toHaveBeenCalledTimes(1));
    finishFirst({ ...sourceSession, provider: kimi });
    await Promise.all([first, second]);
    expect(vi.mocked(api.updateSession).mock.calls.map(([session]) => session.provider)).toEqual([kimi, luna]);
    expect(useSessionStore.getState().getSession(sourceSession.id)?.provider).toEqual(luna);
  });

  it('keeps research following the app across runs, including a changed endpoint and research override', async () => {
    const save = vi.mocked(api.updateSession).mockImplementation(async (session) => session);
    const firstApp = { providerType: 'openai', model: 'first', baseUrl: 'https://first.example/v1' };
    const nextApp = { providerType: 'google', model: 'next', baseUrl: 'https://next.example/v1' };
    const researchOverride = { providerType: 'anthropic', model: 'research' };
    const run = async (settings: Parameters<typeof workroomThreadProvider>[1]) => {
      const task = useSessionStore.getState().getSession(sourceSession.id);
      const provider = workroomThreadProvider(task, settings, 'grounded_research');
      await bindWorkroomRunProvider(sourceSession.id, provider, researchFollowsAppModel(task, settings));
      return provider;
    };
    expect(await run({ defaultProvider: firstApp })).toEqual(firstApp);
    const persisted = save.mock.calls[0][0];
    expect(persisted).toMatchObject({ providerPinned: false, providerFollowsApp: true, provider: { model: 'first' } });
    vi.mocked(api.listSessions).mockResolvedValue([persisted]);
    await useSessionStore.getState().fetchSessions();

    const settings = { defaultProvider: nextApp, groundedResearch: { defaultProvider: researchOverride, autoImportPromptUrls: true } };
    expect(await run(settings)).toEqual(nextApp);
    expect(save).toHaveBeenLastCalledWith(expect.objectContaining({
      providerPinned: false, providerFollowsApp: true,
      provider: { type: 'google', model: 'next', baseUrl: nextApp.baseUrl, apiKeyId: 'google' },
    }));
    const following = useSessionStore.getState().getSession(sourceSession.id)!;
    await useSessionStore.getState().updateSessionProvider(sourceSession.id, following.provider);
    const pinned = useSessionStore.getState().getSession(sourceSession.id)!;
    expect(pinned).toMatchObject({ providerPinned: true, providerFollowsApp: false });
    expect(researchFollowsAppModel(pinned, settings)).toBe(false);
    expect(await run({ defaultProvider: firstApp })).toEqual(nextApp);
  });

  it('restores the last saved model preference when changing between pinning and following fails', async () => {
    const provider = sourceSession.provider;
    const { updateSessionProvider, getSession } = useSessionStore.getState();
    useSessionStore.setState({ sessions: [{ ...sourceSession, providerPinned: true, providerFollowsApp: false }] });
    const save = vi.mocked(api.updateSession);
    save.mockRejectedValueOnce(new Error('write failed'));
    await expect(updateSessionProvider(sourceSession.id, provider, true)).rejects.toThrow('write failed');
    expect(getSession(sourceSession.id)).toMatchObject({ provider, providerPinned: true, providerFollowsApp: false });

    save.mockImplementationOnce(async (session) => session).mockRejectedValueOnce(new Error('write failed'));
    const follow = updateSessionProvider(sourceSession.id, provider, true);
    const pin = updateSessionProvider(sourceSession.id, provider);
    await follow;
    await expect(pin).rejects.toThrow('write failed');
    expect(getSession(sourceSession.id)).toMatchObject({ provider, providerPinned: false, providerFollowsApp: true });
  });

  it('rolls back a failed pick to the last saved model and surfaces the error', async () => {
    vi.mocked(api.updateSession).mockRejectedValue(new Error('disk unavailable'));
    await expect(useSessionStore.getState().updateSessionProvider(sourceSession.id, { type: 'kimi', model: 'kimi-k3' })).rejects.toThrow('disk unavailable');
    expect(useSessionStore.getState().getSession(sourceSession.id)?.provider).toEqual(sourceSession.provider);
    expect(useSessionStore.getState().getSession(sourceSession.id)?.providerPinned).toBeFalsy();
    expect(useSessionStore.getState().error).toContain('disk unavailable');
  });

  it('an explicit pick pins the task, and the pin survives a reload and wins over the default', async () => {
    vi.mocked(api.updateSession).mockImplementation(async (session) => session);
    const luna = { type: 'openai', model: 'gpt-5.6-luna' };
    await useSessionStore.getState().updateSessionProvider(sourceSession.id, luna);
    expect(api.updateSession).toHaveBeenCalledWith(expect.objectContaining({ provider: luna, providerPinned: true }));
    expect(useSessionStore.getState().getSession(sourceSession.id)?.providerPinned).toBe(true);

    // Reload: the store refills from what the backend persisted.
    const [[persisted]] = vi.mocked(api.updateSession).mock.calls;
    vi.mocked(api.listSessions).mockResolvedValue([persisted]);
    useSessionStore.setState(useSessionStore.getInitialState(), true);
    await useSessionStore.getState().fetchSessions();
    const reloaded = useSessionStore.getState().getSession(sourceSession.id);
    const defaults = { defaultProvider: { providerType: 'kimi', model: 'kimi-k3' } };
    expect(workroomThreadProvider(reloaded, defaults, 'work')).toMatchObject({ providerType: 'openai', model: 'gpt-5.6-luna' });
  });

  it('a reset store does not chain a new pick behind a save it no longer owns', async () => {
    vi.mocked(api.updateSession)
      .mockImplementationOnce(() => new Promise(() => undefined))
      .mockImplementation(async (session) => session);
    void useSessionStore.getState().updateSessionProvider(sourceSession.id, { type: 'kimi', model: 'kimi-k3' });
    await vi.waitFor(() => expect(api.updateSession).toHaveBeenCalledTimes(1));
    useSessionStore.setState({ ...useSessionStore.getInitialState(), sessions: [sourceSession] }, true);
    const luna = { type: 'openai', model: 'gpt-5.6-luna' };
    await useSessionStore.getState().updateSessionProvider(sourceSession.id, luna);
    expect(api.updateSession).toHaveBeenLastCalledWith(expect.objectContaining({ provider: luna }));
  });
});

describe('task creation never pins a model', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useSessionStore.setState({ sessions: [sourceSession], loading: false, error: null });
    vi.mocked(forkThread).mockResolvedValue({
      id: 'forked-session', projectId: 'project-1', title: 'fork', mode: 'work', pinned: false,
      sortOrder: 0, createdAt: '', updatedAt: '',
    });
  });

  it('creates a task unpinned and preserves the source model preference in either kind of fork', async () => {
    vi.mocked(api.createSession).mockResolvedValue(forkedSession);
    await useSessionStore.getState().createSession('New task', 'chat', null, sourceSession.provider, 'workroom', 'project-1');
    expect(vi.mocked(api.createSession).mock.calls[0][6]).toBeFalsy();

    await useSessionStore.getState().forkAgentSession(sourceSession.id);
    expect(vi.mocked(api.createSession).mock.calls[1].slice(6)).toEqual([false, false]);

    useSessionStore.setState({ sessions: [{ ...sourceSession, providerPinned: true }] });
    await useSessionStore.getState().forkAgentSessionAt(sourceSession.id, 4);
    expect(vi.mocked(api.createSession).mock.calls[2].slice(6)).toEqual([true, false]);

    useSessionStore.setState({ sessions: [{ ...sourceSession, providerFollowsApp: true }] });
    await useSessionStore.getState().forkAgentSession(sourceSession.id);
    await useSessionStore.getState().forkAgentSessionAt(sourceSession.id, 4);
    expect(vi.mocked(api.createSession).mock.calls.slice(3).map((args) => args.slice(6)))
      .toEqual([[false, true], [false, true]]);
  });
});
