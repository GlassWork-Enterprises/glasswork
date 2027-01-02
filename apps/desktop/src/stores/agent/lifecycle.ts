/**
 * Lifecycle actions for the agent store (start/approve/stop). Each is a
 * thin wrapper around an `api.agent*` Tauri call plus a local zustand
 * mutation. Extracted so the listener wiring in `events.ts` can grow
 * independently.
 */
import type { AgentConfig, AgentRuntimeQueueMode } from '@/lib/ipc/agent';
import { api } from '@/lib/tauri';
import { cancelRunPreparation } from '@/lib/services/runPreparation';
import { AgentSession, getOrCreateSession } from './types';

export type AgentSessionsState = { sessions: Record<string, AgentSession> };
export type SetState = (
  partial:
    | Partial<AgentSessionsState>
    | ((state: AgentSessionsState) => Partial<AgentSessionsState>)
) => void;
export type GetState = () => AgentSessionsState;

/// Queue a run and return.
///
/// The backing `agent_start` command spawns the loop and returns
/// immediately, so this resolves when the run has STARTED, not when it has
/// finished. It was called `startAgent`, which read as synchronous, and a
/// caller that believed it awaited the loop reported every scheduled routine
/// as completed the instant it launched.
export function queueAgentRunAction(set: SetState) {
  const startRun = startRunAction(set);
  return async (sessionId: string, task: string, config: AgentConfig) => {
    const strippedTask = task.replace(
      /\n\n<terminal_context>[\s\S]*<\/terminal_context>$/,
      ''
    );
    const workroomRequest = strippedTask.match(/User request:\n([\s\S]*)$/);
    const workroomTask = workroomRequest?.[1] ?? strippedTask;
    const currentRequest = workroomTask.match(/Current request:\n([\s\S]*)$/);
    const displayTask = (currentRequest?.[1] ?? workroomTask)
      .replace(/\s*<attachments>[\s\S]*?<\/attachments>\s*/gi, '\n')
      .trim();
    await startRun(sessionId, displayTask, () => api.agentStart(sessionId, task, config));
  };
}

/** Show a run as live, then have the engine start it with `start`. In this
 *  order, because the run's first events can arrive before `start` answers. */
export function startRunAction(set: SetState) {
  return async <T>(
    sessionId: string,
    displayTask: string,
    start: () => Promise<T>
  ): Promise<T> => {
    const runtimeGeneration = crypto.randomUUID();
    set((state) => {
      const prevSteps = state.sessions[sessionId]?.steps ?? [];
      return {
        sessions: {
          ...state.sessions,
          [sessionId]: {
            runtimeGeneration,
            steps: [
              ...prevSteps,
              { type: 'user_message', content: displayTask, timestamp: Date.now() },
            ],
            isRunning: true,
            pendingApproval: null,
            planCandidates: [],
            planSelection: null,
            todos: [],
            streamingAnswer: '',
            streamingAnswerIteration: null,
            streamingReasoning: '',
            streamingReasoningIteration: null,
            turnReasoning: [],
          },
        },
      };
    });
    try {
      return await start();
    } catch (error) {
      // `isRunning: true` was written optimistically above. Without this
      // rollback a failed start left the session marked running forever and
      // the composer refused further input.
      set((state) => {
        const session = state.sessions[sessionId];
        if (!session || session.runtimeGeneration !== runtimeGeneration) return {};
        return {
          sessions: {
            ...state.sessions,
            [sessionId]: { ...session, isRunning: false },
          },
        };
      });
      throw error;
    }
  };
}

export function approveActionAction(set: SetState, get: GetState) {
  return async (
    sessionId: string,
    approved: boolean,
    editedInput: string | null = null
  ) => {
    // The decision must quote the card it answers. Without it the backend
    // took whatever arrived next, so a double click or a retried card
    // authorized the following tool call.
    const requestId = get().sessions[sessionId]?.pendingApproval?.requestId;
    if (!requestId) {
      throw new Error('No approval is awaiting a decision for this session.');
    }
    // Deliver first, clear after. Clearing pendingApproval optimistically
    // made a failed agent_approve (e.g. the run's approval channel is gone)
    // silently dismiss the banner while the backend loop kept waiting — the
    // run looked stuck and the user had nothing left to click. On failure
    // the pending approval stays armed so the banner survives for a retry;
    // the caller surfaces the thrown error.
    await api.agentApprove(sessionId, requestId, approved, editedInput);
    set((state) => {
      const session = getOrCreateSession(state.sessions, sessionId);
      // The next tool may ask before this IPC acknowledgement arrives.
      if (session.pendingApproval?.requestId !== requestId) return {};
      return {
        sessions: {
          ...state.sessions,
          [sessionId]: { ...session, pendingApproval: null },
        },
      };
    });
  };
}

export function stopAgentAction(set: SetState, get: GetState) {
  return async (sessionId: string) => {
    cancelRunPreparation(sessionId);
    const runtimeGeneration = get().sessions[sessionId]?.runtimeGeneration;
    await api.agentStop(sessionId);
    set((state) => {
      const session = state.sessions[sessionId];
      if (!session?.isRunning || session.runtimeGeneration !== runtimeGeneration) return {};
      return {
        sessions: {
          ...state.sessions,
          [sessionId]: {
            ...session,
            isRunning: false,
            pendingApproval: null,
            // Completion belongs to the app, so acknowledging Stop must
            // publish its outcome even when the initiating view is hidden.
            steps: [...session.steps, {
              type: 'run_stopped', reason: 'user_stop', content: 'Run stopped by user.', timestamp: Date.now(),
            }],
          },
        },
      };
    });
  };
}

export function queueAgentMessageAction(_set: SetState) {
  return async (
    sessionId: string,
    mode: AgentRuntimeQueueMode,
    prompt: string
  ) => {
    await api.agentRuntimeQueueMessage(sessionId, mode, prompt);
  };
}
