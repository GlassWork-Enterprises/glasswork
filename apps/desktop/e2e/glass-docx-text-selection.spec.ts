import { expect, test, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

async function openReader(page: Page) {
  await bypassOnboarding(page);
  await installTauriMock(page, { defaults: {
    list_projects: () => [{ id: 'selection-project', name: 'Selection project', workingDirectory: '/tmp/selection-project', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
    workbench_list_sessions: () => [{ id: 'selection-doc', projectId: 'selection-project', kind: 'word', title: 'Selection memo', sourcePath: '/tmp/selection-project/memo.docx',
      importModel: { format: 'docx', summary: 'Retained DOCX', textPreview: '', spreadsheet: null, slides: null, document: { paragraphs: [] } },
      createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z', currentVersionId: 'selection-doc:v1',
      versions: [{ id: 'selection-doc:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }], patches: [], comments: [], links: [], provenance: [], commands: [] }],
  } });
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Selection project/i }).click();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'Selection memo' }).click();
  const reader = page.getByTestId('glass-docx-reader');
  await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);
  return reader;
}

async function selectText(page: Page) {
  await page.evaluate(() => {
    const paragraph = document.querySelector('[data-docx-paragraph-id="AAAA0003"]')!;
    const text = document.createTreeWalker(paragraph, NodeFilter.SHOW_TEXT).nextNode()!;
    const range = document.createRange();
    range.setStart(text, 5);
    range.setEnd(text, 15);
    window.getSelection()?.removeAllRanges();
    window.getSelection()?.addRange(range);
  });
}

test('a partial selection edits only its exact guarded characters and records the version', async ({ page }) => {
  const reader = await openReader(page);
  // Edit selection is Review's; the selection survives the tab.
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await selectText(page);
  await expect(reader.getByTestId('glass-docx-edit-selection')).toBeEnabled();
  await reader.getByTestId('glass-docx-edit-selection').click();
  const editor = page.getByTestId('glass-docx-paragraph-editor');
  await expect(editor.getByRole('textbox', { name: 'Selected text' })).toHaveValue('generation');
  await editor.getByRole('textbox', { name: 'Selected text' }).fill('collections');
  await editor.getByRole('button', { name: 'Save selected text' }).click();
  await expect(editor).toHaveCount(0);
  const call = (await getTauriCalls(page)).find((entry) => entry.cmd === 'glass_docx_apply');
  expect(call?.args).toMatchObject({ request: { transaction: {
    base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: true,
    edits: [{ op: 'replace_text_range', anchor: { paragraph_id: 'AAAA0003' }, start: 5, end: 15, expected_text: 'generation', text: 'collections' }],
  } } });
  expect((await getTauriCalls(page)).some((entry) => entry.cmd === 'workbench_upsert_session' && JSON.stringify(entry.args).includes('replace_text_range'))).toBe(true);
});

test('comments use exact selected characters and unmapped selections stay disabled', async ({ page }) => {
  const reader = await openReader(page);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await selectText(page);
  await reader.getByTestId('glass-docx-comment').click();
  const popover = page.getByTestId('glass-docx-comment-popover');
  await expect(popover.locator('blockquote')).toHaveText('generation');
  await popover.getByRole('textbox', { name: 'Comment text' }).fill('Check this metric.');
  await popover.getByRole('button', { name: 'Add comment', exact: true }).click();
  await expect(popover).toHaveCount(0);
  expect((await getTauriCalls(page)).find((entry) => entry.cmd === 'glass_docx_apply')?.args).toMatchObject({ request: { transaction: {
    track_changes: false, edits: [{ op: 'add_comment_text_range', start: 5, end: 15, expected_text: 'generation', text: 'Check this metric.' }],
  } } });
  await expect(reader.locator('[data-docx-paragraph-id="AAAA0003"]').first()).toBeVisible();
  await page.evaluate(() => document.querySelector('[data-docx-paragraph-id="AAAA0003"]')!.append('Unmapped renderer content'));
  await selectText(page);
  await expect(reader.getByTestId('glass-docx-edit-selection')).toBeDisabled();
  await expect(reader.getByTestId('glass-docx-comment')).toBeDisabled();
  await expect(reader.getByTestId('glass-docx-comment')).toHaveAttribute('title', /cannot be mapped exactly/);
});
