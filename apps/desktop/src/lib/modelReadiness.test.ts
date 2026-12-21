import { afterEach, describe, expect, it, vi } from 'vitest';
import { api } from '@/lib/tauri';
import { useSettingsStore } from '@/stores/settingsStore';
import {
  guideToUsableModel,
  managedProviderRuns,
  missingKeyProviderName,
  NO_MODEL_CONNECTED_MESSAGE,
  unusableProviderMessage,
  useModelSetupPrompt,
} from './modelReadiness';

type RuntimeStatus = Awaited<ReturnType<typeof api.localModelRuntimeStatus>>;

const settings = (accountMode?: 'local' | 'cloud') => ({ accountMode });

/** The keychain as the store reads it: the providers with a non-blank key. */
const storedKeys = (providers: string[]) => {
  useSettingsStore.setState({ _apiKeyStored: new Map() });
  vi.spyOn(api, 'llmProviderCatalog').mockRejectedValue(new Error('no host'));
  return vi.spyOn(api, 'hasApiKey').mockImplementation(async (provider) => providers.includes(provider));
};

afterEach(() => {
  vi.restoreAllMocks();
  useModelSetupPrompt.getState().dismiss();
});

describe('unusableProviderMessage', () => {
  it('blocks the managed default, even with a sign-in an earlier build saved', async () => {
    for (const providerType of ['glasswork_pro', 'glasswork_cloud']) {
      for (const accountMode of ['local', 'cloud', undefined] as const) {
        expect(
          await unusableProviderMessage({ providerType, model: 'glassrouter/auto' }, settings(accountMode)),
          `${providerType} with accountMode ${accountMode}`
        ).toBe(NO_MODEL_CONNECTED_MESSAGE);
      }
    }
    expect(managedProviderRuns(settings('cloud'))).toBe(false);
  });

  it('blocks a missing provider or model with the same message', async () => {
    expect(await unusableProviderMessage(null, settings('local'))).toBe(NO_MODEL_CONNECTED_MESSAGE);
    expect(await unusableProviderMessage({ providerType: 'openai', model: ' ' }, settings('local'))).toBe(
      NO_MODEL_CONNECTED_MESSAGE
    );
  });

  it('guides users to their own keys or a local model without naming a managed service', () => {
    expect(NO_MODEL_CONNECTED_MESSAGE).toMatch(/provider API key in Settings > Models/);
    expect(NO_MODEL_CONNECTED_MESSAGE).toMatch(/local model in the composer's model picker/);
    expect(NO_MODEL_CONNECTED_MESSAGE).not.toMatch(/GlassRouter|GlassWork Pro|credit|account/i);
  });

  it('blocks a key provider with no stored key, naming the provider', async () => {
    const hasApiKey = storedKeys([]);
    for (const providerType of ['anthropic', 'openai']) {
      const message = await unusableProviderMessage({ providerType, model: 'm' }, settings('local'));
      expect(message, providerType).toMatch(/^GlassWork has no (Anthropic|OpenAI) API key\. Add one in Settings > Models/);
    }
    expect(hasApiKey).toHaveBeenCalledWith('anthropic');
    expect(await missingKeyProviderName('openai')).toBe('OpenAI');
  });

  it('requires Ollama to report the selected local completion model', async () => {
    const status = vi.spyOn(api, 'localModelRuntimeStatus');
    status.mockResolvedValue({ reachable: false } as RuntimeStatus);
    expect(await unusableProviderMessage({ providerType: 'ollama', model: 'gemma4:e4b' }, settings('local'))).toMatch(
      /Ollama/
    );
    status.mockResolvedValue({ reachable: true, chatModels: [] } as unknown as RuntimeStatus);
    expect(await unusableProviderMessage({ providerType: 'ollama', model: 'gemma4:e4b' }, settings('local'))).toMatch(
      /not ready to run locally/
    );
    status.mockResolvedValue({ reachable: true, chatModels: ['gemma4:e4b'] } as unknown as RuntimeStatus);
    expect(await unusableProviderMessage({ providerType: 'ollama', model: 'gemma4:e4b' }, settings('local'))).toBeNull();
  });

  it('allows a key provider with its key stored but blocks on a failed Ollama probe', async () => {
    const hasApiKey = storedKeys(['anthropic']);
    expect(
      await unusableProviderMessage({ providerType: 'anthropic', model: 'claude-sonnet-4-6' }, settings('local'))
    ).toBeNull();
    vi.spyOn(api, 'localModelRuntimeStatus').mockRejectedValue(new Error('ipc down'));
    expect(await unusableProviderMessage({ providerType: 'ollama', model: 'gemma4:e4b' }, settings('local'))).toMatch(/Ollama/);
    // Neither Ollama nor an unknown provider takes a key, so none is read.
    expect(await missingKeyProviderName('custom-endpoint')).toBeNull();
    expect(hasApiKey.mock.calls).toEqual([['anthropic']]);
  });
});

describe('guideToUsableModel', () => {
  it('prompts for model setup instead of starting a run on a saved cloud tag', async () => {
    const status = vi.spyOn(api, 'localModelRuntimeStatus');
    for (const model of ['kimi-k2.5:cloud', 'example-cloud:latest', 'test:remote']) {
      expect(await guideToUsableModel({ providerType: 'ollama', model }, settings())).toBe(true);
      expect(useModelSetupPrompt.getState().message).toMatch(/not ready to run locally/);
    }
    expect(status).not.toHaveBeenCalled();
  });

  it('does nothing for a model that can run', async () => {
    storedKeys(['openai']);
    expect(await guideToUsableModel({ providerType: 'openai', model: 'gpt-5.5' }, settings())).toBe(false);
    expect(useModelSetupPrompt.getState().message).toBeNull();
  });
});
