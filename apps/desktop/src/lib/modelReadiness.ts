import { CHATGPT_CONNECTION_ENDED, CHATGPT_PLAN_STOPPED_BY_OPENAI, CHATGPT_PROVIDER_ID } from '@/lib/chatgptPlan';
import type { AppSettings } from '@/lib/ipc/settings';
import { PRODUCT_AVAILABILITY } from '@/lib/productAvailability';
import { api, loadProviderInfo, MANAGED_PROVIDER_IDS } from '@/lib/tauri';
import type { LocalModelRuntimeStatus } from '@/lib/ipc/models';
import { create } from 'zustand';
import { useSettingsStore } from '@/stores/settingsStore';

// All interactive surfaces use this preflight before creating a run.
export const NO_MODEL_CONNECTED_MESSAGE =
  "No model provider is connected yet. Connect your ChatGPT plan or add a provider API key in Settings > Models, or pick a local model in the composer's model picker, then send your request again.";

function missingKeyMessage(providerName: string): string {
  return `GlassWork has no ${providerName} API key. Add one in Settings > Models, or pick another model in the composer's model picker, then send your request again.`;
}

const CHATGPT_SIGNED_OUT_MESSAGE =
  "The selected model runs on your ChatGPT plan, and GlassWork is signed out of ChatGPT. Sign in again, or pick another model in the composer's model picker.";

const CHATGPT_PLAN_OFF_MESSAGE =
  "GlassWork is signed in to ChatGPT, but plan use is off. Turn it on in Settings > Models, or pick another model in the composer's model picker, then send your request again.";

const CHATGPT_ENDED_MESSAGE =
  `${CHATGPT_CONNECTION_ENDED} You can also pick another model in the composer's model picker.`;

const CHATGPT_PLAN_STOPPED_MESSAGE =
  `${CHATGPT_PLAN_STOPPED_BY_OPENAI} Turn on plan use again in Settings > Models, or pick another model in the composer's model picker, then send your request again.`;

/** Whether a new ChatGPT sign-in is all a setup message asks for. */
export function needsChatGptSignIn(message: string | null): boolean {
  return message === CHATGPT_SIGNED_OUT_MESSAGE || message === CHATGPT_ENDED_MESSAGE;
}

/** Whether a setup message is about the ChatGPT sign-in, not an API key. */
export function isChatGptSetupMessage(message: string | null): boolean {
  return needsChatGptSignIn(message) || message === CHATGPT_PLAN_OFF_MESSAGE || message === CHATGPT_PLAN_STOPPED_MESSAGE;
}

const OLLAMA_NOT_RUNNING_MESSAGE =
  'The selected local model needs Ollama running on this machine. Start Ollama, or add a provider API key in Settings > Models and pick that model instead.';

const OLLAMA_MODEL_UNAVAILABLE_MESSAGE =
  'The selected Ollama model is not ready to run locally. Choose an installed local model or add a provider API key.';

export function isOllamaCloudTag(model: string): boolean {
  return /(?::cloud|-cloud|:remote)$/.test(model.trim().toLowerCase().replace(/:latest$/, ''));
}

export function localOllamaChatModels(
  status: Pick<LocalModelRuntimeStatus, 'reachable' | 'chatModels'> | null
): string[] {
  return status?.reachable ? status.chatModels.filter((model) => !isOllamaCloudTag(model)) : [];
}

export function isInstalledLocalOllamaChatModel(
  status: Pick<LocalModelRuntimeStatus, 'reachable' | 'chatModels'> | null,
  model: string
): boolean {
  const normalized = (name: string) => name.trim().toLowerCase().replace(/:latest$/, '');
  return localOllamaChatModels(status).some((name) => normalized(name) === normalized(model));
}

export const useModelSetupPrompt = create<{
  message: string | null;
  show: (message: string) => void;
  dismiss: () => void;
}>((set) => ({
  message: null,
  show: (message) => set({ message }),
  dismiss: () => set({ message: null }),
}));

type ReadinessSettings = Pick<AppSettings, 'accountMode'> | null | undefined;

/** Whether the managed provider can serve a run in this build. */
export function managedProviderRuns(settings: ReadinessSettings): boolean {
  return PRODUCT_AVAILABILITY.cloudAccountUi && settings?.accountMode === 'cloud';
}

/**
 * The display name of `providerType` when it runs on the user's own API key
 * and none is stored, else null. A run reads the stored key itself in the
 * backend, so a run that would start with no key (which the provider
 * adapter refuses: `missing_api_key_error` in `llm/openai_compat.rs`) stops
 * here with a guided message instead.
 */
export async function missingKeyProviderName(providerType: string): Promise<string | null> {
  if (MANAGED_PROVIDER_IDS.has(providerType)) return null;
  const info = (await loadProviderInfo())[providerType];
  if (!info?.requiresKey) return null;
  return (await useSettingsStore.getState().hasApiKey(providerType)) ? null : info.name;
}

/** Why `provider` cannot serve a run right now, or null when the run should proceed. */
export async function unusableProviderMessage(
  provider: { providerType: string; model: string } | null | undefined,
  settings: ReadinessSettings
): Promise<string | null> {
  if (!provider?.providerType?.trim() || !provider.model?.trim()) {
    return NO_MODEL_CONNECTED_MESSAGE;
  }
  if (MANAGED_PROVIDER_IDS.has(provider.providerType)) {
    return managedProviderRuns(settings) ? null : NO_MODEL_CONNECTED_MESSAGE;
  }
  if (provider.providerType === CHATGPT_PROVIDER_ID) {
    const status = await api.chatgptStatus().catch(() => null);
    if (status?.state === 'signed_out' && status.ended) return CHATGPT_ENDED_MESSAGE;
    if (status?.state !== 'signed_in') return CHATGPT_SIGNED_OUT_MESSAGE;
    if (status.planEnabled) return null;
    return status.planStopped ? CHATGPT_PLAN_STOPPED_MESSAGE : CHATGPT_PLAN_OFF_MESSAGE;
  }
  const keyless = await missingKeyProviderName(provider.providerType);
  if (keyless) return useSettingsStore.getState().keyReadErrors.get(provider.providerType) ?? missingKeyMessage(keyless);
  if (provider.providerType === 'ollama') {
    if (isOllamaCloudTag(provider.model)) return OLLAMA_MODEL_UNAVAILABLE_MESSAGE;
    try {
      const status = await api.localModelRuntimeStatus();
      if (!status.reachable) return OLLAMA_NOT_RUNNING_MESSAGE;
      if (!isInstalledLocalOllamaChatModel(status, provider.model)) {
        return OLLAMA_MODEL_UNAVAILABLE_MESSAGE;
      }
    } catch {
      return OLLAMA_NOT_RUNNING_MESSAGE;
    }
  }
  return null;
}

/** A blocked send opens setup without starting a run. */
export async function guideToUsableModel(
  provider: { providerType: string; model: string } | null | undefined,
  settings: ReadinessSettings
): Promise<boolean> {
  const message = await unusableProviderMessage(provider, settings);
  if (!message) return false;
  useModelSetupPrompt.getState().show(message);
  return true;
}
