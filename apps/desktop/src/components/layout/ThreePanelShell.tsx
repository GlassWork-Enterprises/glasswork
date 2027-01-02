import type { ReactNode } from 'react';
import { Maximize2, Minimize2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { cn } from '@/lib/utils';

export interface ThreePanelShellProps {
  left: ReactNode;
  center: ReactNode;
  right?: ReactNode;
  /** Drawer under the center column (e.g. the terminal). */
  bottom?: ReactNode;
  rightLabel?: string;
  rightOpen?: boolean;
  rightFullscreen: boolean;
  onToggleFullscreen: () => void;
  fullscreenLabel?: string;
  opening?: boolean;
}

export function ThreePanelShell({
  left,
  center,
  right,
  bottom,
  rightLabel = 'Output',
  rightOpen = Boolean(right),
  rightFullscreen,
  onToggleFullscreen,
  fullscreenLabel,
  opening,
}: ThreePanelShellProps) {
  const showRight = Boolean(right) && rightOpen;
  const rightToggleLabel = `${rightLabel.toLowerCase()} sidebar`;
  const rightFullscreenLabel = rightFullscreen
    ? `Exit full screen ${rightToggleLabel}`
    : fullscreenLabel ?? `Enter full screen ${rightToggleLabel}`;

  return (
    <div className="relative flex h-full min-w-0 overflow-hidden">
      <div className={cn('contents', rightFullscreen && 'hidden')}>{left}</div>
      <div className="flex min-h-0 min-w-0 flex-1 flex-col min-[1152px]:flex-row">
        <section
          className={cn(
            'flex min-w-0 flex-1 flex-col overflow-hidden bg-background-secondary',
            rightFullscreen && 'pointer-events-none absolute inset-x-0 bottom-0 top-20 z-20 bg-transparent'
          )}
        >
          <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
            <div className="relative min-h-0 min-w-0 flex-1 overflow-hidden">
              {center}
            </div>
          </div>
          <div className={rightFullscreen ? 'hidden' : 'contents'}>{bottom}</div>
        </section>
        {showRight ? (
          <aside
            data-testid="output-sidebar"
            className={cn(
              'flex min-h-0 flex-col bg-background-secondary',
              rightFullscreen
                ? 'min-w-0 flex-1'
                : 'h-[38%] w-full shrink-0 border-t border-border min-[1152px]:h-auto min-[1152px]:w-[min(42vw,34rem)] min-[1152px]:min-w-[22rem] min-[1152px]:border-t-0'
            )}
          >
            <div className="flex h-10 shrink-0 items-center justify-between pl-3 pr-4">
              <div className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                {rightLabel}
              </div>
              <Button
                variant="ghost"
                size="icon"
                className="h-8 w-8"
                onClick={onToggleFullscreen}
                disabled={opening}
                title={rightFullscreenLabel}
                aria-label={rightFullscreenLabel}
              >
                {rightFullscreen ? (
                  <Minimize2 className="h-4 w-4" />
                ) : (
                  <Maximize2 className="h-4 w-4" />
                )}
              </Button>
            </div>
            <div className="min-h-0 flex-1 overflow-hidden">{right}</div>
          </aside>
        ) : null}
      </div>
    </div>
  );
}
