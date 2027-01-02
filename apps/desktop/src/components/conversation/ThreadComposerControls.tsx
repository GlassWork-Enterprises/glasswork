import { continueComposerNumberedList } from './composerNumberedList';
import { EditingMessageBanner } from './EditingMessageBanner';
import { RunQueueStrip } from './RunQueueStrip';
import { SavedMessages } from './SavedMessages';
import type { ThreadComposer } from './useThreadComposer';

export interface ThreadComposerControlsProps {
  composer: ThreadComposer;
  /** The surface's own notion of "a run is active" — it may include lanes
   *  the agent store does not know about yet. Drives the chord hint. */
  running: boolean;
  draft: string;
  /** The composer's own `numberedLists`: plain Enter continues a numbered
   *  item there, so the chord hint must not promise that Enter steers. */
  numberedLists?: boolean;
  className?: string;
  /** `<prefix>-editing-banner`, `<prefix>-saved-messages` and
   *  `<prefix>-run-queue`. */
  testIdPrefix: string;
}

/**
 * Everything that sits between the transcript and the composer field:
 * the pending-edit notice, messages saved across an update and the queue strip. One component so the three
 * surfaces cannot wire them differently.
 */
export function ThreadComposerControls({
  composer,
  running,
  draft,
  numberedLists = false,
  className,
  testIdPrefix,
}: ThreadComposerControlsProps) {
  // The caret usually sits at the end of a draft being sent; that is where
  // the hint judges whether Enter would continue a list.
  const enterContinuesList =
    numberedLists && continueComposerNumberedList(draft, draft.length, draft.length) !== null;
  return (
    <>
      <EditingMessageBanner
        edit={composer.edit.edit}
        onCancel={composer.edit.cancel}
        className={className}
        testId={`${testIdPrefix}-editing-banner`}
      />
      <SavedMessages
        messages={composer.saved}
        canSend={draft.trim().length === 0}
        onSend={(message) => void composer.sendSaved(message)}
        onRemove={composer.removeSaved}
        className={className}
        testId={`${testIdPrefix}-saved-messages`}
      />
      <RunQueueStrip
        chips={composer.queue.chips}
        onSteer={(chip) => void composer.queue.steerChip(chip)}
        onSteerNow={() => void composer.queue.steerNow()}
        onDelete={(chip) => void composer.queue.deleteChip(chip)}
        showChords={running && draft.trim().length > 0}
        enterContinuesList={enterContinuesList}
        className={className}
        testId={`${testIdPrefix}-run-queue`}
      />
    </>
  );
}
