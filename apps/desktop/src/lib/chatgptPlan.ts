import { openInBrowser } from '@/lib/shell';
import { showError } from '@/lib/toast';

/** `chatgpt::PROVIDER_ID` in the host. Not `openai`, which is the API key route. */
export const CHATGPT_PROVIDER_ID = 'chatgpt';

/** `RunLimit::ChatGptPlan`'s code in the host (`agent/simple_loop.rs`). */
export const CHATGPT_LIMIT_CODE = 'chatgpt_plan_limit';

/** Said wherever `status.ended` shows, beside the sign-in button, whoever
 *  ended it: signing in again mends it, so it only offers that. */
export const CHATGPT_CONNECTION_ENDED =
  'Your ChatGPT connection has ended. Reconnect to keep using your plan in GlassWork.';

/** Said wherever `status.planStopped` shows: signing in again does not help
 *  by itself. OpenAI gives no reason, so these are possible ones. */
export const CHATGPT_PLAN_STOPPED_BY_OPENAI =
  "OpenAI no longer lets GlassWork use your ChatGPT plan. Your plan may have changed, or access may have been removed in ChatGPT's settings.";

const CHATGPT_USAGE_URL = 'https://chatgpt.com/settings/usage';

export function openChatGptUsage(): void {
  void openInBrowser(CHATGPT_USAGE_URL).catch((error) =>
    // The Workroom hides unforced toasts; this failed a direct click.
    showError(error, 'Could not open ChatGPT usage', { force: true })
  );
}

/** The policy's public home: the copy on `main`, which the README links. */
const PRIVACY_POLICY_URL = 'https://github.com/GlassWork-Enterprises/glasswork/blob/main/docs/legal/PRIVACY.md';

/** Beside every Continue with ChatGPT: OpenAI's terms ask that a person can
 *  read the app's privacy policy before they sign in. */
export function openPrivacyPolicy(): void {
  void openInBrowser(PRIVACY_POLICY_URL).catch((error) =>
    showError(error, 'Could not open the privacy policy', { force: true })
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
