import type { ApiKeyCheck, LocalModelCatalog } from '@/lib/ipc/models';
import { CHATGPT_PROVIDER_ID } from '@/lib/chatgptPlan';
import type { ChatGptModel } from '@/lib/ipc/chatgpt';
import type { AppSettings } from '@/lib/ipc/settings';
import {
  isInstalledLocalOllamaChatModel,
  isOllamaCloudTag,
  localOllamaChatModels as ollamaChatModels,
  managedProviderRuns,
  missingKeyProviderName,
} from '@/lib/modelReadiness';
import { api, apiKeyProviders, loadProviderInfo, MANAGED_PROVIDER_IDS } from '@/lib/tauri';
import { useSettingsStore } from '@/stores/settingsStore';

export { ollamaChatModels };

/**
 * The first-run "Connect a model" screen's one rule: it shows at launch
 * until the user answers it once — by connecting a model, by going to
 * Settings > Models for their own keys, or by choosing Skip for now — or
 * until a launch finds a model they already set up (a saved default that
 * runs, a signed-in ChatGPT plan, or a stored provider key). Ollama being
 * on this computer is not such a choice: the screen offers it. Either way
 * the outcome is recorded here and GlassWork never opens the screen on its
 * own again; Settings > Models and the composer's model picker change
 * models after. A key saved in Settings > Models applies the
 * gate's rule too (`adoptSavedKeyAsDefault`).
 */
export const FIRST_RUN_KEY = 'glasswork:first-run';

export type FirstRunOutcome = 'connected' | 'skipped';

export function readFirstRunOutcome(): FirstRunOutcome | null {
  try {
    const value = localStorage.getItem(FIRST_RUN_KEY);
    return value === 'connected' || value === 'skipped' ? value : null;
  } catch {
    return null;
  }
}

export function recordFirstRunOutcome(outcome: FirstRunOutcome): void {
  try {
    localStorage.setItem(FIRST_RUN_KEY, outcome);
  } catch {
    // Unrecorded, the screen shows again next launch; it never blocks this one.
  }
}

/** The `ollama pull` tag for the catalog's default local model. */
export function defaultLocalModelTag(catalog: LocalModelCatalog): string | null {
  return catalog.models.find((entry) => entry.id === catalog.defaultModelId)?.model ?? null;
}

/**
 * Whether the saved default model can run as it is: the one rule for an
 * unusable default, which the launch gate and a key saved in Settings >
 * Models both apply. A fresh install's managed default cannot run, nor can
 * a key provider with no stored key, by the same rules every surface's
 * pre-run check applies. Ollama counts even while it is down: it is the
 * user's own choice, and the pre-run check tells them to start it.
 */
export async function savedDefaultRuns(settings: AppSettings): Promise<boolean> {
  const { providerType, model } = settings.defaultProvider ?? {};
  if (!providerType?.trim() || !model?.trim()) return false;
  if (MANAGED_PROVIDER_IDS.has(providerType)) return managedProviderRuns(settings);
  // Signed out or not, the plan is the person's own choice, and the pre-run
  // check tells them to sign in. Replacing it with a stored key's model would
  // spend money they chose not to spend.
  if (providerType === CHATGPT_PROVIDER_ID) return true;
  if (providerType === 'ollama') {
    if (isOllamaCloudTag(model)) return false;
    const status = await api.localModelRuntimeStatus().catch(() => null);
    // Don't override an explicit local choice just because the daemon is down.
    return !status?.reachable || isInstalledLocalOllamaChatModel(status, model);
  }
  return !(await missingKeyProviderName(providerType));
}

export interface AdoptedDefault {
  providerType: string;
  providerName: string;
  model: string;
}

/**
 * After keys for `providerIds` are stored outside the first-run screen, make
 * the first of those providers (in the order given) with a catalog default
 * model the app default, the model the gate would pick, but only when the
 * saved default cannot run. A default that runs is never replaced. Returns
 * the new default, or null.
 */
export async function adoptSavedKeyAsDefault(providerIds: string[]): Promise<AdoptedDefault | null> {
  const { settings, setDefaultProvider } = useSettingsStore.getState();
  if (!settings || (await savedDefaultRuns(settings))) return null;
  // A locked vault does not mean the user's chosen key is gone.
  if (useSettingsStore.getState().keyReadErrors.has(settings.defaultProvider?.providerType ?? '')) return null;
  const providers = apiKeyProviders(await loadProviderInfo());
  const provider = providerIds
    .map((providerId) => providers.find(({ id, defaultModel }) => id === providerId && defaultModel))
    .find((entry) => entry !== undefined);
  if (!provider) return null;
  await setDefaultProvider(provider.id, provider.defaultModel);
  return { providerType: provider.id, providerName: provider.name, model: provider.defaultModel };
}

/**
 * After a ChatGPT sign-in, make the plan's first model the app default, but
 * only when the saved default cannot run. Returns that model, or null.
 */
export async function adoptChatGptModelAsDefault(models: ChatGptModel[]): Promise<ChatGptModel | null> {
  const { settings, setDefaultProvider } = useSettingsStore.getState();
  const [first] = models;
  if (!first || !settings || (await savedDefaultRuns(settings))) return null;
  await setDefaultProvider(CHATGPT_PROVIDER_ID, first.slug);
  return first;
}

/** A model the person already set up: the first model of a signed-in ChatGPT
 *  plan, which costs nothing beyond the plan, else the catalog default of the
 *  first provider with a stored key. */
async function detectUsableModel(): Promise<{ providerType: string; model: string } | null> {
  const plan = await api.chatgptStatus().catch(() => null);
  if (plan?.state === 'signed_in' && plan.planEnabled && plan.models[0]) {
    return { providerType: CHATGPT_PROVIDER_ID, model: plan.models[0].slug };
  }
  const providers = apiKeyProviders(await loadProviderInfo()).filter((provider) => provider.defaultModel);
  // The store's reader caches each answer, so the composer's model picker
  // reuses these reads instead of asking the keychain again.
  const hasApiKey = useSettingsStore.getState().hasApiKey;
  const stored = await Promise.all(providers.map(({ id }) => hasApiKey(id)));
  const keyed = providers.find((_, index) => stored[index]);
  return keyed ? { providerType: keyed.id, model: keyed.defaultModel } : null;
}

/**
 * Whether this launch opens on the first-run screen. `settingsLoaded` is the
 * launch's own settings fetch: the gate may save a new default model, and
 * the store saves the whole settings object, so it must hold the real
 * settings first. A saved default that runs needs no screen; otherwise a
 * detected plan or key becomes the default, so the first send works.
 * A failed check counts as "no model": the screen offers Skip, so it can
 * never trap.
 */
export async function needsFirstRun(settingsLoaded: Promise<void>): Promise<boolean> {
  if (readFirstRunOutcome()) return false;
  await settingsLoaded;
  const { settings, error, setDefaultProvider } = useSettingsStore.getState();
  // Unread settings: save nothing over them here; the screen offers Skip.
  if (error || !settings) return true;
  if (!(await savedDefaultRuns(settings))) {
    if (useSettingsStore.getState().keyReadErrors.has(settings.defaultProvider?.providerType ?? '')) return true;
    const detected = await detectUsableModel();
    if (!detected) return true;
    try {
      await setDefaultProvider(detected.providerType, detected.model);
    } catch {
      return true;
    }
  }
  recordFirstRunOutcome('connected');
  return false;
}

export interface FirstRunProblem {
  headline: string;
  detail?: string | null;
  tone: 'error' | 'caution';
}

/** What Settings > Models says about a key check of `model` that did not
 *  pass. A refusal names the model too: some providers refuse a good key
 *  whose account cannot use it, and the check cannot tell the two apart. */
export function keyCheckProblem(providerName: string, model: string, check: ApiKeyCheck): FirstRunProblem {
  const detail = check.detail;
  switch (check.outcome) {
    case 'invalid_key':
      return {
        headline: `${providerName} refused this key. Check that you copied all of it and that its account can use ${model}.`,
        detail,
        tone: 'error',
      };
    case 'billing':
      return {
        headline: `${providerName} accepted the key, but the account needs credit or a plan change.`,
        detail,
        tone: 'caution',
      };
    case 'unreachable':
      return {
        headline: `Could not reach ${providerName}. Check your internet connection, then try again.`,
        detail,
        tone: 'caution',
      };
    default:
      return { headline: `${providerName} returned an error.`, detail, tone: 'error' };
  }
}
