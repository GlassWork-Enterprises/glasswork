import { Send, Trash2 } from 'lucide-react';

import { Button } from '@/components/ui/button';
import { cn } from '@/lib/utils';
import type { WorkroomSavedMessage } from '@/stores/workroomRuntimeStore';

/**
 * Messages that were queued for a run when an update restarted GlassWork.
 * That run is gone, so none is sent until the user sends it.
 */
export function SavedMessages({
  messages,
  canSend,
  onSend,
  onRemove,
  className,
  testId,
}: {
  messages: WorkroomSavedMessage[];
  /** False while the message box holds text, which sending would replace. */
  canSend: boolean;
  onSend: (message: WorkroomSavedMessage) => void;
  onRemove: (message: WorkroomSavedMessage) => void;
  className?: string;
  testId?: string;
}) {
  if (messages.length === 0) return null;
  return (
    <div className={cn('flex flex-col gap-1', className)} data-testid={testId}>
      <p className="px-1 text-[11px] text-muted-foreground">
        Saved from before the update.
        {!canSend && ' Send or clear the text in the message box first.'}
      </p>
      {messages.map((message) => (
        <div
          key={message.id}
          className="flex items-center gap-2 rounded-md border border-border bg-background-tertiary px-2 py-1 text-xs"
        >
          <span className="min-w-0 flex-1 truncate" title={message.text}>{message.text}</span>
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="h-7 shrink-0 gap-1 px-2 text-xs"
            disabled={!canSend}
            onClick={() => onSend(message)}
          >
            <Send className="h-3 w-3" aria-hidden />
            Send
          </Button>
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="h-7 shrink-0 gap-1 px-2 text-xs"
            onClick={() => onRemove(message)}
          >
            <Trash2 className="h-3 w-3" aria-hidden />
            Remove
          </Button>
        </div>
      ))}
    </div>
  );
}
