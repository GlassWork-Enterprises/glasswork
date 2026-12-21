/** Historical evidence stays immutable; current workbook values are labeled previews. */
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '@/components/ui/tooltip';
import type { ResolvedAnchor } from '@/stores/surfaceSessionStore';
import { cn } from '@/lib/utils';

const ROLE_CLASS: Record<string, string> = {
  input: 'border-blue-400/50 text-blue-300 bg-blue-400/10',
  intermediate: 'border-green-400/50 text-green-300 bg-green-400/10',
  output: 'border-yellow-400/50 text-yellow-300 bg-yellow-400/10',
  error: 'border-red-400/60 text-red-300 bg-red-400/10',
  touched: 'border-blue-400/50 text-blue-300 bg-blue-400/10',
};

export function RefChip({
  anchor,
  liveValue,
  pending = false,
  onOpen,
}: {
  anchor: ResolvedAnchor;
  liveValue?: string | null;
  /**
   * True while the turn's anchors have not been resolved yet. A pending
   * value reads as a quiet ellipsis, never "#REF!" — that label is
   * reserved for a resolution that actually failed.
   */
  pending?: boolean;
  onOpen?: () => void;
}) {
  const dead = !anchor.alive;
  const value = anchor.liveValueSnapshot;
  const currentChanged = liveValue != null && liveValue !== value;
  const blank = value === '';
  const label = anchor.kind === 'val'
    ? (blank ? 'Blank' : value ?? (pending ? '…' : dead ? '#REF!' : 'Value not captured'))
    : anchor.reference;
  return (
    <TooltipProvider delayDuration={0}>
      <Tooltip>
        <TooltipTrigger asChild>
          <button
            type="button"
            aria-disabled={dead || !onOpen}
            title={dead && !pending ? 'reference not found' : undefined}
            onClick={() => {
              if (!dead) onOpen?.();
            }}
            className={cn(
              'mx-0.5 inline-flex h-5 items-center rounded border px-1.5 font-mono text-[11px] font-semibold',
              pending && dead
                ? 'cursor-default border-border bg-background/40 text-muted-foreground'
                : dead
                  ? 'cursor-default border-dashed border-border bg-background/40 text-muted-foreground'
                  : ROLE_CLASS[anchor.role] ?? ROLE_CLASS.output,
            )}
          >
            {label}
          </button>
        </TooltipTrigger>
        <TooltipContent className="max-w-sm border-border bg-[var(--gw-solid-base)] p-3">
          <div className="font-mono text-xs text-foreground">{anchor.reference}</div>
          {(blank || value) && (
            <div className="mt-1 text-xs text-foreground-secondary">
              {blank ? 'Captured value: blank' : `Captured value: ${value}`}
            </div>
          )}
          {currentChanged && (
            <div className="mt-1 text-xs text-foreground-secondary">
              Current workbook value: {liveValue === '' ? 'Blank' : liveValue} · not the value captured for this answer
            </div>
          )}
          {anchor.formula && (
            <div className="mt-2 font-mono text-[11px] text-muted-foreground">{anchor.formula}</div>
          )}
          <div className="mt-2 text-[10px] uppercase tracking-wide text-muted-foreground">
            {anchor.role}{anchor.sourceId ? ' · sourced' : ''}
          </div>
        </TooltipContent>
      </Tooltip>
    </TooltipProvider>
  );
}
