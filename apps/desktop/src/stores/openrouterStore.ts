import { create } from 'zustand';
import { confirmAction } from '@/lib/confirmAction';
import { adoptSavedKeyAsDefault } from '@/lib/firstRun';
import { OPENROUTER_PROVIDER_ID } from '@/lib/openrouter';
import { api } from '@/lib/tauri';
import { showError, showSuccess } from '@/lib/toast';
import { useSettingsStore } from '@/stores/settingsStore';

/** Connect OpenRouter. It lives here, not in the component that starts it,
 *  because the browser part can outlast that: the first-run screen, an open
 *  Settings, or the model picker's dialog. Whether a key is saved is the
 *  settings store's to say, as for every other provider. */
interface OpenRouterState {
  /** The browser is open and GlassWork waits for its answer. */
  waiting: boolean;
  /** Why the last attempt saved no key. */
  problem: string | null;
  /** Counts the attempts that connected, each with its default model settled. */
  connections: number;
  connect: () => Promise<void>;
  cancel: () => Promise<void>;
}

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

const REPLACE_KEY =
  'Replace the OpenRouter API key saved on this device? The old key keeps working until you delete it on OpenRouter.';

/** True from the click, before the question about a saved key is answered. */
let busy = false;

/** Whether the browser may open: never over a saved key without asking. It
 *  asks the vault, not the settings store's memory of it, and a vault that
 *  can't answer ends the attempt. */
async function mayConnect(): Promise<boolean> {
  return !(await api.hasApiKey(OPENROUTER_PROVIDER_ID)) || confirmAction(REPLACE_KEY, 'Replace');
}

export const useOpenRouterStore = create<OpenRouterState>((set) => ({
  waiting: false,
  problem: null,
  connections: 0,

  connect: async () => {
    if (busy) return;
    busy = true;
    set({ problem: null });
    try {
      if (!(await mayConnect())) return;
      set({ waiting: true });
      if (!(await api.openrouterConnect())) return;
    } catch (error) {
      set({ problem: message(error) });
      return;
    } finally {
      busy = false;
      set({ waiting: false });
    }
    useSettingsStore.getState().noteApiKeySaved(OPENROUTER_PROVIDER_ID);
    try {
      const adopted = await adoptSavedKeyAsDefault([OPENROUTER_PROVIDER_ID]);
      showSuccess(
        'Connected OpenRouter',
        adopted ? `${adopted.model} from OpenRouter is now your default model.` : undefined,
        { force: true }
      );
    } catch (error) {
      showError(error, 'OpenRouter is connected, but the default model could not be updated', { force: true });
    }
    set((state) => ({ connections: state.connections + 1 }));
  },

  cancel: async () => {
    await api.openrouterCancelConnect().catch((error) => set({ problem: message(error) }));
  },
}));
