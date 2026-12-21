import { expect, test, type Locator, type Page } from '@playwright/test';
import { bypassOnboarding, installTauriMock } from './support/tauri-mock';

async function openReader(page: Page) {
  await bypassOnboarding(page);
  await installTauriMock(page, {
    defaults: {
      list_projects: () => [{
        id: 'docx-layout-project', name: 'Layout project', workingDirectory: '/tmp/layout-project',
        additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false,
        permissionLevel: 'standard', projectType: 'workroom',
        createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z',
      }],
      workbench_list_sessions: () => [{
        id: 'docx-layout', projectId: 'docx-layout-project', kind: 'word', title: 'Layout memo',
        sourcePath: '/tmp/layout-project/memo.docx',
        importModel: {
          format: 'docx', summary: 'Layout fixture', textPreview: '', spreadsheet: null,
          slides: null, document: { paragraphs: [] },
        },
        createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z',
        currentVersionId: 'docx-layout:v1',
        versions: [{ id: 'docx-layout:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }],
        patches: [], comments: [], links: [], provenance: [], commands: [],
      }],
    },
  });
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Layout project/i }).click();
  await page.getByRole('button', { name: /^Workbench$/ }).click();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'Layout memo' }).click();
  const reader = page.getByTestId('glass-docx-reader');
  await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);
  await reader.getByRole('tab', { name: 'View', exact: true }).click();
  return reader;
}

async function geometry(reader: Locator) {
  return reader.getByTestId('document-page-viewport').evaluate((viewport) => {
    const root = viewport.querySelector<HTMLElement>('[data-testid="glass-docx-render-root"]')!;
    const pages = Array.from(root.querySelectorAll<HTMLElement>('section.glassdocx'));
    const first = pages[0].getBoundingClientRect();
    const second = pages[1].getBoundingClientRect();
    const rootRect = root.getBoundingClientRect();
    return {
      pageWidth: first.width,
      pageHeight: first.height,
      leftGutter: first.left - rootRect.left,
      pageGap: second.top - first.bottom,
      scrollWidth: viewport.scrollWidth,
      viewportWidth: viewport.clientWidth,
      viewportHeight: viewport.clientHeight,
      boxSizing: getComputedStyle(pages[0]).boxSizing,
    };
  });
}

async function setPercent(page: Page, reader: Locator, percent: number) {
  await reader.getByRole('button', { name: /^\d+%$/ }).click();
  await page.getByRole('menuitem', { name: `${percent}%`, exact: true }).click();
  await expect(reader.getByRole('button', { name: `${percent}%`, exact: true })).toBeVisible();
}

test('keeps retained Word page dimensions and constant gutters across fit and custom zoom', async ({ page }) => {
  await page.setViewportSize({ width: 1711, height: 900 });
  const reader = await openReader(page);

  // The real package behind the IPC source mock declares US Letter:
  // 612 × 792pt with 72pt margins. docx-preview's border-box section must
  // include those margins, not add them outside the declared paper size.
  await setPercent(page, reader, 100);
  await expect.poll(async () => (await geometry(reader)).pageWidth).toBeCloseTo(816, 0);
  const actualSize = await geometry(reader);
  expect(actualSize.pageHeight).toBeCloseTo(1056, 0);
  expect(actualSize.boxSizing).toBe('border-box');
  expect(actualSize.pageGap).toBeCloseTo(18, 0);
  await expect(reader.getByTestId('glass-docx-render-root').getByText('Board materials').first()).toBeVisible();
  await expect(reader.getByTestId('glass-docx-render-root').getByText('Confidential').first()).toBeVisible();

  await setPercent(page, reader, 200);
  await expect.poll(async () => (await geometry(reader)).pageWidth).toBeCloseTo(1632, 0);
  const enlarged = await geometry(reader);
  expect(enlarged.pageHeight).toBeCloseTo(2112, 0);
  expect(enlarged.leftGutter).toBeCloseTo(28, 0);
  expect(enlarged.pageGap).toBeCloseTo(18, 0);

  await reader.getByRole('button', { name: 'Fit width', exact: true }).click();
  await expect.poll(async () => {
    const size = await geometry(reader);
    return Math.abs(size.pageWidth - (size.viewportWidth - 56));
  }).toBeLessThan(1);
  const fitWidth = await geometry(reader);
  expect(fitWidth.scrollWidth).toBeLessThanOrEqual(fitWidth.viewportWidth + 1);
  expect(fitWidth.leftGutter).toBeCloseTo(28, 0);
  expect(fitWidth.pageGap).toBeCloseTo(18, 0);

  await reader.getByRole('button', { name: 'Fit page', exact: true }).click();
  await expect.poll(async () => {
    const size = await geometry(reader);
    return size.pageHeight + 54 <= size.viewportHeight + 1;
  }).toBe(true);
  await expect(reader.getByTestId('glass-docx-render-root').getByText('Board materials').first()).toBeVisible();
  await expect(reader.getByTestId('glass-docx-render-root').getByText('Confidential').first()).toBeVisible();
  await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx').first()).toContainText('Quarterly performance improved.');
  await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx').nth(1)).toContainText('Cash generation remained strong.');
});
