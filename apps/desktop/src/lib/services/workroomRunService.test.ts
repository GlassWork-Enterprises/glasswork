import { stopAgentAction } from "@/stores/agent/lifecycle";
import type { AgentConfig } from '@/lib/ipc/agent';
import type { Project, Session } from '@/lib/ipc/core';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { WorkroomRunLog } from '@/stores/surfaceSessionStore';

const mocks = vi.hoisted(() => ({
  getSession: vi.fn(),
  bindWorkroomRunProvider: vi.fn(),
  finalizeRun: vi.fn(),
  listCitations: vi.fn(),
  loadRunTrace: vi.fn(),
  artifactVersionList: vi.fn(),
  artifactVersionLatestForRuns: vi.fn(),
  workroomToolsForProduct: vi.fn(),
  ensureThreadForSession: vi.fn(),
  appendUserMessage: vi.fn(),
  buildContextForRun: vi.fn(),
  startRun: vi.fn(),
  llmModelContextLength: vi.fn(),
  createOutput: vi.fn(),
}));

vi.mock('@/stores/sessionStore', () => ({
  bindWorkroomRunProvider: mocks.bindWorkroomRunProvider,
  useSessionStore: { getState: () => ({ getSession: mocks.getSession }) },
}));

vi.mock('@/stores/agentStore', () => ({
  useAgentStore: { getState: () => ({ sessions: {} }) },
}));

vi.mock('@/lib/services/conversationService', async () => ({
  loadRunArtifactTurns: (await vi.importActual<typeof import('./conversationService')>('./conversationService')).loadRunArtifactTurns,
  anchorFromCitation: vi.fn((citation) => ({
    kind: citation.metadata?.anchorKind ?? 'cell',
    reference: citation.metadata?.anchorRef ?? citation.anchorLabel ?? '',
    modelId: citation.metadata?.modelId ?? null,
    sourcePath: citation.metadata?.sourcePath ?? null,
    sheetName: citation.metadata?.sheetName ?? null,
    cellRef: citation.metadata?.cellRef ?? null,
    rangeRef: citation.metadata?.rangeRef ?? null,
    alive: citation.metadata?.alive !== false,
    role: citation.metadata?.role ?? 'ghost',
    liveValueSnapshot: citation.metadata?.liveValueSnapshot ?? null,
    formula: citation.metadata?.formula ?? null,
    sourceId: citation.metadata?.sourceId ?? null,
  })),
  appendUserMessage: mocks.appendUserMessage,
  buildContextForRun: mocks.buildContextForRun,
  createOutput: mocks.createOutput,
  ensureThreadForSession: mocks.ensureThreadForSession,
  finalizeRun: mocks.finalizeRun,
  listCitations: mocks.listCitations,
  // contextUsageStore (pulled in by launchWorkroomRun) imports this from
  // the same module; a mocked module must expose every export its
  // importers name, or linking the mock fails.
  listThreadRuns: vi.fn(async () => []),
  loadRunTrace: mocks.loadRunTrace,
  startRun: mocks.startRun,
}));

vi.mock('@/lib/completionSound', () => ({ playCompletionChime: vi.fn() }));

vi.mock('@/lib/tauri', () => ({
  api: {
    agentStop: vi.fn(async () => undefined),
    artifactVersionList: mocks.artifactVersionList,
    artifactVersionLatestForRuns: mocks.artifactVersionLatestForRuns,
    workroomToolsForProduct: mocks.workroomToolsForProduct,
    llmModelContextLength: mocks.llmModelContextLength,
  },
  tauriListen: vi.fn(async () => () => {}),
}));

const { useSurfaceSessionStore } = await import('@/stores/surfaceSessionStore');
const { useWorkroomRuntimeStore } = await import('@/stores/workroomRuntimeStore');
const {
  buildAttachmentPrompt,
  handleWorkroomAgentDone,
  handleWorkroomAgentError,
  initialWorkroomRunLog,
  launchWorkroomRun,
  runCitationsFromAgentSteps,
  runLogsEqual,
} = await import('./workroomRunService');

describe('workroomRunService helpers', () => {
  it('keeps the legacy web citation fallback compatible with model evidence blocks', () => {
    const citations = runCitationsFromAgentSteps([{
      type: 'tool_result',
      toolName: 'url_fetch',
      toolResult: `${JSON.stringify({
        canonicalUrl: 'https://example.com/report',
        title: 'Example report',
        text: 'The captured report passage.',
      })}\n\nCiteable evidence (numbers are stable for this entire run):\n\n[1] Example report`,
      timestamp: 1,
    }]);

    expect(citations).toEqual([
      expect.objectContaining({
        sourceTitle: 'Example report',
        location: 'https://example.com/report',
        metadata: expect.objectContaining({
          passageText: 'The captured report passage.',
        }),
      }),
    ]);
  });

  it('builds the initial run log for plan and work modes', () => {
    expect(initialWorkroomRunLog('work', 1000)).toEqual({
      startedAt: 1000,
      status: 'running',
      runMode: 'work',
      events: [
        {
          id: '1000:context',
          label: 'Preparing context',
          category: 'context',
          timestamp: 1000,
        },
      ],
    });
    expect(initialWorkroomRunLog('plan', 1000).events[0].label).toBe(
      'Preparing plan context'
    );
    expect(initialWorkroomRunLog('work', 1000, {
      providerType: 'kimi',
      model: 'kimi-k2.6',
    })).toMatchObject({
      providerType: 'kimi',
      model: 'kimi-k2.6',
    });
  });

  it('appends attachment context in the prompt contract', () => {
    expect(
      buildAttachmentPrompt('Review this', [
        {
          id: 'file-1',
          kind: 'file',
          label: 'brief.pdf',
          locator: '/tmp/brief.pdf',
          mime: 'application/pdf',
        },
        {
          id: 'dir-1',
          kind: 'directory_secondary',
          label: 'fixtures',
          locator: '/tmp/fixtures',
        },
        {
          id: 'img-1',
          kind: 'image',
          label: 'screenshot.png',
          locator: '/tmp/screenshot.png',
          mime: 'image/png',
        },
        // Pasted image: no locator, so the summary must not imply a
        // searchable filename — the backend appends the saved path.
        {
          id: 'img-2',
          kind: 'image',
          label: 'pasted-image-1.png',
          locator: '',
          mime: 'image/png',
          dataBase64: 'aGk=',
        },
      ])
    ).toBe(
      'Review this\n\n<attachments>\n' +
        'file (application/pdf): brief.pdf — path: /tmp/brief.pdf\n' +
        'additional working directory: /tmp/fixtures\n' +
        'image (image/png): screenshot.png — path: /tmp/screenshot.png\n' +
        'pasted image (image/png): pasted-image-1.png (attached to this message; a copy is saved to the workspace attachments folder)\n' +
        '</attachments>'
    );
  });

  it('compares every presentation-relevant event so earlier Thinking updates repaint', () => {
    const base: WorkroomRunLog = {
      startedAt: 1000,
      completedAt: 1200,
      status: 'done',
      events: [
        { id: '1', label: 'Thinking', category: 'thinking', timestamp: 1000 },
        { id: '2', label: 'Edited file', category: 'tool', timestamp: 1100 },
      ],
    };

    expect(runLogsEqual(base, { ...base, events: [...base.events] })).toBe(true);
    expect(runLogsEqual(base, { ...base, model: 'kimi-k2.6' })).toBe(false);
    expect(
      runLogsEqual(base, {
        ...base,
        events: [
          base.events[0],
          { ...base.events[1], label: 'Ran command' },
        ],
      })
    ).toBe(false);
    // Streaming reasoning can grow on an earlier row while a later tool row
    // remains unchanged. Comparing only the final event froze Thinking.
    expect(
      runLogsEqual(base, {
        ...base,
        events: [
          { ...base.events[0], fullText: 'a longer thought than before' },
          base.events[1],
        ],
      })
    ).toBe(false);
  });
});

describe('handleWorkroomAgentDone study artifacts', () => {
  const session: Session = {
    id: 'session-1',
    name: 'Study run',
    sessionType: 'chat',
    surface: 'workroom',
    workingDirectory: '/tmp/alpha',
    provider: {
      type: 'anthropic',
      model: 'claude-sonnet-4-5-20250929',
      apiKeyId: 'anthropic',
    },
    status: 'idle',
    starred: false,
    projectId: 'project-1',
    sortOrder: 0,
    pinned: false,
    createdAt: '2026-01-01T00:00:00.000Z',
    lastActivityAt: '2026-01-01T00:00:00.000Z',
  };

  const studyFence = [
    '```glasswork:study',
    JSON.stringify({
      kind: 'flashcards',
      title: 'Cell biology',
      cards: [{ front: 'What is a ribosome?', back: 'Protein factory. [1]', citations: [1] }],
      sources: [{ marker: 1, title: 'Biology notes' }],
    }),
    '```',
  ].join('\n');

  function makeDeps() {
    return {
      activeProjectId: null,
      appendTurn: vi.fn(() => 'turn-1'),
      updateTurn: vi.fn(),
      removeLane: vi.fn(),
      updateRunCopy: vi.fn(),
      fetchRunCopyChangedFiles: vi.fn(),
      cleanupRunCopy: vi.fn(),
      handledRunTurns: new Set<string>(),
    };
  }

  function setLedgerLane() {
    useWorkroomRuntimeStore.setState({
      activeLanes: [
        {
          sessionId: session.id,
          label: 'Answer the question',
          startedAt: 1000,
          runMode: 'work',
          ledgerRunId: 'run-1',
        },
      ],
    });
  }

  beforeEach(() => {
    mocks.getSession.mockImplementation((id: string) => (id === session.id ? session : undefined));
    mocks.finalizeRun.mockResolvedValue({
      run: { id: 'run-1', status: 'complete' },
      message: { id: 'assistant-1' },
      citations: [],
    });
    mocks.listCitations.mockResolvedValue([]);
    mocks.loadRunTrace.mockResolvedValue([]);
    mocks.artifactVersionList.mockResolvedValue([]);
    mocks.artifactVersionLatestForRuns.mockResolvedValue([]);
    useWorkroomRuntimeStore.setState({ activeLanes: [] });
    useSurfaceSessionStore.setState({ turns: [], runCopies: {} });
  });

  it('emits an artifact result when the answer carries one valid study fence', async () => {
    const deps = makeDeps();
    await handleWorkroomAgentDone(
      { sessionId: session.id, content: `Here you go.\n\n${studyFence}` },
      deps
    );

    expect(deps.appendTurn).toHaveBeenCalledWith(
      expect.objectContaining({
        role: 'agent',
        result: expect.objectContaining({
          kind: 'artifact',
          projectId: 'project-1',
          artifact: expect.objectContaining({ kind: 'flashcards', title: 'Cell biology' }),
        }),
      })
    );
  });

  it('handles equal answers from distinct runs and ignores duplicate delivery of one run', async () => {
    const deps = makeDeps();
    for (const runId of ['run-first', 'run-second']) {
      useWorkroomRuntimeStore.setState({ activeLanes: [{
        sessionId: session.id, label: 'Do it', startedAt: 1000,
        statusTurnId: `status-${runId}`, ledgerRunId: runId,
      }] });
      const payload = { sessionId: session.id, content: 'Done.', assistantMessageId: `answer-${runId}` };
      await handleWorkroomAgentDone(payload, deps);
      await handleWorkroomAgentDone(payload, deps);
    }
    expect(deps.removeLane).toHaveBeenCalledTimes(2);
    expect(deps.appendTurn).toHaveBeenCalledTimes(2);
    expect(mocks.artifactVersionLatestForRuns).toHaveBeenCalledTimes(2);
  });

  // A lane that outlives its terminal event pins a "Working" spinner whose
  // Stop button is a no-op — the backend run is already gone. `statusTurnId`
  // is OPTIONAL on a lane, and for a long time only the failure path removed
  // the lane without one; done and empty-response did not. These three cases
  // pin the rule for every terminal path so a fourth cannot forget it.
  describe('every terminal path removes the lane', () => {
    const laneWithoutStatusTurn = {
      sessionId: 'session-1',
      label: 'Do it',
      startedAt: 1000,
      ledgerRunId: 'run-1',
    };

    beforeEach(() => {
      useWorkroomRuntimeStore.setState({ activeLanes: [laneWithoutStatusTurn] });
    });

    it('on a successful answer', async () => {
      const deps = makeDeps();
      await handleWorkroomAgentDone(
        { sessionId: session.id, content: 'Done.', assistantMessageId: 'answer-1' },
        deps
      );
      expect(deps.removeLane).toHaveBeenCalledWith(session.id, undefined);
    });

    it('on a failure', async () => {
      const deps = makeDeps();
      await handleWorkroomAgentError({ sessionId: session.id, error: 'boom' }, deps);
      expect(deps.removeLane).toHaveBeenCalledWith(session.id, undefined);
    });

    it('on an empty response', async () => {
      const deps = makeDeps();
      await handleWorkroomAgentDone({ sessionId: session.id, content: '   ' }, deps);
      expect(deps.removeLane).toHaveBeenCalledWith(session.id, undefined);
    });
  });

  // The two terminal handlers share one de-dup set. They used to write
  // disjoint key grammars into it, so a done could not suppress an error for
  // the same run — and the done path holds its lane across an await, leaving a
  // window in which a late error appended "Run failed:" under a completed
  // answer and re-finalized the run.
  it('lets the first terminal handler claim the run so the second stands down', async () => {
    const deps = makeDeps();
    useWorkroomRuntimeStore.setState({ activeLanes: [{
      sessionId: session.id, label: 'Do it', startedAt: 1000,
      statusTurnId: 'status-1', ledgerRunId: 'run-1',
    }] });

    await handleWorkroomAgentDone(
      { sessionId: session.id, content: 'Done.', assistantMessageId: 'answer-1' },
      deps
    );
    const turnsAfterDone = deps.appendTurn.mock.calls.length;

    await handleWorkroomAgentError({ sessionId: session.id, error: 'late cancellation' }, deps);

    expect(deps.appendTurn.mock.calls.length).toBe(turnsAfterDone);
    // `appendTurn` is mocked with no declared parameters, so its recorded
    // calls type as an empty tuple; read them through a shaped cast.
    const calls = deps.appendTurn.mock.calls as unknown as Array<[{ content?: string }]>;
    const appended = calls.map((call) => String(call[0]?.content ?? ''));
    expect(appended.some((content) => content.includes('Run failed'))).toBe(false);
  });

  it('skips frontend persistence when the backend already stored the answer', async () => {
    const deps = makeDeps();
    await handleWorkroomAgentDone(
      {
        sessionId: session.id,
        content: 'Backend persisted this answer.',
        assistantMessageId: 'assistant-from-backend',
      },
      deps
    );

    expect(mocks.finalizeRun).not.toHaveBeenCalled();
    expect(deps.appendTurn).toHaveBeenCalledWith(
      expect.objectContaining({
        id: 'assistant-from-backend',
        role: 'agent',
        content: 'Backend persisted this answer.',
      })
    );
  });

  it('persists the study-artifact marker so hydration restores the viewer', async () => {
    const deps = makeDeps();
    setLedgerLane();
    await handleWorkroomAgentDone(
      { sessionId: session.id, content: `Here you go.\n\n${studyFence}` },
      deps
    );

    expect(mocks.finalizeRun).toHaveBeenCalledWith(
      expect.objectContaining({
        message: {
          content: expect.any(String),
          metadata: { outputKind: 'study_artifact', title: 'Cell biology' },
        },
      })
    );
  });

  it('persists empty metadata for plain text answers', async () => {
    const deps = makeDeps();
    setLedgerLane();
    await handleWorkroomAgentDone(
      { sessionId: session.id, content: 'Just an ordinary answer.' },
      deps
    );

    expect(mocks.finalizeRun).toHaveBeenCalledWith(
      expect.objectContaining({ message: { content: 'Just an ordinary answer.', metadata: {} } })
    );
  });

  it('falls back to a plain text turn when no valid fence is present', async () => {
    const deps = makeDeps();
    const content = 'Just an ordinary answer with no fence.';
    await handleWorkroomAgentDone({ sessionId: session.id, content }, deps);

    expect(deps.appendTurn).toHaveBeenCalledWith(
      expect.objectContaining({ role: 'agent', content, result: undefined })
    );
  });

  it('falls back when two study fences violate the exactly-one contract', async () => {
    const deps = makeDeps();
    await handleWorkroomAgentDone(
      { sessionId: session.id, content: `${studyFence}\n\n${studyFence}` },
      deps
    );

    expect(deps.appendTurn).toHaveBeenCalledWith(
      expect.objectContaining({ role: 'agent', result: undefined })
    );
  });

  it('scopes the artifact chip row to versions recorded by THIS run', async () => {
    const deps = makeDeps();
    useWorkroomRuntimeStore.setState({
      activeLanes: [
        {
          sessionId: session.id,
          label: 'Edit the talking points',
          startedAt: 1000,
          runMode: 'work',
          statusTurnId: 'status-1',
          ledgerRunId: 'run-9',
        },
      ],
    });
    useSurfaceSessionStore.setState({
      turns: [
        {
          id: 'status-1',
          role: 'system',
          content: 'Gathering context...',
          threadKey: `session:${session.id}`,
          status: 'running',
          createdAt: 1000,
        },
      ],
    });
    const docxVersion = {
      id: 'av-docx',
      sessionId: session.id,
      taskId: 'run-9',
      surface: 'workroom',
      artifactType: 'docx',
      versionType: 'draft',
      title: 'GlassWork Demo Talking Points_v03.docx',
      path: '/tmp/alpha/GlassWork Demo Talking Points_v03.docx',
      versionNumber: 3,
      metadataJson: '{}',
      createdAt: 1_752_600_000,
    };
    mocks.artifactVersionLatestForRuns.mockResolvedValue([docxVersion]);

    await handleWorkroomAgentDone(
      { sessionId: session.id, content: 'Edited the talking points.' },
      deps
    );

    expect(mocks.artifactVersionLatestForRuns).toHaveBeenCalledWith({ runIds: ['run-9'], files: 'chips' });
    expect(deps.appendTurn).toHaveBeenCalledWith(
      expect.objectContaining({
        result: expect.objectContaining({
          kind: 'artifact_versions',
          versions: [docxVersion],
        }),
      })
    );
  });

  it('keeps one artifact row when transcript hydration wins the live completion race', async () => {
    setLedgerLane();
    const store = useSurfaceSessionStore.getState();
    const deps = {
      ...makeDeps(),
      appendTurn: store.appendTurn,
      updateTurn: store.updateTurn,
      removeLane: useWorkroomRuntimeStore.getState().removeLane,
    };
    const threadKey = `session:${session.id}`;
    const versions = [{
      id: 'av-docx', sessionId: session.id, taskId: 'run-1',
      surface: 'workroom', artifactType: 'docx', versionType: 'draft',
      title: 'Thesis.docx', path: '/tmp/alpha/Thesis.docx',
      versionNumber: 1, metadataJson: '{}', createdAt: 2,
    }];
    let finishQuery!: (value: typeof versions) => void;
    let queryStarted!: () => void;
    const started = new Promise<void>((resolve) => { queryStarted = resolve; });
    mocks.artifactVersionLatestForRuns.mockImplementationOnce(() => {
      queryStarted();
      return new Promise<typeof versions>((resolve) => { finishQuery = resolve; });
    });

    const completion = handleWorkroomAgentDone(
      { sessionId: session.id, content: 'Saved.', assistantMessageId: 'assistant-1' },
      deps
    );
    await started;
    store.hydrateThreadTurns(threadKey, [
      { id: 'assistant-1', role: 'agent', content: 'Saved.', createdAt: 2000 },
      {
        id: 'artifacts:run-1', runId: 'run-1', role: 'agent', content: '', createdAt: 2001,
        result: { kind: 'artifact_versions', projectId: session.projectId, versions },
      },
    ]);
    finishQuery(versions);
    await completion;

    const artifactTurns = useSurfaceSessionStore.getState().turns.filter(
      (turn) => turn.threadKey === threadKey && turn.result?.kind === 'artifact_versions'
    );
    expect(artifactTurns).toHaveLength(1);
    expect(artifactTurns[0]).toMatchObject({
      id: 'artifacts:run-1', createdAt: 2001, result: { versions },
    });
  });

  it('keeps a live chip when a reload could not look up the run files', async () => {
    setLedgerLane();
    const store = useSurfaceSessionStore.getState();
    const deps = { ...makeDeps(), appendTurn: store.appendTurn, updateTurn: store.updateTurn };
    const threadKey = `session:${session.id}`;
    const versions = [{
      id: 'av-docx', sessionId: session.id, taskId: 'run-1',
      surface: 'workroom', artifactType: 'docx', versionType: 'draft',
      title: 'Thesis.docx', path: '/tmp/alpha/Thesis.docx',
      versionNumber: 1, metadataJson: '{}', createdAt: 2,
    }];
    mocks.artifactVersionLatestForRuns.mockResolvedValueOnce(versions);
    await handleWorkroomAgentDone(
      { sessionId: session.id, content: 'Saved.', assistantMessageId: 'assistant-1' },
      deps
    );
    const chip = () => useSurfaceSessionStore.getState().turns.find(
      (turn) => turn.threadKey === threadKey && turn.result?.kind === 'artifact_versions'
    );
    expect(chip()).toBeDefined();

    // The reload's lookup failed, so the page carries the answer for run-1
    // but no chip turn. A failed lookup is not "this run saved nothing".
    store.hydrateThreadTurns(
      threadKey,
      [{ id: 'assistant-1', runId: 'run-1', role: 'agent', content: 'Saved.', createdAt: 2000 }],
      { keepArtifactsForRuns: ['run-1'] },
    );

    expect(chip()).toMatchObject({ id: 'artifacts:run-1', result: { versions } });
  });

  it.each([
    ['a failed run', (deps: ReturnType<typeof makeDeps>) =>
      handleWorkroomAgentError({ sessionId: session.id, error: 'provider timed out' }, deps)],
    ['an empty answer', (deps: ReturnType<typeof makeDeps>) =>
      handleWorkroomAgentDone({ sessionId: session.id, content: '  ' }, deps)],
  ])('shows the files %s saved', async (_label, finish) => {
    setLedgerLane();
    const version = {
      id: 'av-partial', sessionId: session.id, taskId: 'run-1',
      surface: 'workroom', artifactType: 'xlsx', versionType: 'draft',
      title: 'Model.xlsx', path: '/tmp/alpha/Model.xlsx',
      versionNumber: 1, metadataJson: '{}', createdAt: 2,
    };
    mocks.artifactVersionLatestForRuns.mockResolvedValue([version]);
    const deps = makeDeps();

    await finish(deps);

    expect(deps.appendTurn).toHaveBeenCalledWith(expect.objectContaining({
      id: 'artifacts:run-1',
      result: expect.objectContaining({ kind: 'artifact_versions', versions: [version] }),
    }));
  });

  it('shows no chip row when the run cannot be attributed to a ledger run', async () => {
    // No lane (or a lane without a ledgerRunId): querying session-wide
    // would resurface stale versions from earlier runs as this run's
    // output — the chip row must stay empty instead.
    const deps = makeDeps();
    await handleWorkroomAgentDone(
      { sessionId: session.id, content: 'Nothing was written.' },
      deps
    );

    expect(mocks.artifactVersionLatestForRuns).not.toHaveBeenCalled();
    expect(deps.appendTurn).not.toHaveBeenCalledWith(
      expect.objectContaining({
        result: expect.objectContaining({ kind: 'artifact_versions' }),
      })
    );
  });

  it('keeps visual-plan precedence on plan-mode lanes', async () => {
    const deps = makeDeps();
    useWorkroomRuntimeStore.setState({
      activeLanes: [
        {
          sessionId: session.id,
          label: 'Plan the study set',
          startedAt: 1000,
          runMode: 'plan',
          statusTurnId: 'status-1',
        },
      ],
    });
    useSurfaceSessionStore.setState({
      turns: [
        {
          id: 'status-1',
          role: 'system',
          content: 'Drafting a plan...',
          threadKey: `session:${session.id}`,
          status: 'running',
          createdAt: 1000,
        },
      ],
    });

    await handleWorkroomAgentDone(
      { sessionId: session.id, content: `<proposed_plan>\n# Plan\n\n${studyFence}\n</proposed_plan>` },
      deps
    );

    expect(deps.appendTurn).toHaveBeenCalledWith(
      expect.objectContaining({
        role: 'agent',
        result: expect.objectContaining({ kind: 'visual_plan' }),
      })
    );
  });

  // The run works in its copy, so the copy is where its changes are. The
  // handlers used to look in the base folder, which was clean when the copy
  // was prepared, found nothing, and asked for a cleanup that force-deleted
  // the agent's files.
  describe('run on a copy', () => {
    const runCopy = {
      sessionId: session.id,
      baseCwd: '/base',
      path: '/copy',
      baseHead: 'abc123',
      branch: 'glasswork/run-x',
      baseBranch: 'main',
      status: 'running' as const,
      createdAt: 0,
    };
    const changed = [{ path: 'REPORT.md', additions: 3, deletions: 0, status: 'untracked' }];
    const finishDone = (deps: ReturnType<typeof makeDeps>) =>
      handleWorkroomAgentDone(
        { sessionId: session.id, content: 'Done.', assistantMessageId: 'answer-1' },
        deps
      );
    const finishError = (deps: ReturnType<typeof makeDeps>) =>
      handleWorkroomAgentError({ sessionId: session.id, error: 'boom' }, deps);
    const appended = (deps: ReturnType<typeof makeDeps>) =>
      (deps.appendTurn.mock.calls as unknown as Array<[{ content?: string }]>).map((call) =>
        String(call[0]?.content ?? '')
      );

    beforeEach(() => {
      setLedgerLane();
      useSurfaceSessionStore.setState({ runCopies: { [session.id]: runCopy } });
      mocks.createOutput.mockResolvedValue(undefined);
    });

    it('reviews the changes in the copy, not the base folder', async () => {
      const deps = makeDeps();
      deps.fetchRunCopyChangedFiles.mockResolvedValue(changed);

      await finishDone(deps);

      expect(deps.fetchRunCopyChangedFiles).toHaveBeenCalledWith('/copy', 'abc123');
      expect(deps.cleanupRunCopy).not.toHaveBeenCalled();
      expect(deps.appendTurn).toHaveBeenCalledWith(
        expect.objectContaining({
          result: { kind: 'changes', cwd: '/copy', baseHead: 'abc123', changedFiles: changed },
        })
      );
      expect(mocks.createOutput).toHaveBeenCalledWith(
        expect.objectContaining({
          kind: 'review_changes', path: '/copy', content: expect.objectContaining({ baseHead: 'abc123' }),
        })
      );
    });

    it.each([
      ['a finished run', finishDone],
      ['a failed run', finishError],
    ])('never cleans up the copy of %s that has changes', async (_label, finish) => {
      const deps = makeDeps();
      deps.fetchRunCopyChangedFiles.mockResolvedValue(changed);

      await finish(deps);

      expect(deps.fetchRunCopyChangedFiles).toHaveBeenCalledWith('/copy', 'abc123');
      expect(deps.cleanupRunCopy).not.toHaveBeenCalled();
    });

    it.each([
      ['a finished run', finishDone],
      ['a failed run', finishError],
    ])('keeps the copy of %s when the change check fails', async (_label, finish) => {
      const deps = makeDeps();
      deps.fetchRunCopyChangedFiles.mockRejectedValue(new Error('git status failed'));

      await finish(deps);

      expect(deps.cleanupRunCopy).not.toHaveBeenCalled();
      expect(deps.updateRunCopy).toHaveBeenCalledWith(
        session.id,
        expect.objectContaining({ status: 'error' })
      );
      expect(appended(deps)).toContainEqual(
        expect.stringContaining('so it was kept at /copy: git status failed')
      );
    });

    // Nothing clears the entry once a copy is handled, so a later run in the
    // same session (on a copy or not) must not process the old copy again.
    it.each([
      ['cleaned', 'a finished run', finishDone],
      ['ready', 'a finished run', finishDone],
      ['error', 'a finished run', finishDone],
      ['cleaned', 'a failed run', finishError],
      ['ready', 'a failed run', finishError],
    ] as const)("leaves an earlier run's %s copy alone after %s", async (status, _label, finish) => {
      useSurfaceSessionStore.setState({ runCopies: { [session.id]: { ...runCopy, status } } });
      const deps = makeDeps();
      deps.fetchRunCopyChangedFiles.mockRejectedValue(new Error('No such file or directory'));

      await finish(deps);

      expect(deps.fetchRunCopyChangedFiles).not.toHaveBeenCalled();
      expect(deps.cleanupRunCopy).not.toHaveBeenCalled();
      expect(deps.updateRunCopy).not.toHaveBeenCalled();
      expect(appended(deps).filter((content) => /run copy/i.test(content))).toEqual([]);
    });

    it.each([
      ['removed', 'cleaned', 'Run copy produced no file changes. Removed run copy glasswork/run-x.'],
      ['kept_changes', 'ready', 'Kept run copy glasswork/run-x at /copy: it has uncommitted or git-ignored files, such as build output. Delete that folder when you no longer need it; GlassWork clears its record at the next launch.'],
      ['kept_running', 'ready', 'Kept run copy glasswork/run-x at /copy: a program the agent started is still running there. Delete that folder when you no longer need it; GlassWork clears its record at the next launch.'],
      ['kept_branch', 'cleaned', 'Removed the run copy folder but kept branch glasswork/run-x: it has commits that exist nowhere else.'],
    ] as const)('says what the backend did when it answers %s', async (outcome, status, message) => {
      const deps = makeDeps();
      deps.fetchRunCopyChangedFiles.mockResolvedValue([]);
      deps.cleanupRunCopy.mockResolvedValue(outcome);

      await finishDone(deps);

      expect(deps.cleanupRunCopy).toHaveBeenCalledWith(runCopy);
      expect(deps.updateRunCopy).toHaveBeenCalledWith(session.id, { status, message });
      expect(appended(deps)).toContain(message);
    });
  });
});

describe('launchWorkroomRun mode → backend contract', () => {
  const launchSession: Session = {
    id: 'session-code',
    name: 'Code run',
    sessionType: 'chat',
    surface: 'workroom',
    workingDirectory: '/tmp/repo',
    provider: {
      type: 'anthropic',
      model: 'claude-sonnet-4-5-20250929',
      apiKeyId: 'anthropic',
    },
    status: 'idle',
    starred: false,
    projectId: null,
    sortOrder: 0,
    pinned: false,
    createdAt: '2026-01-01T00:00:00.000Z',
    lastActivityAt: '2026-01-01T00:00:00.000Z',
  };

  // The manifests the Rust registry publishes per profile. Code's ceiling is
  // exactly five tools and deliberately excludes a task-list tool; `workroom`
  // here is a subset of the real (much wider) Workroom manifest, which is all
  // these launch assertions need. Both are pinned against `policy_for` by the
  // PROFILE SURFACE LOCK in src-tauri/tests/contract_locks.rs.
  const TOOLS_BY_PROFILE: Record<string, string[]> = {
    workroom: ['shell', 'text_edit', 'search', 'inspect', 'python', 'spreadsheet_edit'],
    code: ['result_slice', 'shell', 'inspect', 'search', 'text_edit'],
  };

  function fullAccessProject(): Project {
    return {
      id: 'project-full-access',
      name: 'Full access',
      workingDirectory: '/tmp/repo',
      additionalDirectories: [],
      pinned: false,
      sortOrder: 0,
      collapsed: false,
      permissionLevel: 'full_access',
      projectType: 'workroom',
      createdAt: '2026-01-01T00:00:00.000Z',
      lastActivityAt: '2026-01-01T00:00:00.000Z',
    };
  }

  async function launch(options: {
    runMode: 'work' | 'plan' | 'code';
    fullAccess: boolean;
    project?: Project | null;
    baseUrl?: string;
  }): Promise<AgentConfig> {
    const queueAgentRun = vi.fn(
      async (_sessionId: string, _task: string, _config: AgentConfig) => {
        expect(mocks.bindWorkroomRunProvider).toHaveBeenCalledWith(launchSession.id, {
          providerType: _config.providerType, model: _config.model, baseUrl: _config.baseUrl,
        });
      }
    );
    await launchWorkroomRun({
      task: 'Fix the failing test',
      provider: { providerType: 'anthropic', model: 'claude-sonnet-4-5-20250929', baseUrl: options.baseUrl },
      attachments: [],
      settings: null,
      project: options.project ?? null,
      fullAccess: options.fullAccess,
      runMode: options.runMode,
      runOnCopy: false,
      ensureChatThread: async () => launchSession,
      setActiveSession: vi.fn(),
      queueAgentRun,
      appendTurn: vi.fn(() => 'turn-1'),
      updateTurn: vi.fn(),
      removeLane: vi.fn(),
      addLane: vi.fn(),
      addRunCopy: vi.fn(),
      updateRunCopy: vi.fn(),
    });
    expect(queueAgentRun).toHaveBeenCalledTimes(1);
    return queueAgentRun.mock.calls[0][2];
  }

  beforeEach(() => {
    mocks.bindWorkroomRunProvider.mockResolvedValue(undefined);
    mocks.finalizeRun.mockResolvedValue(undefined);
    mocks.workroomToolsForProduct.mockImplementation(
      async (product: string) => TOOLS_BY_PROFILE[product] ?? []
    );
    mocks.ensureThreadForSession.mockResolvedValue({ id: 'thread-1', mode: 'code' });
    mocks.appendUserMessage.mockResolvedValue({ id: 'message-1' });
    mocks.startRun.mockResolvedValue({ id: 'run-1' });
    mocks.buildContextForRun.mockResolvedValue({ prompt: 'Fix the failing test' });
    mocks.artifactVersionList.mockResolvedValue([]);
    mocks.llmModelContextLength.mockResolvedValue(200_000);
    useWorkroomRuntimeStore.setState({ activeLanes: [] });
    useSurfaceSessionStore.setState({ turns: [], runCopies: {} });
  });

  it('persists the session and message while the first tool manifest is loading', async () => {
    let finishManifest!: (tools: string[]) => void;
    mocks.workroomToolsForProduct.mockReturnValue(new Promise<string[]>(resolve => { finishManifest = resolve; }));

    const pending = launch({ runMode: 'work', fullAccess: false });
    await vi.waitFor(() => expect(mocks.appendUserMessage).toHaveBeenCalledOnce());
    expect(mocks.startRun).not.toHaveBeenCalled();
    finishManifest(TOOLS_BY_PROFILE.workroom);

    const config = await pending;
    expect(config.tools).toEqual(TOOLS_BY_PROFILE.workroom);
    expect(mocks.startRun).toHaveBeenCalledWith(expect.objectContaining({
      metadata: expect.objectContaining({ tools: TOOLS_BY_PROFILE.workroom }),
    }));
  });

  it('does not start after Stop during delayed context preparation; a later retry can start', async () => {
    let finish!: (value: number) => void;
    mocks.llmModelContextLength.mockReturnValueOnce(new Promise<number>(resolve => { finish = resolve; }));
    const queueAgentRun = vi.fn();
    const updateTurn = vi.fn();
    const args = {
      task: 'Read source.txt', provider: { providerType: 'openai', model: 'synthetic-cancel-fixture' },
      attachments: [], fullAccess: false, runMode: 'work' as const, runOnCopy: false,
      ensureChatThread: async () => launchSession, setActiveSession: vi.fn(), queueAgentRun,
      appendTurn: vi.fn(() => 'turn-1'), updateTurn, removeLane: vi.fn(),
      addLane: vi.fn(), addRunCopy: vi.fn(), updateRunCopy: vi.fn(),
    };
    const pending = launchWorkroomRun(args);
    await vi.waitFor(() => expect(mocks.llmModelContextLength).toHaveBeenCalled());
    await stopAgentAction(vi.fn(), () => ({ sessions: {} }))(launchSession.id);
    finish(80_000);
    await pending;
    expect(queueAgentRun).not.toHaveBeenCalled();
    expect(mocks.finalizeRun).toHaveBeenCalledWith(expect.objectContaining({ status: 'cancelled', errorCode: 'user_stop' }));
    await launchWorkroomRun(args);
    expect(queueAgentRun).toHaveBeenCalledOnce();
  });

  it('launches Code under the code profile with accept_edits when Auto-apply is on', async () => {
    const config = await launch({ runMode: 'code', fullAccess: true });

    expect(config.profile).toBe('code');
    expect(config.permissionMode).toBe('accept_edits');
    expect(config.tools).toEqual(TOOLS_BY_PROFILE.code);
  });

  it('names no search route and passes the exact provider endpoint to the backend', async () => {
    const config = await launch({ runMode: 'work', fullAccess: false, baseUrl: 'https://selected.example/v1' });
    expect(config).not.toHaveProperty('webSearchMode');
    expect(config.baseUrl).toBe('https://selected.example/v1');
    // The backend reads the stored key itself; the webview never sends one.
    expect(config).not.toHaveProperty('apiKey');
  });

  it('resolves model metadata while source discovery is still pending', async () => {
    let finishArtifacts!: (artifacts: []) => void;
    let finishModelContext!: (tokens: number) => void;
    mocks.artifactVersionList.mockReturnValue(new Promise<[]>(resolve => { finishArtifacts = resolve; }));
    mocks.llmModelContextLength.mockReturnValue(new Promise<number>(resolve => { finishModelContext = resolve; }));

    const pending = launch({ runMode: 'work', fullAccess: false });
    await vi.waitFor(() => {
      expect(mocks.artifactVersionList).toHaveBeenCalledOnce();
      expect(mocks.llmModelContextLength).toHaveBeenCalledOnce();
    });
    expect(mocks.buildContextForRun).not.toHaveBeenCalled();
    expect(mocks.bindWorkroomRunProvider).not.toHaveBeenCalled();

    finishModelContext(80_000);
    await Promise.resolve();
    expect(mocks.buildContextForRun).not.toHaveBeenCalled();
    finishArtifacts([]);

    const config = await pending;
    expect(config.contextWindowTokens).toBe(80_000);
    expect(mocks.buildContextForRun).toHaveBeenCalledWith(expect.objectContaining({ tokenBudget: 4_000 }));
  });

  it.each(['context', 'model persistence'])('does not dispatch when %s fails; preflight failure does not pin a model', async (failure) => {
    if (failure === 'context') mocks.buildContextForRun.mockRejectedValue(new Error('context unavailable'));
    else mocks.bindWorkroomRunProvider.mockRejectedValue(new Error('disk unavailable'));
    const queueAgentRun = vi.fn();
    await launchWorkroomRun({
      task: 'Inspect a synthetic workbook',
      provider: { providerType: 'openai', model: 'gpt-5.6-sol' },
      attachments: [], fullAccess: false, runMode: 'work', runOnCopy: false,
      ensureChatThread: async () => launchSession, setActiveSession: vi.fn(), queueAgentRun,
      appendTurn: vi.fn(() => 'turn-1'), updateTurn: vi.fn(), removeLane: vi.fn(),
      addLane: vi.fn(), addRunCopy: vi.fn(), updateRunCopy: vi.fn(),
    });
    expect(queueAgentRun).not.toHaveBeenCalled();
    expect(mocks.bindWorkroomRunProvider).toHaveBeenCalledTimes(failure === 'context' ? 0 : 1);
  });

  it('leaves the Code posture unset when Auto-apply is off', async () => {
    // Unset means the backend `default` posture (Ask-first), where an edit
    // inside the project folder does not ask.
    const config = await launch({ runMode: 'code', fullAccess: false });

    expect(config.profile).toBe('code');
    expect(config.permissionMode).toBeUndefined();
  });

  it('never gives Code the auto posture, even on a full_access project', async () => {
    // A project marked full_access lifts Work into promptless `auto`. It
    // must not lift Code's ceiling: accept_edits is where Code stops.
    const config = await launch({
      runMode: 'code',
      fullAccess: false,
      project: fullAccessProject(),
    });

    expect(config.permissionMode).toBe('accept_edits');
    expect(config.permissionMode).not.toBe('auto');
  });

  it('keeps Work on the workroom profile and its own manifest', async () => {
    const config = await launch({ runMode: 'work', fullAccess: true });

    expect(config.profile).toBe('workroom');
    expect(config.permissionMode).toBe('auto');
    expect(config.tools).toEqual(TOOLS_BY_PROFILE.workroom);
  });

  it('keeps Plan read-only on the workroom profile', async () => {
    const config = await launch({ runMode: 'plan', fullAccess: true });

    expect(config.profile).toBe('workroom');
    expect(config.permissionMode).toBe('plan');
  });

  it('records the resolved posture, profile, and tool ceiling in the run ledger', async () => {
    await launch({ runMode: 'code', fullAccess: true });

    expect(mocks.startRun).toHaveBeenCalledWith(
      expect.objectContaining({
        mode: 'code',
        metadata: {
          permissionMode: 'accept_edits',
          runOnCopy: false,
          profile: 'code',
          tools: TOOLS_BY_PROFILE.code,
        },
      })
    );
  });
});
