import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock, mockTauriCommand } from './support/tauri-mock';

// Settings is where connectors are turned on and off, and a connector is
// global: the card offers no per-project choice. A connector that failed
// to connect stays enabled and retries on every launch, so it must be
// possible to turn it off without deleting it.
test('an errored connector can be turned off, and stays off', async ({ page }) => {
  await bypassOnboarding(page);
  await installTauriMock(page);
  await page.goto('/');

  const view = (enabled: boolean) => ({
    id: 'mcp-1',
    name: 'GitHub',
    transport: 'stdio',
    endpoint: 'npx -y @modelcontextprotocol/server-github',
    enabled,
    status: enabled
      ? { state: 'error', message: 'spawn npx ENOENT' }
      : { state: 'disconnected' },
    tools: [],
    hasBearerToken: false,
    envKeys: [],
    hasOauthClient: false,
  });
  await page.evaluate((initial) => {
    (window as any).__CONNECTOR_VIEW__ = initial;
  }, view(true));
  await mockTauriCommand(page, 'mcp_servers_list', () => [(window as any).__CONNECTOR_VIEW__]);
  await mockTauriCommand(page, 'mcp_server_disconnect', () => {
    const off = {
      ...(window as any).__CONNECTOR_VIEW__,
      enabled: false,
      status: { state: 'disconnected' },
    };
    (window as any).__CONNECTOR_VIEW__ = off;
    return off;
  });

  await page.locator('header').getByRole('button', { name: /^Settings$/ }).click();
  await page.getByRole('tab', { name: /Connectors/ }).click();

  const card = page.getByText('GitHub', { exact: true }).locator('xpath=ancestor::div[contains(@class,"rounded-md")][1]');
  await expect(card.getByText('Error', { exact: true })).toBeVisible();
  await expect(card.getByRole('button', { name: /^Connect$/ })).toBeVisible();
  await expect(page.getByText(/Use in this project/)).toHaveCount(0);

  await card.getByRole('button', { name: /^Disconnect$/ }).click();
  await expect(card.getByText('Disconnected', { exact: true })).toBeVisible();
  await expect(card.getByRole('button', { name: /^Disconnect$/ })).toHaveCount(0);
  const calls = await getTauriCalls(page);
  expect(calls.filter((call) => call.cmd === 'mcp_server_disconnect').map((call) => call.args.id)).toEqual(['mcp-1']);
});
