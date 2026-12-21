import type { ReactNode } from 'react';
import { cn } from '@/lib/utils';

export function ConversationThreadRow({
  title,
  metadata,
  actions,
  selected = false,
  onSelect,
  className,
}: {
  title: ReactNode;
  metadata?: ReactNode;
  actions?: ReactNode;
  selected?: boolean;
  onSelect: () => void;
  className?: string;
}) {
  return (
    <div
      className={cn(
        'group/conversation-row flex min-h-10 items-center rounded-md text-sm text-foreground-secondary hover:bg-background-hover hover:text-foreground',
        selected && 'ring-1 ring-primary/70',
        className,
      )}
    >
      <button
        type="button"
        className="flex min-w-0 flex-1 items-center justify-between gap-4 px-2 py-2 text-left"
        onClick={onSelect}
      >
        <span className="min-w-0 truncate">{title}</span>
        {metadata && (
          <span className="shrink-0 text-xs text-muted-foreground group-hover/conversation-row:hidden">
            {metadata}
          </span>
        )}
      </button>
      {actions}
    </div>
  );
}
