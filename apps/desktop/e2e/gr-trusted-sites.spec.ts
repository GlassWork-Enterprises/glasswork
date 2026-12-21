import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

test.describe('Grounded Research URL permissions', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page, {
      defaults: {
        list_projects: () => [
          {
            id: 'kp1',
            name: 'Test GR Base',
            workingDirectory: '/tmp/kb',
            additionalDirectories: [],
            pinned: false,
            sortOrder: 0,
            collapsed: false,
            permissionLevel: 'standard',
            projectType: 'gr',
            createdAt: '2026-01-01T00:00:00Z',
            lastActivityAt: '2026-01-01T00:00:00Z',
          },
        ],
        gr_get_snapshot: (args) => ({
          projectId: args.projectId,
          sources: [
            {
              id: 's1',
              projectId: args.projectId,
              title: 'Q1 Report',
              locator: 'https://www.example.com/q1-report',
              sourceType: 'web',
              status: 'indexed',
              summary: 'Quarterly report',
              content: '',
            },
          ],
          chunks: [
            {
              id: 'chunk-s1-1',
              projectId: args.projectId,
              sourceId: 's1',
              chunkIndex: 1,
              title: 'Q1 Report',
              locator: 'https://www.example.com/q1-report',
              content: 'Revenue grew 12% year over year while customer retention improved.',
              tokenTerms: ['revenue', 'grew', 'retention'],
              createdAt: '2026-01-01T00:00:00Z',
              updatedAt: '2026-01-01T00:00:00Z',
            },
          ],
          sourcePolicy: {
            projectId: args.projectId,
            webAccess: 'any_domain',
            connectorAccess: 'connected',
            allowLocalFiles: true,
            allowPastedText: true,
            allowWebSearch: false,
            selectedSourceIds: [],
            allowedDomains: [],
            blockedDomains: [],
            updatedAt: '2026-01-01T00:00:00Z',
          },
          citations: [
            {
              id: 'kc_s1_1',
              sourceId: 's1',
              sourceTitle: 'Q1 Report',
              location: 'https://www.example.com/q1-report',
              anchorKind: 'chunk',
              excerpt: 'Revenue grew 12% year over year.',
              supportStrength: 'strong',
            },
          ],
          claims: [],
          pages: [],
        }),
        gr_analyze: (args) => ({
          query: (args.request as { query: string }).query,
          mode: (args.request as { mode: string }).mode,
          answer:
            'Revenue grew 12% year over year. [kc_generated_elsewhere_1]',
          citations: [
            {
              id: 'kc_s1_1',
              sourceId: 's1',
              sourceTitle: 'Q1 Report',
              location: 'https://www.example.com/q1-report',
              anchorKind: 'chunk',
              excerpt: 'Revenue grew 12% year over year.',
              supportStrength: 'strong',
            },
          ],
          claims: [],
          contradictions: [],
          unsupported: false,
        }),
        // The grounded pipeline: the run's ledger resolves the answer's
        // markers and emits the cited records just before done.
        agent_start: ({ sessionId }) => {
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:citations_resolved', {
              sessionId,
              citations: [
                {
                  number: 1,
                  citation: {
                    id: 'kc_s1_1',
                    sourceId: 's1',
                    sourceTitle: 'Q1 Report',
                    location: 'https://www.example.com/q1-report',
                    sourceType: 'gr',
                    anchorKind: 'chunk',
                    excerpt: 'Revenue grew 12% year over year.',
                    passageText:
                      'Revenue grew 12% year over year while customer retention improved.',
                    supportStrength: 'strong',
                  },
                },
              ],
            });
          }, 5);
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
              sessionId,
              content: 'Revenue grew 12% year over year [1].',
            });
          }, 20);
          return null;
        },
      },
    });
  });

  test('edits project trusted domains from the Work permissions menu', async ({ page }) => {
    await page.goto('/');
    await page.locator('aside').getByRole('button', { name: 'Test GR Base' }).click();
    await page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i }).click();
    await page.getByRole('menuitem', { name: /^Grounded Research$/i }).click();

    await page.getByRole('button', { name: /^Open work tools and capabilities$/i }).click();
    await expect(page.getByText('Work permissions')).toBeVisible();

    const restrict = page.getByRole('switch', { name: 'Trusted domains only' });
    await expect(restrict).toBeVisible();
    await expect(restrict).not.toBeChecked();
    await restrict.click();

    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        const saveCall = calls.find((call) => call.cmd === 'gr_save_source_policy');
        return (saveCall?.args.policy as { webAccess?: string } | undefined)?.webAccess;
      })
      .toBe('approved_domains');

    await page.getByPlaceholder('example.gov').first().fill('sec.gov');
    await page.getByRole('button', { name: /^Add$/ }).first().click();

    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls
          .filter((call) => call.cmd === 'gr_save_source_policy')
          .map((call) => call.args.policy as { allowedDomains?: string[] })
          .find((policy) => policy.allowedDomains?.includes('sec.gov'))?.allowedDomains;
      })
      .toEqual(['sec.gov']);

    await expect(
      page.locator('aside').first().getByRole('button', { name: /^Add Sources$/i })
    ).toBeVisible();
    await page.locator('aside').first().getByRole('button', { name: /Sources\s+1/i }).click();
    await expect(page.locator('aside').first().getByText('Q1 Report')).toBeVisible();
  });

  test('a grounded answer offers the one-click Work-mode handoff', async ({ page }) => {
    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: 'Test GR Base' }).click();
    await page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i }).click();
    await page.getByRole('menuitem', { name: /^Grounded Research$/i }).click();

    const composer = page.getByPlaceholder('Ask anything, or describe a task to delegate...');
    await composer.fill('What changed?');
    await page.getByRole('button', { name: /^Send$/i }).click();
    await expect(page.getByText('Revenue grew 12% year over year').first()).toBeVisible();

    // GR ships no artifact tools; the answer carries the redirect as an
    // action instead of prose. Clicking flips the composer back to Work
    // mode and seeds the handoff prompt.
    const handoff = page.getByTestId('gr-continue-in-work');
    await expect(handoff).toBeVisible();
    await handoff.click();
    await expect(
      page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i })
    ).toBeVisible();
    await expect(composer).toHaveValue(/Build the artifact from the grounded research above/);
  });

  test('citation chips open source view in the output sidebar', async ({ page }) => {
    await page.goto('/');
    const aside = page.locator('aside').first();
    await aside.getByRole('button', { name: 'Test GR Base' }).click();
    await page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i }).click();
    await page.getByRole('menuitem', { name: /^Grounded Research$/i }).click();

    await page.getByPlaceholder('Ask anything, or describe a task to delegate...').fill('What changed?');
    await page.getByRole('button', { name: /^Send$/i }).click();

    const answerCard = page.locator('section').filter({ hasText: 'Revenue grew 12% year over year' });
    await expect(answerCard.getByText('kc_generated_elsewhere')).toHaveCount(0);
    const citationChip = answerCard.getByRole('button', { name: '1', exact: true });
    await expect(citationChip).toBeVisible();

    await citationChip.hover();
    await expect(page.getByText('Click to inspect source')).toHaveCount(0);
    await expect(page.getByText('Chunk 1')).toHaveCount(0);

    await citationChip.click();
    const outputSidebar = page.getByTestId('output-sidebar');
    await expect(outputSidebar.getByText('Output', { exact: true })).toBeVisible();
    await expect(outputSidebar.getByText('Q1 Report').first()).toBeVisible();
    await expect(outputSidebar.locator('mark').filter({ hasText: 'Revenue grew 12% year over year' })).toBeVisible();
    await expect(outputSidebar.getByText('customer retention improved')).toBeVisible();
  });
});
