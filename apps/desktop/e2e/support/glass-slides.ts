import { expect, type Page } from '@playwright/test';
import { bypassOnboarding, installTauriMock } from './tauri-mock';

/** Open board.pptx from Workbench home into the GlassSlides reader. The deck
 * itself is the core-shaped `glass_slides_open` mock in tauri-mock.ts. Mock
 * handlers are serialized into the page, so they cannot share constants. */
export async function openDeck(page: Page) {
  await bypassOnboarding(page);
  await installTauriMock(page, { defaults: {
    list_projects: () => [{ id: 'slides-project', name: 'Slides project', workingDirectory: '/tmp/slides-project', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
    workbench_list_sessions: () => [{
      id: 'slides-session', projectId: 'slides-project', kind: 'slides', title: 'board.pptx', sourcePath: '/tmp/slides-project/board.pptx',
      importModel: { format: 'pptx', summary: 'Imported source deck', textPreview: 'Actual quarterly results', spreadsheet: null, document: null, slides: { slides: [{ number: 1, title: 'Actual quarterly results', body: 'Source content' }] } },
      createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-02T00:00:00Z', currentVersionId: 'slides-session:v1',
      versions: [{ id: 'slides-session:v1', label: 'v1', path: '/tmp/slides-project/board.pptx', title: 'board.pptx', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported source' }], patches: [], comments: [], links: [], provenance: [], commands: [],
    }],
  } });
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Slides project/i }).click();
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  const row = page.getByTestId('workbench-home-session').filter({ hasText: 'board.pptx' });
  await expect(row).toBeVisible();
  await row.click();
  await expect(page.getByTestId('glass-slides-reader')).toBeVisible();
  await expect(page.getByTestId('glass-slides-shape').first()).toBeVisible();
}
