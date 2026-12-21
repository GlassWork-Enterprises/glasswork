import type { AgentSession } from '@/stores/agentStore';

/**
 * Which agent-runtime session, if any, is currently running a given ledger
 * thread.
 *
 * A thread and the loop executing it are different things. The Workroom
 * runs a thread under the thread's own id; the Workbench dock runs one
 * under `workmate-run:<threadId>`; Chat under `chat:<threadId>`. Now that a
 * dock can adopt a Workroom thread, "is this conversation busy?" has to be
 * answered across all three — a composer that only checks its own runtime
 * id would start a second run on a thread another surface is already
 * driving, and steer/stop/approval would talk to a loop that is not there.
 *
 * The prefixes are the ones `workbenchAgentSessionId` and
 * `generalChatAgentSessionId` build; `threadRuntime.test.ts` pins that they
 * agree, so this module stays free of those services' import graphs.
 */
export const WORKBENCH_RUNTIME_PREFIX = 'workmate-run:';
export const CHAT_RUNTIME_PREFIX = 'general-chat:';

/** Every prefix that marks an id as a RUNTIME channel rather than a session. */
const RUNTIME_PREFIXES = [WORKBENCH_RUNTIME_PREFIX, CHAT_RUNTIME_PREFIX] as const;

export function runtimeIdsForThread(threadId: string): string[] {
  return [threadId, `${WORKBENCH_RUNTIME_PREFIX}${threadId}`, `${CHAT_RUNTIME_PREFIX}${threadId}`];
}

/**
 * Is this id an agent runtime channel rather than a user session?
 *
 * The Workroom sidebar has to exclude these, and it used to do it by inlining
 * the prefixes as string literals — twice, in two filters in one file — while
 * this module held them as constants and `generalChatService` declared a third
 * copy. Callers should ask the question, not know the answer: a fourth surface
 * with its own runtime prefix now needs one edit here instead of five
 * scattered ones.
 */
export function isRuntimeSessionId(id: string): boolean {
  return RUNTIME_PREFIXES.some((prefix) => id.startsWith(prefix));
}

export function liveRuntimeIdForThread(
  threadId: string | null | undefined,
  sessions: Record<string, Pick<AgentSession, 'isRunning'> | undefined>
): string | null {
  if (!threadId) return null;
  for (const runtimeId of runtimeIdsForThread(threadId)) {
    if (sessions[runtimeId]?.isRunning) return runtimeId;
  }
  return null;
}

/**
 * An agent run's terminal failure, carrying the backend's machine-readable
 * reason alongside the human-readable message.
 *
 * `agent:error` now ships `errorCode` from `RunOutcome::error_code`, which
 * exists so nobody has to recognise a cancellation by its prose. Four
 * surfaces used to do exactly that — `/stopped by user/i` against a sentence
 * produced in one Rust function — so rewording that sentence silently
 * reclassified every user stop as a failure, with no test failing anywhere.
 */
export class AgentRunError extends Error {
  readonly errorCode: string | null;

  constructor(message: string, errorCode: string | null) {
    super(message);
    this.name = 'AgentRunError';
    this.errorCode = errorCode;
  }
}

/** Did this run end because the user pressed Stop? */
export function isUserStopError(error: unknown): boolean {
  return error instanceof AgentRunError && error.errorCode === 'user_stop';
}

/** The message `start_run` returns when the thread is already running. */
export const RUN_IN_FLIGHT_ERROR = 'run_in_flight';

export function isRunInFlightError(error: unknown): boolean {
  return String(error instanceof Error ? error.message : error).startsWith(RUN_IN_FLIGHT_ERROR);
}
