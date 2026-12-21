import type { AgentSession } from '@/stores/agentStore';
import { liveRuntimeIdForThread } from '@/lib/services/threadRuntime';

export interface ThreadComposerRuntime {
  /** The runtime session currently running this thread, from any surface. */
  liveRuntimeId: string | null;
  /** The live runtime when it is NOT one this surface registered itself —
   *  a Workbench dock driving a Workroom thread, or the reverse. */
  foreignRuntimeId: string | null;
}

/**
 * Pure half of `useThreadComposer`: which loop, if any, the composer is
 * talking to.
 *
 * A surface's own runtimes win when one is running — the Workroom can run a
 * thread under a lane whose session id is not the thread id (run-on-copy),
 * and that lane, not the thread-wide lookup, is what its queue must reach.
 * Otherwise the thread-wide lookup finds a run another surface started.
 */
export function resolveThreadComposerRuntime(
  threadId: string | null | undefined,
  ownRuntimeIds: readonly string[],
  sessions: Record<string, Pick<AgentSession, 'isRunning'> | undefined>
): ThreadComposerRuntime {
  const ownLive = ownRuntimeIds.find((runtimeId) => sessions[runtimeId]?.isRunning) ?? null;
  const liveRuntimeId = ownLive ?? liveRuntimeIdForThread(threadId, sessions);
  const foreignRuntimeId =
    liveRuntimeId && !ownRuntimeIds.includes(liveRuntimeId) ? liveRuntimeId : null;
  return { liveRuntimeId, foreignRuntimeId };
}
