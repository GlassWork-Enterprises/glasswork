import { expect, test, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';
import { docxCoreHandlers, startDocxCoreBridge, type DocxCoreBridge } from './support/docx-core-bridge';

/**
 * Enter inside a text box, against the REAL retained core: the saved file
 * gains a paragraph inside the box, under the paragraph holding it.
 */
let bridge: DocxCoreBridge;

test.beforeEach(async () => {
  bridge = await startDocxCoreBridge('nested-textbox.docx');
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
    workbench_list_sessions: () => [{ id: 'box-doc', projectId: 'box-project', kind: 'word', title: 'Nested box memo', sourcePath: (window as unknown as { __DOCX_SOURCE__: string }).__DOCX_SOURCE__,
      importModel: { format: 'docx', summary: 'Retained DOCX', textPreview: '', spreadsheet: null, slides: null, document: { paragraphs: [] } },
      createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z', currentVersionId: 'box-doc:v1',
      versions: [{ id: 'box-doc:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }], patches: [], comments: [], links: [], provenance: [], commands: [] }],
  } });
  await page.addInitScript((source) => { (window as unknown as { __DOCX_SOURCE__: string }).__DOCX_SOURCE__ = source; }, bridge.sourcePath);
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Box project/i }).click();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'Nested box memo' }).click();
  const reader = page.getByTestId('glass-docx-reader');
  await expect(reader.locator('p[data-docx-editable]').first()).toBeVisible();
  return reader;
}

test('Enter inside a text box splits the line inside the box', async ({ page }) => {
  const reader = await openReader(page);
  const line = reader.locator('p[data-docx-editable]').filter({ hasText: /^First nested paragraph$/ });
  await expect(line).toHaveCount(1);

  await line.click();
  await page.keyboard.press('Home');
  for (let step = 0; step < 'First'.length; step += 1) await page.keyboard.press('ArrowRight');
  await page.keyboard.press('Enter');
  await expect(reader.getByTestId('glass-docx-save-status')).toHaveText('Saved to nested-textbox_v02.docx', { timeout: 10_000 });

  const applies = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_docx_apply');
  const edits = applies.flatMap((entry) => (entry.args as { request: { transaction: { edits: { op: string; offset?: number }[] } } }).request.transaction.edits);
  expect(edits).toEqual([expect.objectContaining({ op: 'split_paragraph', offset: 5 })]);

  // The proof is the file, read back by the core.
  const saved = bridge.inspect(bridge.sourcePath.replace(/\.docx$/, '_v02.docx')).descriptor.paragraphs as unknown as
    { text: string; anchor: { paragraph_id: string }; parent_paragraph_id: string | null }[];
  expect(saved.map((paragraph) => paragraph.text)).toEqual([
    'Before the text box', 'First', ' nested paragraph', 'Second nested paragraph',
    'Outer paragraph before  outer paragraph after', 'After the text box',
  ]);
  const holder = saved[4].anchor.paragraph_id;
  expect(saved.map((paragraph) => paragraph.parent_paragraph_id)).toEqual([null, holder, holder, holder, null, null]);
});
