import { AlertTriangle, Pencil, X } from 'lucide-react';

import { cn } from '@/lib/utils';
import type { WorkroomPendingEdit } from '@/stores/workroomRuntimeStore';

export interface EditingMessageBannerProps {
  edit: WorkroomPendingEdit | undefined;
  onCancel: () => void;
  className?: string;
  testId?: string;
}

/**
 * Standing notice that the composer holds a sent message being reworded,
 * not a new one. Without it the only difference between editing and writing
 * a fresh message is invisible — and the two produce different histories,
 * because a re-send replaces the original on the branch the next run reads.
 */
export function EditingMessageBanner({
  edit,
  onCancel,
  className,
  testId,
}: EditingMessageBannerProps) {
  if (!edit) return null;
  return (
    <div
      className={cn('flex flex-col gap-1', className)}
      data-testid={testId}
    >
      <div className="flex items-center gap-2 rounded-md border border-accent/40 bg-background-tertiary px-2 py-1 text-xs">
        <Pencil className="h-3 w-3 shrink-0 text-accent" />
        <span className="min-w-0 flex-1">
          Editing your last message. Sending replaces it.
        </span>
        <button
          type="button"
          title="Keep the original message"
          aria-label="Cancel editing"
          onClick={onCancel}
          className="inline-flex h-7 shrink-0 items-center justify-center gap-1 rounded-md border border-border bg-background-tertiary px-2 transition hover:border-accent hover:text-accent"
        >
          <X className="h-3 w-3" />
          <span>Cancel</span>
        </button>
      </div>
      {edit.attachmentsLost > 0 && (
        <div
          className="inline-flex items-center gap-1.5 rounded border border-amber-500/30 bg-amber-950/20 px-2 py-1 text-[11px] text-amber-200"
          data-testid="editing-attachments-lost"
        >
          <AlertTriangle className="h-3 w-3 shrink-0" />
          {edit.attachmentsLost === 1
            ? '1 attachment could not be restored — its file is no longer available. Re-attach it before sending.'
            : `${edit.attachmentsLost} attachments could not be restored — their files are no longer available. Re-attach them before sending.`}
        </div>
      )}
    </div>
  );
}
