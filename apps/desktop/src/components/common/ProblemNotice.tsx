import { AlertTriangle } from 'lucide-react';
import type { FirstRunProblem } from '@/lib/firstRun';
import { cn } from '@/lib/utils';

export function ProblemNotice({ problem }: { problem: FirstRunProblem }) {
  return (
    <div
      role="alert"
      className={cn(
        'rounded-md border px-3 py-2 text-sm',
        problem.tone === 'error'
          ? 'border-status-red/40 bg-status-red/10 text-status-red'
          : 'border-status-yellow/40 bg-status-yellow/10 text-status-yellow'
      )}
    >
      <div className="flex items-start gap-2">
        <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden />
        <span className="min-w-0 break-words">{problem.headline}</span>
      </div>
      {problem.detail && (
        <p className="mt-1 break-words pl-6 text-xs text-foreground-secondary">{problem.detail}</p>
      )}
    </div>
  );
}
