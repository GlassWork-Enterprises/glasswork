import { confirm } from '@tauri-apps/plugin-dialog';
import { showError } from '@/lib/toast';

/**
 * Ask before a destructive action and wait for the answer: true only when
 * the user presses `okLabel`. Every confirmation in the app comes here, and
 * lint bans `window.confirm`: in the shell, tauri-plugin-dialog 2.7.0
 * replaces it with an async function (its `init-iife.js`), whose Promise is
 * always truthy, so `if (!window.confirm(...)) return` never stops anything.
 * This shows the native dialog through the plugin's `message` command. A
 * dialog that cannot open counts as Cancel, and says so.
 */
export async function confirmAction(message: string, okLabel: string): Promise<boolean> {
  try {
    return await confirm(message, { kind: 'warning', okLabel, cancelLabel: 'Cancel' });
  } catch (error) {
    showError(error, 'Could not ask for confirmation', { force: true });
    return false;
  }
}
