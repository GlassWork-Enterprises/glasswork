/**
 * Runs belong to the engine and outlive the page. This draws the ones that
 * went on while the page reloaded, or opened late, from the engine's record
 * (`agent/live_runs.rs`): the lane, the approval card, and the run's activity
 * so far from its saved trace. After that the page's own event listeners
 * carry on, and the record only corrects them.
 */
import type { LiveRun } from '@/lib/ipc/liveRuns';
import { presentAgentRun } from '@/lib/runPresentation';
import {
  listThreadRuns,
  loadRunTrace,
  loadThreadTranscript,
  loadTranscriptWindow,
  type ConversationRun,
  type ConversationRunEvent,
} from '@/lib/services/conversationService';
import {
  loadWorkbenchChatTranscript,
  trackWorkbenchRun,
  tracksWorkbenchRun,
  workbenchSessionForRuntime,
} from '@/lib/services/workbenchService';
import { api, tauriListen } from '@/lib/tauri';
import {
  agentRunPresentationInputs,
  runEventsToRunLog,
} from '@/lib/workroom/runEventPresentation';
import { approvalCard, getOrCreateSession } from '@/stores/agent/types';
import { useAgentStore, type AgentSession, type AgentStep } from '@/stores/agentStore';
import { useGeneralChatStore } from '@/stores/generalChatStore';
import { useSessionStore } from '@/stores/sessionStore';
import {
  useSurfaceSessionStore,
  workroomTurnKey,
  type WorkroomRunLane,
} from '@/stores/surfaceSessionStore';
import { useWorkroomRuntimeStore } from '@/stores/workroomRuntimeStore';
import { useWorkbenchTabsStore } from '@/stores/workbenchTabsStore';

const report = (error: unknown) => console.warn('Could not restore the live runs', error);

const agentSession = (sessionId: string): AgentSession | undefined =>
  useAgentStore.getState().sessions[sessionId];

function patchSession(
  sessionId: string,
  patch: (session: AgentSession) => Partial<AgentSession>
): void {
  useAgentStore.setState(({ sessions }) => {
    const session = getOrCreateSession(sessions, sessionId);
    return { sessions: { ...sessions, [sessionId]: { ...session, ...patch(session) } } };
  });
}

/** The page heard how this run ended. */
function endHeard(session: AgentSession): boolean {
  return session.steps.some(
    (step) => step.type === 'response' || step.type === 'error' || step.type === 'run_stopped'
  );
}

/** Each session's newest run, with whichever card waits: a stopped run can
 *  outlive its Stop while a newer one holds its session. */
function bySession(runs: LiveRun[]): Map<string, LiveRun> {
  const live = new Map<string, LiveRun>();
  for (const run of runs) {
    const older = live.get(run.sessionId);
    live.set(run.sessionId, {
      ...run,
      pendingApproval: run.pendingApproval ?? older?.pendingApproval ?? null,
    });
  }
  return live;
}

/** Make the page show the card the record holds, or none. */
function drawCard(run: LiveRun): void {
  const session = agentSession(run.sessionId);
  // Over, as far as the page knows. The record is about to say so too.
  if (!session?.isRunning) return;
  const card = run.pendingApproval;
  if ((session.pendingApproval?.requestId ?? null) === (card?.requestId ?? null)) return;
  patchSession(run.sessionId, () => ({ pendingApproval: card ? approvalCard(card) : null }));
}

/** Mark a run this page never started as live, which is all its surface needs
 *  to show it working, to stop it and to answer its card. */
function markLive(run: LiveRun): void {
  const card = run.pendingApproval ? approvalCard(run.pendingApproval) : null;
  // The step the page would have heard last. The status line reads it.
  const heardLast: AgentStep = card
    ? {
        type: 'approval_needed',
        toolName: card.toolName,
        toolInput: card.toolInput,
        timestamp: Date.now(),
      }
    : { type: 'turn_start', timestamp: Date.now() };
  patchSession(run.sessionId, (session) => ({
    // An end can overtake the answer that still names the run.
    isRunning: !endHeard(session),
    steps: session.steps.length > 0 ? session.steps : [heardLast],
  }));
}

/** The run's ledger row. The engine does not know it for Grounded Research,
 *  whose thread runs one at a time. */
function ledgerRunOf(run: LiveRun, runs: ConversationRun[]): ConversationRun | undefined {
  return runs.find((entry) => (run.threadId ? entry.id === run.runId : entry.status === 'running'));
}

const threadOf = (run: LiveRun): string => run.threadId ?? run.sessionId;

/** The saved trace up to where the page started to listen. */
function activityBefore(
  events: ConversationRunEvent[],
  lane: WorkroomRunLane,
  steps: AgentStep[]
): WorkroomRunLane['restoredActivity'] {
  const since = steps[0]?.timestamp ?? Date.now();
  const earlier = events.filter((event) => Date.parse(event.startedAt) < since);
  // The card on screen stands for the request that still waits.
  if (
    steps[0]?.type === 'approval_needed' &&
    earlier.at(-1)?.eventType === 'approval_requested'
  ) {
    earlier.pop();
  }
  return earlier.length > 0 ? runEventsToRunLog(earlier, lane, 'running')?.events : undefined;
}

/** Give the run back its place: the thread's transcript, its status turn, and
 *  the lane or document that finishes it. `wanted` is asked after each wait,
 *  because the run goes on meanwhile. */
async function drawRun(run: LiveRun, wanted: () => boolean): Promise<void> {
  const threadId = threadOf(run);
  const ledgerRun = ledgerRunOf(run, await listThreadRuns(threadId));
  const startedAt = Date.parse(ledgerRun?.startedAt ?? '') || run.startedAt;
  if (run.surface === 'chat') {
    // The Chat window reads its own transcript. Over: nothing to show.
    if (!ledgerRun || !wanted() || !agentSession(run.sessionId)?.isRunning) return;
    useGeneralChatStore.getState().setActiveRun(threadId, {
      runId: ledgerRun.id,
      startedAt,
      providerType: ledgerRun.provider ?? '',
      model: ledgerRun.model ?? '',
    });
    return;
  }

  const trace = ledgerRun ? loadRunTrace({ runId: ledgerRun.id }).catch(() => []) : [];
  const threadKey =
    run.surface === 'workbench' ? `workmate:${threadId}` : workroomTurnKey(null, run.sessionId);
  // Before the running turn: a thread that has one does not load its history.
  let artifact: Awaited<ReturnType<typeof workbenchSessionForRuntime>>;
  if (run.surface === 'workbench') {
    artifact = await workbenchSessionForRuntime(run.sessionId);
    if (!artifact) return;
    const history = await loadWorkbenchChatTranscript(threadId, threadKey);
    if (!wanted()) return;
    useSurfaceSessionStore.getState().hydrateThreadTurns(threadKey, history.turns, {
      keepArtifactsForRuns: history.unresolvedArtifactRuns,
    });
  } else {
    const sessions = useSessionStore.getState();
    if (!sessions.getSession(run.sessionId)) await sessions.fetchSessions();
    if (!useSessionStore.getState().getSession(run.sessionId)) return;
    const history = await loadTranscriptWindow({ threadId, threadKey });
    if (!wanted()) return;
    const surface = useSurfaceSessionStore.getState();
    surface.hydrateThreadTurns(threadKey, history.turns, {
      keepArtifactsForRuns: history.unresolvedArtifactRuns,
    });
    surface.setThreadHistory(threadKey, { ...history.window, loadingOlder: false });
  }

  const lane: WorkroomRunLane = {
    sessionId: run.sessionId,
    threadKey,
    label: '',
    startedAt,
    runMode: run.mode === 'chat' ? undefined : run.mode,
    providerType: ledgerRun?.provider ?? undefined,
    model: ledgerRun?.model ?? undefined,
    ledgerRunId: ledgerRun?.id,
    ledgerUserMessageId: ledgerRun?.userMessageId,
  };
  const events = await trace;
  const session = agentSession(run.sessionId);
  if (!session || !wanted()) return;
  lane.restoredActivity = activityBefore(events, lane, session.steps);
  const presentation = presentAgentRun({
    session: agentRunPresentationInputs(session),
    lane,
    status: 'running',
  });
  lane.statusTurnId = useSurfaceSessionStore.getState().appendTurn({
    // The id its finished turn has when the ledger rebuilds it.
    id: `run:${ledgerRun?.id ?? run.runId}`,
    runId: ledgerRun?.id,
    role: 'system',
    content: presentation.content,
    status: 'running',
    runLog: presentation.runLog,
    threadKey,
  });
  if (artifact) trackWorkbenchRun({ session: artifact, threadKey, lane });
  else useWorkroomRuntimeStore.getState().addLane(lane);
  // It ended while this read: whoever finishes runs looks again.
  if (!session.isRunning) patchSession(run.sessionId, () => ({}));
}

/** The record dropped the run and the page never heard its end, so it was
 *  told while nothing listened. Say it again from the ledger. */
async function endFromLedger(run: LiveRun, wanted: () => boolean): Promise<void> {
  const threadId = threadOf(run);
  const ended = run.threadId ? ledgerRunOf(run, await listThreadRuns(threadId)) : undefined;
  let step: AgentStep;
  if (ended?.status === 'complete') {
    const messages = await loadThreadTranscript({ threadId, limit: 20 });
    const answer = messages.find((message) => message.id === ended.assistantMessageId);
    step = {
      type: 'response',
      content: answer?.content ?? '',
      assistantMessageId: answer?.id,
      timestamp: Date.now(),
    };
  } else if (ended?.errorCode === 'user_stop') {
    step = {
      type: 'run_stopped',
      reason: 'user_stop',
      content: 'Run stopped by user.',
      timestamp: Date.now(),
    };
  } else {
    step = {
      type: 'error',
      content: ended?.errorMessage ?? 'The run ended while GlassWork reloaded its window.',
      errorCode: ended?.errorCode,
      timestamp: Date.now(),
    };
  }
  const session = agentSession(run.sessionId);
  if (!wanted() || !session?.isRunning) return;
  patchSession(run.sessionId, ({ steps }) => ({
    isRunning: false,
    pendingApproval: null,
    steps: [...steps, step],
  }));
  if (run.surface === 'chat') useGeneralChatStore.getState().clearActiveRun(threadId);
}

/** Follow the engine's record for as long as the page lives. Called after the
 *  listeners that carry and finish runs; returns a cleanup function. */
export function initLiveRuns({ observeOnly = false } = {}): () => void {
  let disposed = false;
  let reading = false;
  /** The newest change announced, and the newest one drawn. */
  let announced = 0;
  let drawn = -1;
  /** Runs that were live before this page was. */
  const restored = new Map<string, LiveRun>();
  const observed = new Set<string>();

  // This page may start another run on the session meanwhile.
  const wanted = (run: LiveRun) => (): boolean => {
    const session = agentSession(run.sessionId);
    if (disposed || !session || session.runtimeGeneration) return false;
    return session.isRunning || endHeard(session);
  };

  const draw = (runs: LiveRun[]) => {
    const live = bySession(runs);
    if (drawn < 0 && !observeOnly) {
      for (const run of live.values()) {
        const session = agentSession(run.sessionId);
        if (session?.isRunning || session?.runtimeGeneration) continue;
        markLive(run);
        restored.set(run.runId, run);
        drawRun(run, wanted(run)).catch(report);
      }
    }
    // A second window may start a run on a shared thread. Reflect busy
    // state and approvals there, leaving completion with the launch window.
    if (observeOnly || useWorkbenchTabsStore.getState().detached.size) {
      for (const run of live.values()) {
        if (observed.has(run.runId)) continue;
        observed.add(run.runId);
        const session = agentSession(run.sessionId);
        if (session?.isRunning || restored.has(run.runId)) continue;
        if (session?.steps.some((step) => step.timestamp >= run.startedAt &&
          (step.type === 'response' || step.type === 'error' || step.type === 'run_stopped'))) continue;
        patchSession(run.sessionId, () => ({ isRunning: true, runtimeGeneration: undefined }));
      }
      for (const id of observed) {
        if (!runs.some((run) => run.runId === id)) observed.delete(id);
      }
    }
    live.forEach(drawCard);
    for (const run of restored.values()) {
      if (runs.some(({ runId }) => runId === run.runId)) continue;
      restored.delete(run.runId);
      if (wanted(run)() && agentSession(run.sessionId)?.isRunning) {
        endFromLedger(run, wanted(run)).catch(report);
      }
    }
  };

  const read = async (): Promise<void> => {
    if (reading) return;
    reading = true;
    try {
      while (!disposed && drawn < announced) {
        const { number, runs } = await api.agentLiveRuns();
        // Taken before a change already announced, so it may lack a card the
        // page has, or hold one that is gone: read again.
        if (disposed || number < announced) continue;
        draw(runs);
        drawn = number;
      }
    } catch (error) {
      report(error);
    } finally {
      reading = false;
    }
  };

  const listening = tauriListen<{ number: number }>('agent:live_runs_changed', ({ number }) => {
    if (number <= drawn) return;
    announced = Math.max(announced, number);
    void read();
  });
  // Listen first, so that no change falls between the two.
  void listening.then(read).catch(report);
  return () => {
    disposed = true;
    void listening.then((unlisten) => unlisten());
  };
}

/** The closing editor may have launched a run which main only observed.
 * Rebuild its status and completion handler from the host after it closes. */
export async function resumeWorkbenchRun(runtimeId: string) {
  const current = agentSession(runtimeId);
  if (!current?.isRunning || current.runtimeGeneration || tracksWorkbenchRun(runtimeId)) return;
  const { runs } = await api.agentLiveRuns();
  const run = runs.find((entry) => entry.sessionId === runtimeId);
  if (run) await drawRun(run, () => agentSession(runtimeId)?.isRunning === true);
}
