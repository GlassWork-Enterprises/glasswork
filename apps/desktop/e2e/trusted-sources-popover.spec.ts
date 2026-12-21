import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

test.describe('Trusted domains popover', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'wp1',
            name: 'Research',
            workingDirectory: '/tmp/research',
            additionalDirectories: [],
            pinned: false,
            sortOrder: 0,
            collapsed: false,
            permissionLevel: 'standard',
            projectType: 'workroom',
            createdAt: '2026-01-01T00:00:00Z',
            lastActivityAt: '2026-01-01T00:00:00Z',
          },
        ],
        trusted_sources_list: () => [
          { id: '1', domain: 'bls.gov', label: 'BLS', source: 'default', addedAt: 1 },
          { id: '2', domain: 'fred.stlouisfed.org', label: 'FRED', source: 'default', addedAt: 2 },
        ],
        trusted_sources_get_mode: () => false,
        gr_get_source_policy: ({ projectId }) => ({
          projectId,
          webAccess: 'any_domain',
          connectorAccess: 'connected',
          allowLocalFiles: true,
          allowPastedText: true,
          allowWebSearch: false,
          selectedSourceIds: [],
          allowedDomains: ['sec.gov'],
          blockedDomains: [],
          includeDefaultTrusted: true,
          updatedAt: '2026-01-01T00:00:00Z',
        }),
      },
    });
  });

  test('project Add Sources dialog edits the project trusted domains', async ({ page }) => {
    await page.goto('/');
    const aside = page.locator('aside');
    // The project row's accessible name is `{name} folder — {workingDirectory}`:
    // when the project is already active the button reveals the folder rather
    // than re-opening it, and the label says so (SourcesSidebar.tsx). Anchor on
    // the project name, stay tolerant of the path — the convention
    // workroom-sidebar.spec.ts uses.
    await aside.getByRole('button', { name: /^Research folder/i }).click();
    await aside.getByRole('button', { name: /^Add Sources$/i }).click();

    const restrict = page.getByRole('switch', { name: 'Trusted domains only' });
    await expect(restrict).toBeVisible();
    await expect(restrict).not.toBeChecked();
    await restrict.click();

    await expect(page.getByText('This project', { exact: true })).toBeVisible();
    await expect(page.getByText(/^sec\.gov$/)).toBeVisible();
    await expect(page.getByRole('switch', { name: 'Include default trusted sources' })).toBeChecked();
    await expect(page.getByText(/Defaults \(all projects\)/i)).toBeVisible();
    await expect(page.getByText(/bls\.gov/i)).toBeVisible();

    await page.getByPlaceholder('example.gov').first().fill('imf.org');
    await page.getByRole('button', { name: /^Add$/ }).first().click();

    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        const saveCall = calls
          .filter((call) => call.cmd === 'gr_save_source_policy')
          .map((call) => call.args.policy as { allowedDomains?: string[] })
          .find((policy) => policy.allowedDomains?.includes('imf.org'));
        return saveCall?.allowedDomains;
      })
      .toEqual(['sec.gov', 'imf.org']);
  });

  test('project switch binds web access to approved domains', async ({ page }) => {
    await page.goto('/');
    const aside = page.locator('aside');
    await aside.getByRole('button', { name: /^Research folder/i }).click();
    await aside.getByRole('button', { name: /^Add Sources$/i }).click();

    const restrict = page.getByRole('switch', { name: 'Trusted domains only' });
    await expect(restrict).not.toBeChecked();
    await restrict.click();

    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        const saveCall = calls.find((call) => call.cmd === 'gr_save_source_policy');
        return (saveCall?.args.policy as { webAccess?: string } | undefined)?.webAccess;
      })
      .toBe('approved_domains');
  });

  test('global defaults and trusted-only toggle live in Work permissions when no project is active', async ({ page }) => {
    await page.goto('/');
    await page
      .locator('main')
      .getByRole('button', { name: /^Open work tools and capabilities$/i })
      .click();

    await expect(page.getByText('Trusted-only mode')).toBeVisible();
    await expect(page.getByText(/Defaults \(2\)/)).toBeVisible();
    await expect(page.getByText(/bls\.gov/i)).toBeVisible();

    await page.getByRole('switch', { name: 'Trusted-only mode' }).click();

    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.find((call) => call.cmd === 'trusted_sources_set_mode')?.args;
      })
      .toMatchObject({ trustedOnly: true });
  });
});
