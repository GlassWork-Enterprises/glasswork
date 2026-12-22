import type { KeyboardEventHandler, ReactNode } from 'react';
import { cn } from '@/lib/utils';
import type { ConversationCheckpointTone } from './types';

const TONE_CLASSES: Record<ConversationCheckpointTone, string> = {
  attention: 'border-amber-500/40 text-amber-100',
  danger: 'border-destructive/40 text-destructive',
  neutral: 'border-border text-foreground',
};

export function ConversationCheckpoint({
  title,
  description,
  icon,
  actions,
  tone = 'attention',
  className,
  testId,
  onKeyDown,
}: {
  title: ReactNode;
  description?: ReactNode;
  icon?: ReactNode;
  actions?: ReactNode;
  tone?: ConversationCheckpointTone;
  className?: string;
  testId?: string;
  onKeyDown?: KeyboardEventHandler<HTMLElement>;
}) {
  return (
    <section
      className={cn(
        'flex w-full shrink-0 flex-wrap items-center justify-between gap-2 rounded-md border bg-[var(--gw-solid-base)] p-2 shadow-sm',
        TONE_CLASSES[tone],
        className,
      )}
      data-testid={testId}
      onKeyDown={onKeyDown}
      aria-live="polite"
    >
      <div className="flex min-w-0 items-center gap-2">
        {icon}
        <div className="min-w-0">
          <div className="truncate text-xs font-medium">{title}</div>
          {description && <div className="text-[10px] text-muted-foreground">{description}</div>}
        </div>
      </div>
      {actions && <div className="flex shrink-0 items-center gap-1">{actions}</div>}
    </section>
  );
}
