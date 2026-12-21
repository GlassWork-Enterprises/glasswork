import type { ReactNode } from 'react';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import {
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger,
} from '@/components/ui/tooltip';
import { cn } from '@/lib/utils';

type BudgetTone = 'neutral' | 'good' | 'warning' | 'danger';

interface BudgetCircleProps {
  label: string;
  percent?: number | null;
  tone?: BudgetTone;
  unavailableLabel?: string;
  className?: string;
  children: ReactNode;
}

const toneClass: Record<BudgetTone, string> = {
  neutral: 'text-foreground-secondary',
  good: 'text-emerald-300',
  warning: 'text-amber-300',
  danger: 'text-red-300',
};

export function BudgetCircle({
  label,
  percent,
  tone = 'neutral',
  unavailableLabel = 'not available yet',
  className,
  children,
}: BudgetCircleProps) {
  const value = normalizePercent(percent);
  const labelText = value == null ? unavailableLabel : `${value}% used`;
  const tooltipLabel = `${label}: ${labelText}`;
  const dash = value ?? 0;

  return (
    <TooltipProvider>
      <Popover>
        <Tooltip>
          <TooltipTrigger asChild>
            <PopoverTrigger asChild>
              <button
                type="button"
                className={cn(
                  'relative inline-grid h-8 w-8 place-items-center rounded-md text-[9px] font-semibold tabular-nums text-foreground transition hover:bg-background-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent/50',
                  className
                )}
                aria-label={tooltipLabel}
              >
                <svg className="absolute inset-1 h-6 w-6 -rotate-90" viewBox="0 0 24 24" aria-hidden>
                  <circle
                    cx="12"
                    cy="12"
                    r="9"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="3"
                    className="text-border"
                  />
                  <circle
                    cx="12"
                    cy="12"
                    r="9"
                    fill="none"
                    pathLength={100}
                    stroke="currentColor"
                    strokeWidth="3"
                    strokeLinecap="round"
                    strokeDasharray={`${dash} ${100 - dash}`}
                    className={cn('transition-[stroke-dasharray]', toneClass[tone])}
                  />
                </svg>
                <span className="relative">{value == null ? '-' : `${value}`}</span>
              </button>
            </PopoverTrigger>
          </TooltipTrigger>
          <TooltipContent side="top" align="center" className="max-w-72 text-center font-semibold">
            {tooltipLabel}
          </TooltipContent>
        </Tooltip>
        <PopoverContent
          side="top"
          align="center"
          className="w-80 border-border bg-[var(--gw-solid-base)] p-3 text-xs shadow-xl"
        >
          <div className="mb-2 flex items-center justify-between gap-3">
            <div className="font-semibold text-foreground">{label}</div>
            <div className={cn('font-medium tabular-nums', toneClass[tone])}>
              {value == null ? unavailableLabel : `${value}% used`}
            </div>
          </div>
          {children}
        </PopoverContent>
      </Popover>
    </TooltipProvider>
  );
}

function normalizePercent(value?: number | null): number | null {
  if (value == null || !Number.isFinite(value)) return null;
  return Math.round(Math.max(0, Math.min(100, value)));
}
