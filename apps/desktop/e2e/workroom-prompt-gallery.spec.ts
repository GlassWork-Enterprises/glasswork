import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';
import type { Page } from '@playwright/test';

function listProjects() {
  return [
    {
      id: 'wp1',
      name: 'Research Project',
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
  ];
}

async function enterGroundedResearch(page: Page) {
  await page.goto('/');
  await page.locator('aside').getByRole('button', { name: 'Research Project' }).click();
  await page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i }).click();
  await page.getByRole('menuitem', { name: /^Grounded Research$/i }).click();
}

test.describe('Workroom prompt gallery', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page);
  });

  test('empty state renders the prompt heading and exactly 4 example chips', async ({ page }) => {
    await page.goto('/');
    await expect(page.getByRole('heading', { name: /what should we work on\?/i })).toBeVisible();

    const chipLabels = [
      /Build a spreadsheet/i,
      /Edit a spreadsheet/i,
      /Summarize a spreadsheet/i,
      /PDF → spreadsheet analysis/i,
    ];
    for (const label of chipLabels) {
      await expect(page.getByRole('button', { name: label })).toBeVisible();
    }

    // The old empty state must stay deleted: no template grid, no
    // starter-prompt grid, no model-access banner.
    await expect(page.getByRole('button', { name: /Save template/i })).toHaveCount(0);
    await expect(page.getByText(/Reusable task templates/i)).toHaveCount(0);
    await expect(page.getByText(/Starter prompts/i)).toHaveCount(0);
    await expect(page.getByText(/Choose model access/i)).toHaveCount(0);
  });

  test('clicking a chip prefills the textarea and focuses it', async ({ page }) => {
    await page.goto('/');
    await page.getByRole('button', { name: /Build a spreadsheet/i }).click();
    const textarea = page.locator('textarea').first();
    await expect(textarea).toBeFocused();
    await expect(textarea).toHaveValue(/formulas rather than hard-coded values/i);

    // Build-from-scratch needs no source file, so it must not open the picker.
    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'plugin:dialog|open')).toBeFalsy();
  });

  test('attachment chips open the file picker and attach the chosen files', async ({ page }) => {
    await page.goto('/');
    await page.getByRole('button', { name: /Summarize a spreadsheet/i }).click();

    const textarea = page.locator('textarea').first();
    await expect(textarea).toHaveValue(/what each sheet does/i);
    // The mock picker returns /tmp/mock-source.pdf; it must land in the
    // composer attachment strip.
    await expect(
      page.getByRole('button', { name: /Remove attachment mock-source\.pdf/i })
    ).toBeVisible();

    const calls = await getTauriCalls(page);
    const dialogCalls = calls.filter((call) => call.cmd === 'plugin:dialog|open');
    expect(dialogCalls).toHaveLength(1);
    const options = (dialogCalls[0].args as { options?: { title?: string; filters?: { name: string }[] } })
      .options;
    expect(options?.title).toBe('Attach a spreadsheet');
    expect(options?.filters?.some((filter) => filter.name === 'Spreadsheets')).toBeTruthy();
  });

  test('Flashcards chip renders a study artifact viewer from a glasswork:study fence', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listProjects,
        gr_generate_artifact: ({ projectId, artifactType }) => ({
          id: 'mock-flashcards',
          projectId: projectId ?? 'wp1',
          title: 'Fusion flashcards',
          body: [
            '# Fusion flashcards',
            '',
            'The sun runs on hydrogen fusion [1].',
            '',
            '```glasswork:study',
            JSON.stringify({
              kind: 'flashcards',
              title: 'Fusion flashcards',
              cards: [
                { front: 'What powers the sun?', back: 'Hydrogen fusion into helium [1]', citations: [1] },
                { front: 'Where does fusion occur?', back: 'In the solar core [1]', citations: [1] },
              ],
              sources: [{ marker: 1, title: 'Astronomy notes', anchor: 'p. 3' }],
            }),
            '```',
          ].join('\n'),
          artifactType: artifactType ?? 'flashcards',
          citationIds: ['kc_s1_1'],
          sourceIds: ['s1'],
          metadata: null,
          updatedAt: '2026-01-01T00:00:00Z',
        }),
      },
    });
    await enterGroundedResearch(page);

    // The combined chip is split into two dedicated actions.
    await expect(page.locator('main').getByRole('button', { name: 'Mind map' })).toBeVisible();
    await page.locator('main').getByRole('button', { name: 'Flashcards' }).click();

    const calls = await getTauriCalls(page);
    expect(
      calls.some((call) => call.cmd === 'gr_generate_artifact' && call.args.artifactType === 'flashcards')
    ).toBeTruthy();

    const outputRail = page.locator('main aside').last();
    await expect(outputRail.getByText('Flashcards', { exact: true }).first()).toBeVisible();
    await expect(outputRail.getByText('What powers the sun?')).toBeVisible();
    await expect(outputRail.getByText('1/2', { exact: true })).toBeVisible();

    await outputRail.getByText('What powers the sun?').click();
    await expect(outputRail.getByText('Hydrogen fusion into helium [1]')).toBeVisible();
    const chip = outputRail.locator('[title="Astronomy notes · p. 3"]');
    await expect(chip).toBeVisible();
    await expect(chip).toHaveText('[1]');

    await outputRail.getByRole('button', { name: 'Next' }).click();
    await expect(outputRail.getByText('Where does fusion occur?')).toBeVisible();
    await expect(outputRail.getByText('2/2', { exact: true })).toBeVisible();
  });

  test('study chips without a glasswork:study fence fall back to a document artifact', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listProjects,
      },
    });
    await enterGroundedResearch(page);

    // The default mock returns plain markdown with no study fence.
    await page.locator('main').getByRole('button', { name: 'Mind map' }).click();

    const outputRail = page.locator('main aside').last();
    await expect(outputRail.getByText('Document', { exact: true }).first()).toBeVisible();
    await expect(outputRail.getByText(/Generated mind_map from/i)).toBeVisible();
  });
});
