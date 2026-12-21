import { AlertTriangle, Loader2 } from 'lucide-react';
import type { ReactNode } from 'react';
import { Button } from '@/components/ui/button';
import { cn } from '@/lib/utils';

export function ConversationEmptyState({
  children,
  className,
}: {
  children: ReactNode;
  className?: string;
}) {
  return (
    <div className={cn('flex min-h-64 flex-1 items-center justify-center text-sm text-muted-foreground', className)}>
      {children}
    </div>
  );
}

export function ConversationLoadingState({
  label = 'Loading conversation…',
  className,
}: {
  label?: string;
  className?: string;
}) {
  return (
    <div className={cn('inline-flex items-center gap-2 text-sm text-muted-foreground', className)} role="status">
      <Loader2 className="h-3.5 w-3.5 animate-spin" />
      {label}
    </div>
  );
}

export function ConversationError({
  message,
  onRetry,
  className,
}: {
  message: string;
  onRetry?: () => void;
  className?: string;
}) {
  return (
    <div className={cn('flex items-center justify-between gap-3 text-sm text-destructive', className)} role="alert">
      <span className="inline-flex min-w-0 items-center gap-2" title={message}>
        <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
        <span className="truncate">{message}</span>
      </span>
      {onRetry && (
        <Button type="button" size="sm" variant="outline" onClick={onRetry}>
          Retry
        </Button>
      )}
    </div>
  );
}
