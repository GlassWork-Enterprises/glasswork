import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ChatGptStatus } from '@/lib/ipc/chatgpt';
import type { LocalModelRuntimeStatus } from '@/lib/ipc/models';
import type { AppSettings } from '@/lib/ipc/settings';
import { LOCAL_MODEL_CATALOG_FALLBACK } from '@/lib/localModelCatalog';
import { api } from '@/lib/tauri';
import { useSettingsStore } from '@/stores/settingsStore';
import {
  adoptChatGptModelAsDefault,
  adoptSavedKeyAsDefault,
  defaultLocalModelTag,
  FIRST_RUN_KEY,
  keyCheckProblem,
  needsFirstRun,
  ollamaChatModels,
  readFirstRunOutcome,
  recordFirstRunOutcome,
  savedDefaultRuns,
} from './firstRun';

/** Ollama's status. `chatModels` is the host's capability answer; by
 *  default every non-embedder, as Ollama itself would report. */
function runtime(
  reachable: boolean,
  installedModels: string[],
  chatModels = installedModels.filter((name) => !name.includes('embed'))
): LocalModelRuntimeStatus {
  return { reachable, installedModels, chatModels } as LocalModelRuntimeStatus;
}

const signedIn: ChatGptStatus = {
  state: 'signed_in',
  email: 'ana@example.com',
  planEnabled: true,
  ended: false,
  planStopped: false,
  models: [{ slug: 'plan-model-one', displayName: 'Plan Model One' }],
};

const FRESH_INSTALL: AppSettings = {
  defaultProvider: { providerType: 'glasswork_pro', model: 'glassrouter/auto' },
} as AppSettings;

describe('first-run gate', () => {
  let storage: Map<string, string>;
  let saved: AppSettings[];

  /** The launch's settings fetch: what the store holds when the gate reads it. */
  const loaded = (settings: Partial<AppSettings> = FRESH_INSTALL, error: string | null = null) => {
    useSettingsStore.setState({ settings: { ...FRESH_INSTALL, ...settings } as AppSettings, error });
    return Promise.resolve();
  };
  const savedDefault = () => saved.at(-1)?.defaultProvider;

  beforeEach(() => {
    storage = new Map();
    saved = [];
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => void storage.set(key, value),
    });
    useSettingsStore.setState({ _apiKeyStored: new Map(), keyReadErrors: new Map(), settings: null, error: null });
    vi.spyOn(api, 'llmProviderCatalog').mockRejectedValue(new Error('no host'));
    vi.spyOn(api, 'chatgptStatus').mockResolvedValue({ ...signedIn, state: 'signed_out', planEnabled: false, models: [] });
    vi.spyOn(api, 'updateSettings').mockImplementation(async (settings) => void saved.push(settings));
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it('opens on the managed default an earlier build signed in with, as for a fresh install', async () => {
    vi.spyOn(api, 'hasApiKey').mockResolvedValue(false);
    vi.spyOn(api, 'localModelRuntimeStatus').mockResolvedValue(runtime(true, []));

    expect(await needsFirstRun(loaded({ accountMode: 'cloud' }))).toBe(true);
    expect(readFirstRunOutcome()).toBeNull();
    expect(saved).toEqual([]);
  });

  it('opens when no key is stored, and changes nothing', async () => {
    const hasApiKey = vi.spyOn(api, 'hasApiKey').mockResolvedValue(false);
    vi.spyOn(api, 'localModelRuntimeStatus').mockResolvedValue(runtime(true, ['nomic-embed-text:latest']));

    expect(await needsFirstRun(loaded())).toBe(true);
    expect(hasApiKey).toHaveBeenCalledWith('openai');
    expect(hasApiKey).not.toHaveBeenCalledWith('glasswork_pro');
    expect(hasApiKey).not.toHaveBeenCalledWith('ollama');
    expect(readFirstRunOutcome()).toBeNull();
    expect(saved).toEqual([]);
  });

  it('never opens for a user with a stored key: that provider becomes the default, without asking Ollama', async () => {
    vi.spyOn(api, 'hasApiKey').mockImplementation(async (provider) => provider === 'anthropic');
    const status = vi.spyOn(api, 'localModelRuntimeStatus');

    expect(await needsFirstRun(loaded({ theme: 'light' }))).toBe(false);
    expect(status).not.toHaveBeenCalled();
    expect(readFirstRunOutcome()).toBe('connected');
    // The catalog default, saved over the settings the launch loaded.
    expect(savedDefault()).toEqual({ providerType: 'anthropic', model: 'claude-opus-5' });
    expect(saved.at(-1)?.theme).toBe('light');
    expect(useSettingsStore.getState().settings?.defaultProvider?.providerType).toBe('anthropic');
  });

  it('opens for a new install even when Ollama serves a chat model, and picks nothing for them', async () => {
    vi.spyOn(api, 'hasApiKey').mockResolvedValue(false);
    const status = vi.spyOn(api, 'localModelRuntimeStatus').mockResolvedValue(runtime(true, ['qwen3:14b', 'gemma4:e4b']));

    expect(await needsFirstRun(loaded())).toBe(true);
    expect(status).not.toHaveBeenCalled();
    expect(readFirstRunOutcome()).toBeNull();
    expect(saved).toEqual([]);
  });

  it('never opens for a signed-in ChatGPT plan: its first model becomes the default, before any stored key', async () => {
    const hasApiKey = vi.spyOn(api, 'hasApiKey').mockResolvedValue(true);
    vi.spyOn(api, 'chatgptStatus').mockResolvedValue(signedIn);

    expect(await needsFirstRun(loaded())).toBe(false);
    expect(hasApiKey).not.toHaveBeenCalled();
    expect(savedDefault()).toEqual({ providerType: 'chatgpt', model: 'plan-model-one' });
    expect(readFirstRunOutcome()).toBe('connected');
  });

  it('opens when the ChatGPT plan cannot run: signed out, plan use off, or no models', async () => {
    vi.spyOn(api, 'hasApiKey').mockResolvedValue(false);
    const plan = vi.spyOn(api, 'chatgptStatus');
    for (const change of [{ state: 'signed_out' as const }, { planEnabled: false }, { models: [] }]) {
      plan.mockResolvedValue({ ...signedIn, ...change });
      expect(await needsFirstRun(loaded()), JSON.stringify(change)).toBe(true);
    }
    expect(saved).toEqual([]);
  });

  it('preserves valid keyed defaults and explicit local defaults when Ollama is down', async () => {
    const hasApiKey = vi.spyOn(api, 'hasApiKey').mockImplementation(async (provider) => provider === 'openai');
    const status = vi.spyOn(api, 'localModelRuntimeStatus').mockResolvedValue(runtime(false, []));
    const cases: Partial<AppSettings>[] = [
      // An upgrade whose default is Ollama, though Ollama is down this launch.
      { defaultProvider: { providerType: 'ollama', model: 'gemma4:e4b' } },
      { defaultProvider: { providerType: 'openai', model: 'gpt-5.5' } },
    ];
    for (const settings of cases) {
      storage.clear();
      expect(await needsFirstRun(loaded(settings)), JSON.stringify(settings)).toBe(false);
      expect(readFirstRunOutcome()).toBe('connected');
    }
    expect(hasApiKey.mock.calls).toEqual([['openai']]);
    expect(status).toHaveBeenCalledTimes(1);
    expect(saved).toEqual([]);
  });

  it('treats a key provider whose key is gone as no model: a stored key elsewhere takes over', async () => {
    vi.spyOn(api, 'hasApiKey').mockImplementation(async (provider) => provider === 'openai');

    expect(await needsFirstRun(loaded({ defaultProvider: { providerType: 'anthropic', model: 'claude-sonnet-5' } }))).toBe(
      false
    );
    expect(savedDefault()).toEqual({ providerType: 'openai', model: 'gpt-5.5' });
  });

  it('treats the managed default as no model, even with a sign-in an earlier build saved', async () => {
    expect(await savedDefaultRuns(FRESH_INSTALL)).toBe(false);
    expect(await savedDefaultRuns({ ...FRESH_INSTALL, accountMode: 'local' })).toBe(false);
    expect(
      await savedDefaultRuns({
        defaultProvider: { providerType: 'glasswork_cloud', model: 'glassrouter/auto' },
      } as AppSettings)
    ).toBe(false);
    expect(await savedDefaultRuns({ defaultProvider: { providerType: 'openai', model: ' ' } } as AppSettings)).toBe(false);
    expect(await savedDefaultRuns({ ...FRESH_INSTALL, accountMode: 'cloud' })).toBe(false);
  });

  it('runs a key provider only with a stored key, and Ollama without one', async () => {
    const hasApiKey = vi.spyOn(api, 'hasApiKey').mockImplementation(async (provider) => provider === 'openai');
    const runs = (providerType: string, model: string) =>
      savedDefaultRuns({ defaultProvider: { providerType, model } } as AppSettings);

    expect(await runs('openai', 'gpt-5.5')).toBe(true);
    expect(await runs('anthropic', 'claude-opus-5')).toBe(false);
    expect(await runs('google', 'gemini-3.7-flash')).toBe(false);
    vi.spyOn(api, 'localModelRuntimeStatus').mockResolvedValue(runtime(true, ['gemma4:e4b']));
    expect(await runs('ollama', 'gemma4:e4b')).toBe(true);
    expect(hasApiKey).not.toHaveBeenCalledWith('ollama');
  });

  it('opens, changing nothing, when the settings or the checks fail: the screen offers Skip', async () => {
    const hasApiKey = vi.spyOn(api, 'hasApiKey').mockResolvedValue(true);
    expect(await needsFirstRun(loaded(FRESH_INSTALL, 'settings unreadable'))).toBe(true);
    expect(hasApiKey).not.toHaveBeenCalled();

    hasApiKey.mockRejectedValue(new Error('keychain locked'));
    vi.spyOn(api, 'localModelRuntimeStatus').mockRejectedValue(new Error('ipc down'));
    vi.spyOn(console, 'error').mockImplementation(() => {});
    expect(await needsFirstRun(loaded())).toBe(true);
    expect(readFirstRunOutcome()).toBeNull();
    expect(saved).toEqual([]);
  });

  it('keeps the chosen provider when the vault cannot confirm its key', async () => {
    vi.spyOn(api, 'hasApiKey').mockImplementation(async (provider) => {
      if (provider === 'openai') throw new Error('vault locked');
      return provider === 'anthropic';
    });
    const settings = { defaultProvider: { providerType: 'openai', model: 'gpt-5.5' } } as AppSettings;
    expect(await needsFirstRun(loaded(settings))).toBe(true);
    expect(await adoptSavedKeyAsDefault(['anthropic'])).toBeNull();
    expect(saved).toEqual([]);
  });

  it('opens when the detected model cannot be saved as the default', async () => {
    vi.spyOn(api, 'hasApiKey').mockResolvedValue(true);
    vi.mocked(api.updateSettings).mockRejectedValue(new Error('disk full'));

    expect(await needsFirstRun(loaded())).toBe(true);
    expect(readFirstRunOutcome()).toBeNull();
  });

  it('stays closed after a skip, without waiting for settings, reading a key or asking Ollama', async () => {
    const hasApiKey = vi.spyOn(api, 'hasApiKey').mockResolvedValue(false);
    const status = vi.spyOn(api, 'localModelRuntimeStatus').mockResolvedValue(runtime(false, []));
    recordFirstRunOutcome('skipped');
    const neverLoads = new Promise<void>(() => {});

    expect(await needsFirstRun(neverLoads)).toBe(false);
    expect(await needsFirstRun(neverLoads)).toBe(false);
    expect(hasApiKey).not.toHaveBeenCalled();
    expect(status).not.toHaveBeenCalled();
    expect(storage.get(FIRST_RUN_KEY)).toBe('skipped');
  });

  it('ignores an unknown recorded value', () => {
    storage.set(FIRST_RUN_KEY, 'true');
    expect(readFirstRunOutcome()).toBeNull();
  });
});

describe('a key saved in Settings > Models', () => {
  let keys: Record<string, string>;
  let saved: AppSettings[];
  const withDefault = (providerType: string, model: string) =>
    useSettingsStore.setState({
      settings: { ...FRESH_INSTALL, defaultProvider: { providerType, model } } as AppSettings,
      error: null,
    });

  beforeEach(() => {
    keys = {};
    saved = [];
    useSettingsStore.setState({ _apiKeyStored: new Map(), settings: FRESH_INSTALL, error: null });
    vi.spyOn(api, 'llmProviderCatalog').mockRejectedValue(new Error('no host'));
    vi.spyOn(api, 'hasApiKey').mockImplementation(async (provider) => provider in keys);
    vi.spyOn(api, 'updateSettings').mockImplementation(async (settings) => void saved.push(settings));
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("makes that provider's catalog default the default when the saved one cannot run", async () => {
    keys = { anthropic: 'sk-ant' };
    expect(await adoptSavedKeyAsDefault(['anthropic'])).toEqual({
      providerType: 'anthropic',
      providerName: 'Anthropic',
      model: 'claude-opus-5',
    });
    expect(saved.at(-1)?.defaultProvider).toEqual({ providerType: 'anthropic', model: 'claude-opus-5' });

    // A key provider whose key is gone cannot run either.
    withDefault('google', 'gemini-3.7-flash');
    keys = { openai: 'sk-openai' };
    expect((await adoptSavedKeyAsDefault(['openai']))?.model).toBe('gpt-5.5');
  });

  it('never replaces a default that runs', async () => {
    keys = { openai: 'sk-openai', anthropic: 'sk-ant' };
    for (const [providerType, model] of [
      ['openai', 'gpt-5.5'],
      // Its own key just saved: the user's model choice stays.
      ['anthropic', 'claude-sonnet-5'],
      ['ollama', 'gemma4:e4b'],
    ]) {
      withDefault(providerType, model);
      expect(await adoptSavedKeyAsDefault(['anthropic']), providerType).toBeNull();
    }
    expect(saved).toEqual([]);
  });

  it('tries the providers in the order given: the keys a save stored, then other stored keys', async () => {
    keys = { anthropic: 'sk-ant', openai: 'sk-openai' };
    expect((await adoptSavedKeyAsDefault(['openai', 'anthropic']))?.providerType).toBe('openai');
    withDefault('glasswork_pro', 'glassrouter/auto');
    expect((await adoptSavedKeyAsDefault(['anthropic', 'openai']))?.providerType).toBe('anthropic');
    expect(saved.map((settings) => settings.defaultProvider?.providerType)).toEqual(['openai', 'anthropic']);
  });
});

describe('a ChatGPT sign-in', () => {
  const models = [
    { slug: 'gpt-5.6-sol', displayName: 'GPT-5.6 Sol' },
    { slug: 'gpt-5.6-terra', displayName: 'GPT-5.6 Terra' },
  ];
  const start = (providerType: string, model: string, keys: string[] = []) => {
    useSettingsStore.setState({
      _apiKeyStored: new Map(),
      settings: { ...FRESH_INSTALL, defaultProvider: { providerType, model } } as AppSettings,
      error: null,
    });
    vi.spyOn(api, 'llmProviderCatalog').mockRejectedValue(new Error('no host'));
    vi.spyOn(api, 'hasApiKey').mockImplementation(async (provider) => keys.includes(provider));
    return vi.spyOn(api, 'updateSettings').mockResolvedValue(undefined);
  };

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("makes the plan's first model the default only when the saved one cannot run", async () => {
    const save = start('glasswork_pro', 'glassrouter/auto');
    expect(await adoptChatGptModelAsDefault(models)).toEqual(models[0]);
    expect(save.mock.calls.at(-1)?.[0].defaultProvider).toEqual({ providerType: 'chatgpt', model: 'gpt-5.6-sol' });
  });

  it('leaves a default that runs alone, and does nothing with no models', async () => {
    let save = start('openai', 'gpt-5.5', ['openai']);
    expect(await adoptChatGptModelAsDefault(models)).toBeNull();
    expect(save).not.toHaveBeenCalled();
    save = start('chatgpt', 'gpt-5.6-terra');
    expect(await adoptChatGptModelAsDefault(models)).toBeNull();
    expect(save).not.toHaveBeenCalled();
    save = start('glasswork_pro', 'glassrouter/auto');
    expect(await adoptChatGptModelAsDefault([])).toBeNull();
    expect(save).not.toHaveBeenCalled();
  });

  it('is never replaced by a paid key, even while signed out', async () => {
    const save = start('chatgpt', 'gpt-5.6-sol', ['openai']);
    expect(await savedDefaultRuns(useSettingsStore.getState().settings!)).toBe(true);
    expect(await adoptSavedKeyAsDefault(['openai'])).toBeNull();
    expect(save).not.toHaveBeenCalled();
  });
});

describe('local models', () => {
  it("offers only the models the host says can chat, never an unreachable runtime's", () => {
    // A custom-named embedder listed first: only Ollama's capability report
    // (the host's chatModels) can tell it from a chat model.
    expect(ollamaChatModels(runtime(true, ['team-retriever:latest', 'llama3.1:8b'], ['llama3.1:8b']))).toEqual([
      'llama3.1:8b',
    ]);
    expect(ollamaChatModels(runtime(false, ['llama3.1:8b'], ['llama3.1:8b']))).toEqual([]);
    expect(ollamaChatModels(null)).toEqual([]);
  });


  it('suggests the default local model docs/providers.md names', () => {
    const tag = defaultLocalModelTag(LOCAL_MODEL_CATALOG_FALLBACK);
    expect(tag).toBe('gemma4:e4b');
    const providersDoc = readFileSync(new URL('../../../../docs/providers.md', import.meta.url), 'utf8');
    expect(providersDoc).toMatch(new RegExp(`\\| default \\| [^|]*\\(\`${tag}\`\\)`));
  });
});

describe('key check copy', () => {
  it('explains each failed key check in words the user can act on, keeping the provider detail', () => {
    const detail = 'Provider detail.';
    const said = (outcome: Parameters<typeof keyCheckProblem>[2]['outcome']) =>
      keyCheckProblem('OpenAI', 'gpt-5.5', { outcome, detail });

    expect(said('invalid_key')).toEqual({
      headline: 'OpenAI refused this key. Check that you copied all of it and that its account can use gpt-5.5.',
      detail,
      tone: 'error',
    });
    expect(said('billing').headline).toBe(
      'OpenAI accepted the key, but the account needs credit or a plan change.'
    );
    expect(said('billing').tone).toBe('caution');
    expect(said('unreachable').headline).toBe(
      'Could not reach OpenAI. Check your internet connection, then try again.'
    );
    expect(said('failed')).toEqual({ headline: 'OpenAI returned an error.', detail, tone: 'error' });
  });
});
