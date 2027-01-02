import { test, expect } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { bypassOnboarding, installTauriMock } from './support/tauri-mock';

const require = createRequire(import.meta.url);
const axe = readFileSync(require.resolve('axe-core/axe.min.js'), 'utf8');
// Candidate UX-08 screen registry. Mock IPC isolates React accessibility;
// native interaction and required human VoiceOver evidence are separate.
const screens = ['Workroom', 'Workbench home', 'Spreadsheet', 'DOCX', 'PDF', 'General Chat', 'Settings General', 'Settings Models', 'Settings Connectors', 'Settings Feedback', 'Settings Privacy', 'Settings Storage', 'Version history'] as const;
/** Serious or critical violations accepted on purpose, as `screen: rule-id`,
 * each with a comment saying why. Empty: nothing is deferred. */
const KNOWN: string[] = [];
for (const screen of screens) {
  test(`UX-08 candidate core screen: ${screen}`, async ({ page }) => {
    await bypassOnboarding(page);
    await page.addInitScript((screen) => { (window as unknown as { __A11Y_SCREEN__: string }).__A11Y_SCREEN__ = screen; }, screen);
    await installTauriMock(page, { defaults: {
      list_projects: () => [{ id: 'a11y-core', name: 'Core accessibility project', workingDirectory: '/tmp/a11y-core', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
      workbench_list_sessions: () => [
        { id: 'sheet-a11y', kind: 'spreadsheet', title: 'Core workbook', sourcePath: '/tmp/a11y-core/core.xlsx', importModel: { format: 'xlsx', summary: 'Synthetic sheet', textPreview: '', spreadsheet: { modelId: 'e2e-spreadsheet-model', sheets: [{ name: 'Sheet1', rows: [], formulas: {} }] } } },
        { id: 'docx-a11y', kind: 'word', title: 'Core memo', sourcePath: '/tmp/a11y-core/memo.docx', importModel: { format: 'docx', summary: 'Synthetic memo', textPreview: '', document: { paragraphs: [] } } },
        { id: 'pdf-a11y', kind: 'word', title: 'Core PDF', sourcePath: '/tmp/a11y-core/editable.pdf', importModel: { format: 'pdf', summary: 'Synthetic PDF', textPreview: '' } },
      ].filter((session) => { const screen = (window as unknown as { __A11Y_SCREEN__: string }).__A11Y_SCREEN__; return screen === 'Spreadsheet' ? session.kind === 'spreadsheet' : screen === 'PDF' ? session.id === 'pdf-a11y' : screen === 'DOCX' || screen === 'Version history' ? session.id === 'docx-a11y' : false; }).map((session) => ({ ...session, projectId: 'a11y-core', createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z', currentVersionId: `${session.id}:v1`, versions: [{ id: `${session.id}:v1`, label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Synthetic import.' }], patches: [], comments: [], links: [], provenance: [], commands: [] })),
    } });
    await page.goto('/');
    await page.locator('aside').first().getByRole('button', { name: /Core accessibility project/ }).click();
    if (screen.startsWith('Settings')) {
      await page.locator('header').getByRole('button', { name: /^Settings$/ }).click();
      await page.getByRole('tab', { name: screen.slice('Settings '.length), exact: true }).click();
    } else if (screen === 'General Chat') {
      await page.getByRole('button', { name: 'Open project-independent Chat' }).click();
    } else if (screen !== 'Workroom') {
      await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
      if (screen === 'Workbench home') await expect(page.getByTestId('workbench-home')).toBeVisible();
      if (screen !== 'Workbench home') {
        const title = screen === 'Spreadsheet' ? 'Core workbook' : screen === 'PDF' ? 'Core PDF' : 'Core memo';
        if (screen !== 'Spreadsheet') {
          await expect(page.getByTestId('workbench-home')).toBeVisible();
          await page.getByTestId('workbench-home-session').filter({ hasText: title }).click();
        }
        if (screen === 'Spreadsheet') await expect(page.locator('[data-spreadsheet-cell="A1"]').first()).toHaveText('101');
        else if (screen === 'PDF') await expect(page.getByTestId('glass-pdf-reader')).toBeVisible();
        else {
          const reader = page.getByTestId('glass-docx-reader');
          await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);
          if (screen === 'Version history') {
            await reader.getByRole('tab', { name: 'File', exact: true }).click();
            await reader.getByRole('button', { name: 'Versions', exact: true }).click();
            await expect(page.getByRole('dialog', { name: 'Version history' })).toBeVisible();
          }
        }
      }
    }
    await page.evaluate(axe);
    const result = await page.evaluate(async () => {
      const engine = (window as unknown as { axe: { run: (context: Document, options: unknown) => Promise<{ violations: Array<{ id: string; impact: string | null; nodes: Array<{ target: string[]; failureSummary?: string }> }> }> } }).axe;
      return engine.run(document, { runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'] } });
    });
    await test.info().attach('axe-core-screen', { body: JSON.stringify({ screen, violations: result.violations }, null, 2), contentType: 'application/json' });
    const found = result.violations
      .filter((violation) => violation.impact === 'critical' || violation.impact === 'serious')
      .map((violation) => `${screen}: ${violation.id}`);
    // Compared both ways, so an entry whose violation is fixed must be removed.
    expect(found).toEqual(KNOWN.filter((entry) => entry.startsWith(`${screen}: `)));
  });
}
