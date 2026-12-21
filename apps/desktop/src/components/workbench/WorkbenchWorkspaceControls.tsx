import type { ComponentType, ReactNode } from 'react';
import { cn } from '@/lib/utils';

export function WorkbenchMiniPanel({
  icon: Icon,
  title,
  children,
}: {
  icon: ComponentType<{ className?: string }>;
  title: string;
  children: ReactNode;
}) {
  return (
    <div className="rounded-lg border border-border bg-background-secondary p-3 text-xs text-muted-foreground">
      <div className="mb-2 flex items-center gap-2 text-sm font-medium text-foreground">
        <Icon className="h-4 w-4 text-primary" />
        {title}
      </div>
      {children}
    </div>
  );
}

export function WorkbenchReviewAction({
  label,
  icon: Icon,
  onClick,
  disabled,
  active,
}: {
  label: string;
  icon: ComponentType<{ className?: string }>;
  onClick?: () => void;
  disabled?: boolean;
  active?: boolean;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      className={cn(
        'flex h-10 w-full items-center gap-2 rounded-md border border-border bg-background-secondary px-3 text-sm font-medium text-foreground hover:bg-background-hover disabled:pointer-events-none disabled:opacity-55',
        active && 'border-status-green/40 bg-status-green/10 text-status-green'
      )}
    >
      <Icon className="h-4 w-4 text-primary" />
      {label}
    </button>
  );
}
