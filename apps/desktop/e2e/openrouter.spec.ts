import { test, expect, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock, type CommandHandler } from './support/tauri-mock';

// Connect OpenRouter: the first-run screen, the row in Settings > Models, the
// model picker, and a send with no model. The mock host stands in for
// commands/openrouter.rs; OpenRouter itself is not involved.

const KEYS_URL = 'https://openrouter.ai/keys';
const UNUSABLE = { providerType: 'glasswork_pro', model: 'glassrouter/auto' };

interface Start {
  /** Providers with a saved key. */
  keys?: string[];
  defaultProvider?: { providerType: string; model: string };
  firstRun?: boolean;
  defaults?: Record<string, CommandHandler>;
}

/** The app on a host whose keys and settings live on the window, so every
 *  reader sees what the last command left. */
async function launch(page: Page, start: Start = {}) {
  if (!start.firstRun) await bypassOnboarding(page);
  await page.addInitScript(({ keys, settings }) => {
    const host = window as any;
    host.__KEYS__ = keys;
    host.__SETTINGS__ = settings;
  }, {
    keys: start.keys ?? [],
    settings: { defaultProvider: start.defaultProvider ?? UNUSABLE, agent: {}, extensions: { runTree: true } },
  });
  await installTauriMock(page, {
    defaults: {
      get_settings: () => (window as any).__SETTINGS__,
      update_settings: ({ settings }) => {
        (window as any).__SETTINGS__ = settings;
        return null;
      },
      has_api_key: ({ provider }) => (window as any).__KEYS__.includes(provider),
      set_api_key: ({ provider }) => {
        (window as any).__KEYS__.push(provider);
        return null;
      },
      delete_api_key: ({ provider }) => {
        const host = window as any;
        host.__KEYS__ = host.__KEYS__.filter((id: string) => id !== provider);
        return null;
      },
      // Waits for the browser, as the host does, until a spec or Cancel ends it.
      openrouter_connect: () =>
        new Promise((resolve, reject) => {
          const host = window as any;
          host.__END_CONNECT__ = (connected: boolean, error?: string) => {
            host.__END_CONNECT__ = undefined;
            if (connected) host.__KEYS__.push('openrouter');
            if (error) reject(error);
            else resolve(connected);
          };
        }),
      openrouter_cancel_connect: () => {
        (window as any).__END_CONNECT__?.(false);
        return null;
      },
      agent_start: () => null,
      ...start.defaults,
    },
  });
  await page.goto('/');
}

async function endConnect(page: Page, connected: boolean, error?: string) {
  await page.waitForFunction(() => Boolean((window as any).__END_CONNECT__));
  await page.evaluate(([ok, reason]) => (window as any).__END_CONNECT__(ok, reason), [connected, error] as const);
}

const callsTo = async (page: Page, cmd: string) =>
  (await getTauriCalls(page)).filter((call) => call.cmd === cmd).map((call) => call.args);

const WAITING = 'Waiting for OpenRouter. Finish it in your browser.';
const workroom = (page: Page) => page.getByRole('heading', { name: /what should we work on\?/i });
const picker = (page: Page) => page.locator('main').getByRole('button', { name: /^Model: / }).first();
/** Exact: "Reconnect OpenRouter" is another button. */
const connect = { name: 'Connect OpenRouter', exact: true };

async function openModels(page: Page) {
  await expect(workroom(page)).toBeVisible();
  await page.locator('header').getByRole('button', { name: /^Settings$/ }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await settings.getByRole('tab', { name: /Models/i }).click();
  return settings;
}

test('first launch: connects OpenRouter and lands in Workroom on its default model', async ({ page }) => {
  await launch(page, { firstRun: true });
  const screen = page.getByTestId('first-run');
  // Before anyone approves it: whose money, and where the requests go.
  await expect(screen).toContainText('Runs spend your OpenRouter credits');
  await expect(screen).toContainText('sends OpenRouter your requests and the files they use');
  expect(await callsTo(page, 'openrouter_connect')).toEqual([]);

  await screen.getByRole('button', connect).click();
  await expect(screen).toContainText(WAITING);
  await expect(screen).toContainText('an address on this computer, which starts with 127.0.0.1.');
  await screen.getByRole('button', { name: 'Cancel' }).click();
  await expect(screen.getByRole('button', connect)).toBeVisible();
  await expect(screen.getByRole('alert')).toHaveCount(0);

  await screen.getByRole('button', connect).click();
  await endConnect(page, false, 'OpenRouter did not approve GlassWork, so nothing was saved.');
  await expect(screen.getByRole('alert')).toHaveText('OpenRouter did not approve GlassWork, so nothing was saved.');
  expect(await callsTo(page, 'update_settings')).toEqual([]);

  await screen.getByRole('button', connect).click();
  await endConnect(page, true);
  await expect(workroom(page)).toBeVisible();
  const saved = (await callsTo(page, 'update_settings')).at(-1)?.settings as { defaultProvider?: { providerType?: string } };
  expect(saved.defaultProvider?.providerType).toBe('openrouter');
  // The window never handles the key.
  expect(await callsTo(page, 'set_api_key')).toEqual([]);
  expect(await callsTo(page, 'llm_check_api_key')).toEqual([]);

  const main = page.locator('main');
  await main.getByRole('textbox', { name: /Ask anything/i }).fill('Summarise this sheet');
  await main.getByRole('button', { name: /^Send$/i }).click();
  await expect.poll(async () => (await callsTo(page, 'agent_start')).length).toBe(1);
  expect((await callsTo(page, 'agent_start'))[0].config).toMatchObject({ providerType: 'openrouter' });
});

test.describe('the OpenRouter row in Settings > Models', () => {
  test('connects, asks before it replaces the key, and says what removing one leaves', async ({ page }) => {
    await launch(page, { keys: ['openai'], defaultProvider: { providerType: 'openai', model: 'gpt-5.5' } });
    const settings = await openModels(page);
    const row = settings.getByTestId('openrouter-connect');
    const field = settings.locator('#settings-key-openrouter');
    await expect(field).toHaveAttribute('placeholder', /^Enter your/);
    await row.getByRole('button', connect).click();
    await expect(row).toContainText(WAITING);

    // A wait goes on when Settings closes, and shows when it opens again.
    await settings.getByRole('button', { name: 'Close settings' }).click();
    await openModels(page);
    await expect(row).toContainText(WAITING);
    await endConnect(page, true);
    await expect(field).toHaveAttribute('placeholder', 'Saved on this device. Enter a replacement key.');
    await expect(field).toHaveValue('');
    // A default that works stays.
    const defaults = (await callsTo(page, 'update_settings')).map(
      (args) => (args.settings as { defaultProvider?: { providerType?: string } }).defaultProvider?.providerType
    );
    expect(defaults.filter((providerType) => providerType !== 'openai')).toEqual([]);

    await row.getByRole('button', { name: "OpenRouter's keys page" }).click();
    await expect.poll(async () => (await callsTo(page, 'plugin:shell|open')).map((args) => args.path)).toEqual([KEYS_URL]);

    page.once('dialog', (dialog) => {
      expect(dialog.message()).toContain('Replace the OpenRouter API key saved on this device?');
      void dialog.dismiss();
    });
    await row.getByRole('button', { name: 'Reconnect OpenRouter' }).click();
    await expect.poll(async () => (await callsTo(page, 'plugin:dialog|message')).length).toBe(1);
    expect(await callsTo(page, 'openrouter_connect')).toHaveLength(1);

    page.once('dialog', (dialog) => {
      expect(dialog.message()).toContain('It keeps working until you delete it on OpenRouter.');
      void dialog.accept();
    });
    await settings.getByRole('button', { name: /^Remove OpenRouter key$/i }).click();
    await expect(row.getByRole('status')).toContainText('The key is gone from this computer only.');
    await expect(row.getByRole('button', connect)).toBeVisible();
  });

  test('a key pasted during the wait ends it, so no approval replaces that key', async ({ page }) => {
    await launch(page, { keys: ['openai'], defaultProvider: { providerType: 'openai', model: 'gpt-5.5' } });
    const settings = await openModels(page);
    const row = settings.getByTestId('openrouter-connect');
    await row.getByRole('button', connect).click();
    await expect(row).toContainText(WAITING);
    await settings.locator('#settings-key-openrouter').fill('pasted-by-hand');
    await settings.getByRole('button', { name: /^Save OpenRouter key$/i }).click();
    await expect(row.getByRole('button', { name: 'Reconnect OpenRouter' })).toBeVisible();
    await expect(row.getByRole('alert')).toHaveCount(0);
    expect(await callsTo(page, 'openrouter_cancel_connect')).toHaveLength(1);
  });
});

test('the model picker connects OpenRouter, shows a wait left behind, and still leads to the key field', async ({ page }) => {
  await launch(page, { keys: ['openai'], defaultProvider: { providerType: 'openai', model: 'gpt-5.5' } });
  await expect(workroom(page)).toBeVisible();
  const menu = page.getByRole('menu');
  const dialog = page.getByRole('dialog', connect);
  await picker(page).click();
  await menu.getByRole('button', connect).click();
  await expect(menu).toHaveCount(0);
  await dialog.getByRole('button', { name: 'Paste an API key instead' }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await expect(settings.getByRole('heading', { name: 'Provider API keys' })).toBeVisible();
  await settings.getByRole('button', { name: 'Close settings' }).click();
  await expect(dialog).toHaveCount(0);

  await picker(page).click();
  await menu.getByRole('button', connect).click();
  await dialog.getByRole('button', connect).click();
  await expect(dialog).toContainText(WAITING);
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await picker(page).click();
  await menu.getByRole('button', { name: 'Finish in browser' }).click();
  await expect(dialog).toContainText(WAITING);
  expect(await callsTo(page, 'openrouter_cancel_connect')).toEqual([]);

  await endConnect(page, true);
  await expect(dialog).toHaveCount(0);
  await picker(page).click();
  await expect(menu.getByText('Connected', { exact: true })).toHaveCount(2);
  await expect(menu.getByRole('button', connect)).toHaveCount(0);
});

test('a send with no model offers OpenRouter, and keeps the draft', async ({ page }) => {
  await launch(page);
  await expect(workroom(page)).toBeVisible();
  const composer = page.locator('main').getByRole('textbox', { name: /Ask anything/i });
  await composer.fill('Summarise this sheet');
  await page.locator('main').getByRole('button', { name: /^Send$/i }).click();
  const setup = page.getByRole('dialog', { name: 'Connect a model to use AI' });
  await setup.getByRole('button', connect).click();
  await endConnect(page, true);
  await expect(setup).toHaveCount(0);
  await expect(composer).toHaveValue('Summarise this sheet');
  expect(await callsTo(page, 'agent_start')).toEqual([]);
});
