// File types
// Messaging daemon types
// Telegram types
// Unified messaging types (Telegram | Slack | Discord)
// ── Plan artifact DTOs ────────────────────────────────────────────

export type PlanArtifactRoute =
  | 'direct'
  | 'clarify'
  | 'plan'
  | 'plan_and_approval'
  | 'clarify_plan_and_approval';

export interface RouteDecision {
  route: PlanArtifactRoute;
  reason: string;
}

export interface DerivedGoal {
  completionCondition: string;
  successSignals: string[];
}

export interface WorkPlanStep {
  title: string;
  detail: string | null;
  estimatedMinutes: number | null;
}

export interface WorkPlan {
  summary: string;
  steps: WorkPlanStep[];
  estimatedTotalMinutes: number | null;
}
