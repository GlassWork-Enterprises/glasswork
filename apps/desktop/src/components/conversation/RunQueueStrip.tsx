import { CornerDownRight, Send, Trash2 } from 'lucide-react';

import { queueSubmitShortcutLabel, steerSubmitShortcutLabel } from '@/lib/keyboard';
import { cn } from '@/lib/utils';
import type { WorkroomQueuedMessage } from '@/stores/workroomRuntimeStore';

export interface RunQueueStripProps {
  chips: WorkroomQueuedMessage[];
  /** Promote a follow-up so it lands at the next tool-call boundary. */
  onSteer: (chip: WorkroomQueuedMessage) => void;
  /** Interrupt the model turn in flight so waiting steers land now. */
  onSteerNow: () => void;
  onDelete: (chip: WorkroomQueuedMessage) => void;
  /**
   * Print the submit chords. Surfaces set this while a run is in flight and
   * the draft is non-empty: Alt/Option+Enter is invisible otherwise, and a
   * queue nobody knows how to reach is the same as no queue.
   */
  showChords?: boolean;
  /** Plain Enter would continue a numbered list instead of steering, so
   *  the hint names the explicit Cmd/Ctrl+Enter steer chord. */
  enterContinuesList?: boolean;
  className?: string;
  testId?: string;
}

/**
 * The composer's view of the agent runtime queue: one row per message waiting
 * to enter the running loop, plus the chord hint that teaches how to put one
 * there. Shared by every surface with a composer so the Workroom, Workbench
 * and Chat cannot drift apart.
 */
export function RunQueueStrip({
  chips,
  onSteer,
  onSteerNow,
  onDelete,
  showChords = false,
  enterContinuesList = false,
  className,
  testId,
}: RunQueueStripProps) {
  if (chips.length === 0 && !showChords) return null;
  return (
    <div className={cn('flex flex-col gap-1', className)} data-testid={testId}>
      {chips.map((chip) => (
        <div
          key={chip.id}
          className="flex items-center gap-2 rounded-md border border-border bg-background-tertiary px-2 py-1 text-xs"
        >
          <span className="shrink-0 font-medium text-muted-foreground">
            {chip.mode === 'steer' ? 'Steer' : 'Queued'}
          </span>
          <span className="min-w-0 flex-1 truncate">{chip.text}</span>
          {chip.mode === 'follow_up' && (
            <button
              type="button"
              title="Deliver at the next tool-call boundary"
              onClick={() => onSteer(chip)}
              className="inline-flex h-7 shrink-0 items-center justify-center gap-1 rounded-md border border-border bg-background-tertiary px-2 transition hover:border-accent hover:text-accent"
            >
              <CornerDownRight className="h-3 w-3" />
              <span>Steer</span>
            </button>
          )}
          {chip.mode === 'steer' && (
            <button
              type="button"
              title="Interrupt the model's current turn and send this now. A running tool finishes first."
              onClick={onSteerNow}
              className="inline-flex h-7 shrink-0 items-center justify-center gap-1 rounded-md border border-border bg-background-tertiary px-2 transition hover:border-accent hover:text-accent"
            >
              <Send className="h-3 w-3" />
              <span>Send now</span>
            </button>
          )}
          <button
            type="button"
            title="Remove queued message"
            aria-label="Remove queued message"
            onClick={() => onDelete(chip)}
            className="inline-flex h-7 shrink-0 items-center justify-center rounded-md border border-border bg-background-tertiary px-2 transition hover:border-accent hover:text-accent"
          >
            <Trash2 className="h-3 w-3" />
          </button>
        </div>
      ))}
      {showChords && (
        <p className="px-1 text-[11px] text-muted-foreground" data-testid="run-queue-chords">
          {enterContinuesList ? steerSubmitShortcutLabel() : 'Enter'} steers this run · {queueSubmitShortcutLabel()} queues for after
        </p>
      )}
    </div>
  );
}
