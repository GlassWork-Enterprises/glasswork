import { create } from 'zustand';
import type { ChatGptModel, ChatGptStatus } from '@/lib/ipc/chatgpt';
import { adoptChatGptModelAsDefault } from '@/lib/firstRun';
import { api } from '@/lib/tauri';
import { showSuccess } from '@/lib/toast';

/** The ChatGPT plan sign-in as the host reports it. It lives here, not in the
 *  Settings row, because the browser part can outlast what started it: the
 *  first-run screen, an open Settings, or the model picker's dialog. */
interface ChatGptState {
  /** Null until the host has answered once. */
  status: ChatGptStatus | null;
  models: ChatGptModel[];
  /** Why the model list could not be renewed. */
  modelsError: string | null;
  /** Why the last sign-in or sign-out did not finish as asked. */
  problem: string | null;
  /** Plan use stayed off though the person asked for it while signed in. */
  planStillOff: boolean;
  refresh: () => Promise<ChatGptStatus | null>;
  signIn: () => Promise<void>;
  cancelSignIn: () => Promise<void>;
  signOut: () => Promise<void>;
  /** Ask OpenAI for the plan's models, keeping the last list on a failure. */
  loadModels: () => Promise<void>;
  /** Make the plan's first model the default, only if the saved one cannot
   *  run, and say so. */
  adoptDefault: () => Promise<void>;
}

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

const UNCONFIRMED_SIGN_OUT =
  "You are signed out in GlassWork, but OpenAI did not confirm it. To be sure, disconnect GlassWork in ChatGPT's settings.";

export const chatGptPlanReady = (status: ChatGptStatus | null): boolean =>
  status?.state === 'signed_in' && status.planEnabled;

/** Set by Cancel, so a sign-in the person gave up is not read as OpenAI's no. */
let cancelled = false;

export const useChatGptStore = create<ChatGptState>((set, get) => ({
  status: null,
  models: [],
  modelsError: null,
  problem: null,
  planStillOff: false,

  refresh: async () => {
    try {
      const status = await api.chatgptStatus();
      set({ status, models: status.models });
      return status;
    } catch (error) {
      set({ status: null, models: [], problem: message(error) });
      return null;
    }
  },

  signIn: async () => {
    const before = get().status;
    cancelled = false;
    set({ problem: null, planStillOff: false, status: before && { ...before, state: 'signing_in' } });
    try {
      const status = await api.chatgptSignIn();
      const planStillOff =
        !cancelled && before?.state === 'signed_in' && status.state === 'signed_in' && !status.planEnabled;
      set({ status, models: status.models, planStillOff });
      if (!chatGptPlanReady(status)) return;
      await get().loadModels();
      await get().adoptDefault();
    } catch (error) {
      await get().refresh();
      set({ problem: message(error) });
    }
  },

  cancelSignIn: async () => {
    cancelled = true;
    await api.chatgptCancelSignIn().catch((error) => set({ problem: message(error) }));
  },

  signOut: async () => {
    set({ problem: null, planStillOff: false });
    try {
      const { confirmed } = await api.chatgptSignOut();
      await get().refresh();
      if (!confirmed) set({ problem: UNCONFIRMED_SIGN_OUT });
    } catch (error) {
      await get().refresh();
      set({ problem: message(error) });
    }
  },

  loadModels: async () => {
    try {
      const { models, error } = await api.chatgptModels();
      set({ models, modelsError: error });
    } catch (error) {
      set({ modelsError: message(error) });
    }
  },

  adoptDefault: async () => {
    const adopted = await adoptChatGptModelAsDefault(get().models);
    if (!adopted) return;
    showSuccess('Signed in to ChatGPT', `${adopted.displayName} on your ChatGPT plan is now your default model.`, {
      force: true,
    });
  },
}));
