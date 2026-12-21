import { test, expect, type Page } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { bypassOnboarding, installTauriMock } from './support/tauri-mock';

/**
 * Automated WCAG 2.1 A/AA scans of the Workbench DOCX reader — the pages and
 * the ribbon on each of its tabs — against the default docx mock. axe-core
 * runs its own browser bundle in the page (a pinned devDependency; nothing
 * ships). The scan covers the reader only, not the app shell around it.
 * It does not replace the manual screen-reader and contrast-setting checks
 * in packages/glassdocx/docs/accessibility.md.
 */
const AXE = readFileSync(createRequire(import.meta.url).resolve('axe-core/axe.min.js'), 'utf8');
const WCAG_21_A_AA = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'];
const TABS = ['File', 'Home', 'Insert', 'Layout', 'Review', 'View'] as const;

/** A violation's identity. For colour contrast that is the colour pair axe
 * measured — one token decision behind many elements — and otherwise the
 * element: its test id, role or tag, and accessible label. */
interface Violation { rule: string; target: string }
interface KnownViolation extends Violation { reason: string }

/** Violations accepted on purpose. The scans together must report exactly
 * these, so a fixed one fails the test until its entry is removed. */
const KNOWN: KnownViolation[] = [];

async function openReader(page: Page) {
  await bypassOnboarding(page);
  await installTauriMock(page, { defaults: {
    list_projects: () => [{ id: 'a11y', name: 'Accessibility project', workingDirectory: '/tmp/a11y-project', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
    workbench_list_sessions: () => [{
      id: 'docx-a11y', projectId: 'a11y', kind: 'word', title: 'Quarterly memo.docx', sourcePath: '/tmp/a11y-project/memo.docx',
      importModel: { format: 'docx', summary: 'Imported memo', textPreview: '', spreadsheet: null, slides: null, document: { paragraphs: [] } },
      createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z', currentVersionId: 'docx-a11y:v1',
      versions: [{ id: 'docx-a11y:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.', sourcePath: '/tmp/a11y-project/memo.docx' }],
      patches: [], comments: [], links: [], provenance: [], commands: [],
    }],
  } });
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Accessibility project/i }).click();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'Quarterly memo.docx' }).click();
  const reader = page.getByTestId('glass-docx-reader');
  await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);
  return reader;
}

/** Violations inside the reader, each with the element it names for the
 * evidence file. */
async function scan(page: Page, tab: string) {
  await page.evaluate(AXE);
  return page.evaluate(async ({ tags, tab }) => {
    type Node = { target: string[]; any: { data: { fgColor?: string; bgColor?: string } | null }[] };
    type Results = { violations: { id: string; nodes: Node[] }[]; passes: unknown[] };
    const axe = (window as unknown as { axe: { run: (context: unknown, options: unknown) => Promise<Results> } }).axe;
    const results = await axe.run({ include: [['[data-testid="glass-docx-reader"]']] }, { runOnly: { type: 'tag', values: tags }, resultTypes: ['violations'] });
    const describe = (target: string) => {
      const element = document.querySelector<HTMLElement>(target);
      if (!element) return `unresolved ${target}`;
      const name = element.dataset.testid ?? element.getAttribute('role') ?? element.tagName.toLowerCase();
      const label = element.getAttribute('aria-label') ?? element.getAttribute('title') ?? element.textContent?.trim().slice(0, 40) ?? '';
      return label ? `${name} "${label}"` : name;
    };
    return {
      passed: results.passes.length,
      violations: results.violations.flatMap((violation) => violation.nodes.map((node) => {
        const colours = node.any[0]?.data;
        const element = describe(node.target[0]);
        const target = violation.id === 'color-contrast' && colours?.fgColor ? `${colours.fgColor} on ${colours.bgColor}` : element;
        return { tab, rule: violation.id, target, element };
      })),
    };
  }, { tags: WCAG_21_A_AA, tab });
}

const key = ({ rule, target }: Violation) => `${rule} ${target}`;

for (const colorScheme of ['dark', 'light'] as const) {
  test(`axe WCAG 2.1 A/AA: the DOCX reader on every ribbon tab (${colorScheme} scheme)`, async ({ page }, testInfo) => {
    await page.emulateMedia({ colorScheme });
    const reader = await openReader(page);
    const ribbon = reader.getByTestId('glass-docx-ribbon');
    await expect(ribbon.getByRole('tab')).toHaveText([...TABS]);
    const found: (Violation & { tab: string; element: string })[] = [];
    for (const tab of TABS) {
      const control = ribbon.getByRole('tab', { name: tab, exact: true });
      await control.click();
      await expect(control).toHaveAttribute('aria-selected', 'true');
      await expect(ribbon.getByRole('tabpanel')).toBeVisible();
      const { passed, violations } = await scan(page, tab);
      // A scan that ran no rules would pass vacuously.
      expect(passed, tab).toBeGreaterThan(10);
      found.push(...violations);
    }
    await testInfo.attach(`axe-docx-reader-${colorScheme}.json`, { body: JSON.stringify(found, null, 2), contentType: 'application/json' });
    expect([...new Set(found.map(key))].sort()).toEqual(KNOWN.map(key).sort());
  });
}

test('version history owns keyboard focus and restores it on Escape', async ({ page }) => {
  const reader = await openReader(page);
  await reader.getByRole('tab', { name: 'File', exact: true }).click();
  const opener = reader.getByRole('button', { name: 'Versions', exact: true });
  await opener.focus();
  await page.keyboard.press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Version history', exact: true });
  await expect(dialog).toBeVisible();
  const focusInside = () => dialog.evaluate((element) => element.contains(document.activeElement));
  await expect.poll(focusInside).toBe(true);
  for (let step = 0; step < 6; step += 1) {
    await page.keyboard.press('Tab');
    expect(await focusInside()).toBe(true);
  }
  await page.keyboard.press('Shift+Tab');
  expect(await focusInside()).toBe(true);
  await page.keyboard.press('Escape');
  await expect(dialog).not.toBeVisible();
  await expect(opener).toBeFocused();
});


test('pointer-activated version history returns focus when WebKit does not focus the opener', async ({ page }) => {
  const reader = await openReader(page);
  const file = reader.getByRole('tab', { name: 'File', exact: true });
  await file.click();
  await file.focus();
  const opener = reader.getByRole('button', { name: 'Versions', exact: true });
  // Dispatch avoids Chromium's pointer-focus default, matching macOS WebKit.
  await opener.dispatchEvent('click');
  await expect(page.getByRole('dialog', { name: 'Version history' })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(opener).toBeFocused();
});
