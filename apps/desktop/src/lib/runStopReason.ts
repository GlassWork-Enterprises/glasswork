/** Typed terminal causes shared by live/reloaded presentation. A pause is
 * incomplete and requires a user follow-up; it never means task success. */
const PAUSE_LABELS: Record<string, string> = {
  no_progress: 'Run paused — progress stalled',
  budget_admission_denied: 'Run paused — spending admission denied',
  budget_exhausted: 'Run paused — spending limit reached',
  service_cost_unknown: 'Run paused — spending is uncertain',
  max_iterations: 'Run paused — turn limit reached',
  max_tool_calls: 'Run paused — tool-call limit reached',
  max_output_tokens: 'Run paused — output-token limit reached',
  chatgpt_plan_limit: 'Run paused — ChatGPT limit reached',
};
export function recoverableRunStopLabel(reason?: string | null): string | undefined {
  return reason && Object.prototype.hasOwnProperty.call(PAUSE_LABELS, reason) ? PAUSE_LABELS[reason] : undefined;
}
