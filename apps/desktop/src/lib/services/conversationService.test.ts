import type { GrAnalysis } from '@/lib/ipc/research';
import { unfinishedRunEnding } from '@/lib/runPresentation';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  tauriInvoke: vi.fn(),
  tauriListen: vi.fn(),
  artifactModeExport: vi.fn(),
  artifactVersionList: vi.fn(),
  artifactVersionLatestForRuns: vi.fn(),
}));

vi.mock('@/lib/tauri', () => ({
  tauriInvoke: mocks.tauriInvoke,
  tauriListen: mocks.tauriListen,
  api: {
    artifactModeExport: mocks.artifactModeExport,
    artifactVersionList: mocks.artifactVersionList,
    artifactVersionLatestForRuns: mocks.artifactVersionLatestForRuns,
  },
}));

import {
  loadFinishedRunStatusTurns,
  watchThreadProjection,
  saveDocxDraftCopy,
  exportWorkbookOutput,
  claimSentenceForCitation,
  citationPersistenceEntries,
  finalizeRun,
  hydrateTurnCitations,
  loadTranscriptWindow,
  loadOlderTranscriptTurns,
  TRANSCRIPT_PAGE_SIZE,
  messagesToWorkroomTurns,
  restoreStoredRunLogs,
  type ConversationMessage,
} from './conversationService';

const analysis: GrAnalysis = {
  query: 'What does GlassWork do?',
  mode: 'ask',
  answer: 'GlassWork supports grounded research. [1]',
  citations: [
    {
      id: 'kc_source_1',
      sourceId: 'source_1',
      sourceTitle: 'GlassWork',
      location: 'chunk 1',
      excerpt: 'GlassWork supports grounded research.',
      supportStrength: 'strong',
    },
  ],
  claims: [],
  contradictions: [],
  unsupported: false,
};

function message(overrides: Partial<ConversationMessage>): ConversationMessage {
  return {
    id: 'message_1',
    threadId: 'thread_1',
    role: 'assistant',
    mode: 'grounded_research',
    content: analysis.answer,
    contentFormat: 'markdown',
    status: 'complete',
    source: 'user',
    createdAt: '2026-06-25T12:00:00.000Z',
    metadata: {},
    ...overrides,
  };
}

const studyFence = [
  'Here is your study set.',
  '',
  '```glasswork:study',
  JSON.stringify({
    kind: 'flashcards',
    title: 'Cell biology',
    cards: [{ front: 'What is a ribosome?', back: 'Protein factory. [1]', citations: [1] }],
    sources: [{ marker: 1, title: 'Biology notes' }],
  }),
  '```',
].join('\n');

describe('saved artifact transcript recovery', () => {
  it('loads cold traces only inside the inclusive page boundary and recovers earlier runs on prepend', async () => {
    const base = Date.parse('2026-06-25T12:00:00.000Z');
    const stamp = (i: number) => new Date(base + i * 1000).toISOString();
    const runs = Array.from({ length: 1000 }, (_, index) => ({
      id: `paged-run-${index}`, status: 'complete', mode: 'work',
      startedAt: stamp(index * 2), finishedAt: stamp(index * 2 + 1),
    }));
    const page = (first: number) => Array.from({ length: TRANSCRIPT_PAGE_SIZE }, (_, index) =>
      message({ id: `msg-${first + index}`, role: 'user', parentMessageId: `msg-${first + index - 1}`, createdAt: stamp(first + index) })
    );
    let messages = page(1880);
    const reads: string[] = [];
    mocks.artifactVersionLatestForRuns.mockResolvedValue([]);
    mocks.tauriInvoke.mockImplementation(async (command, { request }) => {
      if (command === 'conversation_load_transcript') return messages;
      if (command === 'conversation_list_thread_runs') return runs;
      if (command === 'conversation_load_run_trace') reads.push(request.runId);
      return [];
    });
    const args = { threadId: 'thread_1', threadKey: 'session:thread_1' };
    const visibleRunIds = runs.slice(940).map((run) => run.id);
    // Workroom hydrates the initial page and catches up after subscribing.
    const [latest, catchUp] = await Promise.all([loadTranscriptWindow(args), loadTranscriptWindow(args)]);
    expect(reads).toHaveLength(60);
    expect(reads).toEqual(visibleRunIds);
    expect(latest.turns.filter((turn) => turn.runLog).map((turn) => turn.runId)).toEqual(visibleRunIds);
    expect(catchUp.turns).toEqual(latest.turns);

    reads.length = 0;
    await loadTranscriptWindow(args);
    expect(reads).toHaveLength(0);
    messages = page(1760);
    await loadOlderTranscriptTurns({ ...args, beforeMessageId: 'msg-1880' });
    expect(reads).toEqual(runs.slice(880, 940).map((run) => run.id));
  });

  it.each(['latest', 'older'] as const)('restores run-scoped file chips on the %s page', async (page) => {
    mocks.tauriInvoke.mockReset();
    mocks.artifactVersionList.mockReset();
    const runId = `artifact-recovery-${page}`;
    const messages = [
      message({ id: 'request', role: 'user', content: 'Update the report.', runId }),
      message({ id: 'answer', content: 'Saved report.docx.', runId, createdAt: '2026-06-25T12:01:00.000Z' }),
    ];
    const version = {
      id: `version-${page}`, sessionId: 'thread_1', taskId: runId,
      surface: 'workroom', artifactType: 'docx', versionType: 'draft',
      title: 'report.docx', path: '/tmp/report.docx', metadataJson: '{}', createdAt: 1782388860,
    };
    mocks.tauriInvoke.mockImplementation(async (command: string) => {
      if (command === 'conversation_load_transcript') return messages;
      if (command === 'conversation_list_thread_runs') return [{
        id: runId, threadId: 'thread_1', userMessageId: 'request', assistantMessageId: 'answer',
        mode: 'work', status: 'complete', startedAt: messages[0].createdAt,
        finishedAt: messages[1].createdAt,
      }];
      return [];
    });
    mocks.artifactVersionList.mockResolvedValue([version]);
    mocks.artifactVersionLatestForRuns.mockResolvedValue([version]);
    const args = { threadId: 'thread_1', threadKey: 'session:thread_1' };
    const load = () => page === 'latest'
      ? loadTranscriptWindow(args)
      : loadOlderTranscriptTurns({ ...args, beforeMessageId: 'later' });
    const first = await load();
    const second = await load();
    const chips = first.turns.filter((turn) => turn.result?.kind === 'artifact_versions');
    expect(chips).toHaveLength(1);
    expect(chips[0]).toMatchObject({ runId, result: { versions: [version] } });
    expect(chips[0].id).toBe(second.turns.find((turn) => turn.result?.kind === 'artifact_versions')?.id);
    expect(mocks.artifactVersionLatestForRuns).toHaveBeenCalledWith({ runIds: [runId], files: 'chips' });
  });

  // A page of answers and runs: fixtures for the reload cases below.
  const run = (id: string, status: string, errorCode: string | null, minute: number) => ({
    id, threadId: 'thread_1', userMessageId: `ask-${id}`, mode: 'work', status, errorCode,
    startedAt: `2026-06-25T12:0${minute}:00.000Z`, finishedAt: `2026-06-25T12:0${minute}:30.000Z`,
  });
  const saved = (runId: string, path: string) => ({
    id: `version-${runId}`, sessionId: 'thread_1', taskId: runId, surface: 'workroom',
    artifactType: 'docx', versionType: 'draft', title: path, path, metadataJson: '{}', createdAt: 1,
  });
  function mockPage(runs: ReturnType<typeof run>[], messages: ConversationMessage[]) {
    mocks.tauriInvoke.mockImplementation(async (command: string) => {
      if (command === 'conversation_load_transcript') return messages;
      if (command === 'conversation_list_thread_runs') return runs;
      return [];
    });
  }

  it.each(['grounded_research', 'chat'])('reopens a %s pause with its handoff and a quiet user stop', async (mode) => {
    const paused = { ...run(`${mode}-pause`, 'failed', 'no_progress', 1), mode };
    const stopped = { ...run(`${mode}-stop`, 'cancelled', 'user_stop', 2), mode };
    const handoff = message({ id: `handoff-${mode}`, mode, runId: paused.id, status: 'failed',
      content: 'Run incomplete. Partial finding: a second source is needed.', createdAt: paused.finishedAt });
    mockPage([paused, stopped], [handoff]);
    mocks.artifactVersionLatestForRuns.mockResolvedValue([]);
    const { turns } = await loadTranscriptWindow({ threadId: 'thread_1', threadKey: `fixture:${mode}` });
    const pauseTurn = turns.find((turn) => turn.id === `run:${paused.id}`)!;
    const stopTurn = turns.find((turn) => turn.id === `run:${stopped.id}`)!;
    expect(unfinishedRunEnding(pauseTurn)).toBe('paused');
    expect(unfinishedRunEnding(stopTurn)).toBe('stopped');
    expect(turns).toContainEqual(expect.objectContaining({ id: handoff.id, role: 'agent', content: handoff.content }));
  });

  it('looks up every run on a reloaded page in one batched query', async () => {
    mocks.tauriInvoke.mockReset();
    mocks.artifactVersionList.mockReset().mockResolvedValue([]);
    mocks.artifactVersionLatestForRuns.mockReset().mockResolvedValue([]);
    mockPage([], ['batch-a', 'batch-b', 'batch-c'].flatMap((runId, index) => [
      message({ id: `ask-${runId}`, role: 'user', content: 'Go', createdAt: `2026-06-25T12:0${index}:00.000Z` }),
      message({ id: `answer-${runId}`, runId, content: 'Done.', createdAt: `2026-06-25T12:0${index}:30.000Z` }),
    ]));

    await loadTranscriptWindow({ threadId: 'thread_1', threadKey: 'session:thread_1' });

    const calls = mocks.artifactVersionList.mock.calls.length + mocks.artifactVersionLatestForRuns.mock.calls.length;
    expect(calls).toBe(1);
    expect(mocks.artifactVersionLatestForRuns).toHaveBeenCalledWith({ runIds: ['batch-a', 'batch-b', 'batch-c'], files: 'chips' });
  });

  it('restores the files of failed, stopped, and empty-answer runs after a reload', async () => {
    mocks.tauriInvoke.mockReset();
    const runs = [
      run('failed-run', 'failed', 'agent_error', 1),
      run('stopped-run', 'cancelled', 'user_stop', 2),
      run('empty-run', 'failed', 'empty_response', 3),
    ];
    mockPage(runs, runs.map((entry) => message({
      id: entry.userMessageId, role: 'user', content: 'Build it', createdAt: entry.startedAt,
    })));
    const versions = runs.map((entry) => saved(entry.id, `/tmp/${entry.id}.docx`));
    mocks.artifactVersionList.mockReset().mockImplementation(async ({ taskId }) => versions.filter((version) => version.taskId === taskId));
    mocks.artifactVersionLatestForRuns.mockReset().mockResolvedValue(versions);

    const { turns } = await loadTranscriptWindow({ threadId: 'thread_1', threadKey: 'session:thread_1' });

    const chips = turns.filter((turn) => turn.result?.kind === 'artifact_versions');
    expect(chips.map((turn) => turn.runId)).toEqual(['failed-run', 'stopped-run', 'empty-run']);
    for (const chip of chips) {
      const runTurn = turns.find((turn) => turn.id === `run:${chip.runId}`);
      expect(chip.createdAt).toBeGreaterThan(runTurn?.createdAt ?? Number.MAX_SAFE_INTEGER);
    }
  });

  it('brings back what a run left in its copy, after its status turn', async () => {
    mocks.tauriInvoke.mockReset();
    mocks.artifactVersionLatestForRuns.mockReset().mockResolvedValue([]);
    const runs = [run('changed-copy', 'cancelled', 'user_stop', 1), run('empty-copy', 'failed', 'agent_error', 2)];
    const changedFiles = [{ path: 'REPORT.md', additions: 3, deletions: 0, status: 'untracked' }];
    const copy = { runCopyPath: '/copy', baseHead: 'abc123', branch: 'glasswork/run-x' };
    const messages = runs.map((entry) => message({
      id: entry.userMessageId, role: 'user', content: 'Fix it', createdAt: entry.startedAt,
    }));
    mocks.tauriInvoke.mockImplementation(async (command: string) => {
      if (command === 'conversation_load_transcript') return messages;
      if (command === 'conversation_list_thread_runs') return runs;
      if (command === 'run_copy_reviews') {
        return [
          { ...copy, runId: 'changed-copy', message: '1 file changed.', changedFiles },
          { ...copy, runId: 'empty-copy', message: 'Removed run copy glasswork/run-x.', changedFiles: [] },
        ];
      }
      return [];
    });

    const { turns } = await loadTranscriptWindow({ threadId: 'thread_1', threadKey: 'session:thread_1' });

    expect(mocks.tauriInvoke).toHaveBeenCalledWith('run_copy_reviews', { runIds: ['changed-copy', 'empty-copy'] });
    expect(turns.map((turn) => turn.id)).toEqual([
      'ask-changed-copy', 'run:changed-copy', 'run-copy:changed-copy',
      'ask-empty-copy', 'run:empty-copy', 'run-copy:empty-copy',
    ]);
    expect(turns[2].result).toEqual({ kind: 'changes', cwd: '/copy', baseHead: 'abc123', changedFiles });
    expect(turns[5]).toMatchObject({ role: 'system', content: 'Removed run copy glasswork/run-x.' });
  });

  it('reports a failed saved-file lookup instead of an empty one', async () => {
    mocks.tauriInvoke.mockReset();
    mockPage([], [
      message({ id: 'ask', role: 'user', content: 'Update the report.' }),
      message({ id: 'answer', runId: 'lookup-run', content: 'Saved.', createdAt: '2026-06-25T12:01:00.000Z' }),
    ]);
    mocks.artifactVersionList.mockReset().mockRejectedValue(new Error('database is locked'));
    mocks.artifactVersionLatestForRuns.mockReset().mockRejectedValue(new Error('database is locked'));
    vi.spyOn(console, 'warn').mockImplementation(() => undefined);

    const loaded = await loadTranscriptWindow({ threadId: 'thread_1', threadKey: 'session:thread_1' });

    expect(loaded.turns.some((turn) => turn.result?.kind === 'artifact_versions')).toBe(false);
    expect(loaded.unresolvedArtifactRuns).toEqual(['lookup-run']);
  });
});

describe('messagesToWorkroomTurns', () => {
  beforeEach(() => {
    mocks.tauriInvoke.mockReset();
  });

  it('hydrates grounded answers with citation-ready analysis metadata', () => {
    const [turn] = messagesToWorkroomTurns(
      [
        message({
          metadata: {
            outputKind: 'grounded_answer',
            analysis,
          },
        }),
      ],
      'session:thread_1'
    );

    expect(turn.grAnalysis).toEqual(analysis);
    expect(turn.result).toEqual({
      kind: 'gr',
      projectId: null,
      analysis,
    });
  });

  it('restores a persisted activity snapshot when a run trace is empty', () => {
    const runLog = {
      startedAt: 100,
      completedAt: 200,
      status: 'done' as const,
      events: [{ id: 'search', label: 'Searched Grounded Research sources', category: 'search' as const }],
    };
    const [restored] = restoreStoredRunLogs(
      [{
        id: 'run:run_1',
        runId: 'run_1',
        role: 'system',
        content: 'Worked for 1s',
        threadKey: 'session:thread_1',
        createdAt: 100,
      }],
      [message({ runId: 'run_1', metadata: { runLog } })]
    );

    expect(restored.runLog).toEqual(runLog);
  });

  it('keeps rebuilt model identity when restoring a legacy activity snapshot', () => {
    const [restored] = restoreStoredRunLogs(
      [{
        id: 'run:run_1',
        runId: 'run_1',
        role: 'system',
        content: 'Worked for 1s',
        threadKey: 'session:thread_1',
        createdAt: 100,
        runLog: {
          startedAt: 100,
          completedAt: 200,
          status: 'done',
          providerType: 'kimi',
          model: 'kimi-k2.6',
          events: [],
        },
      }],
      [message({
        runId: 'run_1',
        metadata: {
          runLog: {
            startedAt: 100,
            completedAt: 200,
            status: 'done',
            events: [{ id: 'read', label: 'Read project files', category: 'read' }],
          },
        },
      })],
    );

    expect(restored.runLog).toMatchObject({
      providerType: 'kimi',
      model: 'kimi-k2.6',
    });
  });

  it('hydrates persisted study-artifact turns back into artifact results', () => {
    const [turn] = messagesToWorkroomTurns(
      [
        message({
          content: studyFence,
          mode: 'work',
          projectId: 'project_1',
          metadata: {
            outputKind: 'study_artifact',
            title: 'Cell biology',
          },
        }),
      ],
      'session:thread_1'
    );

    expect(turn.result).toEqual({
      kind: 'artifact',
      projectId: 'project_1',
      artifact: {
        kind: 'flashcards',
        title: 'Cell biology',
        cards: [{ front: 'What is a ribosome?', back: 'Protein factory. [1]', citations: [1] }],
        sources: [{ marker: 1, title: 'Biology notes' }],
      },
    });
  });

  it('falls back to a plain text turn when a study-artifact message no longer parses', () => {
    const [turn] = messagesToWorkroomTurns(
      [
        message({
          content: 'An answer whose study fence went missing.',
          mode: 'work',
          metadata: { outputKind: 'study_artifact', title: 'Cell biology' },
        }),
      ],
      'session:thread_1'
    );

    expect(turn.result).toBeUndefined();
    expect(turn.content).toBe('An answer whose study fence went missing.');
  });

  // The engine saves a run's answer with no marker, and a live Workroom run
  // turns the fence into an artifact. Other modes never do.
  it.each([
    ['work', 'artifact'],
    ['chat', undefined],
  ])('reads an unmarked study fence of %s as it was shown live', (mode, kind) => {
    const [turn] = messagesToWorkroomTurns(
      [message({ content: studyFence, mode })],
      'session:thread_1'
    );

    expect(turn.result?.kind).toBe(kind);
  });

  it('preserves the owning run on projected turns', () => {
    const [turn] = messagesToWorkroomTurns(
      [message({ runId: 'run_1', content: 'Done.' })],
      'session:thread_1'
    );

    expect(turn.runId).toBe('run_1');
  });
});

describe('finished run verification warnings', () => {
  const finishedRun = (id: string) => ({
    id, threadId: 'thread_1', userMessageId: `ask-${id}`, mode: 'work', status: 'complete',
    startedAt: '2026-06-25T12:00:00.000Z', finishedAt: '2026-06-25T12:00:30.000Z',
  });
  const warning = {
    id: 'grounding-1', runId: 'run_warned', threadId: 'thread_1', sequence: 1,
    eventType: 'grounding_warning', summary: 'Answer failed grounding checks',
    detail: { reasons: ['6 citation reference(s) could not be verified against their claims and were removed.'] },
    startedAt: '2026-06-25T12:00:29.000Z', status: 'warning',
  };
  const warningsOf = (turns: Awaited<ReturnType<typeof loadFinishedRunStatusTurns>>) =>
    turns.flatMap((turn) => turn.runLog?.events.flatMap((event) => event.verificationWarnings ?? []) ?? []);

  it('retries a failed trace load instead of caching a warning-free completed turn', async () => {
    mocks.tauriInvoke.mockReset();
    let traceLoads = 0;
    mocks.tauriInvoke.mockImplementation(async (command: string) => {
      if (command === 'conversation_list_thread_runs') return [finishedRun('run_warned')];
      if (command === 'conversation_load_run_trace') {
        traceLoads += 1;
        if (traceLoads === 1) throw new Error('database is locked');
        return [warning];
      }
      return [];
    });

    // First reopen: the trace read fails. The run is finished, but nothing
    // may present it as a clean, verified completion.
    const [failed, concurrent] = await Promise.all([
      loadFinishedRunStatusTurns('thread_1', 'session:thread_1'),
      loadFinishedRunStatusTurns('thread_1', 'workmate:thread_1'),
    ]);
    expect(traceLoads).toBe(1);
    expect(concurrent[0]).toMatchObject({ threadKey: 'workmate:thread_1', runLog: { traceUnavailable: true } });
    expect(failed).toHaveLength(1);
    expect(failed[0].status).toBe('done');
    expect(failed[0].runLog?.traceUnavailable).toBe(true);
    expect(warningsOf(failed)).toEqual([]);

    // Next reopen: the read succeeds and the warning and its reason return.
    const retried = await loadFinishedRunStatusTurns('thread_1', 'session:thread_1');
    expect(traceLoads).toBe(2);
    expect(retried[0].runLog?.traceUnavailable).toBeUndefined();
    expect(warningsOf(retried)).toEqual([warning.detail.reasons[0]]);

    // A loaded trace is final: later reopens reuse it without another read.
    const cached = await loadFinishedRunStatusTurns('thread_1', 'session:thread_1');
    expect(traceLoads).toBe(2);
    expect(warningsOf(cached)).toEqual([warning.detail.reasons[0]]);
  });
});

describe('hydrateTurnCitations', () => {
  beforeEach(() => {
    mocks.tauriInvoke.mockReset();
  });

  it('recovers missing saved anchors through the backend run-provenance resolver', async () => {
    mocks.tauriInvoke.mockImplementation(async (command: string) => {
      if (command === 'conversation_list_citations') return [];
      if (command === 'conversation_resolve_message_anchors') {
        return [{
          kind: 'val',
          reference: 'Model!B17',
          modelId: 'sheet_model_run',
          sourcePath: '/tmp/Model.xlsx',
          sheetName: 'Model',
          cellRef: 'B17',
          rangeRef: 'B17',
          alive: true,
          role: 'output',
          displayValue: '$2,540',
          formula: '=SUM(B10:B16)',
          sourceId: null,
        }];
      }
      throw new Error(`Unexpected command: ${command}`);
    });
    const [turn] = messagesToWorkroomTurns(
      [message({
        id: 'assistant_1',
        runId: 'run_1',
        content: 'Revenue = [[val:Model!B17]].',
      })],
      'session:thread_1'
    );

    const [hydrated] = await hydrateTurnCitations([turn]);

    expect(hydrated.anchors).toEqual([expect.objectContaining({
      reference: 'Model!B17',
      modelId: 'sheet_model_run',
      alive: true,
      role: 'output',
      liveValueSnapshot: null,
    })]);
    expect(mocks.tauriInvoke).toHaveBeenCalledWith(
      'conversation_resolve_message_anchors',
      { request: { assistantMessageId: 'assistant_1' } }
    );
  });

  it('does not invoke legacy recovery for answers without explicit anchor markers', async () => {
    mocks.tauriInvoke.mockResolvedValue([]);
    const [turn] = messagesToWorkroomTurns(
      [message({ id: 'assistant_1', content: 'Revenue is $2,540.' })],
      'session:thread_1'
    );

    await hydrateTurnCitations([turn]);

    expect(mocks.tauriInvoke).toHaveBeenCalledTimes(1);
    expect(mocks.tauriInvoke).toHaveBeenCalledWith(
      'conversation_list_citations',
      { request: { assistantMessageId: 'assistant_1' } }
    );
  });
});

describe('claimSentenceForCitation', () => {
  // Paragraph-scoped claims: each bullet is one citing statement, and a
  // bullet often packs several facts before one marker group.
  const answer = [
    '- Jannik Sinner was born on 16 August 2001 in Innichen, in South Tyrol [1].',
    '- He later received honorary citizenship of Sexten, where he grew up [2].',
    '- **The club was founded on 23 July 1868**, originally as "The All England Croquet Club." Lawn tennis was added in 1876, and the first championship followed [3] [4].',
  ].join('\n');

  it('returns the bullet preceding the cited marker', () => {
    expect(claimSentenceForCitation(answer, 2)).toContain('honorary citizenship of Sexten');
    expect(claimSentenceForCitation(answer, 2)).not.toContain('born on 16 August');
  });

  it('keeps every fact of a multi-fact bullet in the claim', () => {
    const claim = claimSentenceForCitation(answer, 4);
    expect(claim).toContain('founded on 23 July 1868');
    expect(claim).toContain('Lawn tennis was added in 1876');
    expect(claim).not.toMatch(/\[\d/);
    expect(claim).not.toContain('**');
  });

  it('resolves grouped markers like [1, 3]', () => {
    const grouped = 'Sexten sits in the Dolomites [1, 3].\nUnrelated fact [2].';
    expect(claimSentenceForCitation(grouped, 3)).toContain('Dolomites');
  });

  it('returns null when the number is never cited', () => {
    expect(claimSentenceForCitation(answer, 9)).toBeNull();
  });
});

describe('citationPersistenceEntries', () => {
  it('preserves positional identity when markers appear out of order', () => {
    const citations = [
      { id: 'first', excerpt: 'First evidence.' },
      { id: 'second', excerpt: 'Second evidence.' },
    ] as GrAnalysis['citations'];
    const entries = citationPersistenceEntries(
      '- The second claim appears first [2].\n- The first claim follows [1].',
      citations
    );

    expect(entries.map((entry) => entry.citation.id)).toEqual(['first', 'second']);
    expect(entries[0]).toMatchObject({ displayNumber: 1, claimText: 'The first claim follows' });
    expect(entries[1]).toMatchObject({ displayNumber: 2, claimText: 'The second claim appears first' });
  });

  it('sends one typed terminal operation with normalized evidence', async () => {
    mocks.tauriInvoke.mockResolvedValue({
      run: { id: 'run_1', status: 'complete' },
      message: { id: 'message_1' },
      citations: [],
    });

    await finalizeRun({
      runId: 'run_1',
      status: 'complete',
      message: { content: analysis.answer, metadata: { outputKind: 'grounded_answer' } },
      citations: analysis.citations,
      citationSourceType: 'knowledge',
    });

    expect(mocks.tauriInvoke).toHaveBeenCalledWith('conversation_finalize_run', {
      request: expect.objectContaining({
        runId: 'run_1',
        status: 'complete',
        message: {
          content: analysis.answer,
          metadata: { outputKind: 'grounded_answer' },
        },
        citations: [
          expect.objectContaining({
            id: 'kc_source_1',
            sourceId: 'source_1',
            sourceType: 'knowledge',
            excerpt: 'GlassWork supports grounded research.',
          }),
        ],
      }),
    });
  });
});


describe('plan transcript recovery', () => {
  it.each(['failed', 'cancelled'])('keeps a %s handoff with a proposed plan as readable partial work', (status) => {
    const content = 'Run incomplete.\n\n<proposed_plan># Draft plan\n\n1. Read the remaining source.</proposed_plan>';
    const [turn] = messagesToWorkroomTurns([message({ mode: 'plan', status, content })], 'thread-plan');
    expect(turn.content).toBe(content);
    expect(turn.result).toBeUndefined();
  });
  it('restores an explicit plan from the backend message without frontend metadata', () => {
    const [turn] = messagesToWorkroomTurns([message({ mode: 'plan', content: '<proposed_plan># GlassMate\n\n1. Build memory</proposed_plan>' })], 'thread-plan');
    expect(turn.threadKey).toBe('thread-plan');
    expect(turn.result).toMatchObject({ kind: 'visual_plan', title: 'GlassMate', mdx: '# GlassMate\n\n1. Build memory' });
  });
  it('keeps clarification questions as plain conversation after reload', () => {
    const [turn] = messagesToWorkroomTurns([message({ mode: 'plan', content: 'Which platform should GlassMate support?' })], 'thread-plan');
    expect(turn.result).toBeUndefined();
    expect(turn.content).toBe('Which platform should GlassMate support?');
  });
});


describe('plan handoff presentation', () => {
  it('restores only the approved display label while retaining the full prompt', () => {
    const fullPrompt = 'Execute the approved plan below.\n\nApproved plan:\n# Latest';
    const [turn] = messagesToWorkroomTurns([message({
      role: 'user', content: fullPrompt, metadata: { displayLabel: 'Implement approved plan' },
    })], 'project:thread');
    expect(turn.content).toBe(fullPrompt);
    expect(turn.displayLabel).toBe('Implement approved plan');
    const [ordinary] = messagesToWorkroomTurns([message({ role: 'user', content: fullPrompt })], 'project:thread');
    expect(ordinary.displayLabel).toBeUndefined();
  });
});

describe('thread projection subscription lifecycle', () => {
  it('catches up after listener registration and coalesces only matching thread events', async () => {
    vi.useFakeTimers();
    let receive!: (payload: { threadId: string }) => void;
    let registered!: (cleanup: () => void) => void;
    const unlisten = vi.fn();
    mocks.tauriListen.mockImplementation((_event, handler) => {
      receive = handler;
      return new Promise<() => void>((resolve) => { registered = resolve; });
    });
    const refresh = vi.fn();
    const pending = watchThreadProjection('target', refresh);
    expect(refresh).not.toHaveBeenCalled();
    // A change before registration is covered by the post-registration read.
    registered(unlisten);
    const stop = await pending;
    expect(refresh).toHaveBeenCalledTimes(1);
    receive({ threadId: 'other' });
    vi.advanceTimersByTime(120);
    expect(refresh).toHaveBeenCalledTimes(1);
    receive({ threadId: 'target' });
    receive({ threadId: 'target' });
    vi.advanceTimersByTime(120);
    expect(refresh).toHaveBeenCalledTimes(2);
    receive({ threadId: 'target' });
    stop();
    vi.advanceTimersByTime(120);
    expect(refresh).toHaveBeenCalledTimes(2);
    expect(unlisten).toHaveBeenCalledOnce();
    vi.useRealTimers();
  });
});


describe('human DOCX recovery copy', () => {
  beforeEach(() => mocks.tauriInvoke.mockReset());
  it('binds the native chooser to the reviewed output and treats cancel as no copy', async () => {
    mocks.tauriInvoke.mockResolvedValueOnce(null);
    expect(await saveDocxDraftCopy('thread', 'output', 'a'.repeat(64))).toBeNull();
    expect(mocks.tauriInvoke).toHaveBeenCalledWith('conversation_save_docx_draft', {
      request: { threadId: 'thread', outputId: 'output', expectedSha256: 'a'.repeat(64) },
    });
  });
  it('preserves the actual saved path and a receipt warning without reporting failure', async () => {
    const result = { path: '/chosen/recovered.docx', warning: 'Receipt update unconfirmed' };
    mocks.tauriInvoke.mockResolvedValueOnce(result);
    expect(await saveDocxDraftCopy('thread', 'output', 'a'.repeat(64))).toEqual(result);
  });
});


describe('human workbook recovery export', () => {
  const output = {
    id: 'owned-output', threadId: 'thread', runId: 'stopped-run',
    kind: 'workbook', title: 'Budget', status: 'unexported', createdAt: '', updatedAt: '',
    content: { modelId: 'renderer-model-is-not-authority', source: 'run_salvage' },
  };
  beforeEach(() => { mocks.tauriInvoke.mockReset(); mocks.artifactModeExport.mockReset(); });
  it('sends only output ownership to the host-owned chooser and publication coordinator', async () => {
    mocks.tauriInvoke.mockResolvedValue(null);
    expect(await exportWorkbookOutput(output)).toBeNull();
    expect(mocks.tauriInvoke).toHaveBeenCalledWith('conversation_export_workbook', {
      request: { threadId: 'thread', outputId: 'owned-output' },
    });
    expect(mocks.artifactModeExport).not.toHaveBeenCalled();
  });
  it('preserves the host receipt and explicit uncertainty warning', async () => {
    const saved = { path: '/chosen/saved.xlsx', output, warning: 'Receipt is unconfirmed; inspect chosen file.' };
    mocks.tauriInvoke.mockResolvedValue(saved);
    expect(await exportWorkbookOutput(output)).toEqual(saved);
  });
});
