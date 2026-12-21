import { Plus } from 'lucide-react';
import { cn } from '@/lib/utils';

export function AddSourcesButton({
  label = 'Add Sources',
  onClick,
  className,
  disabled = false,
}: {
  label?: string;
  onClick: () => void;
  className?: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      className={cn(
        'inline-flex h-8 w-full items-center justify-start gap-1.5 rounded-md px-2 text-xs font-medium text-accent hover:bg-background-hover hover:text-accent active:bg-background-hover disabled:pointer-events-none disabled:opacity-50',
        className
      )}
      onClick={onClick}
      disabled={disabled}
    >
      <Plus className="h-3.5 w-3.5" />
      {label}
    </button>
  );
}
