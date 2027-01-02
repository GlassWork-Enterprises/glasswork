import { useCallback, useRef } from 'react';

import type { Attachment } from '@/lib/workroom/attachments';
import { useAgentStore } from '@/stores/agentStore';
import type { WorkroomTurn } from '@/stores/surfaceSessionStore';
import { useWorkroomRuntimeStore, type WorkroomSavedMessage } from '@/stores/workroomRuntimeStore';
import type { ComposerSubmitOptions } from './ConversationComposer';
import { resolveThreadComposerRuntime } from './threadComposerRuntime';
import { useMessageEdit, type MessageEdit } from './useMessageEdit';
import { draftWithReturnedText } from './returnedText';
import { useRunQueue, type RunQueue } from './useRunQueue';

/** Stable empty array: a fresh literal would re-render every subscriber. */
const NONE_SAVED: WorkroomSavedMessage[] = [];

export interface ThreadComposerContext {
  edit: MessageEdit;
  liveRuntimeId: string | null;
}

export interface ThreadComposerOptions {
  /** Ledger thread the composer writes to; null before one exists. */
  threadId: string | null;
  /** Surface scope for turns, chips and the pending edit. */
  threadKey: string;
  /** This thread's turns, for the Edit affordance. A surface whose transcript
   *  lives in another component omits it and mounts `useMessageEdit` there. */
  turns?: WorkroomTurn[];
  draft: string;
  setDraft: (text: string) => void;
  setAttachments?: (attachments: Attachment[]) => void;
  /**
   * Runtime sessions this surface drives for the thread itself — the
   * Workroom's lanes, the dock's `workmate-run:<threadId>`. Anything else
   * found running the thread is a foreign run: still steered, stopped and
   * approved from here, but projected and finalized by the surface that
   * started it.
   */
  ownRuntimeIds?: readonly string[];
  /** Start a fresh run. Called only when nothing is live and the draft is
   *  non-empty — the queue has already declined the message. */
  start: (text: string, options: ComposerSubmitOptions, context: ThreadComposerContext) => Promise<void>;
  /** Halt the live runtime(s). The queue has already been handed back to
   *  the draft. */
  stop?: (runtimeIds: string[], context: ThreadComposerContext) => Promise<void>;
  /** A queued message just entered the run. Surfaces that project their own
   *  runs elsewhere (the Workroom's lifecycle hook) act only on `foreign`. */
  projectDrained?: (message: { prompt: string; runtimeId: string; foreign: boolean }) => void;
}

export interface ThreadComposer {
  liveRuntimeId: string | null;
  foreignRuntimeId: string | null;
  /** A loop is running this thread, from this surface or another. */
  running: boolean;
  queue: RunQueue;
  /** Messages queued before an update, waiting for the user. */
  saved: WorkroomSavedMessage[];
  /** Send one, as if typed. Only with an empty draft, which it replaces. */
  sendSaved: (message: WorkroomSavedMessage) => Promise<void>;
  removeSaved: (message: WorkroomSavedMessage) => void;
  edit: MessageEdit;
  /** Enter, the send button, or Alt/Option+Enter. Steers or queues while a
   *  run is live; starts one otherwise. */
  submit: (options?: ComposerSubmitOptions, overrideText?: string) => Promise<void>;
  /** Hand undelivered queue text back to the draft, then halt the run. */
  stop: () => Promise<void>;
}

/**
 * The composer's relationship to a thread, shared by every surface.
 *
 * Three composers used to carry the same block each: find the live run,
 * try the queue first, clear the draft on a queued message, start a run
 * otherwise, and on Stop return queued text before halting. They differed
 * only in identity — which thread, which runtime ids, which store holds the
 * draft — and every change to that block had to be made three times. The
 * identity is now the argument; the block is here once.
 *
 * Deliberately NOT owned here: transcript hydration, pagination and
 * terminal-event handling. Those are where the surfaces genuinely differ
 * (windowed history with lanes, a single artifact-bound run, a local-state
 * popup), and folding them in would mean changing behaviour, not sharing it.
 */
export function useThreadComposer({
  threadId,
  threadKey,
  turns,
  draft,
  setDraft,
  setAttachments,
  ownRuntimeIds = [],
  start,
  stop,
  projectDrained,
}: ThreadComposerOptions): ThreadComposer {
  // Selector returns a small object; zustand re-renders only when its
  // two strings change, not on every agent token.
  const runtime = useAgentStore(
    (state) => resolveThreadComposerRuntime(threadId, ownRuntimeIds, state.sessions),
    (previous, next) =>
      previous.liveRuntimeId === next.liveRuntimeId &&
      previous.foreignRuntimeId === next.foreignRuntimeId
  );
  const { liveRuntimeId, foreignRuntimeId } = runtime;
  const running = Boolean(liveRuntimeId);

  const edit = useMessageEdit({
    threadKey,
    turns,
    running,
    setComposerText: setDraft,
    setAttachments,
  });

  // The latest draft, including writes made here since the last render.
  const draftRef = useRef(draft);
  draftRef.current = draft;
  const writeDraft = useCallback(
    (text: string) => {
      draftRef.current = text;
      setDraft(text);
    },
    [setDraft]
  );
  // Queue text that never reached a run goes back in front of the draft.
  const returnToDraft = useCallback(
    (texts: string[]) => writeDraft(draftWithReturnedText(texts, draftRef.current)),
    [writeDraft]
  );

  const queue = useRunQueue({
    threadKey,
    laneSessionId: liveRuntimeId,
    onUndelivered: returnToDraft,
    onDrained: projectDrained
      ? ({ prompt }) =>
          projectDrained({
            prompt,
            runtimeId: liveRuntimeId ?? '',
            foreign: Boolean(foreignRuntimeId),
          })
      : undefined,
  });

  const submit = useCallback(
    async (options: ComposerSubmitOptions = { deferred: false }, overrideText?: string) => {
      const text = (overrideText ?? draft).trim();
      if (!text) return;
      // Typing mid-run almost always means "not like that" rather than "also
      // do this later", so Enter steers: the loop takes the message at its
      // next tool-call boundary. Alt/Option+Enter defers it instead.
      //
      // Mid-run the text leaves the draft as its chip appears, so it is in
      // exactly one place: a reply that arrives after the run ended and its
      // chips came back to the draft must not clear them again.
      if (liveRuntimeId) writeDraft('');
      const outcome = await queue.enqueue(text, options.deferred ? 'follow_up' : 'steer');
      if (outcome === 'queued') return;
      // 'failed' is already surfaced; the text goes back to the draft.
      if (outcome === 'failed') {
        returnToDraft([text]);
        return;
      }
      // Only a run that has genuinely ended (or never started) falls
      // through to starting one.
      await start(text, options, { edit, liveRuntimeId });
    },
    [draft, edit, liveRuntimeId, queue, returnToDraft, start, writeDraft]
  );

  const saved = useWorkroomRuntimeStore((state) => state.savedMessages[threadKey]) ?? NONE_SAVED;
  const removeSaved = useCallback(
    (message: WorkroomSavedMessage) =>
      useWorkroomRuntimeStore.getState().removeSavedMessage(threadKey, message.id),
    [threadKey]
  );
  const sendSaved = useCallback(
    async (message: WorkroomSavedMessage) => {
      if (draftRef.current.trim()) return;
      // Through the draft, so a send that does not go out leaves the text
      // there, as it does for a typed one.
      writeDraft(message.text);
      removeSaved(message);
      await submit({ deferred: false }, message.text);
    },
    [removeSaved, submit, writeDraft]
  );

  const stopRun = useCallback(async () => {
    // Stop drops the backend queue; hand undelivered text back to the draft.
    const dropped = queue.takeAll();
    if (dropped.length > 0) returnToDraft(dropped);
    if (!stop) return;
    const targets = liveRuntimeId ? [liveRuntimeId] : [];
    await stop(targets, { edit, liveRuntimeId });
  }, [edit, liveRuntimeId, queue, returnToDraft, stop]);

  return { liveRuntimeId, foreignRuntimeId, running, queue, saved, sendSaved, removeSaved, edit, submit, stop: stopRun };
}
