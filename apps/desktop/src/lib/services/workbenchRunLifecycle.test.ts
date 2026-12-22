import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ArtifactVersionRecord } from '@/lib/ipc/artifacts';
import { newWorkbenchSession, workbenchProjectKey } from '@/lib/workbench';
import { useAgentStore, type AgentSession } from '@/stores/agentStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { initWorkbenchRunListeners, startWorkbenchAgentRun } from './workbenchService';

const mocks = vi.hoisted(() => ({
  agentStart: vi.fn(),
  finalized: vi.fn(async () => ({})),
  saved: vi.fn(async (request: { session: unknown }) => request.session),
  latestForRuns: vi.fn(),
  runFiles: vi.fn(),
}));
vi.mock('@/lib/tauri', () => ({ api: {
  agentStart: mocks.agentStart,
  agentStop: async () => undefined,
  workroomToolsForProduct: async () => ['inspect'],
  workbenchUpsertSession: mocks.saved,
  artifactVersionLatestForRuns: mocks.latestForRuns,
}, tauriListen: vi.fn() }));
vi.mock('@/stores/settingsStore', () => ({ useSettingsStore: { subscribe: () => () => {}, getState: () => ({
  settings: { defaultProvider: { providerType: 'openai', model: 'test' } },
  getApiKey: async () => 'key',
}) } }));
vi.mock('@/stores/projectStore', () => ({ useProjectStore: { getState: () => ({ projects: [] }) } }));
vi.mock('@/lib/services/workroomRunService', () => ({ buildDurableRunLog: async () => undefined }));
vi.mock('@/lib/services/conversationService', () => ({
  ensureThreadForSession: async () => ({}),
  appendUserMessage: async () => ({ id: 'user' }),
  startRun: async () => ({ id: 'run' }),
  buildContextForRun: async () => ({ prompt: 'Export' }),
  listCitations: async () => [],
  anchorFromCitation: vi.fn(),
  resolveSavedMessageAnchors: async () => [],
  finalizeRun: mocks.finalized,
  loadRunArtifactTurns: mocks.runFiles,
}));

let cleanup: (() => void) | undefined;
// vitest.config.ts sets mockReset: true, which strips hoisted implementations.
beforeEach(() => {
  mocks.runFiles.mockResolvedValue({ status: 'loaded', turns: [] });
  mocks.finalized.mockResolvedValue({});
});
afterEach(() => cleanup?.());

function workbookOutput(path: string, modelId: string | null): ArtifactVersionRecord {
  return {
    id: `export:${path}`, surface: 'workroom', title: path, path,
    artifactType: 'xlsx', versionType: 'draft', createdAt: 1,
    metadataJson: JSON.stringify({
      source: 'simple_loop_file_watch', changeType: 'created',
      toolName: 'spreadsheet_model_export', spreadsheetModelId: modelId,
    }),
  };
}

function importedWorkbook(id: string) {
  return newWorkbenchSession({
    id, kind: 'spreadsheet', sourcePath: '/tmp/original_v02.xlsx',
    importModel: {
      format: 'xlsx', convertedFrom: '/tmp/original.xls',
      summary: 'Converted XLS to XLSX.', textPreview: 'Income and Lookup',
      spreadsheet: { modelId: 'model-original', sheets: [{ name: 'Income', rows: [['12']] }, { name: 'Lookup', rows: [['A']] }] },
    },
  });
}

describe('Workbench run ownership', () => {
  it('finishes an acknowledged stop without a dock and keeps a late cancellation error quiet', async () => {
    mocks.finalized.mockClear();
    mocks.agentStart.mockResolvedValueOnce(undefined);
    const session = newWorkbenchSession({ id: 'stopped-artifact', kind: 'spreadsheet', sourcePath: '/tmp/stopped.xlsx' });
    const store = useSurfaceSessionStore.getState();
    store.upsertWorkbenchSession(session);
    const statusTurnId = store.appendTurn({ role: 'system', content: 'Starting', status: 'running', threadKey: 'workmate:workmate-run:stopped-artifact' });
    cleanup = initWorkbenchRunListeners();
    const run = await startWorkbenchAgentRun({ session, command: 'Recalculate', presentation: { statusTurnId, startedAt: Date.now() } });
    await useAgentStore.getState().stopAgent(run.agentSessionId);
    const agent = useAgentStore.getState().sessions[run.agentSessionId];
    useAgentStore.setState({ sessions: { [run.agentSessionId]: {
      ...agent, steps: [...agent.steps, { type: 'error', content: 'SimpleLoop run failed: Run stopped by user', timestamp: Date.now() }],
    } } });
    await vi.waitFor(() => expect(useSurfaceSessionStore.getState().turns.find((turn) => turn.id === statusTurnId)).toMatchObject({ content: 'Stopped.', status: 'done' }));
    expect(mocks.finalized).toHaveBeenCalledTimes(1);
    expect(mocks.finalized).toHaveBeenCalledWith(expect.objectContaining({ status: 'cancelled', errorCode: 'user_stop' }));
  });

  it('leaves the transcript alone while an answer streams, then projects the next step', async () => {
    mocks.agentStart.mockResolvedValueOnce(undefined);
    const session = newWorkbenchSession({ id: 'streaming-artifact', kind: 'spreadsheet', sourcePath: '/tmp/streaming.xlsx' });
    const store = useSurfaceSessionStore.getState();
    store.upsertWorkbenchSession(session);
    const statusTurnId = store.appendTurn({ role: 'system', content: 'Starting', status: 'running', threadKey: 'workmate:workmate-run:streaming-artifact' });
    cleanup = initWorkbenchRunListeners();
    const run = await startWorkbenchAgentRun({ session, command: 'Explain the bridge', presentation: { statusTurnId, startedAt: Date.now() } });
    const update = (patch: (agent: AgentSession) => Partial<AgentSession>) => {
      const agent = useAgentStore.getState().sessions[run.agentSessionId];
      useAgentStore.setState({ sessions: { [run.agentSessionId]: { ...agent, ...patch(agent) } } });
    };
    const statusContent = () => useSurfaceSessionStore.getState().turns.find((turn) => turn.id === statusTurnId)?.content;

    // A model turn starts, then its first chunk changes what the run shows.
    update((agent) => ({ steps: [...agent.steps, { type: 'turn_start', iteration: 1, timestamp: Date.now() }] }));
    expect(statusContent()).toBe('Thinking...');
    update(() => ({ streamingAnswer: 'The bridge' }));
    expect(statusContent()).toBe('Writing response...');

    // Later chunks change nothing the run shows: the turns stay the same array.
    const turns = useSurfaceSessionStore.getState().turns;
    for (let index = 0; index < 500; index += 1) {
      update((agent) => ({ streamingAnswer: `${agent.streamingAnswer} reconciles` }));
    }
    expect(useSurfaceSessionStore.getState().turns).toBe(turns);
    expect(useAgentStore.getState().sessions[run.agentSessionId].streamingAnswer).toContain(' reconciles'.repeat(500));

    // The answer ending is a change again.
    update(() => ({ streamingAnswer: '' }));
    expect(statusContent()).toBe('Thinking...');

    await useAgentStore.getState().stopAgent(run.agentSessionId);
    await vi.waitFor(() => expect(statusContent()).toBe('Stopped.'));
  });

  it('completes and promotes an export before agent_start acknowledges, without a dock', async () => {
    mocks.saved.mockImplementation(async (request) => request.session);
    // A newer separate output does not hide a legitimate Save As of the
    // active workbook, even when that Save As uses an unrelated filename.
    mocks.latestForRuns.mockResolvedValue([
      workbookOutput('/tmp/QA amounts.xlsx', 'model-separate'),
      workbookOutput('/tmp/finished.xlsx', 'model-original'),
    ]);
    const session = importedWorkbook('artifact');
    const store = useSurfaceSessionStore.getState();
    store.upsertWorkbenchSession(session);
    const other = newWorkbenchSession({ id: 'other-artifact', kind: 'spreadsheet', sourcePath: '/tmp/other.xlsx' });
    store.upsertWorkbenchSession(other);
    const startedAt = Date.now();
    const statusTurnId = store.appendTurn({ role: 'system', content: 'Starting', status: 'running', threadKey: 'workmate:workmate-run:artifact' });
    let acknowledge!: () => void;
    const acknowledgement = new Promise<void>((resolve) => { acknowledge = resolve; });
    mocks.agentStart.mockImplementation(async (runtimeId: string) => {
      const agent = useAgentStore.getState().sessions[runtimeId];
      useAgentStore.setState({ sessions: { [runtimeId]: {
        ...agent, isRunning: false,
        steps: [...agent.steps, { type: 'response', content: 'Finished before acknowledgement.', assistantMessageId: 'answer', timestamp: Date.now() }],
      } } });
      await acknowledgement;
    });
    cleanup = initWorkbenchRunListeners();
    const pending = startWorkbenchAgentRun({ session, command: 'Export', presentation: { statusTurnId, startedAt } });
    try {
      await vi.waitFor(() => expect(mocks.saved).toHaveBeenCalledWith(expect.objectContaining({ eventType: 'workbench.artifact_exported' })));
      expect(useSurfaceSessionStore.getState().turns.find((turn) => turn.id === statusTurnId)?.status).toBe('done');
      expect(useSurfaceSessionStore.getState().turns.find((turn) => turn.id === 'answer')?.content).toBe('Finished before acknowledgement.');
      expect(useSurfaceSessionStore.getState().workbenchSessions.artifact.sourcePath).toBe('/tmp/finished.xlsx');
      // The agent's export is the agent's version, as its ledger event says.
      expect(useSurfaceSessionStore.getState().workbenchSessions.artifact.versions.at(-1)?.author).toBe('agent');
      expect(useSurfaceSessionStore.getState().workbenchSessions.artifact.importModel).toEqual(session.importModel);
      // Promotion reads every saved file; the chip selection never hides the export.
      expect(mocks.latestForRuns).toHaveBeenCalledWith({ runIds: ['run'], files: 'saved' });
      expect(useSurfaceSessionStore.getState().activeWorkbenchSessionIds[workbenchProjectKey(null, 'spreadsheet')]).toBe(other.id);
    } finally {
      acknowledge();
      await pending;
    }
  });

  it.each([
    ['another model', workbookOutput('/tmp/QA amounts.xlsx', 'model-separate')],
    ['missing model identity at a version-looking path', workbookOutput('/tmp/original_v03.xlsx', null)],
    ['malformed metadata', { ...workbookOutput('/tmp/QA amounts.xlsx', 'model-original'), metadataJson: '{' }],
    // Matching the filename does not prove that a different model's export
    // describes the grid already on screen.
    ['another model at the active path', workbookOutput('/tmp/original_v02.xlsx', 'model-separate')],
  ])('keeps the open workbook identity when the run saves %s', async (_label, output) => {
    mocks.saved.mockClear();
    mocks.latestForRuns.mockResolvedValue([output]);
    const session = importedWorkbook(`unrelated-${_label}`);
    const store = useSurfaceSessionStore.getState();
    store.upsertWorkbenchSession(session);
    const statusTurnId = store.appendTurn({ role: 'system', content: 'Starting', status: 'running' });
    mocks.agentStart.mockImplementation(async (runtimeId: string) => {
      const agent = useAgentStore.getState().sessions[runtimeId];
      useAgentStore.setState({ sessions: { [runtimeId]: {
        ...agent, isRunning: false,
        steps: [...agent.steps, { type: 'response', content: 'Created the separate workbook.', assistantMessageId: 'separate-answer', timestamp: Date.now() }],
      } } });
    });
    cleanup = initWorkbenchRunListeners();
    await startWorkbenchAgentRun({ session, command: 'Create a separate workbook', presentation: { statusTurnId, startedAt: Date.now() } });
    await vi.waitFor(() => expect(useSurfaceSessionStore.getState().turns.find((turn) => turn.id === statusTurnId)?.status).toBe('done'));
    expect(useSurfaceSessionStore.getState().workbenchSessions[session.id]).toEqual(session);
    expect(mocks.saved).not.toHaveBeenCalled();
    expect(useSurfaceSessionStore.getState().turns.find((turn) => turn.id === 'separate-answer')?.content).toBe('Created the separate workbook.');
  });

  it.each([
    ['answers', { type: 'response', content: 'Saved the memo.', assistantMessageId: 'memo-answer' }],
    ['fails', { type: 'error', content: 'SimpleLoop run failed: provider exploded' }],
    ['hits its turn limit', {
      type: 'error',
      errorCode: 'max_iterations',
      content: 'SimpleLoop run failed: The run reached its 30-turn limit before it finished. Send a follow-up in this thread to continue.',
    }],
    ['is stopped', { type: 'run_stopped', reason: 'user_stop', content: 'Run stopped by user.' }],
    ['receives only a stop error', { type: 'error', errorCode: 'user_stop', content: 'The user ended this run.' }],
  ] as const)('shows the files a run saved as a chip row when it %s', async (label, last) => {
    const session = newWorkbenchSession({ id: `memo-${label}`, kind: 'word', sourcePath: '/tmp/memo.docx' });
    const threadKey = `workmate:workmate-run:${session.id}`;
    mocks.runFiles.mockResolvedValue({ status: 'loaded', turns: [{
      id: 'artifacts:run', runId: 'run', threadKey, role: 'agent', content: '1 document version recorded.', createdAt: 1,
      result: { kind: 'artifact_versions', projectId: null, versions: [] },
    }] });
    const store = useSurfaceSessionStore.getState();
    store.upsertWorkbenchSession(session);
    const statusTurnId = store.appendTurn({ role: 'system', content: 'Starting', status: 'running', threadKey });
    mocks.agentStart.mockImplementation(async (runtimeId: string) => {
      const agent = useAgentStore.getState().sessions[runtimeId];
      useAgentStore.setState({ sessions: { [runtimeId]: {
        ...agent, isRunning: false, steps: [...agent.steps, { ...last, timestamp: Date.now() }],
      } } });
    });
    cleanup = initWorkbenchRunListeners();
    await startWorkbenchAgentRun({ session, command: 'Save the memo', presentation: { statusTurnId, startedAt: Date.now() } });
    await vi.waitFor(() => expect(useSurfaceSessionStore.getState().turns.find((turn) => turn.id === 'artifacts:run' && turn.threadKey === threadKey)?.result?.kind).toBe('artifact_versions'));
    expect(mocks.runFiles).toHaveBeenCalledWith(threadKey, [expect.objectContaining({ runId: 'run' })]);
    if (label === 'hits its turn limit') {
      expect(mocks.finalized).toHaveBeenCalledWith(expect.objectContaining({
        status: 'failed', errorCode: 'max_iterations', message: { content: expect.stringContaining('Send a follow-up') },
      }));
      expect(useSurfaceSessionStore.getState().turns.find((turn) => turn.id === statusTurnId)?.content).toContain('turn limit reached');
    }
    if (label === 'receives only a stop error') {
      expect(mocks.finalized).toHaveBeenCalledWith(expect.objectContaining({ status: 'cancelled', errorCode: 'user_stop', message: null }));
      expect(useSurfaceSessionStore.getState().turns.find((turn) => turn.id === statusTurnId)?.content).toBe('Stopped.');
    }
  });

  it('a failed run says why in one system line', async () => {
    const session = newWorkbenchSession({ id: 'memo-broke', kind: 'word', sourcePath: '/tmp/memo.docx' });
    const threadKey = `workmate:workmate-run:${session.id}`;
    const store = useSurfaceSessionStore.getState();
    store.upsertWorkbenchSession(session);
    const statusTurnId = store.appendTurn({ role: 'system', content: 'Starting', status: 'running', threadKey });
    mocks.agentStart.mockImplementation(async (runtimeId: string) => {
      const agent = useAgentStore.getState().sessions[runtimeId];
      useAgentStore.setState({ sessions: { [runtimeId]: {
        ...agent, isRunning: false, steps: [...agent.steps, {
          type: 'error', timestamp: Date.now(),
          content: 'SimpleLoop run failed: Z.ai API error: Insufficient balance or no resource package. Please recharge.',
        }],
      } } });
    });
    cleanup = initWorkbenchRunListeners();
    await startWorkbenchAgentRun({ session, command: 'Tighten it', presentation: { statusTurnId, startedAt: Date.now() } });
    await vi.waitFor(() => expect(mocks.runFiles).toHaveBeenCalled());
    const lines = useSurfaceSessionStore.getState().turns.filter((turn) => turn.threadKey === threadKey && turn.role === 'system' && turn.id !== statusTurnId);
    expect(lines).toEqual([expect.objectContaining({ content: 'Run failed: Insufficient balance or no resource package. Please recharge.' })]);
    expect(useSurfaceSessionStore.getState().turns.find((turn) => turn.id === statusTurnId)?.status).toBe('failed');
  });

  it('does not apply a late export after the session switches to another workbook model', async () => {
    mocks.saved.mockClear();
    let release!: (records: ArtifactVersionRecord[]) => void;
    const records = new Promise<ArtifactVersionRecord[]>((resolve) => { release = resolve; });
    mocks.latestForRuns.mockReturnValue(records);
    const session = importedWorkbook('model-switched');
    const store = useSurfaceSessionStore.getState();
    store.upsertWorkbenchSession(session);
    const statusTurnId = store.appendTurn({ role: 'system', content: 'Starting', status: 'running' });
    mocks.agentStart.mockImplementation(async (runtimeId: string) => {
      const agent = useAgentStore.getState().sessions[runtimeId];
      useAgentStore.setState({ sessions: { [runtimeId]: {
        ...agent, isRunning: false,
        steps: [...agent.steps, { type: 'response', content: 'Saved.', assistantMessageId: 'switched-answer', timestamp: Date.now() }],
      } } });
    });
    cleanup = initWorkbenchRunListeners();
    await startWorkbenchAgentRun({ session, command: 'Save', presentation: { statusTurnId, startedAt: Date.now() } });
    await vi.waitFor(() => expect(useSurfaceSessionStore.getState().turns.find((turn) => turn.id === statusTurnId)?.status).toBe('done'));
    const switched = { ...session, importModel: { ...session.importModel!, spreadsheet: { modelId: 'model-now-open', sheets: [{ name: 'Sheet1', rows: [] }] } } };
    store.hydrateWorkbenchSessions([switched]);
    release([workbookOutput('/tmp/finished.xlsx', 'model-original')]);
    await records;
    expect(useSurfaceSessionStore.getState().workbenchSessions[session.id]).toEqual(switched);
    expect(mocks.saved).not.toHaveBeenCalled();
  });
});
