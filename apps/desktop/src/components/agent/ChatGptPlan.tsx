import { openChatGptUsage, openNearestModelPicker } from '@/lib/chatgptPlan';
import { Button } from '@/components/ui/button';

/** Beside a model picker whose model runs on the person's ChatGPT plan. */
export function ChatGptPlanIndicator() {
  return (
    <span
      data-testid="chatgpt-plan-indicator"
      className="inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap text-[11px] text-muted-foreground"
    >
      Using ChatGPT plan
      <button type="button" className="hover:text-foreground hover:underline" onClick={openChatGptUsage}>
        Manage usage
      </button>
    </span>
  );
}

/** What a run that met the plan's limit offers. No reset time: OpenAI does
 *  not give one, and the limit may be the person's own for GlassWork. */
export function ChatGptLimitActions() {
  return (
    <div
      role="status"
      data-testid="chatgpt-limit"
      className="my-2 flex flex-wrap items-center gap-2 border-l-2 border-status-yellow pl-3"
    >
      <p className="mr-1 font-medium text-status-yellow">GlassWork has reached its ChatGPT limit.</p>
      <Button size="sm" onClick={openChatGptUsage}>
        Manage usage
      </Button>
      <Button size="sm" variant="outline" onClick={(event) => openNearestModelPicker(event.currentTarget)}>
        Choose another model
      </Button>
    </div>
  );
}
