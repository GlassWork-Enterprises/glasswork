import { useEffect } from 'react';

import { api, tauriListen } from '@/lib/tauri';
import type { AgentRuntimeQueueMode } from '@/lib/ipc/agent';
import {
  appendArtifactVersionTurn,
  finishStoppedRestoredResearch,
  handleWorkroomAgentDone,
  handleWorkroomAgentError,
  runLogsEqual,
  type WorkroomAgentCompletionDeps,
} from '@/lib/services/workroomRunService';
import { presentAgentRun } from '@/lib/runPresentation';
import {
  agentRunPresentationInputs,
  agentRunPresentationUnchanged,
  preserveContextActivity,
} from '@/lib/workroom/runEventPresentation';
import { useAgentStore } from '@/stores/agentStore';
import { useSessionStore } from '@/stores/sessionStore';
import { useSurfaceSessionStore, workroomTurnKey } from '@/stores/surfaceSessionStore';
import { useWorkroomRuntimeStore } from '@/stores/workroomRuntimeStore';

/** Runs belong to the application, including while their surface is hidden.
 *  Agent state supplies both live presentation and terminal reconciliation;
 *  the ledger remains the durable source after an application restart. */
export function initWorkroomRunListeners(): () => void {
  const surface = useSurfaceSessionStore.getState();
  const deps: WorkroomAgentCompletionDeps = {
    activeProjectId: null,
    appendTurn: surface.appendTurn,
    updateTurn: surface.updateTurn,
    updateRunCopy: surface.updateRunCopy,
    removeLane: useWorkroomRuntimeStore.getState().removeLane,
    // No catch: an empty list would let cleanup treat a copy it could not
    // read as one that holds no work.
    fetchRunCopyChangedFiles: (cwd, baseHead) => api.gitWorktreeRunCopyChangedFiles(cwd, baseHead),
    handledRunTurns: new Set(),
    cleanupRunCopy: (copy) => api.gitWorktreeCleanupRunCopy(copy.baseCwd, copy.path, copy.branch),
  };
  let disposed = false;
  const report = (error: unknown) => console.error('Could not project Workroom run', error);
  const reconcile = (
    state = useAgentStore.getState(),
    previous?: ReturnType<typeof useAgentStore.getState>,
  ) => {
    if (disposed) return;
    for (const lane of useWorkroomRuntimeStore.getState().activeLanes) {
      const agent = state.sessions[lane.sessionId];
      if (previous?.sessions[lane.sessionId] === agent) continue;
      if (!agent) continue;
      const previousAgent = previous?.sessions[lane.sessionId];
      // Answer token deltas leave every presentation input unchanged; the
      // presenter's module owns which fields those inputs are.
      const stillRunning = agent.isRunning && previousAgent?.isRunning;
      if (stillRunning && agentRunPresentationUnchanged(previousAgent, agent)) continue;
      // Both of the next two lookups used to run for EVERY lane on EVERY
      // agent-store update, before any branch decided whether anything had
      // changed. The `previous === agent` filter above cannot help the one
      // lane that matters: a streaming lane's session object is replaced on
      // every token, so a long thread streaming a long run paid a full
      // transcript scan plus a steps copy per event. The four branches split
      // cleanly on `isRunning`, so each side now computes only what it uses.
      if (!agent.isRunning) {
      // A finished lane's queue chips are NOT cleared here: they are text
      // the run never took, and the thread's composer hands it back to the
      // draft once nothing is live (`useRunQueue`), even if it mounts later.
      const steps = agent.steps.filter((step) => step.timestamp >= lane.startedAt);
      const last = steps.at(-1);
      if (last?.type === 'response') {
        void handleWorkroomAgentDone({ sessionId: lane.sessionId, content: last.content ?? '', assistantMessageId: last.assistantMessageId }, deps).catch(report);
      } else if (steps.some((step) => step.type === 'run_stopped' && step.reason === 'user_stop')) {
        // The backend can emit its cancellation error before Stop's IPC
        // acknowledgement. The typed stop remains the terminal outcome.
        const presentation = presentAgentRun({ session: agentRunPresentationInputs(agent), lane, status: 'done', stopped: true });
        if (lane.statusTurnId) surface.updateTurn(lane.statusTurnId, { content: presentation.content, status: 'done', runLog: presentation.runLog });
        deps.removeLane(lane.sessionId, lane.statusTurnId);
        // Files saved before the stop stay visible, as on every terminal path.
        const session = useSessionStore.getState().getSession(lane.sessionId);
        if (session) void appendArtifactVersionTurn(session, lane, deps).catch(report);
        // The lane is PRESENTATION. It renders the stop immediately, but it
        // does not record one: the backend finishes the ledger run from its
        // own typed `RunOutcome::StoppedByUser` (status `cancelled`, error
        // code `user_stop`). Writing it from here as well was a data-loss
        // race, not a backstop — `persist_run_terminal` is first-writer-wins,
        // so a Stop pressed just after the final model turn used to land
        // 'cancelled' BEFORE the backend persisted the answer, and the
        // finished answer was then discarded in silence. The engine keeps no
        // ledger run for Grounded Research, so that one is the page's to end.
        void finishStoppedRestoredResearch(lane).catch(report);
      } else if (last?.type === 'error') {
        void handleWorkroomAgentError({ sessionId: lane.sessionId, error: last.content ?? 'Run failed.', errorCode: last.errorCode }, deps).catch(report);
      }
      } else if (lane.statusTurnId) {
        // Reverse scan: a running status turn is the newest thing in the
        // transcript in every case that reaches here, so this is O(1) in
        // practice where `turns.find` was O(transcript) per token.
        const turns = useSurfaceSessionStore.getState().turns;
        let turn: (typeof turns)[number] | undefined;
        for (let index = turns.length - 1; index >= 0; index -= 1) {
          if (turns[index].id === lane.statusTurnId) {
            turn = turns[index];
            break;
          }
        }
        if (turn?.status === 'running') {
          const presentation = presentAgentRun({ session: agentRunPresentationInputs(agent), lane, status: 'running' });
          const runLog = preserveContextActivity(turn.runLog, presentation.runLog);
          if (turn.content !== presentation.content || !runLogsEqual(turn.runLog, runLog)) {
            surface.updateTurn(turn.id, { content: presentation.content, runLog });
          }
        }
      }
    }
  };
  const unsubscribe = useAgentStore.subscribe(reconcile);
  reconcile();
  const queued = tauriListen<{ sessionId: string; prompt: string; mode: AgentRuntimeQueueMode }>('agent:queued_message', (payload) => {
    if (disposed) return;
    const runtime = useWorkroomRuntimeStore.getState();
    const lane = runtime.activeLanes.find((entry) => entry.sessionId === payload.sessionId);
    if (!lane) {
      // A Workbench dock or Chat run: its composer may be unmounted, and a
      // chip left behind returns to the draft as text the run never took.
      for (const [threadKey, chips] of Object.entries(runtime.queuedMessages)) {
        const chip = chips.find((entry) => entry.runtimeId === payload.sessionId && entry.text === payload.prompt && entry.mode === payload.mode);
        if (chip) {
          runtime.removeQueuedMessage(threadKey, chip.id);
          break;
        }
      }
      return;
    }
    const threadKey = lane.threadKey ?? workroomTurnKey(null, payload.sessionId);
    const chip = (runtime.queuedMessages[threadKey] ?? []).find((entry) => entry.text === payload.prompt && entry.mode === payload.mode);
    if (chip) runtime.removeQueuedMessage(threadKey, chip.id);
    surface.appendTurn({ role: 'user', content: payload.prompt, threadKey });
    // The run keeps working on the message below it; left above, its live
    // activity scrolls out of view and the thread looks stuck.
    if (lane.statusTurnId) surface.moveTurnToEnd(lane.statusTurnId);
  });
  return () => {
    disposed = true;
    unsubscribe();
    void queued.then((unlisten) => unlisten());
  };
}

export function useWorkroomAgentLifecycle(): void {
  useEffect(() => initWorkroomRunListeners(), []);
}
