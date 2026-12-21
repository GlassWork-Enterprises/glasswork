import { beforeEach, describe, expect, it } from 'vitest';
import { workbenchProjectKey, newWorkbenchSession } from '@/lib/workbench';
import { useSettingsStore } from './settingsStore';
import { useNavigationStore } from './navigationStore';
import { useSurfaceSessionStore } from './surfaceSessionStore';
import { useWorkroomRuntimeStore } from './workroomRuntimeStore';

describe('Glass Box switch sync', () => {
  it('mirrors the persisted askBeforeActing setting into fullAccess', () => {
    const settings = useSettingsStore.getState().settings;
    expect(settings).not.toBeNull();

    useSettingsStore.setState({
      settings: { ...settings!, agent: { ...settings!.agent, askBeforeActing: true } },
    });
    expect(useSurfaceSessionStore.getState().fullAccess).toBe(false);

    useSettingsStore.setState({
      settings: { ...settings!, agent: { ...settings!.agent, askBeforeActing: false } },
    });
    expect(useSurfaceSessionStore.getState().fullAccess).toBe(true);
  });
});

describe('workroom run mode ownership', () => {
  beforeEach(() => {
    useSurfaceSessionStore.getState().reset();
    useNavigationStore.getState().setActiveProject('workroom', 'project-a');
    useNavigationStore.getState().setActiveSession('workroom', 'task-a');
  });

  it('writes a mode to the task it names, not whatever navigation points at', () => {
    // A caller that sets a mode before (or without) navigating must not
    // stamp it onto the task the user was looking at.
    useSurfaceSessionStore.getState().setRunMode('project:research', 'grounded_research');

    const state = useSurfaceSessionStore.getState();
    expect(state.threadRunModes['project:research']).toBe('grounded_research');
    expect(state.threadRunModes['session:task-a']).toBeUndefined();
    expect(state.runMode).toBe('grounded_research');
  });

  it('keeps Grounded Research in one owner: the run mode', () => {
    // A second engaged flag drifted from the mode submission actually used.
    expect(useSurfaceSessionStore.getState()).not.toHaveProperty('grEngaged');
    expect(useSurfaceSessionStore.getState()).not.toHaveProperty('setGrEngaged');
  });
});

describe('workroom transcript hydration', () => {
  beforeEach(() => {
    useSurfaceSessionStore.getState().reset();
  });

  it('merges repeated durable identities without losing metadata or crossing threads', () => {
    const store = useSurfaceSessionStore.getState();
    store.hydrateThreadTurns('session:a', [{
      id: 'answer', runId: 'run-a', role: 'agent', content: 'Persisted.', createdAt: 100,
      result: { kind: 'artifact_versions', projectId: null, versions: [] },
    }]);
    store.appendTurn({ id: 'answer', threadKey: 'session:a', role: 'agent', content: 'Live.', result: undefined });
    store.appendTurn({ id: 'answer', threadKey: 'session:b', role: 'agent', content: 'Other thread.' });
    const anonymous = { threadKey: 'session:a', role: 'agent' as const, content: 'Repeated text.' };
    const first = store.appendTurn(anonymous);
    const second = store.appendTurn(anonymous);

    expect(first).not.toBe(second);
    expect(useSurfaceSessionStore.getState().turns).toHaveLength(4);
    expect(useSurfaceSessionStore.getState().turns[0]).toMatchObject({
      id: 'answer', threadKey: 'session:a', content: 'Live.', createdAt: 100,
      runId: 'run-a', result: { kind: 'artifact_versions' },
    });
    expect(useSurfaceSessionStore.getState().turns[1]).toMatchObject({
      id: 'answer', threadKey: 'session:b', content: 'Other thread.',
    });
  });

  it('keeps unsent Workroom and Workmate drafts isolated by composer scope', () => {
    const store = useSurfaceSessionStore.getState();
    store.setComposerDraft('workroom:session:work-1', 'unfinished Workroom prompt');
    store.setComposerDraft('workmate:sheet-1', 'unfinished Workmate prompt');

    expect(useSurfaceSessionStore.getState().composerDrafts).toEqual({
      'workroom:session:work-1': 'unfinished Workroom prompt',
      'workmate:sheet-1': 'unfinished Workmate prompt',
    });

    useSurfaceSessionStore.getState().setComposerDraft('workmate:sheet-1', '');
    expect(useSurfaceSessionStore.getState().composerDrafts).toEqual({
      'workroom:session:work-1': 'unfinished Workroom prompt',
    });
  });

  it('replaces stale running placeholders with the persisted thread transcript', () => {
    const threadKey = 'session:thread-1';
    const statusTurnId = useSurfaceSessionStore.getState().appendTurn({
      role: 'system',
      content: 'Thinking...',
      status: 'running',
      threadKey,
    });
    useSurfaceSessionStore.getState().updateTurn(statusTurnId, { createdAt: 0 });

    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, [
      {
        id: 'user-1',
        role: 'user',
        content: 'Research NotebookLM',
        createdAt: 1,
      },
      {
        id: 'assistant-1',
        role: 'agent',
        content: 'NotebookLM is a grounded research workspace.',
        createdAt: 2,
      },
    ]);

    expect(useSurfaceSessionStore.getState().turns).toEqual([
      expect.objectContaining({
        id: 'user-1',
        role: 'user',
        content: 'Research NotebookLM',
        threadKey,
      }),
      expect.objectContaining({
        id: 'assistant-1',
        role: 'agent',
        content: 'NotebookLM is a grounded research workspace.',
        threadKey,
      }),
    ]);
  });

  it('prepends older-history turns, deduping ids and keeping createdAt order', () => {
    const threadKey = 'session:thread-1';
    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, [
      { id: 'msg-3', role: 'user', content: 'Third', createdAt: 30 },
      { id: 'msg-4', role: 'agent', content: 'Fourth', createdAt: 40 },
    ]);

    const added = useSurfaceSessionStore.getState().prependThreadTurns(threadKey, [
      { id: 'msg-1', role: 'user', content: 'First', threadKey, createdAt: 10 },
      { id: 'msg-2', role: 'agent', content: 'Second', threadKey, createdAt: 20 },
      { id: 'msg-3', role: 'user', content: 'Third duplicate', threadKey, createdAt: 30 },
    ]);

    expect(added).toBe(2);
    expect(
      useSurfaceSessionStore
        .getState()
        .turns.filter((turn) => turn.threadKey === threadKey)
        .map((turn) => turn.id)
    ).toEqual(['msg-1', 'msg-2', 'msg-3', 'msg-4']);
    expect(
      useSurfaceSessionStore.getState().turns.find((turn) => turn.id === 'msg-3')?.content
    ).toBe('Third');
  });

  it('reports zero added turns when a prepended page contains nothing new', () => {
    const threadKey = 'session:thread-1';
    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, [
      { id: 'msg-1', role: 'user', content: 'First', createdAt: 10 },
    ]);
    const added = useSurfaceSessionStore.getState().prependThreadTurns(threadKey, [
      { id: 'msg-1', role: 'user', content: 'First', threadKey, createdAt: 10 },
    ]);
    expect(added).toBe(0);
  });

  it('hydration with preserveBefore keeps previously paged-in older turns', () => {
    const threadKey = 'session:thread-1';
    // Older page the user scrolled in earlier.
    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, [
      { id: 'msg-1', role: 'user', content: 'First', createdAt: 10 },
      { id: 'msg-2', role: 'agent', content: 'Second', createdAt: 20 },
      { id: 'msg-3', role: 'user', content: 'Third', createdAt: 30 },
    ]);

    // A ledger-event refresh whose window only reaches back to createdAt 30.
    useSurfaceSessionStore.getState().hydrateThreadTurns(
      threadKey,
      [
        { id: 'msg-3', role: 'user', content: 'Third', createdAt: 30 },
        { id: 'msg-4', role: 'agent', content: 'Fourth', createdAt: 40 },
      ],
      { preserveBefore: 30 }
    );

    expect(
      useSurfaceSessionStore
        .getState()
        .turns.filter((turn) => turn.threadKey === threadKey)
        .map((turn) => turn.id)
    ).toEqual(['msg-1', 'msg-2', 'msg-3', 'msg-4']);
  });

  it('hydration without preserveBefore replaces older pages (thread-open reload)', () => {
    const threadKey = 'session:thread-1';
    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, [
      { id: 'msg-1', role: 'user', content: 'First', createdAt: 10 },
      { id: 'msg-2', role: 'agent', content: 'Second', createdAt: 20 },
    ]);
    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, [
      { id: 'msg-2', role: 'agent', content: 'Second', createdAt: 20 },
    ]);
    expect(
      useSurfaceSessionStore
        .getState()
        .turns.filter((turn) => turn.threadKey === threadKey)
        .map((turn) => turn.id)
    ).toEqual(['msg-2']);
  });

  it('tracks per-thread history paging state with defaults', () => {
    const threadKey = 'session:thread-1';
    useSurfaceSessionStore.getState().setThreadHistory(threadKey, {
      oldestMessageId: 'msg-9',
      windowStart: 90,
      hasMore: true,
    });
    expect(useSurfaceSessionStore.getState().threadHistory[threadKey]).toEqual({
      oldestMessageId: 'msg-9',
      windowStart: 90,
      hasMore: true,
      loadingOlder: false,
    });
    useSurfaceSessionStore.getState().setThreadHistory(threadKey, { loadingOlder: true });
    expect(useSurfaceSessionStore.getState().threadHistory[threadKey]).toEqual({
      oldestMessageId: 'msg-9',
      windowStart: 90,
      hasMore: true,
      loadingOlder: true,
    });
  });

  it('keeps an old running placeholder while its active lane is still alive', () => {
    const threadKey = 'session:thread-1';
    useSurfaceSessionStore.getState().appendTurn({
      id: 'status-1',
      role: 'system',
      content: 'Thinking...',
      status: 'running',
      threadKey,
    });
    useSurfaceSessionStore.getState().updateTurn('status-1', { createdAt: 0 });
    useWorkroomRuntimeStore.getState().addLane({
      sessionId: 'thread-1',
      threadKey,
      label: 'Research NotebookLM',
      startedAt: 1,
      statusTurnId: 'status-1',
    });

    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, [
      {
        id: 'user-1',
        role: 'user',
        content: 'Research NotebookLM',
        createdAt: 1,
      },
    ]);

    expect(useSurfaceSessionStore.getState().turns).toEqual([
      expect.objectContaining({
        id: 'status-1',
        role: 'system',
        content: 'Thinking...',
        status: 'running',
        threadKey,
      }),
    ]);
  });

  it('keeps a fresh running placeholder during launch-time ledger hydration', () => {
    const threadKey = 'session:thread-1';
    useSurfaceSessionStore.getState().appendTurn({
      id: 'status-1',
      role: 'system',
      content: 'Preparing workspace...',
      status: 'running',
      threadKey,
    });

    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, [
      {
        id: 'user-1',
        role: 'user',
        content: 'Find references online',
        createdAt: 1,
      },
    ]);

    expect(useSurfaceSessionStore.getState().turns).toEqual([
      expect.objectContaining({
        id: 'status-1',
        role: 'system',
        content: 'Preparing workspace...',
        status: 'running',
        threadKey,
      }),
    ]);
  });

  it('preserves completed run ledgers and result cards absent from the projection', () => {
    const threadKey = 'session:thread-1';
    useSurfaceSessionStore.getState().appendTurn({
      id: 'status-1',
      role: 'system',
      content: 'Worked for 4m 32s',
      status: 'done',
      runLog: { startedAt: 1, completedAt: 272_000, status: 'done', events: [] },
      threadKey,
    });
    useSurfaceSessionStore.getState().appendTurn({
      id: 'changes-1',
      role: 'agent',
      content: '2 files changed.',
      result: { kind: 'changes', changedFiles: [] },
      threadKey,
    });
    useSurfaceSessionStore.getState().updateTurn('status-1', { createdAt: 100_000 });
    useSurfaceSessionStore.getState().updateTurn('changes-1', { createdAt: 290_000 });

    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, [
      { id: 'user-1', role: 'user', content: 'Fix the bug', createdAt: 0 },
      { id: 'assistant-1', role: 'agent', content: 'Fixed.', createdAt: 300_000 },
    ]);

    expect(useSurfaceSessionStore.getState().turns.map((turn) => turn.id)).toEqual([
      'user-1',
      'status-1',
      'changes-1',
      'assistant-1',
    ]);
  });

  it('replaces a local status turn when a rebuilt turn covers the same run', () => {
    const threadKey = 'session:thread-1';
    useSurfaceSessionStore.getState().appendTurn({
      id: 'status-1',
      role: 'system',
      content: 'Worked for 10s',
      status: 'done',
      runId: 'run-1',
      runLog: { startedAt: 1, completedAt: 10_000, status: 'done', events: [] },
      threadKey,
    });

    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, [
      {
        id: 'run:run-1',
        runId: 'run-1',
        role: 'system',
        content: 'Worked for 10s',
        status: 'done',
        runLog: { startedAt: 1, completedAt: 10_000, status: 'done', events: [] },
        createdAt: 1,
      },
    ]);

    expect(useSurfaceSessionStore.getState().turns.map((turn) => turn.id)).toEqual(['run:run-1']);
  });

  it('does not resurrect a covered run turn through the older-pages path', () => {
    // The 2026-08-02 duplicate-run-log bug: the local status turn is
    // appended at click time, BEFORE the user message is persisted, so its
    // createdAt sits below the refetch window start. The older-pages
    // preservation then kept it alongside the projection's rebuilt run turn
    // — one run log above the question, an identical one below.
    const threadKey = 'session:thread-1';
    const store = useSurfaceSessionStore.getState();
    store.appendTurn({ id: 'msg-user', role: 'user', content: 'Build it', threadKey });
    store.appendTurn({
      id: 'status-live',
      role: 'system',
      content: 'Kimi K3: Run failed after 6m 27s',
      status: 'failed',
      runId: 'run-1',
      runLog: { startedAt: 901, completedAt: 388_000, status: 'failed', events: [] },
      threadKey,
    });
    // Click-time createdAt (901) predates the persisted message stamp (1000).
    store.updateTurn('msg-user', { createdAt: 1_000 });
    store.updateTurn('status-live', { createdAt: 901 });

    useSurfaceSessionStore.getState().hydrateThreadTurns(
      threadKey,
      [
        { id: 'msg-user', role: 'user', content: 'Build it', createdAt: 1_000 },
        {
          id: 'run:run-1',
          runId: 'run-1',
          role: 'system',
          content: 'Kimi K3: Run failed after 6m 27s',
          status: 'failed',
          runLog: { startedAt: 1_026, completedAt: 388_000, status: 'failed', events: [] },
          createdAt: 1_026,
        },
      ],
      { preserveBefore: 1_000 },
    );

    expect(useSurfaceSessionStore.getState().turns.map((turn) => turn.id)).toEqual([
      'msg-user',
      'run:run-1',
    ]);
  });

  it('drops runId-less status turns covered by a rebuilt run turn', () => {
    const threadKey = 'session:thread-1';
    useSurfaceSessionStore.getState().appendTurn({
      id: 'status-1',
      role: 'system',
      content: 'Grounded answer ready.',
      status: 'done',
      runLog: { startedAt: 1_000, completedAt: 5_000, status: 'done', events: [] },
      threadKey,
    });

    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, [
      {
        id: 'run:run-1',
        runId: 'run-1',
        role: 'system',
        content: 'Worked for 4s',
        status: 'done',
        runLog: { startedAt: 1_200, completedAt: 5_100, status: 'done', events: [] },
        createdAt: 1_200,
      },
    ]);

    expect(useSurfaceSessionStore.getState().turns.map((turn) => turn.id)).toEqual(['run:run-1']);
  });

  it('carries local result cards onto matching projected turns', () => {
    const threadKey = 'session:thread-1';
    useSurfaceSessionStore.getState().appendTurn({
      id: 'assistant-1',
      role: 'agent',
      content: 'Visual plan ready.',
      result: { kind: 'visual_plan', title: 'Plan', mdx: '# Plan' },
      threadKey,
    });

    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, [
      { id: 'assistant-1', role: 'agent', content: '# Plan', createdAt: 1 },
    ]);

    const turn = useSurfaceSessionStore.getState().turns[0];
    expect(turn.id).toBe('assistant-1');
    expect(turn.result).toEqual({ kind: 'visual_plan', title: 'Plan', mdx: '# Plan' });
  });

  it('prunes an edited user message and its descendants in that thread only', () => {
    const targetThreadKey = 'session:thread-1';
    const otherThreadKey = 'session:thread-2';

    useSurfaceSessionStore.getState().appendTurn({
      id: 'user-1',
      role: 'user',
      content: 'Research NotebookLM',
      threadKey: targetThreadKey,
    });
    useSurfaceSessionStore.getState().appendTurn({
      id: 'failed-assistant',
      role: 'agent',
      content: 'Run failed.',
      status: 'failed',
      threadKey: targetThreadKey,
    });
    useSurfaceSessionStore.getState().appendTurn({
      id: 'other-user',
      role: 'user',
      content: 'Different thread',
      threadKey: otherThreadKey,
    });

    useSurfaceSessionStore.getState().pruneThreadTurnsFrom(targetThreadKey, 'user-1');

    expect(useSurfaceSessionStore.getState().turns).toEqual([
      expect.objectContaining({
        id: 'other-user',
        content: 'Different thread',
        threadKey: otherThreadKey,
      }),
    ]);
  });

  it('keeps cached turns when switching modes', () => {
    const threadKey = 'session:thread-1';
    useSurfaceSessionStore.getState().appendTurn({
      id: 'user-1',
      role: 'user',
      content: 'Research this',
      threadKey,
    });
    useSurfaceSessionStore.getState().appendTurn({
      id: 'assistant-1',
      role: 'agent',
      content: 'Grounded answer. [1]',
      threadKey,
    });

    useSurfaceSessionStore.getState().setRunMode(threadKey, 'grounded_research');
    useSurfaceSessionStore.getState().setRunMode(threadKey, 'work');

    expect(useSurfaceSessionStore.getState().turns.map((turn) => turn.id)).toEqual([
      'user-1',
      'assistant-1',
    ]);
  });

  it('can discard cached turns and rehydrate the same visible transcript from projection', () => {
    const threadKey = 'session:thread-1';
    const projectedTurns = [
      {
        id: 'user-1',
        role: 'user' as const,
        content: 'Research this',
        createdAt: 1,
      },
      {
        id: 'assistant-1',
        role: 'agent' as const,
        content: 'Grounded answer. [1]',
        createdAt: 2,
      },
    ];

    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, projectedTurns);
    const firstHydration = useSurfaceSessionStore.getState().turns.map(({ id, role, content, threadKey }) => ({
      id,
      role,
      content,
      threadKey,
    }));
    useSurfaceSessionStore.getState().reset();
    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, projectedTurns);

    expect(useSurfaceSessionStore.getState().turns.map(({ id, role, content, threadKey }) => ({
      id,
      role,
      content,
      threadKey,
    }))).toEqual(firstHydration);
  });

  it('adds, re-modes, removes, and clears queued composer messages per thread', () => {
    const threadKey = 'session:thread-1';
    const otherThreadKey = 'session:thread-2';
    const store = useWorkroomRuntimeStore.getState();

    const firstId = store.addQueuedMessage(threadKey, { text: 'Also update the docs', mode: 'follow_up' });
    const secondId = store.addQueuedMessage(threadKey, { text: 'Skip the tests', mode: 'follow_up' });
    const otherId = store.addQueuedMessage(otherThreadKey, { text: 'Different thread', mode: 'follow_up' });

    expect(useWorkroomRuntimeStore.getState().queuedMessages[threadKey]).toEqual([
      { id: firstId, text: 'Also update the docs', mode: 'follow_up' },
      { id: secondId, text: 'Skip the tests', mode: 'follow_up' },
    ]);

    store.setQueuedMessageMode(threadKey, secondId, 'steer');
    expect(useWorkroomRuntimeStore.getState().queuedMessages[threadKey][1]).toEqual({
      id: secondId,
      text: 'Skip the tests',
      mode: 'steer',
    });

    store.removeQueuedMessage(threadKey, firstId);
    expect(useWorkroomRuntimeStore.getState().queuedMessages[threadKey].map((m) => m.id)).toEqual([
      secondId,
    ]);

    store.clearQueuedMessages(threadKey);
    expect(useWorkroomRuntimeStore.getState().queuedMessages[threadKey]).toBeUndefined();
    expect(useWorkroomRuntimeStore.getState().queuedMessages[otherThreadKey]).toEqual([
      { id: otherId, text: 'Different thread', mode: 'follow_up' },
    ]);

    useSurfaceSessionStore.getState().reset();
    expect(useWorkroomRuntimeStore.getState().queuedMessages).toEqual({});
  });

  it('tracks one pending message edit per thread', () => {
    const threadKey = 'session:thread-1';
    const otherThreadKey = 'session:thread-2';
    const store = useWorkroomRuntimeStore.getState();

    store.beginEdit(threadKey, { messageId: 'msg-1', attachmentsLost: 2 });
    store.beginEdit(otherThreadKey, { messageId: 'msg-9', attachmentsLost: 0 });
    expect(useWorkroomRuntimeStore.getState().pendingEdits[threadKey]).toEqual({
      messageId: 'msg-1',
      attachmentsLost: 2,
    });

    store.clearEdit(threadKey);
    expect(useWorkroomRuntimeStore.getState().pendingEdits[threadKey]).toBeUndefined();
    expect(useWorkroomRuntimeStore.getState().pendingEdits[otherThreadKey]).toEqual({
      messageId: 'msg-9',
      attachmentsLost: 0,
    });

    useSurfaceSessionStore.getState().reset();
    expect(useWorkroomRuntimeStore.getState().pendingEdits).toEqual({});
  });

  it('replaces the whole attachment tray when an edit restores originals', () => {
    const store = useSurfaceSessionStore.getState();
    store.addAttachment({ id: 'a', kind: 'image', label: 'new.png', locator: '' });
    store.setAttachments([
      { id: 'b', kind: 'image', label: 'original-1.png', locator: '' },
      { id: 'c', kind: 'image', label: 'original-2.png', locator: '' },
    ]);
    expect(
      useSurfaceSessionStore.getState().attachments.map((a) => a.label)
    ).toEqual(['original-1.png', 'original-2.png']);
  });

  it('stores project-scoped artifact mode sessions', () => {
    const session = newWorkbenchSession({
      id: 'artifact_spreadsheet_store',
      kind: 'spreadsheet',
      projectId: 'project-1',
      now: '2026-06-25T12:00:00.000Z',
    });

    useSurfaceSessionStore.getState().upsertWorkbenchSession(session);
    useSurfaceSessionStore.getState().appendWorkbenchCommand(session.id, 'Increase Mac growth by 1ppt.');

    const state = useSurfaceSessionStore.getState();
    const activeKey = workbenchProjectKey('project-1', 'spreadsheet');
    const updated = state.workbenchSessions[session.id];

    expect(state.activeWorkbenchSessionIds[activeKey]).toBe(session.id);
    expect(updated.commands).toHaveLength(1);
    expect(updated.versions).toHaveLength(1);
    expect(updated.versions.at(-1)?.label).toBe('v1 Current');
  });
});
