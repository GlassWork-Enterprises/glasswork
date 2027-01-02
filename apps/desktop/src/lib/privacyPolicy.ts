import { openInBrowser } from '@/lib/shell';
import { showError } from '@/lib/toast';
import { useNavigationStore } from '@/stores/navigationStore';

/** The full policy's public home: the copy on `main`, which the README links. */
const FULL_POLICY_URL = 'https://github.com/GlassWork-Enterprises/glasswork/blob/main/docs/legal/PRIVACY.md';

export const PRIVACY_TAB = 'privacy';

/** Beside every Continue with ChatGPT: OpenAI's terms ask that a person is
 *  shown the app's privacy notice before it handles their data. */
export function openPrivacyPolicy(): void {
  useNavigationStore.getState().setShowSettings(true, PRIVACY_TAB);
}

export function openFullPrivacyPolicy(): void {
  void openInBrowser(FULL_POLICY_URL).catch((error) =>
    showError(error, 'Could not open the full privacy policy', { force: true })
  );
}
