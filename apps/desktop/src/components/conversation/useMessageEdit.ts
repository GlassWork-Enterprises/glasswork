import { useCallback, useMemo } from 'react';

import { unfinishedRunEnding } from '@/lib/runPresentation';
import type { Attachment } from '@/lib/workroom/attachments';
import { restoreAttachments } from '@/lib/workroom/attachments';
import {
  useWorkroomRuntimeStore,
  type WorkroomPendingEdit,
} from '@/stores/workroomRuntimeStore';
import { useSurfaceSessionStore, type WorkroomTurn } from '@/stores/surfaceSessionStore';

export interface MessageEditOptions {
  /** Composer scope the edit belongs to. */
  threadKey: string;
  /** This thread's turns, oldest first. Omitted by a composer-only caller
   *  that needs `edit`/`cancel` but does not render the transcript — a
   *  surface split across two components mounts this hook in both. */
  turns?: WorkroomTurn[];
  /** A run is in flight. Steering handles mid-run corrections; editing is
   *  for a message whose run has stopped or finished. */
  running?: boolean;
  setComposerText: (text: string) => void;
  /** Surfaces with an attachment tray restore the originals through this. */
  setAttachments?: (attachments: Attachment[]) => void;
}

export interface MessageEdit {
  /** The edit the composer currently holds, if any. */
  edit: WorkroomPendingEdit | undefined;
  /** Turn the surface should offer an Edit control on, if any. */
  editableTurnId: string | undefined;
  /** That turn's run did not finish (failed, stopped, or cut off by an app
   *  quit): Edit is then how to retry, so the control shows without hover. */
  editProminent: boolean;
  /** Pull a sent message back into the composer. Resolves once the
   *  attachments are back too — from memory, or from the durable store
   *  after a restart. */
  begin: (turn: WorkroomTurn) => Promise<void>;
  /** Leave the original message alone and clear the composer. */
  cancel: () => void;
  /**
   * Claim the pending edit at submit time: drops the replaced turn and
   * everything under it from the transcript, clears the edit, and returns
   * the ledger id to send as `editOfMessageId` (null when not editing).
   */
  consume: () => string | null;
}

/**
 * The turn to offer Edit on — the newest user turn, while nothing runs —
 * and whether its run ended unfinished (failed, stopped or interrupted).
 */
export function editableUserTurn(
  turns: WorkroomTurn[] | undefined,
  running: boolean | undefined,
): { id: string; prominent: boolean } | undefined {
  if (running || !turns) return undefined;
  for (let index = turns.length - 1; index >= 0; index -= 1) {
    if (turns[index].role !== 'user') continue;
    return {
      id: turns[index].id,
      prominent: turns.slice(index + 1).some((turn) => unfinishedRunEnding(turn) !== null),
    };
  }
  return undefined;
}

/**
 * Composer-side half of editing a sent message.
 *
 * Only the newest user turn is editable, and only while nothing is running:
 * an older one would need the surface to re-project every turn beneath it,
 * and a live run already has steering for corrections. Re-sending replaces
 * the original on the ledger's active branch (see the `editOfMessageId`
 * contract in `conversation_append_user_message`), so the abandoned wording
 * stops reaching the next run's context while staying in history.
 */
export function useMessageEdit({
  threadKey,
  turns,
  running,
  setComposerText,
  setAttachments,
}: MessageEditOptions): MessageEdit {
  const edit = useWorkroomRuntimeStore((state) => state.pendingEdits[threadKey]);
  const beginEdit = useWorkroomRuntimeStore((state) => state.beginEdit);
  const clearEdit = useWorkroomRuntimeStore((state) => state.clearEdit);

  const editable = useMemo(() => editableUserTurn(turns, running), [running, turns]);

  const begin = useCallback(
    async (turn: WorkroomTurn) => {
      // Text first so the composer responds at once; the store read for
      // attachments (only after a restart) follows.
      setComposerText(turn.content);
      beginEdit(threadKey, { messageId: turn.id, attachmentsLost: 0 });
      const { attachments, lost } = await restoreAttachments(turn.id);
      setAttachments?.(attachments);
      beginEdit(threadKey, { messageId: turn.id, attachmentsLost: lost });
    },
    [beginEdit, setAttachments, setComposerText, threadKey]
  );

  const consume = useCallback((): string | null => {
    const pending = useWorkroomRuntimeStore.getState().pendingEdits[threadKey];
    if (!pending) return null;
    useSurfaceSessionStore.getState().pruneThreadTurnsFrom(threadKey, pending.messageId);
    clearEdit(threadKey);
    return pending.messageId;
  }, [clearEdit, threadKey]);

  const cancel = useCallback(() => {
    setComposerText('');
    setAttachments?.([]);
    clearEdit(threadKey);
  }, [clearEdit, setAttachments, setComposerText, threadKey]);

  return {
    edit,
    editableTurnId: editable?.id,
    editProminent: editable?.prominent ?? false,
    begin,
    cancel,
    consume,
  };
}
