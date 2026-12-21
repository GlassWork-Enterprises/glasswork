const RUBBER_DUCK_STAGE_LABELS: Record<string, string> = {
  plan_verification: 'Planning review',
  pre_execution: 'Pre-action review',
  before_verification: 'Before tests review',
  revision_review: 'Revised action review',
  implementation_review: 'Implementation review',
  post_execution: 'Result review',
  stuck_review: 'Stuck review',
  final_review: 'Final validation',
};

export function rubberDuckStageLabel(stage?: string | null): string {
  if (!stage) return 'Review';
  return RUBBER_DUCK_STAGE_LABELS[stage] ?? stage.replace(/_/g, ' ');
}
