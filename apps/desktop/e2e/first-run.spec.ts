import { test, expect, type Page } from '@playwright/test';
import type { ChatGptModel, ChatGptStatus } from '../src/lib/ipc/chatgpt';
import type { NativeEmbeddingStatus } from '../src/lib/ipc/nativeEmbeddings';
import {
  bypassOnboarding,
  FIRST_RUN_STORAGE_KEY,
  getTauriCalls,
  installTauriMock,
  mockTauriCommand,
  type CommandHandler,
} from './support/tauri-mock';

// The first-run "Connect a model" screen (components/onboarding/
// FirstRunScreen.tsx) and its gate (lib/firstRun.ts). These specs install
// the mock WITHOUT bypassOnboarding, on a fresh install's settings: the
// default mock stores no provider key.

/** A mock handler answering `value` (handlers cross into the page as source). */
const returns = (value: unknown) => new Function(`return ${JSON.stringify(value)};`) as CommandHandler;

// Model weights are absent but a compatible native runtime is bundled.
const uninstalledNativeEmbedding = returns([{
  modelId: 'embeddinggemma-2', state: 'not_installed', installed: false,
  supported: true, engineAvailable: true, downloadedBytes: 0, totalBytes: 309855456,
  message: 'Native embedding weights are not installed.',
}] satisfies NativeEmbeddingStatus[]);

/** `chatModels` is the host's answer to which installed models can chat
 *  (Ollama's own capability report); by default, every non-embedder. */
function ollama(reachable: boolean, installedModels: string[], chatModels?: string[]) {
  return returns(ollamaStatus(reachable, installedModels, chatModels));
}

function ollamaStatus(
  reachable: boolean,
  installedModels: string[],
  chatModels = installedModels.filter((name) => !name.includes('embed'))
) {
  return {
    runtimeId: 'ollama',
    endpoint: 'http://127.0.0.1:11434',
    reachable,
    version: reachable ? '0.20.0' : null,
    installedModels,
    chatModels: reachable ? chatModels : [],
    defaultModelId: 'gemma4-e4b',
    defaultAvailable: installedModels.includes('gemma4:e4b'),
    recommendedModelId: 'gemma4-e4b',
    recommendedAvailable: installedModels.includes('gemma4:e4b'),
    health: reachable ? 'ready' : 'missing_runtime',
    managedState: 'external_or_future_sidecar',
    sidecarBundled: false,
    installUrl: 'https://ollama.com/download',
    mlx: {
      appleSilicon: false,
      unifiedMemorySufficient: false,
      ollamaVersion: null,
      mlxCapableVersion: false,
      envRequested: false,
      supported: false,
      recommendation: 'The MLX backend is Apple Silicon only.',
    },
    embeddingModels: [{ id: 'nomic-embed-text', installed: installedModels.includes('nomic-embed-text:latest') }],
  };
}

/** A fresh install's settings (signed out, on the shipped GlassWork Pro
 *  default) and an empty key store, both persisting like the host's:
 *  Workroom re-reads settings on mount and Settings re-reads keys on open,
 *  so the default mock's fixed answers would hide what was saved.
 *  `defaultProvider` overrides the shipped default; `keys` seeds the store. */
function freshInstall(
  defaultProvider?: { providerType: string; model: string },
  keys: Record<string, string> = {}
): Record<string, CommandHandler> {
  return {
    get_settings: new Function(
      `return window.__FIRST_RUN_SETTINGS__ ?? ${JSON.stringify({
        defaultProvider: defaultProvider ?? { providerType: 'glasswork_pro', model: 'glassrouter/auto' },
        agent: {},
        extensions: { runTree: true },
      })};`
    ) as CommandHandler,
    update_settings: ({ settings }: Record<string, unknown>) => {
      (window as any).__FIRST_RUN_SETTINGS__ = settings;
      return null;
    },
    has_api_key: new Function(
      'args',
      `const keys = window.__FIRST_RUN_KEYS__ ?? ${JSON.stringify(keys)}; return Boolean(keys[args.provider]?.trim());`
    ) as CommandHandler,
    set_api_key: new Function(
      'args',
      `window.__FIRST_RUN_KEYS__ = { ...(window.__FIRST_RUN_KEYS__ ?? ${JSON.stringify(keys)}), [args.provider]: args.apiKey }; return null;`
    ) as CommandHandler,
    delete_api_key: new Function(
      'args',
      `const keys = { ...(window.__FIRST_RUN_KEYS__ ?? ${JSON.stringify(keys)}) }; delete keys[args.provider]; window.__FIRST_RUN_KEYS__ = keys; return null;`
    ) as CommandHandler,
  };
}

const install = (page: Page, defaults: Record<string, CommandHandler> = {}) =>
  installTauriMock(page, { defaults: { ...freshInstall(), ...defaults } });

const MODELS: ChatGptModel[] = [
  { slug: 'plan-model-one', displayName: 'Plan Model One' },
  { slug: 'plan-model-two', displayName: 'Plan Model Two' },
];
const SIGNED_OUT: ChatGptStatus = { state: 'signed_out', email: null, planEnabled: false, ended: false, planStopped: false, models: [] };
const SIGNED_IN: ChatGptStatus = {
  state: 'signed_in', email: 'ana@example.com', planEnabled: true, ended: false, planStopped: false, models: [],
};

/** A signed-out ChatGPT host. As the real one does, a sign-in waits for the
 *  browser until `endSignIn` or Cancel ends it. */
const chatGptHost = (): Record<string, CommandHandler> => ({
  chatgpt_status: new Function(`return window.__CHATGPT__ ?? ${JSON.stringify(SIGNED_OUT)};`) as CommandHandler,
  chatgpt_sign_in: new Function(`
    const before = window.__CHATGPT__ ?? ${JSON.stringify(SIGNED_OUT)};
    window.__CHATGPT__ = { ...before, state: 'signing_in' };
    return new Promise((resolve, reject) => {
      window.__END_SIGN_IN__ = (status, error) => {
        window.__END_SIGN_IN__ = undefined;
        window.__CHATGPT__ = status ?? before;
        if (error) reject(error);
        else resolve(window.__CHATGPT__);
      };
    });`) as CommandHandler,
  chatgpt_cancel_sign_in: () => {
    (window as any).__END_SIGN_IN__?.(null);
    return null;
  },
  chatgpt_models: returns({ models: MODELS, error: null }),
});

async function endSignIn(page: Page, status: ChatGptStatus | null, error?: string) {
  await page.waitForFunction(() => Boolean((window as any).__END_SIGN_IN__));
  await page.evaluate(([next, reason]) => (window as any).__END_SIGN_IN__(next, reason), [status, error] as const);
}

const continueWithChatGpt = (page: Page) => page.getByRole('button', { name: 'Continue with ChatGPT' });
/** The dialog a first ChatGPT sign-in opens over Workroom, closed. */
async function closeWelcome(page: Page) {
  const welcome = page.getByRole('dialog', { name: "You're using your ChatGPT plan" });
  await expect(welcome).toContainText("count against your plan's limits");
  await welcome.getByRole('button', { name: 'Got it' }).click();
  await expect(welcome).toHaveCount(0);
  await expect(workroomHeading(page)).toBeVisible();
}
const waitingForBrowser = (page: Page) => page.getByText('Finish signing in to ChatGPT in your browser.');

const localModels = (page: Page) => page.getByTestId('local-model-settings');
const firstRunHeading = (page: Page) => page.getByRole('heading', { name: 'Connect a model' });
const workroomHeading = (page: Page) => page.getByRole('heading', { name: /what should we work on\?/i });

const recordedOutcome = (page: Page) =>
  page.evaluate((key) => localStorage.getItem(key), FIRST_RUN_STORAGE_KEY);

const savedDefault = async (page: Page) =>
  ((await getTauriCalls(page)).filter((call) => call.cmd === 'update_settings').at(-1)?.args.settings as
    | { defaultProvider?: unknown }
    | undefined)?.defaultProvider;

/** Send a task and return the run's model: the landed default must run. */
async function sendTask(page: Page) {
  const main = page.locator('main');
  await main.getByRole('textbox', { name: /Ask anything/i }).fill('Summarise this sheet');
  await main.getByRole('button', { name: /^Send$/i }).click();
  await expect.poll(async () => (await getTauriCalls(page)).some((call) => call.cmd === 'agent_start')).toBe(true);
  const start = (await getTauriCalls(page)).find((call) => call.cmd === 'agent_start')!;
  const { providerType, model } = start.args.config as { providerType: string; model: string };
  return { providerType, model };
}

test.describe('First-run model setup', () => {
  test('a ChatGPT sign-in lands in Workroom on the plan, and says once what that means', async ({ page }) => {
    await install(page, { ...chatGptHost(), agent_start: () => null, native_embedding_status: uninstalledNativeEmbedding });
    await page.goto('/');
    await expect(firstRunHeading(page)).toBeVisible();
    await expect(workroomHeading(page)).toHaveCount(0);
    await expect(page.getByText(/GlassRouter|GlassWork credits/i)).toHaveCount(0);
    expect((await getTauriCalls(page)).some((call) => call.cmd === 'chatgpt_sign_in')).toBe(false);

    // OpenAI's terms: the policy is there to read before signing in, and
    // reading it leaves the screen unanswered.
    await page.getByRole('button', { name: 'Privacy policy' }).click();
    const settings = page.getByRole('dialog', { name: 'Settings' });
    await expect(settings.getByRole('tab', { name: 'Privacy' })).toHaveAttribute('data-state', 'active');
    await expect(settings.getByRole('heading', { name: 'Privacy policy' })).toBeVisible();
    await settings.getByRole('button', { name: 'Close settings' }).click();
    await expect(settings).toHaveCount(0);
    await expect(firstRunHeading(page)).toBeVisible();
    expect(await recordedOutcome(page)).toBeNull();

    await continueWithChatGpt(page).click();
    await expect(waitingForBrowser(page)).toBeVisible();
    await endSignIn(page, SIGNED_IN);

    await closeWelcome(page);
    expect(await savedDefault(page)).toMatchObject({ providerType: 'chatgpt', model: 'plan-model-one' });
    expect(await recordedOutcome(page)).toBe('connected');
    expect(await sendTask(page)).toEqual({ providerType: 'chatgpt', model: 'plan-model-one' });
    expect((await getTauriCalls(page)).some((call) => call.cmd === 'native_embedding_install')).toBe(false);
  });

  test('a cancelled sign-in goes back to the offer without an error; a declined one says so', async ({ page }) => {
    await install(page, chatGptHost());
    await page.goto('/');
    await continueWithChatGpt(page).click();
    await expect(waitingForBrowser(page)).toBeVisible();
    await page.getByRole('button', { name: 'Cancel' }).click();
    await expect(continueWithChatGpt(page)).toBeVisible();
    await expect(page.getByRole('alert')).toHaveCount(0);

    await continueWithChatGpt(page).click();
    await endSignIn(page, null, 'ChatGPT sign-in was declined.');
    await expect(page.getByRole('alert')).toHaveText('ChatGPT sign-in was declined.');
    await expect(continueWithChatGpt(page)).toBeVisible();
    await expect(firstRunHeading(page)).toBeVisible();
    expect((await getTauriCalls(page)).some((call) => call.cmd === 'update_settings')).toBe(false);
    expect(await recordedOutcome(page)).toBeNull();
  });

  test('a sign-in with plan use off offers to turn it on', async ({ page }) => {
    await install(page, chatGptHost());
    await page.goto('/');
    await continueWithChatGpt(page).click();
    await endSignIn(page, { ...SIGNED_IN, planEnabled: false });
    await expect(page.getByText(/Signed in as ana@example\.com\. Plan use is off/)).toBeVisible();
    await expect(firstRunHeading(page)).toBeVisible();

    await expect(page.getByText('Only ChatGPT Plus and Pro plans supported.')).toBeVisible();

    // An account that can never get plan use is told so, not sent round again.
    await page.getByRole('button', { name: 'Turn on plan use' }).click();
    await endSignIn(page, { ...SIGNED_IN, planEnabled: false });
    await expect(page.getByRole('alert')).toContainText('ChatGPT only accepts Plus and Pro subscriptions');
    await expect(page.getByText(/Settings > Security and login > Sign in with ChatGPT/)).toBeVisible();

    await page.getByRole('button', { name: 'Try again' }).click();
    await expect(waitingForBrowser(page)).toBeVisible();
    await endSignIn(page, SIGNED_IN);
    await closeWelcome(page);
    expect(await savedDefault(page)).toMatchObject({ providerType: 'chatgpt', model: 'plan-model-one' });
  });

  test('an account whose plan cannot be used stays on the screen with the reason, and can try again', async ({ page }) => {
    const reason = "This ChatGPT account or workspace can't use its plan in GlassWork.";
    await install(page, { ...chatGptHost(), chatgpt_models: returns({ models: [], error: reason }) });
    await page.goto('/');
    await continueWithChatGpt(page).click();
    await endSignIn(page, SIGNED_IN);
    await expect(page.getByRole('alert')).toContainText('ChatGPT only accepts Plus and Pro subscriptions');
    await expect(page.getByRole('alert')).toContainText(reason);
    await expect(firstRunHeading(page)).toBeVisible();
    expect(await recordedOutcome(page)).toBeNull();
    // The other ways in stay open.
    await expect(page.getByRole('button', { name: 'Use my own API keys' })).toBeEnabled();

    await mockTauriCommand(page, 'chatgpt_models', returns({ models: MODELS, error: null }));
    await page.getByRole('button', { name: 'Try again' }).click();
    await closeWelcome(page);
    expect(await savedDefault(page)).toMatchObject({ providerType: 'chatgpt', model: 'plan-model-one' });
  });

  test('a started sign-in keeps waiting in Settings > Models, and still gives the app a model', async ({ page }) => {
    await install(page, { ...chatGptHost(), agent_start: () => null });
    await page.goto('/');
    await continueWithChatGpt(page).click();
    await expect(waitingForBrowser(page)).toBeVisible();
    await page.getByRole('button', { name: 'Use my own API keys' }).click();

    const row = page.getByRole('dialog', { name: 'Settings' }).getByTestId('chatgpt-plan-settings');
    await expect(row).toContainText('Finish signing in to ChatGPT in your browser.');
    await expect(row.getByRole('button', { name: 'Continue with ChatGPT' })).toHaveCount(0);
    expect(await callsTo(page, 'chatgpt_cancel_sign_in')).toEqual([]);

    await endSignIn(page, SIGNED_IN);
    await page.getByRole('dialog', { name: "You're using your ChatGPT plan" }).getByRole('button', { name: 'Got it' }).click();
    await expect(row).toContainText('ana@example.com');
    await page.getByRole('button', { name: 'Close settings' }).click();
    expect(await sendTask(page)).toEqual({ providerType: 'chatgpt', model: 'plan-model-one' });
  });

  test('a key saved in the Settings its privacy link opened answers the screen', async ({ page }) => {
    await install(page, { ...chatGptHost(), agent_start: () => null });
    await page.goto('/');
    await page.getByRole('button', { name: 'Privacy policy' }).click();
    const settings = page.getByRole('dialog', { name: 'Settings' });
    await settings.getByRole('tab', { name: 'Models' }).click();
    await keyField(page, 'Anthropic').fill('sk-ant-first');
    await settings.getByRole('button', { name: 'Save Anthropic key' }).click();
    await expect(page.getByText('claude-opus-5 from Anthropic is now your default model.')).toBeVisible();
    await settings.getByRole('button', { name: 'Close settings' }).click();
    await expect(workroomHeading(page)).toBeVisible();
    expect(await recordedOutcome(page)).toBe('connected');
  });

  test('Use my own API keys opens Settings > Models, where a saved key becomes the default', async ({ page }) => {
    await install(page, { ...chatGptHost(), agent_start: () => null });
    await page.goto('/');
    await page.getByRole('button', { name: 'Use my own API keys' }).click();

    const settings = page.getByRole('dialog', { name: 'Settings' });
    await expect(settings.getByRole('tab', { name: /Models/i })).toHaveAttribute('data-state', 'active');
    await expect(settings.getByRole('heading', { name: 'Provider API keys' })).toBeVisible();
    await keyField(page, 'Anthropic').fill('sk-ant-first');
    await settings.getByRole('button', { name: 'Save Anthropic key' }).click();
    await expect(page.getByText('claude-opus-5 from Anthropic is now your default model.')).toBeVisible();
    await settings.getByRole('button', { name: 'Close settings' }).click();
    expect(await sendTask(page)).toEqual({ providerType: 'anthropic', model: 'claude-opus-5' });

    await page.reload();
    await expect(workroomHeading(page)).toBeVisible();
    await expect(firstRunHeading(page)).toHaveCount(0);
  });

  test('a local model is picked at the bottom of Settings > Models, once Ollama is running', async ({ page }) => {
    await install(page, { local_model_runtime_status: ollama(false, []) });
    await page.goto('/');
    await page.getByRole('button', { name: 'Use a model on this computer' }).click();
    const settings = page.getByRole('dialog', { name: 'Settings' });
    const local = localModels(page);
    await expect(settings.getByRole('tab', { name: /Models/i })).toHaveAttribute('data-state', 'active');
    await expect(local.getByText('Ollama is not running on this computer.')).toBeInViewport();
    expect(await recordedOutcome(page)).toBe('skipped');
    const keys = settings.getByRole('heading', { name: 'Provider API keys' });
    expect((await local.boundingBox())!.y).toBeGreaterThan((await keys.boundingBox())!.y);
    await mockTauriCommand(
      page,
      'local_model_runtime_status',
      ollama(true, ['nomic-embed-text:latest', 'qwen3:14b', 'gemma4:e4b'])
    );

    const models = local.getByRole('radiogroup', { name: 'Installed Ollama models' });
    // Embedders cannot chat, so they are not offered.
    await expect(models.getByRole('radio')).toHaveCount(2);
    await expect(models.getByRole('radio', { name: /qwen3:14b/ })).toHaveAttribute('aria-checked', 'true');
    await models.getByRole('radio', { name: /Gemma 4 E4B/ }).click();
    await local.getByRole('button', { name: 'Use Gemma 4 E4B' }).click();
    await expect(page.getByText('Gemma 4 E4B is now your default model')).toBeVisible();
    await expect(local.getByText('This is your default model.')).toBeVisible();
    expect(await savedDefault(page)).toMatchObject({ providerType: 'ollama', model: 'gemma4:e4b' });

    await settings.getByRole('button', { name: 'Close settings' }).click();
    await expect(page.getByRole('button', { name: /^Model: Gemma 4 E4B/ }).first()).toBeVisible();
  });

  test('Ollama not running: install link; running with no models: the pull command', async ({ page }) => {
    await install(page, { local_model_runtime_status: ollama(false, []) });
    await page.goto('/');
    await page.getByRole('button', { name: 'Use a model on this computer' }).click();
    const local = localModels(page);
    await expect(local.getByText('Ollama is not running on this computer.')).toBeVisible();

    await local.getByRole('button', { name: 'Download Ollama' }).click();
    await expect
      .poll(async () =>
        JSON.stringify((await getTauriCalls(page)).find((call) => call.cmd === 'plugin:shell|open')?.args ?? null)
      )
      .toContain('https://ollama.com/download');

    await mockTauriCommand(page, 'local_model_runtime_status', ollama(true, []));
    await expect(local.getByText('Ollama is running but has no models yet.')).toBeVisible();
    await expect(local.getByText('ollama pull gemma4:e4b')).toBeVisible();
  });

  test('Skip for now reaches Workroom without downloading optional model weights', async ({ page }) => {
    await install(page, { native_embedding_status: uninstalledNativeEmbedding });
    await page.goto('/');
    await page.getByRole('button', { name: 'Skip for now' }).click();
    await expect(workroomHeading(page)).toBeVisible();
    expect(await recordedOutcome(page)).toBe('skipped');
    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'set_api_key' || call.cmd === 'update_settings')).toBe(false);
    expect(calls.some((call) => call.cmd === 'native_embedding_install')).toBe(false);

    await page.reload();
    await expect(workroomHeading(page)).toBeVisible();
    await expect(firstRunHeading(page)).toHaveCount(0);
  });

  // PRIV-05: the update check is the one automatic request a fresh install
  // makes. The privacy policy, which the screen links, names its host.
  test('the update check runs only once the screen is answered', async ({ page }) => {
    await install(page);
    await page.goto('/');
    await expect(firstRunHeading(page)).toBeVisible();
    await expect(page.getByText(/github\.com/)).toHaveCount(0);
    const updateChecks = async () =>
      (await getTauriCalls(page)).filter((call) => call.cmd === 'plugin:updater|check').length;
    expect(await updateChecks()).toBe(0);

    await page.getByRole('button', { name: 'Skip for now' }).click();
    await expect(workroomHeading(page)).toBeVisible();
    await expect.poll(updateChecks).toBe(1);
  });

  test('a new install with Ollama models still opens the screen, which offers only the ones that can chat', async ({ page }) => {
    // Ollama lists the most recently pulled model first, and a custom-named
    // embedder slips past any name list: only the host's capability answer
    // (chatModels) decides what can chat.
    await install(page, {
      local_model_runtime_status: ollama(true, ['team-retriever:latest', 'mxbai-embed-large:latest', 'qwen3:14b'], [
        'qwen3:14b',
      ]),
      agent_start: () => null,
    });
    await page.goto('/');
    await expect(continueWithChatGpt(page)).toBeVisible();
    expect((await getTauriCalls(page)).some((call) => call.cmd === 'update_settings')).toBe(false);

    await page.getByRole('button', { name: 'Use a model on this computer' }).click();
    await expect(localModels(page).getByRole('radio')).toHaveCount(1);
    await localModels(page).getByRole('button', { name: 'Use qwen3:14b' }).click();
    await page.getByRole('button', { name: 'Close settings' }).click();

    await expect(workroomHeading(page)).toBeVisible();
    await expect(page.getByRole('button', { name: /^Model: .*qwen3/i }).first()).toBeVisible();
    expect(await sendTask(page)).toEqual({ providerType: 'ollama', model: 'qwen3:14b' });
  });

  test('a user with a stored key never sees the screen, and lands on that provider', async ({ page }) => {
    await install(page, {
      has_api_key: ({ provider }) => provider === 'openai',
      agent_start: () => null,
    });
    await page.goto('/');
    await expect(workroomHeading(page)).toBeVisible();
    await expect(firstRunHeading(page)).toHaveCount(0);
    expect(await recordedOutcome(page)).toBe('connected');
    expect(await savedDefault(page)).toMatchObject({ providerType: 'openai', model: 'gpt-5.5' });
    expect(await sendTask(page)).toEqual({ providerType: 'openai', model: 'gpt-5.5' });
  });

  test('an upgrade whose default is Ollama never sees the screen, even with Ollama down', async ({ page }) => {
    await install(page, {
      ...freshInstall({ providerType: 'ollama', model: 'gemma4:e4b' }),
      local_model_runtime_status: ollama(false, []),
    });
    await page.goto('/');
    await expect(workroomHeading(page)).toBeVisible();
    await expect(firstRunHeading(page)).toHaveCount(0);
    expect(await recordedOutcome(page)).toBe('connected');
    // The gate kept the user's own choice.
    expect((await getTauriCalls(page)).some((call) => call.cmd === 'update_settings')).toBe(false);
  });
});

const openModelsSettings = async (page: Page) => {
  await page.locator('header').getByRole('button', { name: /^Settings$/ }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await settings.getByRole('tab', { name: /Models/i }).click();
  return settings;
};

const keyField = (page: Page, provider: string) =>
  page.getByRole('dialog', { name: 'Settings' }).getByLabel(`${provider} API key`, { exact: true });

/** Settings shows whether a key is stored, never the key itself (SEC-02). */
const expectStored = async (page: Page, provider: string, stored: boolean) => {
  const field = keyField(page, provider);
  await expect(field).toHaveValue('');
  await expect(field).toHaveAttribute(
    'placeholder',
    stored ? 'Saved on this device. Enter a replacement key.' : `Enter your ${provider} API key`
  );
};

const callsTo = async (page: Page, cmd: string) =>
  (await getTauriCalls(page)).filter((call) => call.cmd === cmd).map((call) => call.args);

test('a saved Ollama Cloud choice opens setup without sending or losing the draft', async ({ page }) => {
  await bypassOnboarding(page);
  await install(page, {
    ...freshInstall({ providerType: 'ollama', model: 'kimi-k2.5:cloud' }),
    local_model_runtime_status: ollama(true, ['kimi-k2.5:cloud']),
    agent_start: () => null,
  });
  await page.goto('/');
  const composer = page.locator('main').getByRole('textbox', { name: /Ask anything/i });
  const send = page.locator('main').getByRole('button', { name: /^Send$/i });
  const dialog = page.getByRole('dialog', { name: 'Connect a model to use AI' });
  const draft = 'Keep this prompt unsent during setup';
  await composer.fill(draft);
  await send.click();
  await expect(dialog).toBeVisible();
  await expect(dialog.getByText(/not ready to run locally/)).toBeVisible();
  await dialog.getByRole('button', { name: 'Use a model on this computer' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(localModels(page)).toBeInViewport();
  await page.getByRole('button', { name: 'Close settings' }).click();
  await expect(composer).toHaveValue(draft);
  expect(await callsTo(page, 'agent_start')).toEqual([]);
  expect(await callsTo(page, 'set_api_key')).toEqual([]);

  await send.click();
  await dialog.getByRole('button', { name: 'Use my own API keys' }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await keyField(page, 'Anthropic').fill('sk-ant-synthetic-key');
  await settings.getByRole('button', { name: 'Save Anthropic key' }).click();
  await expect(page.getByText('claude-opus-5 from Anthropic is now your default model.')).toBeVisible();
  await settings.getByRole('button', { name: 'Close settings' }).click();
  await expect(composer).toHaveValue(draft);
  expect(await callsTo(page, 'agent_start')).toEqual([]);
  await send.click();
  await expect.poll(async () => (await callsTo(page, 'agent_start')).length).toBe(1);
  expect((await callsTo(page, 'agent_start'))[0].config).toMatchObject({
    providerType: 'anthropic', model: 'claude-opus-5',
  });
});

test.describe('Settings > Models keys', () => {
  test('an unavailable vault gives recovery steps and can be retried', async ({ page }) => {
    await bypassOnboarding(page);
    await install(page, {
      has_api_key: ({ provider }) => {
        if (provider !== 'anthropic') return false;
        if (sessionStorage.getItem('unlocked')) return true;
        throw "GlassWork couldn't access your system's credential vault. Unlock your login keychain and try again.";
      },
    });
    await page.goto('/');
    const settings = await openModelsSettings(page);
    const alert = settings.getByRole('alert');
    await expect(alert).toContainText("GlassWork couldn't access your system's credential vault.");
    await expect(alert).toContainText('Unlock your login keychain');
    await page.evaluate(() => sessionStorage.setItem('unlocked', 'yes'));
    await alert.getByRole('button', { name: 'Retry' }).click();
    await expect(alert).toHaveCount(0);
    await expectStored(page, 'Anthropic', true);
    expect(await callsTo(page, 'set_api_key')).toEqual([]);
  });

  test('after Skip, a key saved in Settings becomes the default and the next send runs on it', async ({ page }) => {
    await install(page, { agent_start: () => null });
    await page.goto('/');
    await page.getByRole('button', { name: 'Skip for now' }).click();
    await expect(workroomHeading(page)).toBeVisible();

    const settings = await openModelsSettings(page);
    await keyField(page, 'Anthropic').fill('  sk-ant-from-settings ');
    await settings.getByRole('button', { name: 'Save Anthropic key' }).click();
    // Says what changed: the default was the placeholder, so it moved.
    await expect(page.getByText('claude-opus-5 from Anthropic is now your default model.')).toBeVisible();
    expect(await callsTo(page, 'set_api_key')).toEqual([{ provider: 'anthropic', apiKey: 'sk-ant-from-settings' }]);
    expect(await savedDefault(page)).toMatchObject({ providerType: 'anthropic', model: 'claude-opus-5' });

    await settings.getByRole('button', { name: 'Close settings' }).click();
    expect(await sendTask(page)).toEqual({ providerType: 'anthropic', model: 'claude-opus-5' });
    await expect(page.getByText('No model provider is connected yet', { exact: false })).toHaveCount(0);
  });

  test('a saved key is tested: a refusal stays beside that key, which is kept, until a good one is saved', async ({ page }) => {
    await bypassOnboarding(page);
    await install(page);
    await page.goto('/');
    const settings = await openModelsSettings(page);
    await mockTauriCommand(page, 'llm_check_api_key', () => ({
      outcome: 'invalid_key',
      detail: 'OpenAI API error: Incorrect API key provided.',
    }));
    await keyField(page, 'Openai').fill('sk-wrong');
    await settings.getByRole('button', { name: 'Save Openai key' }).click();
    const alert = settings.getByRole('alert');
    await expect(alert).toContainText(
      'Openai refused this key. Check that you copied all of it and that its account can use gpt-5.5.'
    );
    await expect(alert).toContainText('Incorrect API key provided');
    // Kept: a provider also refuses a good key whose account lacks the model.
    await expectStored(page, 'Openai', true);
    expect(await callsTo(page, 'llm_check_api_key')).toEqual([
      { request: { providerType: 'openai', model: 'gpt-5.5', apiKey: 'sk-wrong' } },
    ]);

    await mockTauriCommand(page, 'llm_check_api_key', () => ({ outcome: 'ok', detail: null }));
    await keyField(page, 'Openai').fill('sk-right');
    await settings.getByRole('button', { name: 'Save Openai key' }).click();
    await expect(alert).toHaveCount(0);
    await expect.poll(async () => (await callsTo(page, 'llm_check_api_key')).length).toBe(2);
    await expect(alert).toHaveCount(0);
  });

  test('saving one key leaves other drafts untouched, including after a failed save', async ({ page }) => {
    await install(page, {
      agent_start: () => null,
      set_api_key: new Function(
        'args',
        `if (args.provider === 'openai') throw "GlassWork couldn't access your system's credential vault. Unlock your login keychain and try again.";
         window.__FIRST_RUN_KEYS__ = { ...(window.__FIRST_RUN_KEYS__ ?? {}), [args.provider]: args.apiKey }; return null;`
      ) as CommandHandler,
    });
    await page.goto('/');
    await page.getByRole('button', { name: 'Skip for now' }).click();

    const settings = await openModelsSettings(page);
    await keyField(page, 'Anthropic').fill('sk-ant-x');
    await keyField(page, 'Openai').fill('sk-openai-x');
    await settings.getByRole('button', { name: 'Save Anthropic key' }).click();
    await expect(settings.getByLabel('Anthropic key saved')).toBeVisible();
    expect(await callsTo(page, 'set_api_key')).toEqual([{ provider: 'anthropic', apiKey: 'sk-ant-x' }]);
    await settings.getByRole('button', { name: 'Save Openai key' }).click();
    await expect(page.getByText('Could not save the Openai key', { exact: true })).toBeVisible();
    await expect(page.getByText(/Unlock your login keychain/)).toBeVisible();
    await expect(keyField(page, 'Openai')).toHaveValue('sk-openai-x');
    await expect(settings.getByLabel('Openai key saved')).toHaveCount(0);
    await expect(page.getByText('claude-opus-5 from Anthropic is now your default model.')).toBeVisible();
    expect(await savedDefault(page)).toMatchObject({ providerType: 'anthropic', model: 'claude-opus-5' });

    await settings.getByRole('button', { name: 'Close settings' }).click();
    expect(await sendTask(page)).toEqual({ providerType: 'anthropic', model: 'claude-opus-5' });
  });

  test('replacing a stored key fixes a default that cannot run', async ({ page }) => {
    // Past the first-run gate on the placeholder default with a key stored:
    // what an earlier save that stored the key but never adopted it left.
    await bypassOnboarding(page);
    await install(page, { ...freshInstall(undefined, { anthropic: 'sk-ant-stored' }), agent_start: () => null });
    await page.goto('/');

    const settings = await openModelsSettings(page);
    await expectStored(page, 'Anthropic', true);
    await keyField(page, 'Anthropic').fill('sk-ant-replaced');
    await keyField(page, 'Anthropic').press('Enter');
    await expect(page.getByText('claude-opus-5 from Anthropic is now your default model.')).toBeVisible();
    expect(await callsTo(page, 'set_api_key')).toEqual([{ provider: 'anthropic', apiKey: 'sk-ant-replaced' }]);

    await settings.getByRole('button', { name: 'Close settings' }).click();
    expect(await sendTask(page)).toEqual({ providerType: 'anthropic', model: 'claude-opus-5' });
  });

  test("removing the default model's key keeps that default, even with another key stored", async ({ page }) => {
    await bypassOnboarding(page);
    await install(
      page,
      freshInstall({ providerType: 'anthropic', model: 'claude-opus-5' }, { anthropic: 'sk-ant-old', openai: 'sk-openai' })
    );
    await page.goto('/');
    await openModelsSettings(page);
    await expectStored(page, 'Anthropic', true);
    page.once('dialog', (dialog) => void dialog.accept());
    await page.getByRole('button', { name: 'Remove Anthropic key' }).click();
    await expect(page.getByText(/claude-opus-5 was your default model/)).toBeVisible();
    await expect(page.getByText(/is now your default model/)).toHaveCount(0);
    await expectStored(page, 'Anthropic', false);
    const defaults = (await callsTo(page, 'update_settings')).map(
      (args) => (args.settings as { defaultProvider?: { providerType?: string } }).defaultProvider?.providerType
    );
    expect(defaults.filter((providerType) => providerType !== 'anthropic')).toEqual([]);
  });

  test('a key saved while the default runs leaves the default alone', async ({ page }) => {
    await bypassOnboarding(page);
    await install(page, freshInstall({ providerType: 'openai', model: 'gpt-5.5' }, { openai: 'sk-openai' }));
    await page.goto('/');
    await expect(workroomHeading(page)).toBeVisible();

    const settings = await openModelsSettings(page);
    await expectStored(page, 'Openai', true);
    await keyField(page, 'Anthropic').fill('sk-ant-second');
    await settings.getByRole('button', { name: 'Save Anthropic key' }).click();
    await expect(page.getByText('Saved the Anthropic key', { exact: true })).toBeVisible();
    await expect(page.getByText(/is now your default model/)).toHaveCount(0);
    // Only the new key is written; the unchanged one is not saved again.
    expect(await callsTo(page, 'set_api_key')).toEqual([{ provider: 'anthropic', apiKey: 'sk-ant-second' }]);
    const defaults = (await callsTo(page, 'update_settings')).map(
      (args) => (args.settings as { defaultProvider?: unknown }).defaultProvider
    );
    expect(defaults.every((value) => JSON.stringify(value).includes('"openai"'))).toBe(true);
  });

  test('Remove deletes a stored key after confirming; the default it served then asks for a model', async ({ page }) => {
    await bypassOnboarding(page);
    await install(page, {
      ...freshInstall({ providerType: 'anthropic', model: 'claude-opus-5' }, { anthropic: 'sk-ant-old' }),
      agent_start: () => null,
    });
    await page.goto('/');
    await expect(workroomHeading(page)).toBeVisible();

    await openModelsSettings(page);
    await expectStored(page, 'Anthropic', true);
    const remove = page.getByRole('button', { name: 'Remove Anthropic key' });

    // Declining the confirmation keeps the key. The mock's window.confirm
    // is the shell's (always truthy), so only the awaited native dialog
    // can stop the delete.
    let declined = '';
    page.once('dialog', (dialog) => {
      declined = dialog.message();
      void dialog.dismiss();
    });
    await remove.click();
    await expect.poll(() => declined).toContain('Remove the stored Anthropic API key');
    await expectStored(page, 'Anthropic', true);
    expect(await callsTo(page, 'delete_api_key')).toEqual([]);
    expect(await callsTo(page, 'plugin:dialog|message')).toEqual([
      expect.objectContaining({ buttons: { OkCancelCustom: ['Remove', 'Cancel'] }, kind: 'warning' }),
    ]);
    expect(await callsTo(page, 'plugin:dialog|confirm')).toEqual([]);

    let prompt = '';
    page.once('dialog', (dialog) => {
      prompt = dialog.message();
      void dialog.accept();
    });
    await remove.click();
    await expectStored(page, 'Anthropic', false);
    expect(prompt).toContain('Anthropic');
    expect(await callsTo(page, 'delete_api_key')).toEqual([{ provider: 'anthropic' }]);
    await expect(page.getByText('Removed the Anthropic key', { exact: true })).toBeVisible();
    await expect(page.getByText(/claude-opus-5 was your default model/)).toBeVisible();
    await expect(remove).toHaveCount(0);

    // The default stays the user's choice, but a send now says what to do
    // instead of starting a run that has no key.
    await page.getByRole('dialog', { name: 'Settings' }).getByRole('button', { name: 'Close settings' }).click();
    const main = page.locator('main');
    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Summarise this sheet');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect(page.getByText(/GlassWork has no Anthropic API key/)).toBeVisible();
    expect(await callsTo(page, 'agent_start')).toEqual([]);
    // The guide links to Models, where the key is gone for good.
    await page.getByRole('dialog', { name: 'Connect a model to use AI' })
      .getByRole('button', { name: 'Use my own API keys' }).click();
    await expectStored(page, 'Anthropic', false);
  });

  test("a blank field cannot overwrite a stored key", async ({ page }) => {
    await bypassOnboarding(page);
    await install(page, freshInstall({ providerType: 'openai', model: 'gpt-5.5' }, { openai: 'sk-openai', anthropic: 'sk-ant-old' }));
    await page.goto('/');
    const settings = await openModelsSettings(page);
    await expectStored(page, 'Anthropic', true);
    await keyField(page, 'Anthropic').fill('   ');
    await expect(settings.getByRole('button', { name: 'Save Anthropic key' })).toHaveCount(0);
    await keyField(page, 'Anthropic').press('Enter');
    expect(await callsTo(page, 'delete_api_key')).toEqual([]);
    expect(await callsTo(page, 'set_api_key')).toEqual([]);

    // Reopening reads the store again: both keys stay.
    await settings.getByRole('button', { name: 'Close settings' }).click();
    await openModelsSettings(page);
    await expectStored(page, 'Anthropic', true);
    await expectStored(page, 'Openai', true);
  });

  test('a failed delete says so and keeps showing the key', async ({ page }) => {
    await bypassOnboarding(page);
    await install(page, {
      ...freshInstall({ providerType: 'openai', model: 'gpt-5.5' }, { openai: 'sk-openai' }),
      delete_api_key: () => {
        throw 'Failed to delete API key: the OS credential vault still holds the key for openai: access denied';
      },
    });
    await page.goto('/');
    await openModelsSettings(page);
    page.once('dialog', (dialog) => void dialog.accept());
    await page.getByRole('button', { name: 'Remove Openai key' }).click();
    await expect(page.getByText('Could not remove the Openai key', { exact: true })).toBeVisible();
    await expect(page.getByText(/still holds the key for openai/)).toBeVisible();
    await expectStored(page, 'Openai', true);
    await expect(page.getByText('Removed the Openai key', { exact: true })).toHaveCount(0);
  });
});
