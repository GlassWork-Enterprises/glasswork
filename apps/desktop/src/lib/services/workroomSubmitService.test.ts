import type { Project, Session } from '@/lib/ipc/core';
import * as readiness from '@/lib/modelReadiness';
import { useNavigationStore } from '@/stores/navigationStore';
import { useGrStore } from '@/stores/grStore';
import { unfinishedRunEnding } from '@/lib/runPresentation';
import * as completionSound from '@/lib/completionSound';
import { AgentRunError } from './threadRuntime';
import { useSurfaceSessionStore, workroomTurnKey } from '@/stores/surfaceSessionStore';
import { useSettingsStore } from '@/stores/settingsStore';
import * as conversation from './conversationService';
import * as runService from './workroomRunService';
import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '@/lib/tauri';
import { bindWorkroomRunProvider, useSessionStore, workroomThreadProvider } from '@/stores/sessionStore';
import {
  failedStartTurnPatch,
  groundedResearchRunLog,
  restoreWorkroomThreadMode,
  submissionRunMode,
  submitWorkroomTask,
  type WorkroomSubmissionRequest,
} from './workroomSubmitService';

describe('workroomSubmitService helpers', () => {
  it('adds prompt-link import events to grounded research run logs', () => {
    const log = groundedResearchRunLog(
      1000,
      'done',
      {
        discovered: 3,
        imported: 1,
        skipped: 1,
        failed: 1,
        errors: ['https://example.test: blocked'],
      },
      2000
    );

    expect(log.status).toBe('done');
    expect(log.completedAt).toBe(2000);
    expect(log.events).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          id: '1000:context',
          label: 'Preparing context',
          category: 'context',
        }),
        // Category "context" so preserveContextActivity keeps the import
        // milestones when the log is rebuilt from live agent steps.
        expect.objectContaining({
          id: '1000:prompt-links',
          label: 'Imported 1 linked source',
          detail: 'Skipped 1 already indexed source.',
          category: 'context',
          tone: 'success',
        }),
        expect.objectContaining({
          id: '1000:prompt-link-errors',
          label: 'Could not import 1 linked source',
          detail: 'https://example.test: blocked',
          category: 'context',
          tone: 'warning',
        }),
      ])
    );
  });

  it('makes a rejected start terminal instead of retaining Working', () => {
    const patch = failedStartTurnPatch(
      'code',
      1_000,
      { providerType: 'openai', model: 'gpt-test' },
      new Error('run_in_flight'),
      1_250,
    );

    expect(patch).toMatchObject({
      content: 'Run could not start.',
      status: 'failed',
      runLog: {
        status: 'failed',
        completedAt: 1_250,
        events: expect.arrayContaining([
          expect.objectContaining({
            id: '1000:start-failed',
            label: 'Run startup failed',
            detail: 'run_in_flight',
            tone: 'error',
          }),
        ]),
      },
    });
  });

  it('keeps project document ingestion errors in the durable work log', () => {
    const source = readFileSync(new URL('./workroomSubmitService.ts', import.meta.url), 'utf8');

    expect(source).toMatch(/failed:\s*synced\.failed,\s*errors:\s*synced\.errors\.join\('\\n'\),/);
  });

  it('keeps WorkroomInput from importing conversation durability services directly', () => {
    const source = readFileSync(
      new URL('../../components/workroom/WorkroomInput.tsx', import.meta.url),
      'utf8'
    );

    expect(source).not.toContain("@/lib/services/conversationService");
    expect(source).not.toMatch(/\bappendUserMessage\b|\bappendAssistantMessage\b|\bstartRun\b|\bfinishRun\b/);
    expect(source).not.toContain('createSubmitWorkflowDeps');
    expect(source).not.toMatch(/\bensureChatThread\b|\bstartTextSourceJob\b|\bstartFolderIndexJob\b/);
  });

  it('keeps routine submission free of Workroom store wiring', () => {
    const source = readFileSync(
      new URL('./routineFireService.ts', import.meta.url),
      'utf8'
    );

    expect(source).not.toMatch(/\buseAgentStore\b|\buseGrStore\b|\buseSessionStore\b|\buseSurfaceSessionStore\b/);
    expect(source).toContain("source: 'routine'");
    // The fire path passes the routine's saved mode through; it must never
    // reintroduce a hardcoded one.
    expect(source).toContain('mode: payload.mode');
  });
});

describe('submissionRunMode', () => {
  const routineRequest = (mode: 'work' | 'code'): WorkroomSubmissionRequest => ({
    source: 'routine',
    task: 'Regenerate the API client and run the migration check',
    project: null,
    threadTitle: 'Nightly client regen',
    mode,
  });

  const interactiveRequest: WorkroomSubmissionRequest = {
    source: 'interactive',
    task: 'Fix the failing parser test',
    project: null,
    createResearchWorkspace: async () => null,
    setComposerText: () => undefined,
    setSubmitting: () => undefined,
  };

  it('runs a routine in its own mode rather than always Work', () => {
    // The composer holds whatever the user last left it on; a scheduled
    // fire must not inherit it, in either direction.
    expect(submissionRunMode(routineRequest('code'), 'plan')).toBe('code');
    expect(submissionRunMode(routineRequest('code'), 'work')).toBe('code');
    expect(submissionRunMode(routineRequest('work'), 'code')).toBe('work');
  });

  it('follows the composer for an interactive submission', () => {
    expect(submissionRunMode(interactiveRequest, 'code')).toBe('code');
    expect(submissionRunMode(interactiveRequest, 'grounded_research')).toBe('grounded_research');
  });
});


describe('task model and mode selection', () => {
  const session = (id: string, type: string, model: string, providerPinned = true): Session => ({
    id, name: id, sessionType: 'chat', surface: 'workroom', projectId: 'meta',
    provider: { type, model }, providerPinned, status: 'idle', starred: false, pinned: false, sortOrder: 0,
    createdAt: '2026-09-21T00:00:00Z', lastActivityAt: '2026-09-21T00:00:00Z',
  });
  beforeEach(() => {
    useSurfaceSessionStore.getState().reset();
    useNavigationStore.getState().setActiveProject('workroom', 'meta');
    // The composer shows a task only when the task exists in this project.
    useSessionStore.setState({ sessions: ['a', 'b'].map((id) => session(id, 'kimi', 'kimi-k3')) });
  });
  afterEach(() => { vi.restoreAllMocks(); });

  it('uses saved models on A/B switches while a new task uses defaults', () => {
    const settings = useSettingsStore.getState().settings!;
    const kimi = session('kimi', 'kimi', 'kimi-k3');
    kimi.provider = { ...kimi.provider, baseUrl: 'https://api.moonshot.ai/v1', apiKeyId: 'saved-kimi-key' };
    const luna = session('luna', 'openai', 'gpt-5.6-luna');
    expect(workroomThreadProvider(kimi, settings, 'work')).toMatchObject({ providerType: 'kimi', model: 'kimi-k3' });
    expect(workroomThreadProvider(luna, settings, 'code')).toMatchObject({ providerType: 'openai', model: 'gpt-5.6-luna' });
    expect(workroomThreadProvider(kimi, settings, 'work').baseUrl).toBe('https://api.moonshot.ai/v1');
    expect(kimi.provider.apiKeyId).toBe('saved-kimi-key');
    expect(workroomThreadProvider(undefined, settings, 'work')).toEqual(settings.defaultProvider);
  });

  it('a legacy task that stored the then-default model follows the current defaults', () => {
    // Every task created before explicit picks stored whatever was default
    // at creation; nobody chose it, so it must not outrank today's default.
    const settings = {
      ...useSettingsStore.getState().settings!,
      defaultProvider: { providerType: 'kimi', model: 'kimi-k3' },
      groundedResearch: { defaultProvider: { providerType: 'anthropic', model: 'claude-opus-4-8' }, autoImportPromptUrls: true },
    };
    const legacy = session('legacy', 'openai', 'gpt-4o', false);
    expect(workroomThreadProvider(legacy, settings, 'work')).toEqual(settings.defaultProvider);
    expect(workroomThreadProvider(legacy, settings, 'grounded_research')).toMatchObject({
      providerType: 'anthropic', model: 'claude-opus-4-8',
    });
    const unmarked: Session = { ...legacy };
    delete unmarked.providerPinned;
    expect(workroomThreadProvider(unmarked, settings, 'code')).toEqual(settings.defaultProvider);
    // An explicit pick outranks both defaults.
    const picked = session('picked', 'openai', 'gpt-5.6-luna');
    expect(workroomThreadProvider(picked, settings, 'grounded_research')).toMatchObject({
      providerType: 'openai', model: 'gpt-5.6-luna',
    });
  });

  it('binds the submitted default for recovery while fresh tasks and later picks retain their choices', async () => {
    const initialSettings = { defaultProvider: { providerType: 'openai', model: 'gpt-5.6-sol', baseUrl: 'https://example.invalid/v1' } };
    const changedSettings = { defaultProvider: { providerType: 'google', model: 'gemini-3.1-pro-preview' } };
    const fresh = session('recovery', 'openai', 'gpt-5.6-sol', false);
    useSessionStore.setState({ sessions: [fresh], providerSaves: {} });
    const save = vi.spyOn(api, 'updateSession').mockImplementation(async (task) => task);
    await bindWorkroomRunProvider(fresh.id, workroomThreadProvider(undefined, initialSettings, 'work'));
    const created = useSessionStore.getState().getSession(fresh.id)!;
    expect(created.providerPinned).toBe(true);
    expect(save).toHaveBeenCalledWith(expect.objectContaining({ providerPinned: true, provider: {
      type: 'openai', model: 'gpt-5.6-sol', baseUrl: 'https://example.invalid/v1', apiKeyId: 'openai',
    } }));

    // The same resolver feeds the picker and submission after navigation or
    // reload. A changed global default must not reroute a failed run's retry.
    useSessionStore.setState({ sessions: [{ ...created, status: 'error' }] });
    const selected = workroomThreadProvider(useSessionStore.getState().getSession(created.id), changedSettings, 'work');
    await bindWorkroomRunProvider(created.id, selected);
    const recovered = useSessionStore.getState().getSession(created.id)!;
    expect(selected).toEqual(initialSettings.defaultProvider);
    expect(recovered.provider).toMatchObject({ type: selected.providerType, model: selected.model, baseUrl: selected.baseUrl });
    expect(save).toHaveBeenCalledTimes(1);

    await useSessionStore.getState().updateSessionProvider(created.id, { type: 'kimi', model: 'kimi-k3' });
    expect(workroomThreadProvider(useSessionStore.getState().getSession(created.id), changedSettings, 'work'))
      .toMatchObject({ providerType: 'kimi', model: 'kimi-k3' });
    expect(workroomThreadProvider(undefined, changedSettings, 'work')).toEqual(changedSettings.defaultProvider);
  });

  it('surfaces model-binding persistence failures before starting a task', async () => {
    const fresh = session('pending', 'openai', 'gpt-5.6-sol', false);
    useSessionStore.setState({ sessions: [fresh], providerSaves: {} });
    vi.spyOn(api, 'updateSession').mockRejectedValue(new Error('disk unavailable'));
    await expect(bindWorkroomRunProvider(fresh.id, { providerType: 'openai', model: 'gpt-5.6-sol' }))
      .rejects.toThrow('disk unavailable');
    expect(useSessionStore.getState().getSession(fresh.id)?.providerPinned).toBe(false);
  });

  it('restores persisted modes after reload, then restores cached modes on every switch', async () => {
    const load = vi.spyOn(conversation, 'ensureThreadForSession').mockImplementation(async (task) => ({
      id: task.id, title: task.name, mode: task.id === 'a' ? 'code' : 'work', pinned: false,
      sortOrder: 0, createdAt: '', updatedAt: '',
    }));
    const a = session('a', 'kimi', 'kimi-k3');
    const b = session('b', 'zhipu', 'glm-5.3');
    for (const [task, mode] of [[a, 'code'], [b, 'work'], [a, 'code']] as const) {
      useNavigationStore.getState().setActiveSession('workroom', task.id);
      expect(await restoreWorkroomThreadMode(task, 'meta')).toBe(mode);
      expect(useSurfaceSessionStore.getState().runMode).toBe(mode);
    }
    expect(load).toHaveBeenCalledTimes(2);
    useSurfaceSessionStore.getState().reset();
    expect(await restoreWorkroomThreadMode(a, 'meta')).toBe('code');
    expect(load).toHaveBeenCalledTimes(3);
  });

  it('preserves an explicit choice made while stored mode is loading', async () => {
    let resolve!: (thread: Awaited<ReturnType<typeof conversation.ensureThreadForSession>>) => void;
    vi.spyOn(conversation, 'ensureThreadForSession').mockReturnValue(new Promise((done) => { resolve = done; }));
    const a = session('a', 'kimi', 'kimi-k3');
    useNavigationStore.getState().setActiveSession('workroom', 'a');
    const loading = restoreWorkroomThreadMode(a, 'meta');
    useSurfaceSessionStore.getState().setRunMode(workroomTurnKey('meta', 'a'), 'grounded_research');
    resolve({ id: 'a', title: 'a', mode: 'code', pinned: false, sortOrder: 0, createdAt: '', updatedAt: '' });
    expect(await loading).toBe('grounded_research');
    expect(useSurfaceSessionStore.getState().runMode).toBe('grounded_research');
  });

  it('does not let another task mode load overwrite the visible task', async () => {
    let resolve!: (thread: Awaited<ReturnType<typeof conversation.ensureThreadForSession>>) => void;
    vi.spyOn(conversation, 'ensureThreadForSession').mockReturnValue(new Promise((done) => { resolve = done; }));
    const a = session('a', 'kimi', 'kimi-k3');
    useNavigationStore.getState().setActiveSession('workroom', 'a');
    const loading = restoreWorkroomThreadMode(a, 'meta');
    useNavigationStore.getState().setActiveSession('workroom', 'b');
    useSurfaceSessionStore.getState().setRunMode(workroomTurnKey('meta', 'b'), 'work');
    resolve({ id: 'a', title: 'a', mode: 'code', pinned: false, sortOrder: 0, createdAt: '', updatedAt: '' });
    expect(await loading).toBe('code');
    expect(useSurfaceSessionStore.getState().runMode).toBe('work');
    expect(useSurfaceSessionStore.getState().threadRunModes[workroomTurnKey('meta', 'a')]).toBe('code');
  });

  it('keeps plan execution posture with its own task', () => {
    const state = useSurfaceSessionStore.getState();
    state.setThreadRunMode('a', 'code');
    state.setThreadRunMode('a', 'plan');
    state.setThreadRunMode('b', 'work');
    state.activateThreadRunMode('b');
    expect(useSurfaceSessionStore.getState().lastExecutionMode).toBe('work');
    state.activateThreadRunMode('a');
    expect(useSurfaceSessionStore.getState().runMode).toBe('plan');
    expect(useSurfaceSessionStore.getState().lastExecutionMode).toBe('code');
  });
});

describe('interactive Workroom submission', () => {
  const project: Project = {
    id: 'meta', name: 'Meta', workingDirectory: '/tmp/meta', additionalDirectories: [],
    pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'folder',
    createdAt: '2026-10-22T00:00:00Z', lastActivityAt: '2026-10-22T00:00:00Z',
  };
  const task: Session = {
    id: 'a', name: 'a', sessionType: 'chat', surface: 'workroom', projectId: 'meta',
    provider: { type: 'openai', model: 'gpt-test' }, providerPinned: true, status: 'idle',
    starred: false, pinned: false, sortOrder: 0,
    createdAt: '2026-10-22T00:00:00Z', lastActivityAt: '2026-10-22T00:00:00Z',
  };
  beforeEach(() => {
    useSurfaceSessionStore.getState().reset();
    useSessionStore.setState({ sessions: [task] });
    useNavigationStore.getState().setActiveProject('workroom', 'meta');
    useNavigationStore.getState().setActiveSession('workroom', 'a');
  });
  afterEach(() => { vi.restoreAllMocks(); });

  it.each([
    ['no_progress', 'failed', 'paused', false],
    ['max_output_tokens', 'failed', 'paused', false],
    ['user_stop', 'cancelled', 'stopped', false],
    ['empty_response', 'failed', 'failed', false],
    ['no_progress', 'failed', 'paused', true],
  ] as const)('keeps Grounded Research %s / %s / %s when already terminal is %s', async (code, status, ending, alreadyTerminal) => {
    const prompt = 'Summarize the evidence';
    const detail = 'Run incomplete: the source review stopped.\n\nPartial answer:\nFixture finding.';
    const thread = { id: task.id, title: task.name, mode: 'grounded_research', pinned: false, sortOrder: 0, createdAt: '', updatedAt: '' };
    const user = { id: 'ask', threadId: task.id, role: 'user', mode: thread.mode, content: prompt,
      contentFormat: 'markdown', status: 'complete', source: 'user', createdAt: '' };
    const run = { id: 'run', threadId: task.id, userMessageId: user.id, mode: thread.mode, status: 'running', startedAt: '' };
    useSurfaceSessionStore.getState().setRunMode(workroomTurnKey(project.id, task.id), 'grounded_research');
    vi.spyOn(readiness, 'guideToUsableModel').mockResolvedValue(false);
    vi.spyOn(api, 'llmModelContextLength').mockResolvedValue(8192);
    vi.spyOn(api, 'updateSession').mockImplementation(async (updated) => updated);
    vi.spyOn(conversation, 'ensureThreadForSession').mockResolvedValue(thread);
    vi.spyOn(conversation, 'appendUserMessage').mockResolvedValue(user);
    vi.spyOn(conversation, 'startRun').mockResolvedValue(run);
    vi.spyOn(conversation, 'buildContextForRun').mockResolvedValue({
      prompt, snapshot: { id: 'context', threadId: task.id, runId: run.id, createdAt: '', strategy: 'fixture', messages: {}, sources: [], omitted: [] },
    });
    const analyze = vi.spyOn(useGrStore.getState(), 'analyze');
    const chime = vi.spyOn(completionSound, 'playCompletionChime');
    if (code === 'empty_response' || alreadyTerminal) {
      analyze.mockResolvedValue({ query: prompt, mode: 'ask', answer: alreadyTerminal ? 'Late answer.' : '   ',
        citations: [], claims: [], contradictions: [], unsupported: false });
    } else {
      analyze.mockRejectedValue(new AgentRunError(detail, code));
    }
    const finalize = vi.spyOn(conversation, 'finalizeRun').mockImplementation(async (args) => ({
      run: { ...run, status: args.status, errorCode: args.errorCode },
      message: args.message ? { ...user, id: 'handoff', role: 'assistant', content: args.message.content, status: args.status } : null,
      citations: [],
    }));
    if (alreadyTerminal) {
      vi.spyOn(conversation, 'appendRunEvent').mockImplementation(async (args) => ({
        ...args, id: 'event', sequence: 1, status: 'complete', startedAt: '',
      }));
      vi.spyOn(runService, 'buildDurableRunLog').mockResolvedValue(undefined);
      finalize.mockResolvedValueOnce({ run: { ...run, status, errorCode: code, errorMessage: detail },
        message: { ...user, id: 'handoff', role: 'assistant', content: detail, status }, citations: [] });
    }

    await submitWorkroomTask({ source: 'interactive', task: prompt, project, createResearchWorkspace: async () => null,
      setComposerText: vi.fn(), setSubmitting: vi.fn() });

    const { turns } = useSurfaceSessionStore.getState();
    const statusTurn = turns.find((turn) => turn.runId === run.id);
    expect(statusTurn?.runLog?.stopReason).toBe(code);
    expect(unfinishedRunEnding(statusTurn!)).toBe(ending);
    expect(chime).not.toHaveBeenCalled();
    expect(finalize).toHaveBeenCalledTimes(alreadyTerminal ? 2 : 1);
    const args = finalize.mock.calls.at(-1)![0];
    expect(args).toMatchObject({ runId: run.id, status, errorCode: code });
    if (code === 'user_stop') {
      expect(args.message).toBeNull();
      expect(turns).toHaveLength(2);
    } else {
      const message = code === 'empty_response' ? 'Grounded Research returned an empty answer.' : detail;
      expect(args.message?.content).toBe(message);
      expect(turns).toContainEqual(expect.objectContaining({ id: 'handoff', role: 'agent', content: message }));
    }
  });

  it.each(['a', 'New thread'])('sends an ordinary message and preserves or initializes the title: %s', async (name) => {
    useSessionStore.setState({ sessions: [{ ...task, name }] });
    const rename = vi.spyOn(api, 'updateSession').mockImplementation(async (updated) => updated);
    vi.spyOn(readiness, 'guideToUsableModel').mockResolvedValue(false);
    vi.spyOn(conversation, 'ensureThreadForSession').mockResolvedValue({
      id: 'thread-a', title: 'a', mode: 'work', pinned: false, sortOrder: 0, createdAt: '', updatedAt: '',
    });
    const append = vi.spyOn(conversation, 'appendUserMessage').mockResolvedValue({
      id: 'msg-1', threadId: 'thread-a', role: 'user', mode: 'work', content: 'try again',
      contentFormat: 'markdown', status: 'complete', source: 'user', createdAt: '2026-10-22T00:00:01Z',
    });
    const launch = vi.spyOn(runService, 'launchWorkroomRun').mockResolvedValue();

    await submitWorkroomTask({
      source: 'interactive',
      task: 'try again',
      project,
      createResearchWorkspace: async () => null,
      setComposerText: () => undefined,
      setSubmitting: () => undefined,
    });

    expect(append).toHaveBeenCalledWith(expect.objectContaining({
      threadId: 'thread-a', content: 'try again', editOfMessageId: null,
    }));
    expect(launch).toHaveBeenCalledWith(expect.objectContaining({
      task: 'try again', visibleTask: 'try again', ledger: { userMessageId: 'msg-1' },
    }));
    if (name === 'New thread') {
      expect(rename).toHaveBeenCalledWith(expect.objectContaining({ id: task.id, name: 'try again' }));
      expect(conversation.ensureThreadForSession).toHaveBeenCalledWith(expect.objectContaining({ name: 'try again' }), expect.anything(), true);
    } else {
      expect(rename).not.toHaveBeenCalled();
    }
    const turns = useSurfaceSessionStore.getState().turns;
    expect(turns.filter((turn) => turn.role === 'user')).toEqual([
      expect.objectContaining({ id: 'msg-1', content: 'try again' }),
    ]);
  });
});
