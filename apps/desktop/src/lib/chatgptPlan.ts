import { openInBrowser } from '@/lib/shell';
import { showError } from '@/lib/toast';

/** `chatgpt::PROVIDER_ID` in the host. Not `openai`, which is the API key route. */
export const CHATGPT_PROVIDER_ID = 'chatgpt';

/** `RunLimit::ChatGptPlan`'s code in the host (`agent/simple_loop.rs`). */
export const CHATGPT_LIMIT_CODE = 'chatgpt_plan_limit';

const CHATGPT_USAGE_URL = 'https://chatgpt.com/settings/usage';

export function openChatGptUsage(): void {
  void openInBrowser(CHATGPT_USAGE_URL).catch((error) =>
    // The Workroom hides unforced toasts; this failed a direct click.
    showError(error, 'Could not open ChatGPT usage', { force: true })
  );
}

/** A model picker's trigger answers this event by opening its menu. */
export const OPEN_MODEL_PICKER_EVENT = 'glasswork:open-model-picker';
export const MODEL_PICKER_TRIGGER_ATTRIBUTE = 'data-model-picker-trigger';

/** Open the model picker of the conversation `from` sits in: the nearest one,
 *  since Workroom, Workbench and Chat can each show theirs. */
export function openNearestModelPicker(from: Element): void {
  for (let scope = from.parentElement; scope; scope = scope.parentElement) {
    const trigger = scope.querySelector(`[${MODEL_PICKER_TRIGGER_ATTRIBUTE}]`);
    if (trigger) {
      trigger.dispatchEvent(new CustomEvent(OPEN_MODEL_PICKER_EVENT));
      return;
    }
  }
}
