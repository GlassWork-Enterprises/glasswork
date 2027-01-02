import { openInBrowser } from '@/lib/shell';
import { showError } from '@/lib/toast';

/** `openrouter::PROVIDER_ID` in the host. */
export const OPENROUTER_PROVIDER_ID = 'openrouter';

const KEYS_URL = 'https://openrouter.ai/keys';

/** Where a person sets a key's credit limit or deletes it. */
export function openOpenRouterKeys(): void {
  void openInBrowser(KEYS_URL).catch((error) =>
    showError(error, "Could not open OpenRouter's keys page", { force: true })
  );
}
