import type { DerivedGoal, RouteDecision, WorkPlan } from '@/lib/ipc/planning';
import { useState } from 'react';
import { Clock, ListChecks } from 'lucide-react';
import { cn } from '@/lib/utils';

interface PlanCardProps {
  plan: WorkPlan;
  goal: DerivedGoal;
  decision: RouteDecision;
  prologue: string;
  reviewerNotes?: string | null;
  className?: string;
}

// Read-only plan artifact renderer. Workroom's executable planning and
// approval behavior lives in core run modes and tool approvals; this card only
// displays persisted plan-shaped output.
export function PlanCard({
  plan,
  goal,
  decision,
  prologue,
  reviewerNotes,
  className,
}: PlanCardProps) {
  const [showGoal, setShowGoal] = useState(false);

  return (
    <div
      className={cn(
        'rounded-lg border border-border bg-background-secondary p-4',
        className
      )}
    >
      <div className="flex items-start justify-between gap-3">
        <p className="text-sm leading-6 text-foreground-secondary">{prologue}</p>
        {reviewerNotes && (
          <span className="inline-flex shrink-0 items-center rounded-md border border-emerald-500/40 bg-emerald-500/10 px-2 py-0.5 text-xs font-medium text-emerald-400">
            Reviewed
          </span>
        )}
      </div>

      <h3 className="mt-4 text-sm font-semibold">{plan.summary}</h3>

      <ol className="mt-3 space-y-2">
        {plan.steps.map((step, i) => (
          <li key={i} className="flex items-start gap-3">
            <span className="mt-0.5 inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-full border border-border bg-background-tertiary text-xs font-semibold">
              {i + 1}
            </span>
            <div className="min-w-0 flex-1">
              <div className="text-sm">{step.title}</div>
              {step.detail && (
                <div className="mt-0.5 text-xs text-foreground-secondary">
                  {step.detail}
                </div>
              )}
            </div>
            {step.estimatedMinutes !== null && (
              <span className="inline-flex shrink-0 items-center gap-1 text-xs text-muted-foreground">
                <Clock className="h-3 w-3" />
                {step.estimatedMinutes}m
              </span>
            )}
          </li>
        ))}
      </ol>

      {reviewerNotes && (
        <div className="mt-4 rounded-md border border-amber-500/30 bg-amber-500/5 p-3 text-xs">
          <div className="font-semibold text-amber-400">Reviewer notes</div>
          <div className="mt-1 text-foreground-secondary">{reviewerNotes}</div>
        </div>
      )}

      <div className="mt-4 flex items-center justify-between gap-2 border-t border-border pt-3">
        <button
          type="button"
          onClick={() => setShowGoal((v) => !v)}
          className="inline-flex items-center gap-1.5 text-xs text-muted-foreground hover:text-foreground-secondary"
          title="Show plan rationale"
        >
          <ListChecks className="h-3 w-3" />
          {showGoal ? 'Hide goal' : 'Show goal'}
        </button>
      </div>

      {showGoal && (
        <div className="mt-3 rounded-md border border-border bg-background-tertiary p-3 text-xs">
          <div className="font-semibold">Completion condition</div>
          <div className="mt-1 text-foreground-secondary">{goal.completionCondition}</div>
          {goal.successSignals.length > 0 && (
            <>
              <div className="mt-2 font-semibold">Success signals</div>
              <ul className="mt-1 list-inside list-disc text-foreground-secondary">
                {goal.successSignals.map((signal, i) => (
                  <li key={i}>{signal}</li>
                ))}
              </ul>
            </>
          )}
          <div className="mt-2 text-muted-foreground">
            Route: {decision.route} - {decision.reason}
          </div>
        </div>
      )}
    </div>
  );
}
