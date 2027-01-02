import { afterEach, describe, expect, it, vi } from 'vitest';
import { api } from '@/lib/tauri';
import { useSettingsStore } from '@/stores/settingsStore';
import type { ChatGptStatus } from '@/lib/ipc/chatgpt';
import {
  guideToUsableModel,
  isChatGptSetupMessage,
  needsChatGptSignIn,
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

  it('guides users to their ChatGPT plan, their own keys or a local model without naming a managed service', () => {
    expect(NO_MODEL_CONNECTED_MESSAGE).toMatch(/your ChatGPT plan or add a provider API key in Settings > Models/);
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

describe('a model on the ChatGPT plan', () => {
  const plan = { providerType: 'chatgpt', model: 'gpt-5.6-sol' };
  const signedIn: ChatGptStatus = {
    state: 'signed_in', email: 'ana@example.com', planEnabled: true, ended: false, planStopped: false, models: [],
  };

  it('runs while signed in with plan use on, without asking for a key', async () => {
    const hasApiKey = storedKeys([]);
    vi.spyOn(api, 'chatgptStatus').mockResolvedValue(signedIn);
    expect(await unusableProviderMessage(plan, settings())).toBeNull();
    expect(hasApiKey).not.toHaveBeenCalled();
  });

  it('asks for a sign-in while signed out, still waiting, or unreadable, even with an OpenAI key stored', async () => {
    const hasApiKey = storedKeys(['openai']);
    const status = vi.spyOn(api, 'chatgptStatus');
    const signedOut: ChatGptStatus = { ...signedIn, state: 'signed_out', email: null, planEnabled: false };
    for (const answer of [
      () => Promise.resolve(signedOut),
      () => Promise.resolve<ChatGptStatus>({ ...signedOut, state: 'signing_in' }),
      () => Promise.reject(new Error('vault locked')),
    ]) {
      status.mockImplementation(answer);
      const message = await unusableProviderMessage(plan, settings());
      expect(message).toMatch(/signed out of ChatGPT\. Sign in again/);
      expect(isChatGptSetupMessage(message)).toBe(true);
    }
    expect(hasApiKey).not.toHaveBeenCalled();
  });

  it('asks for a new sign-in when that is enough, and says when OpenAI took plan use back', async () => {
    const status = vi.spyOn(api, 'chatgptStatus');
    for (const [answer, words, signInIsEnough] of [
      [{ ...signedIn, state: 'signed_out', email: null, planEnabled: false, ended: true }, /^Your ChatGPT connection has ended\. Reconnect to keep using your plan/, true],
      [{ ...signedIn, planEnabled: false, planStopped: true }, /^OpenAI no longer lets GlassWork use your ChatGPT plan\./, false],
    ] as [ChatGptStatus, RegExp, boolean][]) {
      status.mockResolvedValue(answer);
      const message = await unusableProviderMessage(plan, settings());
      expect(message).toMatch(words);
      expect(needsChatGptSignIn(message)).toBe(signInIsEnough);
      expect(isChatGptSetupMessage(message)).toBe(true);
    }
  });

  it('says when plan use is off, and opens the setup message instead of a run', async () => {
    vi.spyOn(api, 'chatgptStatus').mockResolvedValue({ ...signedIn, planEnabled: false });
    expect(await guideToUsableModel(plan, settings())).toBe(true);
    const { message } = useModelSetupPrompt.getState();
    expect(message).toMatch(/plan use is off\. Turn it on in Settings > Models/);
    expect(isChatGptSetupMessage(message)).toBe(true);
    expect(isChatGptSetupMessage(NO_MODEL_CONNECTED_MESSAGE)).toBe(false);
    expect(isChatGptSetupMessage(null)).toBe(false);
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
