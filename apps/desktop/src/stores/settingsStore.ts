import type { AppSettings } from '@/lib/ipc/settings';
import { create } from 'zustand';
import { api } from '@/lib/tauri';
import { hasDetachedWorkbenchWindow } from './workbenchTabsStore';
import { effortKey } from '@/lib/effortLevels';
import type { RouterEffortLevel } from '@/lib/glassrouterCatalog';
import {
  cloudEmbeddingsEnabledForEmbedder,
  DEFAULT_GR_EMBEDDING_MODEL,
  normalizedGroundedResearchEmbedder,
  OPENAI_GR_EMBEDDING_MODEL,
} from '@/lib/grEmbedders';

/**
 * The app-wide default provider: the managed GlassRouter auto route. This
 * build ships no accounts, so nothing runs on it and every surface asks the
 * user to connect a model before a run starts (`lib/modelReadiness.ts`).
 * The default is never a local model: users who want local/BYO models
 * choose them explicitly.
 */
export const DEFAULT_PROVIDER = {
  providerType: 'glasswork_pro',
  model: 'glassrouter/auto',
} as const;

interface SettingsState {
  settings: AppSettings | null;
  loading: boolean;
  error: string | null;
  /** Whether each provider has a stored key. The webview never holds a
   *  key's value: runs read their own in the backend (SEC-02). */
  _apiKeyStored: Map<string, boolean>;
  keyReadErrors: Map<string, string>;
  apiKeyVersion: number;

  fetchSettings: () => Promise<void>;
  updateSettings: (settings: AppSettings) => Promise<void>;
  /** Persist a default provider/model so new sessions prefill from it. */
  setDefaultProvider: (providerType: string, model: string, baseUrl?: string) => Promise<void>;
  /** Persist the project-independent Chat model without changing Workroom. */
  setChatDefaultProvider: (providerType: string, model: string, baseUrl?: string) => Promise<void>;
  /** Omit the override to inherit the app model for new research tasks. */
  setGroundedResearchDefaultProvider: (provider: AppSettings['defaultProvider']) => Promise<void>;
  /** Persist the Grounded Research retrieval embedder. */
  setGroundedResearchEmbeddingModel: (embeddingModel: string) => Promise<void>;
  /** Persist the Glass Box auto ↔ ask switch (`agent.askBeforeActing`). */
  setAskBeforeActing: (ask: boolean) => Promise<void>;
  /** Remember the effort level for one model; no level returns it to its default. */
  setReasoningEffort: (providerType: string, model: string, level?: RouterEffortLevel) => Promise<void>;
  hasApiKey: (provider: string) => Promise<boolean>;
  setApiKey: (provider: string, apiKey: string) => Promise<void>;
  /** The host itself saved a key for `provider` (Connect OpenRouter). */
  noteApiKeySaved: (provider: string) => void;
  deleteApiKey: (provider: string) => Promise<void>;
}

const DEFAULT_SETTINGS: AppSettings = {
  theme: 'dark',
  defaultProvider: { ...DEFAULT_PROVIDER },
  terminal: {
    fontFamily: 'JetBrains Mono, Menlo, monospace',
    fontSize: 14,
    cursorBlink: true,
    scrollback: 10000,
    defaultDirectoryMode: 'project',
  },
  editor: {
    tabSize: 2,
    insertSpaces: true,
    wordWrap: true,
  },
  comms: {
    autoStartDaemon: false,
    daemonPort: 9847,
  },
  updates: {
    autoCheck: true,
    downloadInBackground: false,
    notifyOnAvailable: true,
  },
  agent: {
    autoRubberDuck: false,
    contextCompaction: true,
    askBeforeActing: false,
  },
  groundedResearch: {
    autoImportPromptUrls: true,
  },
  chat: {},
  gr: {
    cloudEmbeddings: false,
    embeddingModel: DEFAULT_GR_EMBEDDING_MODEL,
  },
  extensions: {
    surfaceWorkroom: true,
    surfaceWorkbench: true,
    comms: true,
  },
  keepWorkingWhenClosed: true,
};

function keyStatus(state: SettingsState, provider: string, stored: boolean) {
  const keyReadErrors = new Map(state.keyReadErrors);
  keyReadErrors.delete(provider);
  return { keyReadErrors, _apiKeyStored: new Map(state._apiKeyStored).set(provider, stored) };
}

// Each webview has its own store. Re-read before changing a shared setting
// or starting a run, and never overwrite a newer choice on a failed read.
export async function refreshSharedSettings() {
  await useSettingsStore.getState().fetchSettings();
  const { error } = useSettingsStore.getState();
  if (error) throw new Error(error);
}

export const useSettingsStore = create<SettingsState>((set, get) => ({
  settings: DEFAULT_SETTINGS,
  loading: false,
  error: null,
  _apiKeyStored: new Map(),
  keyReadErrors: new Map(),
  apiKeyVersion: 0,

  fetchSettings: async () => {
    set({ loading: true, error: null });
    try {
      const settings = await api.getSettings();
      // A file with no embedder chosen keeps its legacy boolean: true has
      // always meant OpenAI (gr/embed.rs resolve_index_model).
      const embeddingModel = normalizedGroundedResearchEmbedder(
        settings.gr?.embeddingModel ??
          (settings.gr?.cloudEmbeddings ? OPENAI_GR_EMBEDDING_MODEL : DEFAULT_GR_EMBEDDING_MODEL)
      );
      set({
        settings: {
          ...DEFAULT_SETTINGS,
          ...settings,
          defaultProvider: settings.defaultProvider ?? DEFAULT_SETTINGS.defaultProvider,
          terminal: { ...DEFAULT_SETTINGS.terminal, ...(settings.terminal ?? {}) },
          groundedResearch: {
            defaultProvider: settings.groundedResearch?.defaultProvider,
            autoImportPromptUrls:
              settings.groundedResearch?.autoImportPromptUrls ??
              DEFAULT_SETTINGS.groundedResearch?.autoImportPromptUrls ??
              true,
          },
          chat: {
            defaultProvider: settings.chat?.defaultProvider,
          },
          gr: {
            cloudEmbeddings: cloudEmbeddingsEnabledForEmbedder(embeddingModel),
            embeddingModel,
          },
          extensions: { ...DEFAULT_SETTINGS.extensions, ...(settings.extensions ?? {}) },
        },
        loading: false,
      });
    } catch (e) {
      set({ error: String(e), loading: false });
    }
  },

  updateSettings: async (settings) => {
    try {
      await api.updateSettings(settings);
      set({ settings });
    } catch (e) {
      set({ error: String(e) });
      throw e;
    }
  },

  setAskBeforeActing: async (ask) => {
    if (hasDetachedWorkbenchWindow()) await refreshSharedSettings();
    const current = get().settings ?? DEFAULT_SETTINGS;
    const next: AppSettings = {
      ...current,
      agent: { ...current.agent, askBeforeActing: ask },
    };
    try {
      await api.updateSettings(next);
      set({ settings: next });
    } catch (e) {
      set({ error: String(e) });
      throw e;
    }
  },

  setReasoningEffort: async (providerType, model, level) => {
    const current = get().settings ?? DEFAULT_SETTINGS;
    const reasoningEfforts = { ...current.agent.reasoningEfforts };
    if (level) reasoningEfforts[effortKey(providerType, model)] = level;
    else delete reasoningEfforts[effortKey(providerType, model)];
    await get().updateSettings({ ...current, agent: { ...current.agent, reasoningEfforts } });
  },

  setDefaultProvider: async (providerType, model, baseUrl) => {
    if (hasDetachedWorkbenchWindow()) await refreshSharedSettings();
    const current = get().settings ?? DEFAULT_SETTINGS;
    const next: AppSettings = {
      ...current,
      defaultProvider: { providerType, model, baseUrl },
    };
    try {
      await api.updateSettings(next);
      set({ settings: next });
    } catch (e) {
      set({ error: String(e) });
      throw e;
    }
  },

  setChatDefaultProvider: async (providerType, model, baseUrl) => {
    const current = get().settings ?? DEFAULT_SETTINGS;
    const next: AppSettings = {
      ...current,
      chat: {
        ...current.chat,
        defaultProvider: { providerType, model, baseUrl },
      },
    };
    try {
      await api.updateSettings(next);
      set({ settings: next });
    } catch (e) {
      set({ error: String(e) });
      throw e;
    }
  },

  setGroundedResearchDefaultProvider: async (provider) => {
    const current = get().settings ?? DEFAULT_SETTINGS;
    await get().updateSettings({
      ...current,
      groundedResearch: {
        autoImportPromptUrls: current.groundedResearch?.autoImportPromptUrls ?? true,
        defaultProvider: provider,
      },
    });
  },

  setGroundedResearchEmbeddingModel: async (embeddingModel) => {
    const current = get().settings ?? DEFAULT_SETTINGS;
    const normalized = normalizedGroundedResearchEmbedder(embeddingModel);
    const next: AppSettings = {
      ...current,
      gr: {
        ...(current.gr ?? DEFAULT_SETTINGS.gr),
        cloudEmbeddings: cloudEmbeddingsEnabledForEmbedder(normalized),
        embeddingModel: normalized,
      },
    };
    try {
      await api.updateSettings(next);
      set({ settings: next });
    } catch (e) {
      set({ error: String(e) });
      throw e;
    }
  },

  hasApiKey: async (provider) => {
    // Return from in-memory cache to avoid repeated keychain access (macOS prompts)
    const cached = get()._apiKeyStored.get(provider);
    if (cached !== undefined) return cached;

    try {
      const stored = await api.hasApiKey(provider);
      set((state) => keyStatus(state, provider, stored));
      return stored;
    } catch (error) {
      // Do NOT cache the failure: one transient keychain error (a locked
      // keychain, a denied prompt) would otherwise report the key missing
      // for the rest of the session.
      const message = error instanceof Error ? error.message : String(error);
      set((state) => ({ keyReadErrors: new Map(state.keyReadErrors).set(provider, message) }));
      return false;
    }
  },

  setApiKey: async (provider, apiKey) => {
    try {
      await api.setApiKey(provider, apiKey);
      set((state) => ({
        ...keyStatus(state, provider, apiKey.trim() !== ''),
        apiKeyVersion: state.apiKeyVersion + 1,
      }));
    } catch (e) {
      set({ error: String(e) });
      throw e;
    }
  },

  noteApiKeySaved: (provider) => {
    set((state) => ({ ...keyStatus(state, provider, true), apiKeyVersion: state.apiKeyVersion + 1 }));
  },

  deleteApiKey: async (provider) => {
    try {
      await api.deleteApiKey(provider);
      set((state) => ({
        ...keyStatus(state, provider, false),
        apiKeyVersion: state.apiKeyVersion + 1,
      }));
    } catch (e) {
      set({ error: String(e) });
      throw e;
    }
  },
}));
