import { useCallback, useEffect, useRef } from 'react';

import type { AgentRuntimeQueueMode } from '@/lib/ipc/agent';
import { api, tauriListen } from '@/lib/tauri';
import { showError } from '@/lib/toast';
import { useAgentStore } from '@/stores/agentStore';
import {
  useWorkroomRuntimeStore,
  type WorkroomQueuedMessage,
} from '@/stores/workroomRuntimeStore';

/** Stable empty array: a fresh literal would re-render every subscriber. */
const EMPTY_CHIPS: WorkroomQueuedMessage[] = [];

/** Keep the pending prompt visible until the backend acknowledges removal.
 *  A transport failure means it may still execute and must stay withdrawable. */
export async function withdrawQueuedMessage(
  threadKey: string,
  runtimeId: string | null,
  chip: WorkroomQueuedMessage,
): Promise<void> {
  if (runtimeId) await api.agentRuntimeQueueRemove(runtimeId, chip.mode, chip.text);
  useWorkroomRuntimeStore.getState().removeQueuedMessage(threadKey, chip.id);
}

/** Clear the thread's chips and return their text, oldest first. */
export function takeQueuedText(threadKey: string): string[] {
  const state = useWorkroomRuntimeStore.getState();
  const pending = state.queuedMessages[threadKey] ?? [];
  if (pending.length === 0) return [];
  state.clearQueuedMessages(threadKey);
  return pending.map((chip) => chip.text);
}

/** The draft with undelivered queue text put back in front of it: the
 *  queued messages were typed first, and nothing typed since is lost. */
export function draftWithReturnedText(returned: string[], draft: string): string {
  return [...returned, draft].filter((text) => text.trim().length > 0).join('\n');
}

/**
 * What happened to a draft submitted while a run was in flight.
 *
 * `no-active-run` is not a failure: the run ended between render and enqueue,
 * so the caller must start a fresh run instead of feeding a queue that will
 * never drain. `failed` has already been reported to the user.
 */
export type RunQueueOutcome = 'queued' | 'no-active-run' | 'failed';

export interface RunQueueOptions {
  /** Composer scope the chips belong to. */
  threadKey: string;
  /**
   * Agent session whose loop drains the queue, or null when nothing on this
   * thread is running. Each surface resolves this differently: the Workroom
   * from its lanes, Workbench and Chat from their single agent session.
   */
  laneSessionId: string | null;
  /**
   * Called when the backend reports a queued message entering the run, for
   * surfaces that project it into their own transcript. The Workroom passes
   * nothing — `useWorkroomAgentLifecycle` already owns that projection.
   */
  onDrained?: (message: { prompt: string; mode: AgentRuntimeQueueMode }) => void;
  /**
   * Receives the text of queued messages no run will take, oldest first:
   * found on the thread once nothing is live on it. The backend drops a
   * run's queue when the run ends, so this text exists nowhere else.
   */
  onUndelivered: (texts: string[]) => void;
}

export interface RunQueue {
  /** Messages waiting to enter the run, oldest first. */
  chips: WorkroomQueuedMessage[];
  /** Hand a draft to the running loop. */
  enqueue: (text: string, mode: AgentRuntimeQueueMode) => Promise<RunQueueOutcome>;
  /** Promote a queued message so it lands at the next tool-call boundary. */
  steerChip: (chip: WorkroomQueuedMessage) => Promise<void>;
  /** Interrupt the model turn in flight so the waiting steers land now. */
  steerNow: () => Promise<void>;
  /** Withdraw a queued message before the loop drains it. */
  deleteChip: (chip: WorkroomQueuedMessage) => Promise<void>;
  /** Clear the queue and return the undelivered text, newest last. */
  takeAll: () => string[];
}

/**
 * Composer-side half of the agent runtime queue.
 *
 * The Rust loop already accepts `steer` and `follow_up` messages and drains
 * them at its turn and tool-batch seams; this hook owns the chips that stand
 * in for them until they land, so every surface with a composer behaves the
 * same way instead of the Workroom being the only one that can take input
 * mid-run.
 *
 * A chip stands for a message the backend holds for one run, and the
 * backend drops that queue when the run ends on any path — answer, failure
 * or Stop. The drain event removes a chip the loop took, so a chip still
 * here once nothing is live never reached the loop: its text goes back to
 * the composer rather than vanishing (or surfacing in a later run).
 */
export function useRunQueue({
  threadKey,
  laneSessionId,
  onDrained,
  onUndelivered,
}: RunQueueOptions): RunQueue {
  const queueAgentMessage = useAgentStore((state) => state.queueAgentMessage);
  const chips = useWorkroomRuntimeStore(
    (state) => state.queuedMessages[threadKey]
  ) ?? EMPTY_CHIPS;
  // Held in a ref so a surface can pass an inline projection without the
  // drain listener tearing down and re-subscribing on every render.
  const onDrainedRef = useRef(onDrained);
  onDrainedRef.current = onDrained;
  const onUndeliveredRef = useRef(onUndelivered);
  onUndeliveredRef.current = onUndelivered;

  // The application-lifetime listener (`initWorkroomRunListeners`) removes
  // the chip, on every surface and with no composer mounted. Removing it
  // here too would consume two identical queued prompts for one backend
  // event; this listener only projects the message.
  useEffect(() => {
    if (!laneSessionId) return;
    let disposed = false;
    const unlisten = tauriListen<{
      sessionId: string;
      mode: AgentRuntimeQueueMode;
      prompt: string;
    }>('agent:queued_message', (payload) => {
      if (disposed || payload.sessionId !== laneSessionId) return;
      onDrainedRef.current?.({ prompt: payload.prompt, mode: payload.mode });
    });
    return () => {
      disposed = true;
      void unlisten.then((stop) => stop());
    };
  }, [laneSessionId]);

  // Nothing is live on this thread: the run ended (done, failed, or
  // stopped), possibly while this composer was not mounted. Every surface
  // learns it here, without re-deriving terminal events, and hands the
  // undelivered text back.
  useEffect(() => {
    if (laneSessionId) return;
    const undelivered = takeQueuedText(threadKey);
    if (undelivered.length > 0) onUndeliveredRef.current(undelivered);
  }, [laneSessionId, threadKey]);

  const enqueue = useCallback(
    async (text: string, mode: AgentRuntimeQueueMode): Promise<RunQueueOutcome> => {
      if (!laneSessionId) return 'no-active-run';
      // The loop can consume the message before its IPC reply reaches us.
      // Install the chip first so the drain event can always remove it.
      const runtime = useWorkroomRuntimeStore.getState();
      const chipId = runtime.addQueuedMessage(threadKey, { text, mode, runtimeId: laneSessionId });
      try {
        await queueAgentMessage(laneSessionId, mode, text);
      } catch (error) {
        runtime.removeQueuedMessage(threadKey, chipId);
        // "No active agent": a terminal event beat the durable projection
        // that removes the lane, so the run is already over.
        if (String(error).includes('No active agent')) return 'no-active-run';
        showError(
          error instanceof Error ? error : new Error(String(error)),
          'Could not queue message'
        );
        return 'failed';
      }
      return 'queued';
    },
    [laneSessionId, queueAgentMessage, threadKey]
  );

  const steerChip = useCallback(
    async (chip: WorkroomQueuedMessage) => {
      if (!laneSessionId || chip.mode === 'steer') return;
      try {
        const removed = await api.agentRuntimeQueueRemove(laneSessionId, chip.mode, chip.text);
        // Already drained; the queued-message listener clears the chip.
        if (!removed) return;
        useWorkroomRuntimeStore.getState().setQueuedMessageMode(threadKey, chip.id, 'steer');
        await queueAgentMessage(laneSessionId, 'steer', chip.text);
      } catch (error) {
        showError(
          error instanceof Error ? error : new Error(String(error)),
          'Could not steer queued message'
        );
      }
    },
    [laneSessionId, queueAgentMessage, threadKey]
  );

  const steerNow = useCallback(async () => {
    if (!laneSessionId) return;
    try {
      // False: the loop already took the steers (or the run ended); the
      // drain or undelivered paths settle the chips.
      await api.agentRuntimeSteerNow(laneSessionId);
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Could not send message now');
    }
  }, [laneSessionId]);

  const deleteChip = useCallback(
    async (chip: WorkroomQueuedMessage) => {
      try {
        await withdrawQueuedMessage(threadKey, laneSessionId, chip);
      } catch (error) {
        showError(error instanceof Error ? error : new Error(String(error)), 'Could not withdraw queued message');
      }
    },
    [laneSessionId, threadKey]
  );

  const takeAll = useCallback((): string[] => takeQueuedText(threadKey), [threadKey]);

  return { chips, enqueue, steerChip, steerNow, deleteChip, takeAll };
}
