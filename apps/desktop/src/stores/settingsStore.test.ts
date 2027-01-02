import { beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '@/lib/tauri';
import { useSettingsStore } from './settingsStore';
import { useWorkbenchTabsStore } from './workbenchTabsStore';
import type { AppSettings } from '@/lib/ipc/settings';
import { LOCAL_HASH_GR_EMBEDDING_MODEL, OPENAI_GR_EMBEDDING_MODEL } from '@/lib/grEmbedders';

vi.mock('@/lib/tauri', () => ({
  api: {
    getSettings: vi.fn(),
    hasApiKey: vi.fn(),
    setApiKey: vi.fn(),
    deleteApiKey: vi.fn(),
    updateSettings: vi.fn(),
  },
}));

describe('settings store API key cache', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useSettingsStore.setState({
      loading: false,
      error: null,
      _apiKeyStored: new Map(),
      keyReadErrors: new Map(),
      apiKeyVersion: 0,
    });
  });

  it('caches whether a provider key is stored without marking it changed', async () => {
    vi.mocked(api.hasApiKey).mockResolvedValue(true);

    expect(await useSettingsStore.getState().hasApiKey('zai')).toBe(true);
    expect(await useSettingsStore.getState().hasApiKey('zai')).toBe(true);

    expect(api.hasApiKey).toHaveBeenCalledTimes(1);
    expect(useSettingsStore.getState()._apiKeyStored.get('zai')).toBe(true);
    expect(useSettingsStore.getState().apiKeyVersion).toBe(0);
  });

  it('never caches a failed check, so the next one asks again', async () => {
    vi.mocked(api.hasApiKey).mockRejectedValueOnce(new Error('keychain locked')).mockResolvedValue(true);

    expect(await useSettingsStore.getState().hasApiKey('zai')).toBe(false);
    expect(useSettingsStore.getState().keyReadErrors.get('zai')).toBe('keychain locked');
    expect(await useSettingsStore.getState().hasApiKey('zai')).toBe(true);
    expect(useSettingsStore.getState().keyReadErrors.size).toBe(0);
  });

  it('bumps the key version when provider keys are saved or deleted', async () => {
    vi.mocked(api.setApiKey).mockResolvedValue();
    vi.mocked(api.deleteApiKey).mockResolvedValue();

    await useSettingsStore.getState().setApiKey('zai', 'zai-key');

    expect(api.setApiKey).toHaveBeenCalledWith('zai', 'zai-key');
    expect(useSettingsStore.getState()._apiKeyStored.get('zai')).toBe(true);
    expect(useSettingsStore.getState().apiKeyVersion).toBe(1);

    await useSettingsStore.getState().deleteApiKey('zai');

    expect(api.deleteApiKey).toHaveBeenCalledWith('zai');
    expect(await useSettingsStore.getState().hasApiKey('zai')).toBe(false);
    expect(api.hasApiKey).not.toHaveBeenCalled();
    expect(useSettingsStore.getState().apiKeyVersion).toBe(2);
  });

  it('persists the Glass Box ask-before-acting switch under agent settings', async () => {
    vi.mocked(api.updateSettings).mockResolvedValue();

    await useSettingsStore.getState().setAskBeforeActing(true);

    const settings = useSettingsStore.getState().settings;
    expect(settings?.agent.askBeforeActing).toBe(true);
    expect(settings?.agent.contextCompaction).toBe(true);
    expect(api.updateSettings).toHaveBeenCalledWith(settings);

    await useSettingsStore.getState().setAskBeforeActing(false);
    expect(useSettingsStore.getState().settings?.agent.askBeforeActing).toBe(false);
  });

  it('keeps the other window’s approval choice when switching models and fails closed on read errors', async () => {
    const { setDetached } = useWorkbenchTabsStore.getState();
    const { settings, setDefaultProvider, setAskBeforeActing } = useSettingsStore.getState();
    setDetached('sheet', 'sheet');
    try {
      vi.mocked(api.getSettings).mockResolvedValueOnce({
        ...settings!, agent: { ...settings!.agent, askBeforeActing: true },
      });
      vi.mocked(api.updateSettings).mockResolvedValueOnce();
      await setDefaultProvider('ollama', 'local');
      expect(vi.mocked(api.updateSettings).mock.lastCall![0].agent.askBeforeActing).toBe(true);
      vi.mocked(api.getSettings).mockRejectedValueOnce(new Error('read failed'));
      await expect(setAskBeforeActing(false)).rejects.toThrow('read failed');
      expect(api.updateSettings).toHaveBeenCalledTimes(1);
    } finally {
      setDetached('sheet', null);
      useSettingsStore.setState({ settings });
    }
  });

  it('keeps saved settings when the ask-before-acting write fails', async () => {
    vi.mocked(api.updateSettings).mockRejectedValue(new Error('disk full'));
    const before = useSettingsStore.getState().settings;

    await expect(useSettingsStore.getState().setAskBeforeActing(true)).rejects.toThrow(
      'disk full'
    );

    expect(useSettingsStore.getState().settings).toEqual(before);
    expect(useSettingsStore.getState().error).toContain('disk full');
  });

  it('remembers an effort level per model and forgets it on the default', async () => {
    vi.mocked(api.updateSettings).mockResolvedValue();
    const { setReasoningEffort } = useSettingsStore.getState();
    await setReasoningEffort('openai', 'model-a', 'high');
    await setReasoningEffort('anthropic', 'model-b', 'max');
    expect(useSettingsStore.getState().settings?.agent.reasoningEfforts).toEqual({
      'openai/model-a': 'high',
      'anthropic/model-b': 'max',
    });

    await setReasoningEffort('openai', 'model-a');
    expect(useSettingsStore.getState().settings?.agent.reasoningEfforts).toEqual({ 'anthropic/model-b': 'max' });
    expect(api.updateSettings).toHaveBeenLastCalledWith(useSettingsStore.getState().settings);
  });

  it('persists a Chat-scoped model without changing the app default', async () => {
    vi.mocked(api.updateSettings).mockResolvedValue();
    const appDefault = useSettingsStore.getState().settings?.defaultProvider;

    await useSettingsStore
      .getState()
      .setChatDefaultProvider('anthropic', 'claude-sonnet', 'https://example.test');

    const settings = useSettingsStore.getState().settings;
    expect(settings?.defaultProvider).toEqual(appDefault);
    expect(settings?.chat?.defaultProvider).toEqual({
      providerType: 'anthropic',
      model: 'claude-sonnet',
      baseUrl: 'https://example.test',
    });
    expect(api.updateSettings).toHaveBeenCalledWith(settings);
  });

  it('sets and clears the research answer override independently of the app model and retrieval settings', async () => {
    vi.mocked(api.updateSettings).mockResolvedValue();
    const appDefault = useSettingsStore.getState().settings?.defaultProvider;
    useSettingsStore.setState((state) => ({
      settings: {
        ...(state.settings ?? {}),
        groundedResearch: {
          autoImportPromptUrls: false,
        },
        gr: { cloudEmbeddings: true, embeddingModel: OPENAI_GR_EMBEDDING_MODEL },
      } as never,
    }));

    await useSettingsStore
      .getState()
      .setGroundedResearchDefaultProvider({ providerType: 'google', model: 'gemini-2.5-flash' });

    const settings = useSettingsStore.getState().settings;
    expect(settings?.defaultProvider).toEqual(appDefault);
    expect(settings?.groundedResearch).toEqual({
      autoImportPromptUrls: false,
      defaultProvider: {
        providerType: 'google',
        model: 'gemini-2.5-flash',
        baseUrl: undefined,
      },
    });
    expect(api.updateSettings).toHaveBeenCalledWith(settings);

    await useSettingsStore.getState().setGroundedResearchDefaultProvider(undefined);
    const saved = vi.mocked(api.updateSettings).mock.lastCall![0];
    expect(saved.defaultProvider).toEqual(appDefault);
    expect(saved.groundedResearch?.defaultProvider).toBeUndefined();
    expect(saved.groundedResearch?.autoImportPromptUrls).toBe(false);
    expect(saved.gr).toEqual({ cloudEmbeddings: true, embeddingModel: OPENAI_GR_EMBEDDING_MODEL });
    vi.mocked(api.getSettings).mockResolvedValue(saved);
    await useSettingsStore.getState().fetchSettings();
    expect(useSettingsStore.getState().settings?.groundedResearch?.defaultProvider).toBeUndefined();
  });

  it('persists the Grounded Research embedder and keeps the legacy cloud flag in sync', async () => {
    vi.mocked(api.updateSettings).mockResolvedValue();

    await useSettingsStore.getState().setGroundedResearchEmbeddingModel(OPENAI_GR_EMBEDDING_MODEL);
    expect(useSettingsStore.getState().settings?.gr).toEqual({
      cloudEmbeddings: true,
      embeddingModel: OPENAI_GR_EMBEDDING_MODEL,
    });

    await useSettingsStore
      .getState()
      .setGroundedResearchEmbeddingModel(LOCAL_HASH_GR_EMBEDDING_MODEL);

    const settings = useSettingsStore.getState().settings;
    expect(settings?.gr?.embeddingModel).toBe(LOCAL_HASH_GR_EMBEDDING_MODEL);
    expect(settings?.gr?.cloudEmbeddings).toBe(false);
    expect(api.updateSettings).toHaveBeenCalledWith(settings);
  });

  it('indexes on-device until OpenAI is picked: a fresh install, and a file that chose nothing', async () => {
    const loaded = async (gr: AppSettings['gr']) => {
      vi.mocked(api.getSettings).mockResolvedValue({ defaultProvider: null, gr } as unknown as AppSettings);
      await useSettingsStore.getState().fetchSettings();
      return useSettingsStore.getState().settings?.gr;
    };

    // GrSettings::default, as the host answers a fresh install.
    expect(await loaded({ cloudEmbeddings: false, embeddingModel: null })).toEqual({
      cloudEmbeddings: false,
      embeddingModel: LOCAL_HASH_GR_EMBEDDING_MODEL,
    });
    // A file from before the picker: its true has always meant OpenAI.
    expect(await loaded({ cloudEmbeddings: true, embeddingModel: null })).toEqual({
      cloudEmbeddings: true,
      embeddingModel: OPENAI_GR_EMBEDDING_MODEL,
    });
    // A saved OpenAI pick stays OpenAI.
    expect(await loaded({ cloudEmbeddings: true, embeddingModel: OPENAI_GR_EMBEDDING_MODEL })).toEqual({
      cloudEmbeddings: true,
      embeddingModel: OPENAI_GR_EMBEDDING_MODEL,
    });
  });
});
