import type { CriticVerdict } from '@/lib/ipc/agent';
/**
 * Tauri event listeners for the agent runtime. Each listener appends a
 * step to the active session, or updates session state for trace /
 * plan-candidate / done / error events. Returns an unlisten fn.
 *
 * Extracted from agentStore.ts (Block 6c) so the listener layer can
 * grow without overwhelming the public store API in the same file.
 */
import type { UnlistenFn } from '@tauri-apps/api/event';import { tauriListen } from '@/lib/tauri';
import { useNavigationStore } from '../navigationStore';
import { getOrCreateSession, type TodoItem, type ServiceUsage } from './types';
import type { SetState } from './lifecycle';

/** Full-retention ceiling (tail-kept), matching the backend's durable cap:
 *  reasoning is displayed complete behind a collapsed row, so this only
 *  bounds a pathological stream, not normal thinking. */
export const MAX_STREAMING_REASONING_CHARS = 200_000;

/** Archives the finished turn's reasoning so its Thinking row stays
 *  expandable for the rest of the run. */
function archiveTurnReasoning(
  session: ReturnType<typeof getOrCreateSession>,
): { iteration: number; text: string }[] {
  const text = session.streamingReasoning.trim();
  if (!text || session.streamingReasoningIteration == null) return session.turnReasoning;
  return [
    ...session.turnReasoning.filter(
      (entry) => entry.iteration !== session.streamingReasoningIteration
    ),
    { iteration: session.streamingReasoningIteration, text },
  ];
}

export function installAgentEventListeners(set: SetState): () => void {
  const unlistens: Promise<UnlistenFn>[] = [];

  unlistens.push(
    tauriListen<{ sessionId: string; iteration: number }>('agent:turn_start', (payload) => {
      set((state) => {
        const session = getOrCreateSession(state.sessions, payload.sessionId);
        // Streamed reasoning belongs to one model turn. It stays live
        // while that turn's tools run; when the next turn starts it is
        // archived (not discarded) so its row stays expandable.
        const staleReasoning =
          session.streamingReasoningIteration != null &&
          session.streamingReasoningIteration !== payload.iteration;
        return {
          sessions: {
            ...state.sessions,
            [payload.sessionId]: {
              ...session,
              streamingReasoning: staleReasoning ? '' : session.streamingReasoning,
              streamingReasoningIteration: staleReasoning
                ? null
                : session.streamingReasoningIteration,
              turnReasoning: staleReasoning
                ? archiveTurnReasoning(session)
                : session.turnReasoning,
              steps: [
                ...session.steps,
                {
                  type: 'turn_start',
                  iteration: payload.iteration,
                  timestamp: Date.now(),
                },
              ],
            },
          },
        };
      });
    })
  );

  unlistens.push(
    tauriListen<{ sessionId: string }>('agent:thinking', (payload) => {
      set((state) => {
        const session = getOrCreateSession(state.sessions, payload.sessionId);
        return {
          sessions: {
            ...state.sessions,
            [payload.sessionId]: {
              ...session,
              steps: [...session.steps, { type: 'thinking', timestamp: Date.now() }],
            },
          },
        };
      });
    })
  );

  // Streamed answer preview: accumulate deltas per model turn. A delta from
  // a later iteration replaces the previous turn's text; a tool call on the
  // same turn (below) clears it — that text was prose before tools, not an
  // answer.
  unlistens.push(
    tauriListen<{ sessionId: string; iteration: number; delta: string }>(
      'agent:answer_delta',
      (payload) => {
        set((state) => {
          const session = getOrCreateSession(state.sessions, payload.sessionId);
          const sameTurn = session.streamingAnswerIteration === payload.iteration;
          return {
            sessions: {
              ...state.sessions,
              [payload.sessionId]: {
                ...session,
                streamingAnswer: sameTurn
                  ? session.streamingAnswer + payload.delta
                  : payload.delta,
                streamingAnswerIteration: payload.iteration,
              },
            },
          };
        });
      }
    )
  );

  // Streamed reasoning preview: mirrors the answer stream above, but the
  // text renders inside the run log's Thinking row instead of the answer
  // area. A delta from a later iteration replaces the previous turn's text.
  unlistens.push(
    tauriListen<{ sessionId: string; iteration: number; delta: string }>(
      'agent:reasoning_delta',
      (payload) => {
        set((state) => {
          const session = getOrCreateSession(state.sessions, payload.sessionId);
          const sameTurn = session.streamingReasoningIteration === payload.iteration;
          // A delta from a new turn archives the finished turn's full text
          // before starting the fresh buffer.
          const turnReasoning = sameTurn
            ? session.turnReasoning
            : archiveTurnReasoning(session);
          const combined = sameTurn
            ? session.streamingReasoning + payload.delta
            : payload.delta;
          return {
            sessions: {
              ...state.sessions,
              [payload.sessionId]: {
                ...session,
                streamingReasoning: combined.slice(-MAX_STREAMING_REASONING_CHARS),
                streamingReasoningIteration: payload.iteration,
                turnReasoning,
              },
            },
          };
        });
      }
    )
  );

  unlistens.push(
    tauriListen<{
      sessionId: string;
      phase: string;
      content: string;
      iteration: number;
    }>('agent:progress', (payload) => {
      set((state) => {
        const session = getOrCreateSession(state.sessions, payload.sessionId);
        return {
          sessions: {
            ...state.sessions,
            [payload.sessionId]: {
              ...session,
              steps: [
                ...session.steps,
                {
                  type: 'progress',
                  content: payload.content,
                  phase: payload.phase,
                  iteration: payload.iteration,
                  timestamp: Date.now(),
                },
              ],
            },
          },
        };
      });
    })
  );

  unlistens.push(
    tauriListen<{ sessionId: string; toolName: string; usage: ServiceUsage }>(
      'agent:service_usage', (payload) => {
        set((state) => {
          const session = getOrCreateSession(state.sessions, payload.sessionId);
          return {
            sessions: {
              ...state.sessions,
              [payload.sessionId]: {
                ...session,
                steps: [...session.steps, {
                  type: 'service_usage',
                  toolName: payload.toolName,
                  serviceUsage: payload.usage,
                  timestamp: Date.now(),
                }],
              },
            },
          };
        });
      }
    )
  );

  unlistens.push(
    tauriListen<{
      sessionId: string;
      fromProviderType: string;
      fromModel: string;
      toProviderType: string;
      toModel: string;
      reason: string;
    }>('agent:model_fallback', (payload) => {
      set((state) => {
        const session = getOrCreateSession(state.sessions, payload.sessionId);
        return {
          sessions: {
            ...state.sessions,
            [payload.sessionId]: {
              ...session,
              steps: [
                ...session.steps,
                {
                  type: 'model_fallback',
                  fromProviderType: payload.fromProviderType,
                  fromModel: payload.fromModel,
                  toProviderType: payload.toProviderType,
                  toModel: payload.toModel,
                  content: payload.reason,
                  timestamp: Date.now(),
                },
              ],
            },
          },
        };
      });
    })
  );

  unlistens.push(
    tauriListen<{
      sessionId: string;
      iteration: number;
      toolCallCount: number;
      modelDurationMs: number;
    }>(
      'agent:turn_end',
      (payload) => {
        set((state) => {
          const session = getOrCreateSession(state.sessions, payload.sessionId);
          return {
            sessions: {
              ...state.sessions,
              [payload.sessionId]: {
                ...session,
                steps: [
                  ...session.steps,
                  {
                    type: 'turn_end',
                    iteration: payload.iteration,
                    toolCallCount: payload.toolCallCount,
                    durationMs: payload.modelDurationMs,
                    timestamp: Date.now(),
                  },
                ],
              },
            },
          };
        });
      }
    )
  );

  unlistens.push(
    tauriListen<{ sessionId: string; toolName: string; toolInput: string }>(
      'agent:tool_call',
      (payload) => {
        set((state) => {
          const session = getOrCreateSession(state.sessions, payload.sessionId);
          return {
            sessions: {
              ...state.sessions,
              [payload.sessionId]: {
                ...session,
                // The turn wasn't a final answer — its streamed text was
                // prose before the tool call.
                streamingAnswer: '',
                streamingAnswerIteration: null,
                steps: [
                  ...session.steps,
                  {
                    type: 'tool_call',
                    toolName: payload.toolName,
                    toolInput: payload.toolInput,
                    timestamp: Date.now(),
                  },
                ],
              },
            },
          };
        });
      }
    )
  );

  unlistens.push(
    tauriListen<{
      sessionId: string;
      requestId: string;
      toolName: string;
      toolInput: unknown;
      reason: string;
    }>(
      'agent:approval_needed',
      (payload) => {
        // ApprovalNeededPayload sends serde_json::Value, unlike the string
        // inputs on tool_call/tool_execution_start. Normalize at the IPC
        // boundary so both the approval card and step log receive text.
        const toolInput = typeof payload.toolInput === 'string'
          ? payload.toolInput
          : JSON.stringify(payload.toolInput) ?? '';
        set((state) => {
          const session = getOrCreateSession(state.sessions, payload.sessionId);
          return {
            sessions: {
              ...state.sessions,
              [payload.sessionId]: {
                ...session,
                steps: [
                  ...session.steps,
                  {
                    type: 'approval_needed',
                    toolName: payload.toolName,
                    toolInput,
                    timestamp: Date.now(),
                  },
                ],
                pendingApproval: {
                  // Sent back with the decision so the backend can tell this
                  // answer from one meant for an earlier card.
                  requestId: payload.requestId,
                  toolName: payload.toolName,
                  toolInput,
                  reason: payload.reason,
                },
              },
            },
          };
        });
      }
    )
  );

  unlistens.push(
    tauriListen<{ sessionId: string; toolName: string; approved: boolean }>(
      'agent:approval_resolved',
      (payload) => {
        // The backend resolves an approval on its own when it times out or
        // lands with a Stop; the card must not outlive the wait it asked
        // about. Approvals are sequential, so this one is the pending card.
        set((state) => {
          const session = state.sessions[payload.sessionId];
          if (!session?.pendingApproval) return {};
          return {
            sessions: {
              ...state.sessions,
              [payload.sessionId]: { ...session, pendingApproval: null },
            },
          };
        });
      }
    )
  );

  unlistens.push(
    tauriListen<{ sessionId: string; toolName: string; toolInput: string }>(
      'agent:tool_execution_start',
      (payload) => {
        set((state) => {
          const session = getOrCreateSession(state.sessions, payload.sessionId);
          return {
            sessions: {
              ...state.sessions,
              [payload.sessionId]: {
                ...session,
                steps: [
                  ...session.steps,
                  {
                    type: 'tool_execution_start',
                    toolName: payload.toolName,
                    toolInput: payload.toolInput,
                    timestamp: Date.now(),
                  },
                ],
              },
            },
          };
        });
      }
    )
  );

  unlistens.push(
    tauriListen<{
      sessionId: string;
      toolName: string;
      result: string;
      activity?: Record<string, unknown>;
      isError: boolean;
      durationMs?: number;
    }>('agent:tool_execution_end', (payload) => {
      set((state) => {
        const session = getOrCreateSession(state.sessions, payload.sessionId);
        return {
          sessions: {
            ...state.sessions,
            [payload.sessionId]: {
              ...session,
              steps: [
                ...session.steps,
                {
                  type: 'tool_execution_end',
                  toolName: payload.toolName,
                  toolResult: payload.result,
                  activity: payload.activity,
                  isError: payload.isError,
                  durationMs: payload.durationMs,
                  timestamp: Date.now(),
                },
              ],
            },
          },
        };
      });
    })
  );

  unlistens.push(
    tauriListen<{
      sessionId: string;
      toolName: string;
      result: string;
      activity?: Record<string, unknown>;
      isError?: boolean; // Absent in legacy event payloads.
      executed?: boolean;
    }>(
      'agent:tool_result',
      (payload) => {
        set((state) => {
          const session = getOrCreateSession(state.sessions, payload.sessionId);
          return {
            sessions: {
              ...state.sessions,
              [payload.sessionId]: {
                ...session,
                steps: [
                  ...session.steps,
                  {
                    type: 'tool_result',
                    toolName: payload.toolName,
                    toolResult: payload.result,
                    activity: payload.activity,
                    isError: payload.isError,
                    executed: payload.executed,
                    timestamp: Date.now(),
                  },
                ],
              },
            },
          };
        });
      }
    )
  );

  unlistens.push(
    tauriListen<{
      sessionId: string;
      mode: 'steer' | 'follow_up';
      prompt: string;
    }>('agent:queued_message', (payload) => {
      set((state) => {
        const session = getOrCreateSession(state.sessions, payload.sessionId);
        return {
          sessions: {
            ...state.sessions,
            [payload.sessionId]: {
              ...session,
              steps: [
                ...session.steps,
                {
                  type: 'user_message',
                  content: payload.prompt,
                  queueMode: payload.mode,
                  timestamp: Date.now(),
                },
              ],
            },
          },
        };
      });
    })
  );

  unlistens.push(
    tauriListen<{ sessionId: string; reason: string; message: string }>(
      'agent:run_stopped',
      (payload) => {
        set((state) => {
          const session = getOrCreateSession(state.sessions, payload.sessionId);
          return {
            sessions: {
              ...state.sessions,
              [payload.sessionId]: {
                ...session,
                steps: [
                  ...session.steps,
                  {
                    type: 'run_stopped',
                    reason: payload.reason,
                    content: payload.message,
                    timestamp: Date.now(),
                  },
                ],
              },
            },
          };
        });
      }
    )
  );

  
  // Live todo list (Commit 6 of the SDK-ideas push). The agent calls
  // `todo_write` mid-run; the executor emits this event with the full
  // updated list. We replace wholesale — the tool's contract is
  // idempotent, so previous state isn't relevant.
  unlistens.push(
    tauriListen<{ sessionId: string; todos: TodoItem[] }>('agent:todos', (payload) => {
      set((state) => {
        const session = getOrCreateSession(state.sessions, payload.sessionId);
        return {
          sessions: {
            ...state.sessions,
            [payload.sessionId]: {
              ...session,
              todos: payload.todos,
            },
          },
        };
      });
    })
  );

  unlistens.push(
    tauriListen<{
      sessionId: string;
      content: string;
      verified?: boolean;
      finalVerdict?: CriticVerdict | null;
      assistantMessageId?: string | null;
    }>('agent:done', (payload) => {
      set((state) => {
        const session = getOrCreateSession(state.sessions, payload.sessionId);
        const responseContent = payload.content.trim();
        return {
          sessions: {
            ...state.sessions,
            [payload.sessionId]: {
              ...session,
              isRunning: false,
              pendingApproval: null,
              steps: [
                ...session.steps,
                responseContent
                  ? {
                      type: 'response',
                      content: responseContent,
                      verified: payload.verified,
                      finalVerdict: payload.finalVerdict ?? null,
                      assistantMessageId: payload.assistantMessageId ?? null,
                      timestamp: Date.now(),
                    }
                  : {
                      type: 'error',
                      content: 'Model returned an empty response.',
                      errorCode: 'empty_response',
                      timestamp: Date.now(),
                    },
              ],
            },
          },
        };
      });
      const nav = useNavigationStore.getState();
      const isActive = Object.values(nav.activeSessionId).includes(payload.sessionId);
      if (!isActive) {
        nav.markUnread(payload.sessionId);
      }
    })
  );

  unlistens.push(
    tauriListen<{ sessionId: string; error: string; errorCode?: string | null }>('agent:error', (payload) => {
      set((state) => {
        const session = getOrCreateSession(state.sessions, payload.sessionId);
        return {
          sessions: {
            ...state.sessions,
            [payload.sessionId]: {
              ...session,
              isRunning: false,
              pendingApproval: null,
              streamingAnswer: '',
              streamingAnswerIteration: null,
              streamingReasoning: '',
              streamingReasoningIteration: null,
              // A failed turn's reasoning is often the best clue to the
              // failure — archive it rather than discard it.
              turnReasoning: archiveTurnReasoning(session),
              steps: [
                ...session.steps,
                { type: 'error', content: payload.error, errorCode: payload.errorCode, timestamp: Date.now() },
              ],
            },
          },
        };
      });
      const nav = useNavigationStore.getState();
      const isActive = Object.values(nav.activeSessionId).includes(payload.sessionId);
      if (!isActive) {
        nav.markUnread(payload.sessionId);
      }
    })
  );

  return () => {
    for (const p of unlistens) {
      p.then((fn) => fn());
    }
  };
}
