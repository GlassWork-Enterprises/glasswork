import { X } from 'lucide-react';

import type { Attachment } from '@/lib/workroom/attachments';
import { cn } from '@/lib/utils';
import { AttachmentImageThumb } from './AttachmentImage';

export interface AttachmentTrayProps {
  attachments: Attachment[];
  onRemove: (id: string) => void;
  className?: string;
}

/**
 * The chips above a composer for what is about to be sent. An image is shown
 * as the image — click to view, X to remove — the way a pasted screenshot
 * reads in any chat client; its generated label lives in the tooltip.
 * Anything else is a labelled chip.
 */
export function AttachmentTray({ attachments, onRemove, className }: AttachmentTrayProps) {
  if (attachments.length === 0) return null;
  return (
    <div className={cn('flex flex-wrap items-center gap-1.5', className)}>
      {attachments.map((attachment) => {
        const remove = (
          <button
            type="button"
            title="Remove attachment"
            aria-label={`Remove attachment ${attachment.label}`}
            onClick={() => onRemove(attachment.id)}
            className="inline-flex h-4 w-4 shrink-0 items-center justify-center rounded transition hover:text-accent"
          >
            <X className="h-3 w-3" />
          </button>
        );
        if (attachment.kind === 'image' && (attachment.dataBase64 || attachment.attachmentId)) {
          return (
            <AttachmentImageThumb
              key={attachment.id}
              source={
                attachment.dataBase64
                  ? { kind: 'data', dataBase64: attachment.dataBase64, mime: attachment.mime ?? 'image/png' }
                  : { kind: 'store', attachmentId: attachment.attachmentId!, mime: attachment.mime ?? 'image/png' }
              }
              label={attachment.label}
              className="bg-background-tertiary pr-1"
              trailing={remove}
              testId="composer-attachment-image"
            />
          );
        }
        return (
          <div
            key={attachment.id}
            className="flex items-center gap-1.5 rounded-md border border-border bg-background-tertiary px-2 py-1 text-xs"
          >
            <span className="max-w-[180px] truncate">{attachment.label}</span>
            {remove}
          </div>
        );
      })}
    </div>
  );
}
