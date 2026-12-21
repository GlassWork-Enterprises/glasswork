import { expect, test, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';
import { docxCoreHandlers, startDocxCoreBridge, type DocxCoreBridge } from './support/docx-core-bridge';

/**
 * Typing into a text box Word saved twice, against the REAL retained core.
 *
 * The package holds the box as a DrawingML copy (what Word shows) and a VML
 * copy (what older readers show, and what docx-preview draws here). The
 * reader must address the DrawingML copy, and the saved file must carry the
 * typing in both copies.
 */
let bridge: DocxCoreBridge;

test.beforeEach(async () => {
  bridge = await startDocxCoreBridge('alternatecontent-textbox.docx');
});
test.afterEach(async () => {
  await bridge.close();
});

async function openReader(page: Page) {
  await bypassOnboarding(page);
  await page.addInitScript((url) => { (window as unknown as { __DOCX_CORE_BRIDGE__: string }).__DOCX_CORE_BRIDGE__ = url; }, bridge.url);
  await installTauriMock(page, { defaults: {
    ...docxCoreHandlers,
    list_projects: () => [{ id: 'box-project', name: 'Box project', workingDirectory: '/tmp/box-project', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
    workbench_list_sessions: () => [{ id: 'box-doc', projectId: 'box-project', kind: 'word', title: 'Text box memo', sourcePath: (window as unknown as { __DOCX_SOURCE__: string }).__DOCX_SOURCE__,
      importModel: { format: 'docx', summary: 'Retained DOCX', textPreview: '', spreadsheet: null, slides: null, document: { paragraphs: [] } },
      createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z', currentVersionId: 'box-doc:v1',
      versions: [{ id: 'box-doc:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }], patches: [], comments: [], links: [], provenance: [], commands: [] }],
  } });
  await page.addInitScript((source) => { (window as unknown as { __DOCX_SOURCE__: string }).__DOCX_SOURCE__ = source; }, bridge.sourcePath);
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Box project/i }).click();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'Text box memo' }).click();
  const reader = page.getByTestId('glass-docx-reader');
  await expect(reader.locator('p[data-docx-editable]').first()).toBeVisible();
  return reader;
}

test('typing in a text box saved twice reaches both copies of it', async ({ page }) => {
  const reader = await openReader(page);
  const line = reader.locator('p[data-docx-editable]').filter({ hasText: /^Margins held steady\.$/ });
  await expect(line).toHaveCount(1);
  // The rendered line carries the DrawingML copy's identity, not the VML one's.
  const choice = bridge.inspect(bridge.sourcePath).descriptor.paragraphs[3] as unknown as { anchor: { paragraph_id: string } };
  await expect(line).toHaveAttribute('data-docx-paragraph-id', choice.anchor.paragraph_id);

  // A click, as a user would: the box's line is its own editing host.
  await line.click();
  await page.keyboard.press('End');
  await page.keyboard.type(' in Q3');
  await expect(reader.getByTestId('glass-docx-save-status')).toHaveText('Saved to alternatecontent-textbox_v02.docx', { timeout: 10_000 });

  const applies = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_docx_apply');
  const edits = applies.flatMap((entry) => (entry.args as { request: { transaction: { edits: { op: string; anchor: { paragraph_id: string } }[] } } }).request.transaction.edits);
  expect(edits.map((edit) => edit.anchor.paragraph_id)).toEqual(edits.map(() => choice.anchor.paragraph_id));

  // The proof is the file: both copies of the box, read back by the core.
  const saved = bridge.sourcePath.replace(/\.docx$/, '_v02.docx');
  const texts = bridge.inspect(saved).descriptor.paragraphs.map((paragraph) => paragraph.runs.map((run) => run.text).join(''));
  expect(texts[3]).toBe('Margins held steady. in Q3');
  expect(texts[7]).toBe('Margins held steady. in Q3');
  expect(bridge.part(saved, 'word/document.xml').split('Margins held steady.').length - 1).toBe(2);
});
