import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { test, expect, type Page } from '@playwright/test';
import type { ChatGptModel, ChatGptStatus } from '../src/lib/ipc/chatgpt';
import { bypassOnboarding, getTauriCalls, installTauriMock, type CommandHandler } from './support/tauri-mock';

// "Sign in with ChatGPT": the row in Settings > Models, the model picker's
// group, a send while signed out, and a run that meets the plan's limit. The
// mock host stands in for commands/chatgpt.rs; no OpenAI server is involved.

const USAGE_URL = 'https://chatgpt.com/settings/usage';
const PRIVACY_URL = 'https://github.com/GlassWork-Enterprises/glasswork/blob/main/docs/legal/PRIVACY.md';
const WELCOME_KEY = 'glasswork:chatgpt-plan-welcome';
const MODELS: ChatGptModel[] = [
  { slug: 'plan-model-one', displayName: 'Plan Model One' },
  { slug: 'plan-model-two', displayName: 'Plan Model Two' },
];
const SIGNED_OUT: ChatGptStatus = { state: 'signed_out', email: null, planEnabled: false, ended: false, planStopped: false, models: [] };
const SIGNED_IN: ChatGptStatus = {
  state: 'signed_in', email: 'ana@example.com', planEnabled: true, ended: false, planStopped: false, models: MODELS,
};

interface Start {
  status?: ChatGptStatus;
  defaultProvider?: { providerType: string; model: string };
  welcomeSeen?: boolean;
  defaults?: Record<string, CommandHandler>;
}

/** The app on a host whose sign-in and settings live on the window, so every
 *  reader sees what the last command left. */
async function launch(page: Page, start: Start = {}) {
  await bypassOnboarding(page);
  await page.addInitScript(({ status, settings, models, welcomeKey }) => {
    const host = window as any;
    host.__CHATGPT__ = status;
    host.__CHATGPT_MODELS__ = models;
    host.__SETTINGS__ = settings;
    if (welcomeKey) localStorage.setItem(welcomeKey, 'seen');
  }, {
    status: start.status ?? SIGNED_OUT,
    models: MODELS,
    settings: {
      defaultProvider: start.defaultProvider ?? { providerType: 'openai', model: 'gpt-5.5' },
      agent: {},
      extensions: { runTree: true },
    },
    welcomeKey: start.welcomeSeen === false ? null : WELCOME_KEY,
  });
  await installTauriMock(page, {
    defaults: {
      get_settings: () => (window as any).__SETTINGS__,
      update_settings: ({ settings }) => {
        (window as any).__SETTINGS__ = settings;
        return null;
      },
      chatgpt_status: () => (window as any).__CHATGPT__,
      // Waits for the browser, as the host does, until a spec or Cancel ends it.
      chatgpt_sign_in: () => {
        const host = window as any;
        const before = host.__CHATGPT__;
        host.__CHATGPT__ = { ...before, state: 'signing_in' };
        return new Promise((resolve, reject) => {
          host.__END_SIGN_IN__ = (status: unknown, error?: string) => {
            host.__CHATGPT__ = status ?? before;
            if (error) reject(error);
            else resolve(host.__CHATGPT__);
          };
        });
      },
      chatgpt_cancel_sign_in: () => {
        (window as any).__END_SIGN_IN__(null);
        return null;
      },
      chatgpt_sign_out: () => {
        const host = window as any;
        host.__CHATGPT__ = { state: 'signed_out', email: null, planEnabled: false, ended: false, planStopped: false, models: [] };
        return { confirmed: host.__REVOKE_FAILS__ !== true };
      },
      chatgpt_models: () => ({ models: (window as any).__CHATGPT_MODELS__, error: null }),
      ...start.defaults,
    },
  });
  await page.goto('/');
  await expect(page.getByRole('heading', { name: /what should we work on\?/i })).toBeVisible();
}

/** The browser is open and the host waits for it. */
const waitForBrowser = (page: Page) => page.waitForFunction(() => Boolean((window as any).__END_SIGN_IN__));

async function endSignIn(page: Page, status: ChatGptStatus | null, error?: string) {
  await waitForBrowser(page);
  await page.evaluate(([next, reason]) => (window as any).__END_SIGN_IN__(next, reason), [status, error] as const);
}

async function openModels(page: Page) {
  await page.locator('header').getByRole('button', { name: /^Settings$/ }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await settings.getByRole('tab', { name: /Models/i }).click();
  return settings.getByTestId('chatgpt-plan-settings');
}

const callsTo = async (page: Page, cmd: string) =>
  (await getTauriCalls(page)).filter((call) => call.cmd === cmd).map((call) => call.args);

const welcome = (page: Page) => page.getByRole('dialog', { name: "You're using your ChatGPT plan" });
const picker = (page: Page) => page.locator('main').getByRole('button', { name: /^Model: / }).first();

async function send(page: Page, text: string) {
  const main = page.locator('main');
  await main.getByRole('textbox', { name: /Ask anything/i }).fill(text);
  await main.getByRole('button', { name: /^Send$/i }).click();
}

test.describe('the ChatGPT plan row in Settings > Models', () => {
  test('signs in: the wait, the one-time dialog, and the account, above the API keys', async ({ page }) => {
    await launch(page, { welcomeSeen: false });
    const row = await openModels(page);
    await expect(row).toContainText('Use your ChatGPT Plus or Pro plan, with no API key.');
    await expect(row).toContainText('Only ChatGPT Plus and Pro plans supported.');
    const keys = page.getByRole('heading', { name: 'Provider API keys' });
    expect((await row.boundingBox())!.y).toBeLessThan((await keys.boundingBox())!.y);

    // The policy is a tab here; the full text is on GitHub.
    const settings = page.getByRole('dialog', { name: 'Settings' });
    await row.getByRole('button', { name: 'Privacy policy' }).click();
    await expect(settings.getByRole('heading', { name: 'Privacy policy' })).toBeVisible();
    await settings.getByRole('button', { name: 'Read the full privacy policy' }).click();
    await expect.poll(async () => (await callsTo(page, 'plugin:shell|open')).map((args) => args.path)).toEqual([PRIVACY_URL]);
    await settings.getByRole('tab', { name: 'Models' }).click();
    // It opens from the same link a second time.
    await row.getByRole('button', { name: 'Privacy policy' }).click();
    await expect(settings.getByRole('tab', { name: 'Privacy' })).toHaveAttribute('data-state', 'active');
    await settings.getByRole('tab', { name: 'Models' }).click();

    await row.getByRole('button', { name: 'Continue with ChatGPT' }).click();
    await expect(row).toContainText('Finish signing in to ChatGPT in your browser.');
    await expect(row.getByRole('button', { name: 'Cancel' })).toBeVisible();
    await expect(row.getByRole('button', { name: 'Continue with ChatGPT' })).toHaveCount(0);

    await endSignIn(page, SIGNED_IN);
    await expect(welcome(page)).toContainText('your requests go to OpenAI and count against your plan');
    await welcome(page).getByRole('button', { name: 'Got it' }).click();
    await expect(welcome(page)).toHaveCount(0);
    await expect(row).toContainText('ana@example.com');
    await expect(row.getByRole('button', { name: 'Sign out' })).toBeVisible();

    await row.getByRole('button', { name: 'Manage usage' }).click();
    await expect.poll(async () => (await callsTo(page, 'plugin:shell|open')).map((args) => args.path)).toEqual([PRIVACY_URL, USAGE_URL]);
    // The model that worked before the sign-in stays the default.
    const defaults = (await callsTo(page, 'update_settings')).map(
      (args) => (args.settings as { defaultProvider?: { providerType?: string } }).defaultProvider?.providerType
    );
    expect(defaults.filter((providerType) => providerType !== 'openai')).toEqual([]);

    // The dialog is shown once.
    await page.getByRole('button', { name: 'Close settings' }).click();
    await expect(await openModels(page)).toContainText('ana@example.com');
    await expect(welcome(page)).toHaveCount(0);
  });

  test('Cancel goes back to the offer, without an error', async ({ page }) => {
    await launch(page);
    const row = await openModels(page);
    await row.getByRole('button', { name: 'Continue with ChatGPT' }).click();
    await waitForBrowser(page);
    await row.getByRole('button', { name: 'Cancel' }).click();
    await expect(row.getByRole('button', { name: 'Continue with ChatGPT' })).toBeVisible();
    await expect(row.getByRole('alert')).toHaveCount(0);
    expect(await callsTo(page, 'chatgpt_cancel_sign_in')).toHaveLength(1);
  });

  test('a refused sign-in says why and changes nothing', async ({ page }) => {
    await launch(page);
    const row = await openModels(page);
    await row.getByRole('button', { name: 'Continue with ChatGPT' }).click();
    await expect(row).toContainText('Finish signing in to ChatGPT in your browser.');
    await endSignIn(page, null, 'ChatGPT sign-in was declined.');
    await expect(row.getByRole('alert')).toHaveText('ChatGPT sign-in was declined.');
    await expect(row.getByRole('button', { name: 'Continue with ChatGPT' })).toBeVisible();
  });

  test('the plan becomes the default when no saved model runs', async ({ page }) => {
    await launch(page, {
      defaultProvider: { providerType: 'glasswork_pro', model: 'glassrouter/auto' },
      defaults: { has_api_key: () => false },
    });
    const row = await openModels(page);
    await row.getByRole('button', { name: 'Continue with ChatGPT' }).click();
    await expect(row).toContainText('Finish signing in to ChatGPT in your browser.');
    await endSignIn(page, SIGNED_IN);
    await expect(page.getByText('Plan Model One on your ChatGPT plan is now your default model.')).toBeVisible();
    await page.getByRole('button', { name: 'Close settings' }).click();
    await expect(picker(page)).toHaveAccessibleName('Model: Plan Model One');
  });

  test('plan use off offers to turn it on', async ({ page }) => {
    await launch(page, { status: { ...SIGNED_IN, planEnabled: false, models: [] } });
    const row = await openModels(page);
    await expect(row).toContainText('Plan use is off');
    await row.getByRole('button', { name: 'Turn on plan use' }).click();
    await expect(row).toContainText('Finish signing in to ChatGPT in your browser.');
    await endSignIn(page, SIGNED_IN);
    await expect(row.getByRole('button', { name: 'Turn on plan use' })).toHaveCount(0);
    await expect(row).toContainText('ana@example.com');
  });

  test('an account that never gets plan use is told why instead of going in circles', async ({ page }) => {
    const off = { ...SIGNED_IN, planEnabled: false, models: [] };
    await launch(page, { status: off });
    const row = await openModels(page);
    await expect(row).not.toContainText('Security and login');
    // No plan in use, so no usage to manage.
    await expect(row.getByRole('button', { name: 'Manage usage' })).toHaveCount(0);
    await row.getByRole('button', { name: 'Turn on plan use' }).click();
    await endSignIn(page, off);
    await expect(row.getByRole('alert')).toContainText('ChatGPT only accepts Plus and Pro subscriptions');
    await expect(row.getByRole('button', { name: 'Turn on plan use' })).toHaveCount(0);
    await expect(row).toContainText('Settings > Security and login > Sign in with ChatGPT');
    await expect(row.getByRole('button', { name: 'Try again' })).toBeVisible();
  });

  test('plan use that OpenAI took back names OpenAI, and can be turned on again', async ({ page }) => {
    await launch(page, { status: { ...SIGNED_IN, planEnabled: false, planStopped: true, models: [] } });
    const row = await openModels(page);
    await expect(row.getByRole('alert')).toContainText('OpenAI no longer lets GlassWork use your ChatGPT plan.');
    await expect(row).not.toContainText('Plan use is off');
    await row.getByRole('button', { name: 'Turn on plan use' }).click();
    await endSignIn(page, SIGNED_IN);
    await expect(row.getByRole('alert')).toHaveCount(0);
  });

  test('an ended sign-in offers to reconnect, without a warning', async ({ page }) => {
    await launch(page, { status: { ...SIGNED_OUT, ended: true } });
    const row = await openModels(page);
    await expect(row).toContainText('Your ChatGPT connection has ended.');
    await expect(row.getByRole('alert')).toHaveCount(0);
    await expect(row.getByRole('button', { name: 'Continue with ChatGPT' })).toBeVisible();
  });

  test('Sign out asks first, then signs out, and says when OpenAI did not confirm', async ({ page }) => {
    await launch(page, { status: SIGNED_IN });
    const row = await openModels(page);
    const signOut = row.getByRole('button', { name: 'Sign out' });

    page.once('dialog', (dialog) => void dialog.dismiss());
    await signOut.click();
    await expect.poll(async () => (await callsTo(page, 'plugin:dialog|message')).length).toBe(1);
    await expect(row).toContainText('ana@example.com');
    expect(await callsTo(page, 'chatgpt_sign_out')).toEqual([]);

    await page.evaluate(() => { (window as any).__REVOKE_FAILS__ = true; });
    page.once('dialog', (dialog) => void dialog.accept());
    await signOut.click();
    await expect(row.getByRole('button', { name: 'Continue with ChatGPT' })).toBeVisible();
    await expect(row.getByRole('alert')).toContainText('OpenAI did not confirm it');
  });
});

test.describe('the ChatGPT plan in the model picker', () => {
  test('offers its models only while signed in, and shows that the plan is in use', async ({ page }) => {
    await launch(page, { status: SIGNED_IN });
    await expect(page.getByTestId('chatgpt-plan-indicator')).toHaveCount(0);
    await picker(page).click();
    const menu = page.getByRole('menu');
    await expect(menu.getByText('ChatGPT plan', { exact: true })).toBeVisible();
    await menu.getByRole('menuitem', { name: 'Plan Model Two' }).click();
    await expect(picker(page)).toHaveAccessibleName('Model: Plan Model Two');
    const indicator = page.locator('main').getByTestId('chatgpt-plan-indicator');
    await expect(indicator).toContainText('Using ChatGPT plan');
    await indicator.getByRole('button', { name: 'Manage usage' }).click();
    await expect.poll(async () => (await callsTo(page, 'plugin:shell|open')).map((args) => args.path)).toEqual([USAGE_URL]);
  });

  test('connects the plan without going to Settings, and shows a wait left behind', async ({ page }) => {
    await launch(page);
    const menu = page.getByRole('menu');
    const dialog = page.getByRole('dialog', { name: 'Connect ChatGPT' });
    await picker(page).click();
    await menu.getByRole('menuitem', { name: 'Connect ChatGPT Plus or Pro' }).click();
    await expect(menu).toHaveCount(0);
    await expect(dialog).toContainText('Only ChatGPT Plus and Pro plans supported.');
    expect(await callsTo(page, 'chatgpt_sign_in')).toEqual([]);
    await dialog.getByRole('button', { name: 'Continue with ChatGPT' }).click();
    await expect(dialog).toContainText('Finish signing in to ChatGPT in your browser.');

    await page.keyboard.press('Escape');
    await expect(dialog).toHaveCount(0);
    expect(await callsTo(page, 'chatgpt_cancel_sign_in')).toEqual([]);
    await picker(page).click();
    await menu.getByRole('menuitem', { name: 'Finish signing in to ChatGPT in your browser.' }).click();
    await expect(dialog.getByRole('button', { name: 'Cancel' })).toBeVisible();

    await endSignIn(page, SIGNED_IN);
    await expect(dialog).toHaveCount(0);
    // A model that works stays chosen; the plan's are there to pick.
    await expect(picker(page)).toHaveAccessibleName(/^Model: OpenAI GPT-5\.5$/);
    await picker(page).click();
    await expect(menu.getByRole('menuitem', { name: 'Plan Model One' })).toBeVisible();
    await expect(menu.getByRole('menuitem', { name: 'Connect ChatGPT Plus or Pro' })).toHaveCount(0);
  });

  test('connecting with no model that runs makes the plan the default', async ({ page }) => {
    await launch(page, { defaultProvider: { providerType: 'glasswork_pro', model: 'glassrouter/auto' } });
    await picker(page).click();
    await page.getByRole('menuitem', { name: 'Connect ChatGPT Plus or Pro' }).click();
    await page.getByRole('dialog', { name: 'Connect ChatGPT' }).getByRole('button', { name: 'Continue with ChatGPT' }).click();
    await endSignIn(page, SIGNED_IN);
    await expect(picker(page)).toHaveAccessibleName('Model: Plan Model One');
  });

  test('a sign-in without plan use offers to turn it on there too', async ({ page }) => {
    await launch(page, { status: { ...SIGNED_IN, planEnabled: false, models: [] } });
    await picker(page).click();
    await page.getByRole('menuitem', { name: 'Turn on plan use' }).click();
    await expect(page.getByRole('dialog', { name: 'Connect ChatGPT' })).toContainText(
      "Signed in as ana@example.com. Plan use is off, so GlassWork can't use your ChatGPT plan yet."
    );
  });
});

test('a send with no model offers the ChatGPT sign-in, and keeps the draft', async ({ page }) => {
  await launch(page, { defaultProvider: { providerType: 'glasswork_pro', model: 'glassrouter/auto' } });
  await send(page, 'Summarise this sheet');
  const setup = page.getByRole('dialog', { name: 'Connect a model to use AI' });
  await expect(setup.getByRole('button', { name: 'Use my own API keys' })).toBeVisible();
  await expect(setup.getByRole('button', { name: 'Use a model on this computer' })).toBeVisible();

  // The policy takes the dialog's place, and closing it brings the dialog back.
  await setup.getByRole('button', { name: 'Privacy policy' }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await expect(settings.getByRole('heading', { name: 'Privacy policy' })).toBeVisible();
  await expect(setup).toHaveCount(0);
  await settings.getByRole('button', { name: 'Close settings' }).click();

  await setup.getByRole('button', { name: 'Continue with ChatGPT' }).click();
  await expect(setup.getByText('Finish signing in to ChatGPT in your browser.')).toBeVisible();
  await endSignIn(page, SIGNED_IN);
  await expect(setup).toHaveCount(0);
  await expect(picker(page)).toHaveAccessibleName('Model: Plan Model One');
  await expect(page.locator('main').getByRole('textbox', { name: /Ask anything/i })).toHaveValue('Summarise this sheet');
  expect(await callsTo(page, 'agent_start')).toEqual([]);
});

test('a send while signed out keeps the draft, starts no run, and offers the sign-in', async ({ page }) => {
  await launch(page, { defaultProvider: { providerType: 'chatgpt', model: 'plan-model-one' } });
  await send(page, 'Summarise this sheet');
  const setup = page.getByRole('dialog', { name: 'Reconnect ChatGPT' });
  await expect(setup).toContainText('GlassWork is signed out of ChatGPT');
  await setup.getByRole('button', { name: 'Continue with ChatGPT' }).click();
  const row = page.getByTestId('chatgpt-plan-settings');
  await expect(row.getByRole('button', { name: 'Cancel' })).toBeVisible();
  await endSignIn(page, SIGNED_IN);
  await expect(row).toContainText('ana@example.com');
  await page.getByRole('button', { name: 'Close settings' }).click();
  await expect(page.locator('main').getByRole('textbox', { name: /Ask anything/i })).toHaveValue('Summarise this sheet');
  expect(await callsTo(page, 'agent_start')).toEqual([]);
});

test('a run at the plan limit pauses, and offers Manage usage and another model', async ({ page }, testInfo) => {
  await launch(page, {
    status: SIGNED_IN,
    defaultProvider: { providerType: 'chatgpt', model: 'plan-model-one' },
    defaults: {
      agent_start: ({ sessionId, config }) => {
        const host = window as any;
        const runId = (config as { conversationRunId: string }).conversationRunId;
        const message = 'GlassWork has reached its ChatGPT limit.';
        setTimeout(() => {
          // The host closes the ledger run before its terminal event.
          Object.assign(host.__TAURI_MOCK_CONVERSATION_STATE__().runs[runId], {
            status: 'failed', errorCode: 'chatgpt_plan_limit', errorMessage: message,
            finishedAt: new Date().toISOString(), durationMs: 5,
          });
          host.__TAURI_MOCK_EMIT__('agent:error', {
            sessionId, error: `SimpleLoop run failed: ${message}`, errorCode: 'chatgpt_plan_limit',
          });
        }, 20);
        return null;
      },
    },
  });
  await send(page, 'Build the model');
  await expect.poll(async () => (await callsTo(page, 'agent_start')).length).toBe(1);
  expect((await callsTo(page, 'agent_start'))[0].config).toMatchObject({ providerType: 'chatgpt', model: 'plan-model-one' });

  const main = page.locator('main');
  const limit = main.getByTestId('chatgpt-limit');
  await expect(limit).toContainText('GlassWork has reached its ChatGPT limit.');
  await expect(main.getByText(/Run paused/).first()).toBeVisible();
  await page.screenshot({ path: testInfo.outputPath('chatgpt-limit.png') });
  await limit.getByRole('button', { name: 'Manage usage' }).click();
  await expect.poll(async () => (await callsTo(page, 'plugin:shell|open')).map((args) => args.path)).toEqual([USAGE_URL]);

  await limit.getByRole('button', { name: 'Choose another model' }).click();
  await expect(page.getByRole('menu').getByText('ChatGPT plan', { exact: true })).toBeVisible();
  // Nothing moved to another model or ran again by itself.
  expect(await callsTo(page, 'agent_start')).toHaveLength(1);
  await expect(main.locator('[data-model-picker-trigger]').first()).toHaveAttribute('aria-label', 'Model: Plan Model One');
});

// The page GlassWork's own loopback server sends at the end of a sign-in. The
// words come from chatgpt/callback.rs; a browser has to show that the page's
// policy lets its one script run, and nothing else load.
test('the last page of a sign-in takes the code out of the address bar', async ({ page }, testInfo) => {
  const source = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../src-tauri');
  const template = readFileSync(path.join(source, 'src/chatgpt/return_page.html'), 'utf8');
  const script = template.split('<script>')[1].split('</script>')[0];
  const png = (name: string) => readFileSync(path.join(source, 'icons', name)).toString('base64');
  const places: Record<string, string> = {
    script_hash: `sha256-${createHash('sha256').update(script).digest('base64')}`,
    heading: 'You’re signed in with ChatGPT',
    detail: 'GlassWork can now use your ChatGPT plan. You can close this tab and return to GlassWork.',
    badge: 'M2.5 8.5 6 12 13.5 4',
    icon: png('32x32.png'),
    logo: png('128x128.png'),
  };
  const body = template.replace(/\{\{(\w+)\}\}/g, (_, place: string) => places[place]);
  const requests: string[] = [];
  page.on('request', (request) => {
    if (!request.url().startsWith('data:')) requests.push(request.url());
  });
  const address = 'http://127.0.0.1:61234/auth/callback';
  await page.route(`${address}*`, (route) => route.fulfill({ contentType: 'text/html; charset=utf-8', body }));

  // White whatever the computer's theme.
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await page.goto(`${address}?code=secret&state=s`);
    await expect(page.getByRole('heading', { name: 'You’re signed in with ChatGPT' })).toBeVisible();
    await expect(page).toHaveURL(address);
    await expect(page.locator('body')).toHaveCSS('background-color', 'rgb(255, 255, 255)');
    const logo = page.getByRole('img', { name: 'GlassWork' });
    expect(await logo.evaluate((image) => (image as HTMLImageElement).naturalWidth)).toBe(128);
    await page.screenshot({ path: testInfo.outputPath(`last-page-${colorScheme}.png`) });
  }
  expect(requests).toEqual([`${address}?code=secret&state=s`, `${address}?code=secret&state=s`]);
});
