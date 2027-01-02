import { test, expect, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock, mockTauriCommand } from './support/tauri-mock';

async function openDocument(page: Page, exactReview = false, file = 'memo.docx') {
  await bypassOnboarding(page);
  await page.addInitScript(() => localStorage.setItem('glasswork.workbenchTabs', JSON.stringify({
    state: { tabIds: ['docx-ribbon', 'docx-switch-sheet'], collapsedGroups: {} }, version: 0,
  })));
  // Mock handlers are serialized into the page and cannot close over `file`.
  await page.addInitScript((name) => Object.assign(window, { __DOCX_MOCK_FILE__: name }), file);
  await installTauriMock(page, { defaults: {
    list_projects: () => [{ id: 'cp1', name: 'Document project', workingDirectory: '/tmp/model-project', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
    workbench_list_sessions: () => [{
      id: 'docx-ribbon', projectId: 'cp1', kind: 'word', title: 'Quarterly memo.docx', sourcePath: `/tmp/model-project/${(window as unknown as { __DOCX_MOCK_FILE__: string }).__DOCX_MOCK_FILE__}`,
      importModel: { format: 'docx', summary: 'Imported memo', textPreview: '', spreadsheet: null, slides: null, document: { paragraphs: [] } },
      createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z', currentVersionId: 'docx-ribbon:v1',
      versions: [{ id: 'docx-ribbon:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.', sourcePath: `/tmp/model-project/${(window as unknown as { __DOCX_MOCK_FILE__: string }).__DOCX_MOCK_FILE__}` }],
      patches: [], comments: [], links: [], provenance: [], commands: [],
    }, {
      id: 'docx-switch-sheet', projectId: 'cp1', kind: 'spreadsheet', title: 'Switch workbook', sourcePath: '/tmp/model-project/switch.xlsx',
      importModel: { format: 'xlsx', summary: 'Switch target', textPreview: '', spreadsheet: { modelId: 'e2e-spreadsheet-model', snapshotId: null, duckdbPath: null, sheets: [{ name: 'Sheet1', rows: [], formulas: {} }] } },
      createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z', currentVersionId: 'docx-switch-sheet:v1',
      versions: [{ id: 'docx-switch-sheet:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }],
      patches: [], comments: [], links: [], provenance: [], commands: [],
    }],
  } });
  await page.goto('/');
  if (exactReview) {
    await page.evaluate(async () => {
      const mock = window as unknown as { __TAURI_INTERNALS__: { invoke: (cmd: string, args: unknown) => Promise<Record<string, unknown>> }; __EXACT_REVIEW_DOCUMENT__: Record<string, unknown> };
      const descriptor = await mock.__TAURI_INTERNALS__.invoke('glass_docx_open', { request: { path: '/tmp/model-project/memo.docx' } });
      descriptor.tracked_changes = [
        { identity: { revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, part: 'word/document.xml', members: [{ start: 120, id: '7', kind: 'run_insertion' }] }, author: 'Reviewer', authors: ['Reviewer'], date: null, paragraph_ordinal: 2, paragraph_ordinals: [2], description: 'run insertion' },
        { identity: { revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, part: 'word/document.xml', members: [{ start: 310, id: '8', kind: 'table_grid_change' }] }, author: 'Formatter', authors: ['Formatter'], date: null, paragraph_ordinal: null, paragraph_ordinals: [], description: 'table grid change' },
        { identity: { revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, part: 'word/document.xml', members: [{ start: 400, id: '9', kind: 'move_source' }, { start: 500, id: '10', kind: 'move_destination' }] }, author: null, authors: ['Reviewer', 'Editor'], date: null, paragraph_ordinal: null, paragraph_ordinals: [1, 2], description: 'Move paired text' },
      ];
      mock.__EXACT_REVIEW_DOCUMENT__ = descriptor;
    });
    await mockTauriCommand(page, 'glass_docx_open', () => (window as unknown as { __EXACT_REVIEW_DOCUMENT__: unknown }).__EXACT_REVIEW_DOCUMENT__);
  }
  await page.locator('aside').first().getByRole('button', { name: /Document project/i }).click();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByRole('button', { name: /^Quarterly memo\.docx/ }).click();
  const reader = page.getByTestId('glass-docx-reader');
  await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);
  return reader;
}

async function selectParagraph(page: Page, id = 'AAAA0003') {
  await page.evaluate((paragraphId) => {
    const paragraph = document.querySelector(`[data-docx-paragraph-id="${paragraphId}"]`);
    if (!paragraph) throw new Error('Missing rendered paragraph');
    const range = document.createRange();
    range.selectNodeContents(paragraph);
    window.getSelection()?.removeAllRanges();
    window.getSelection()?.addRange(range);
  }, id);
}

test('DOCX ribbon replaces the duplicate header and supports keyboard tabs and view controls', async ({ page }) => {
  const reader = await openDocument(page);
  const ribbon = reader.getByTestId('glass-docx-ribbon');
  await expect(ribbon.getByRole('tab')).toHaveText(['File', 'Home', 'Insert', 'Layout', 'Review', 'View']);
  const header = await page.locator('header').first().boundingBox();
  const chrome = await ribbon.boundingBox();
  expect(Math.abs(chrome!.y - (header!.y + header!.height))).toBeLessThanOrEqual(2);
  await expect(ribbon.getByRole('tab', { name: 'Home' })).toHaveAttribute('aria-selected', 'true');
  await expect(ribbon.locator('[role="tab"][tabindex="0"]')).toHaveCount(1);
  await ribbon.getByRole('tab', { name: 'Home' }).focus();
  await page.keyboard.press('ArrowRight');
  await expect(ribbon.getByRole('tab', { name: 'Insert' })).toBeFocused();
  await expect(reader.getByTestId('glass-docx-insert-table')).toBeVisible();
  await page.keyboard.press('End');
  await expect(ribbon.getByRole('tab', { name: 'View', exact: true })).toBeFocused();
  await reader.getByRole('button', { name: 'Fit page', exact: true }).click();
  await expect(reader.getByRole('button', { name: 'Fit page', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await reader.getByRole('button', { name: 'Use single-page view' }).click();
  await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx:visible')).toHaveCount(1);
  await reader.getByRole('button', { name: 'Next page', exact: true }).click();
  await expect(reader.getByRole('textbox', { name: 'Page number' })).toHaveValue('2');
  await ribbon.getByRole('tab', { name: 'View', exact: true }).focus();
  await page.keyboard.press('Home');
  await expect(ribbon.getByRole('tab', { name: 'File', exact: true })).toBeFocused();
  await expect(reader.getByRole('button', { name: 'Versions', exact: true })).toBeVisible();
  await reader.getByRole('button', { name: 'Versions', exact: true }).click();
  await expect(page.getByText('Imported.', { exact: true })).toBeVisible();
});

test('Home keeps Font, Paragraph, Styles and Find; Review holds comments, changes and the editing dialogs', async ({ page }) => {
  const reader = await openDocument(page);
  const groups = (tab: string) => reader.getByTestId(`glass-docx-ribbon-panel-${tab}`).locator(':scope > [role="group"]')
    .evaluateAll((nodes) => nodes.map((node) => node.getAttribute('aria-label')));
  const moved = ['glass-docx-edit-selection', 'glass-docx-edit-paragraph', 'glass-docx-show-comments', 'glass-docx-show-changes', 'glass-docx-comment'];
  expect(await groups('home')).toEqual(['Undo', 'Font', 'Paragraph', 'Styles', 'Find']);
  for (const id of moved) await expect(reader.getByTestId(id)).toHaveCount(0);
  await reader.getByRole('tab', { name: 'View', exact: true }).click();
  expect(await groups('view')).toEqual(['Page view']);
  for (const id of moved) await expect(reader.getByTestId(id)).toHaveCount(0);
  await reader.getByRole('tab', { name: 'Insert', exact: true }).click();
  await expect(reader.getByTestId('glass-docx-comment')).toBeVisible();

  // A selection made on Home survives the switch to Review, where it is edited.
  await reader.getByRole('tab', { name: 'Home', exact: true }).click();
  await selectParagraph(page);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  expect(await groups('review')).toEqual(['Comments', 'Tracking', 'Changes', 'Editing']);
  for (const id of moved) await expect(reader.getByTestId(id)).toBeVisible();
  await expect(reader.getByTestId('glass-docx-edit-selection')).toBeEnabled();
  await expect(reader.getByTestId('glass-docx-edit-paragraph')).toBeEnabled();
  await expect(reader.getByTestId('glass-docx-comment')).toBeEnabled();
});

test('pages collapse beside the document and returning from a spreadsheet restores the view', async ({ page }) => {
  const reader = await openDocument(page);
  await expect(reader.getByRole('button', { name: 'Open in Microsoft Word' })).toHaveCount(0);
  await expect(reader.getByRole('button', { name: /Default app/i })).toHaveCount(0);
  await reader.getByRole('button', { name: 'Collapse pages' }).click();
  await expect(reader.getByRole('complementary', { name: 'Page navigation' })).toHaveCount(0);
  await reader.getByRole('button', { name: 'Show pages' }).click();
  await expect(reader.getByTestId('document-thumbnail').first().locator('section.glassdocx')).toHaveCount(1);
  await reader.getByRole('button', { name: 'Collapse pages' }).click();
  const viewport = reader.getByTestId('document-page-viewport');
  await viewport.evaluate((element) => { element.scrollTop = 610; });
  await expect.poll(() => viewport.evaluate((element) => element.scrollTop)).toBe(610);
  await reader.getByRole('tab', { name: 'File', exact: true }).click();
  await expect(reader.getByRole('button', { name: 'Open in Microsoft Word' })).toBeVisible();
  await page.locator('header').getByRole('button', { name: 'New Workbench tab' }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'Switch workbook' }).click();
  await expect(page.locator('[data-spreadsheet-cell="A1"]').first()).toBeVisible();
  await page.getByRole('button', { name: /^Quarterly memo\.docx/ }).click();
  await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);
  await expect(reader.getByRole('button', { name: 'Show pages' })).toBeVisible();
  await expect.poll(() => viewport.evaluate((element) => element.scrollTop)).toBe(610);
});

test('paragraph edits use a guarded tracked transaction and reopen the recorded version', async ({ page }) => {
  const reader = await openDocument(page);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  const edit = reader.getByTestId('glass-docx-edit-paragraph');
  await expect(edit).toBeDisabled();
  await selectParagraph(page);
  await expect(edit).toBeEnabled();
  await edit.click();
  const editor = page.getByTestId('glass-docx-paragraph-editor');
  await expect(editor.getByRole('textbox', { name: 'Paragraph text' })).toHaveValue('Cash generation remained strong.');
  await expect(editor.getByRole('checkbox', { name: 'Track changes' })).toBeChecked();
  await editor.getByRole('textbox', { name: 'Paragraph text' }).fill('Cash generation exceeded the forecast.');
  await editor.getByRole('button', { name: 'Save paragraph' }).click();
  await expect(editor).toHaveCount(0);
  await expect(page.getByText('Saved memo_v02.docx', { exact: true })).toBeVisible();
  const calls = await getTauriCalls(page);
  expect(calls.find((call) => call.cmd === 'glass_docx_apply')?.args).toMatchObject({ request: {
    path: '/tmp/model-project/memo.docx', transaction: {
      base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: true,
      edits: [{ op: 'set_paragraph_text', anchor: { paragraph_id: 'AAAA0003' }, text: 'Cash generation exceeded the forecast.' }],
    },
  } });
  expect(calls.some((call) => call.cmd === 'glass_docx_open' && JSON.stringify(call.args).includes('memo_v02.docx'))).toBe(true);
  expect(calls.some((call) => call.cmd === 'workbench_upsert_session' && JSON.stringify(call.args).includes('workbench.docx_applied'))).toBe(true);
});

test('Replace changes the search result on show, scoped to its paragraph, then searches the saved version', async ({ page }) => {
  const reader = await openDocument(page);
  await reader.getByLabel('Search document').fill('Cash');
  await reader.getByLabel('Search document').press('Enter');
  await expect(reader.getByText('1/1')).toBeVisible();
  await reader.getByTestId('glass-docx-replace').click();
  const popover = page.getByTestId('glass-docx-replace-popover');
  await expect(popover.getByLabel('Find what')).toHaveValue('Cash');
  await popover.getByLabel('Replace with').fill('Free cash');
  await popover.getByTestId('glass-docx-replace-match-case').check();
  await expect(popover.getByTestId('glass-docx-replace-one')).toHaveAttribute('title', "Replace every match in this result's paragraph, then find the next");
  // Enter is Replace while a result is on show.
  await popover.getByLabel('Replace with').press('Enter');
  await expect(page.getByText('Saved memo_v02.docx', { exact: true })).toBeVisible();
  const calls = await getTauriCalls(page);
  expect(calls.find((call) => call.cmd === 'glass_docx_apply')?.args).toMatchObject({ request: {
    path: '/tmp/model-project/memo.docx', save: 'working_version', transaction: {
      base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' },
      edits: [{ op: 'replace_all_text', find: 'Cash', replace: 'Free cash', match_case: true, whole_word: false,
        scope: { part: 'word/document.xml', paragraph_id: 'AAAA0003' }, max_replacements: null }],
    },
  } });
  // The next result is looked up in the version the replace saved.
  await expect.poll(async () => (await getTauriCalls(page))
    .filter((call) => call.cmd === 'glass_docx_search').map((call) => (call.args as { request: { path: string } }).request.path))
    .toEqual(['/tmp/model-project/memo.docx', '/tmp/model-project/memo_v02.docx']);
});

test('paragraph insert captures placement across tabs; refusals preserve the draft and source', async ({ page }) => {
  const reader = await openDocument(page);
  await selectParagraph(page);
  await reader.getByRole('tab', { name: 'Insert', exact: true }).click();
  await reader.getByTestId('glass-docx-insert-paragraph').click();
  const editor = page.getByTestId('glass-docx-paragraph-editor');
  await expect(editor.getByText(/Insert after the selected paragraph/)).toBeVisible();
  await editor.getByRole('textbox', { name: 'Paragraph text' }).fill('Next steps and recommendations.');
  await mockTauriCommand(page, 'glass_docx_apply', () => { throw new Error('The selected paragraph changed. Inspect again and recompose.'); });
  await editor.getByRole('button', { name: 'Insert paragraph', exact: true }).click();
  await expect(page.getByText('DOCX edit refused', { exact: true })).toBeVisible();
  await expect(editor.getByRole('textbox', { name: 'Paragraph text' })).toHaveValue('Next steps and recommendations.');
  const calls = await getTauriCalls(page);
  expect(calls.find((call) => call.cmd === 'glass_docx_apply')?.args).toMatchObject({ request: { transaction: {
    track_changes: true, edits: [{ op: 'insert_paragraph', after: { paragraph_id: 'AAAA0003' }, text: 'Next steps and recommendations.' }],
  } } });
  expect(calls.some((call) => call.cmd === 'workbench_upsert_session')).toBe(false);
});

test('review panels expose comments and scope tracked review by paragraph and author', async ({ page }) => {
  const reader = await openDocument(page);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await reader.getByTestId('glass-docx-show-comments').click();
  const panel = reader.getByTestId('glass-docx-review-panel');
  await expect(panel.getByText('Confirm this.', { exact: true })).toBeVisible();
  await expect(panel.getByText('Reviewer', { exact: true })).toBeVisible();
  await expect(panel.getByText('No paragraph anchor is available for this comment.')).toBeVisible();
  await panel.getByRole('tab', { name: /Changes/ }).click();
  await expect(panel.getByText('24 tracked revisions in the document')).toBeVisible();
  await expect(panel.getByTestId('glass-docx-review-paragraph')).toHaveCount(3);
  await panel.getByRole('button', { name: 'Go to Paragraph 3', exact: true }).click();
  await expect(reader.locator('.glass-docx-anchor-highlight')).toContainText('Cash generation remained strong.');
  await panel.getByRole('button', { name: 'Accept changes in Paragraph 3', exact: true }).click();
  await expect(page.getByText('Saved memo_v02.docx', { exact: true })).toBeVisible();
  let applies = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_apply');
  expect(applies[0]?.args).toMatchObject({ request: { transaction: {
    edits: [{ op: 'accept_changes', scope: { paragraph_id: 'AAAA0003' }, by_author: null }],
  } } });
  await panel.getByRole('combobox', { name: 'Filter changes by author' }).click();
  await page.getByRole('option', { name: 'Editor', exact: true }).click();
  await expect(panel.getByTestId('glass-docx-review-paragraph')).toHaveCount(1);
  await panel.getByRole('button', { name: 'Reject all document changes by Editor', exact: true }).click();
  await expect.poll(async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_apply').length).toBe(2);
  applies = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_apply');
  expect(applies[1]?.args).toMatchObject({ request: { transaction: { edits: [{ op: 'reject_changes', scope: null, by_author: 'Editor' }] } } });
});

test('ribbon and pages stay within the workspace with a review panel at desktop widths', async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 1440, height: 1000 });
  const reader = await openDocument(page);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await reader.getByTestId('glass-docx-show-comments').click();
  for (const width of [1440, 1024]) {
    await page.setViewportSize({ width, height: 1000 });
    await expect.poll(async () => reader.evaluate((element) => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
    await expect.poll(async () => reader.getByTestId('document-page-viewport').evaluate((element) => element.scrollWidth <= element.clientWidth + 2)).toBe(true);
  }
  await page.setViewportSize({ width: 1440, height: 1000 });
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await page.screenshot({ path: testInfo.outputPath('glass-docx-review.png') });
});

test('an existing paragraph can be cleared and receipt warnings remain visible', async ({ page }) => {
  const reader = await openDocument(page);
  await page.evaluate(() => {
    const ipc = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = ipc.invoke;
    ipc.invoke = async (command, args) => {
      const result = await invoke(command, args);
      if (command === 'glass_docx_apply') {
        const applied = result as { receipt: { steps: { warnings: string[] }[] } };
        applied.receipt.steps[0].warnings = ['Hyperlinks in the replaced paragraph were removed.'];
      }
      return result;
    };
  });
  await selectParagraph(page);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await reader.getByTestId('glass-docx-edit-paragraph').click();
  const editor = page.getByTestId('glass-docx-paragraph-editor');
  await editor.getByRole('textbox', { name: 'Paragraph text' }).fill('');
  await editor.getByRole('checkbox', { name: 'Track changes' }).uncheck();
  await editor.getByRole('button', { name: 'Save paragraph' }).click();
  await expect(page.getByText('Hyperlinks in the replaced paragraph were removed.', { exact: true })).toBeVisible();
  expect((await getTauriCalls(page)).find((call) => call.cmd === 'glass_docx_apply')?.args).toMatchObject({ request: { transaction: {
    track_changes: false, edits: [{ op: 'set_paragraph_text', text: '' }],
  } } });
});

test('a signed document says before any edit that saving breaks its signature', async ({ page }) => {
  const reader = await openDocument(page, false, 'signed.docx');
  const banner = reader.getByTestId('glass-docx-signed');
  await expect(banner).toHaveText(/^This document is digitally signed, and editing breaks the signature\./);
  await expect(banner).toContainText('apps that check signatures should report it as invalid');
});

test('a render failure retains Versions and Workbench home recovery controls', async ({ page }) => {
  const reader = await openDocument(page);
  await mockTauriCommand(page, 'glass_docx_open', () => { throw new Error('Malformed DOCX package.'); });
  await mockTauriCommand(page, 'glass_docx_file_status', () => ({ status: 'changed', current_revision: null }));
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await reader.getByRole('button', { name: 'Reload', exact: true }).click();
  const error = page.getByTestId('glass-docx-reader-error');
  await expect(error.getByText('GlassWork could not open this document', { exact: true })).toBeVisible();
  await expect(error.getByText('Malformed DOCX package.')).toBeVisible();
  await expect(page.locator('header').getByRole('button', { name: 'New Workbench tab' })).toBeVisible();
  await error.getByRole('button', { name: 'Versions', exact: true }).click();
  await expect(page.getByText('Imported.', { exact: true })).toBeVisible();
});

test('comment deletion uses the exact comment identity and a guarded new version', async ({ page }) => {
  const reader = await openDocument(page);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await reader.getByTestId('glass-docx-show-comments').click();
  const comment = reader.getByTestId('glass-docx-review-comment');
  await expect(comment).toContainText('Confirm this.');
  await comment.getByRole('button', { name: 'Delete comment', exact: true }).click();
  await expect(page.getByText('Saved memo_v02.docx', { exact: true })).toBeVisible();
  const calls = await getTauriCalls(page);
  expect(calls.find((call) => call.cmd === 'glass_docx_apply')?.args).toMatchObject({ request: {
    path: '/tmp/model-project/memo.docx', transaction: {
      base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: false,
      edits: [{ op: 'delete_comment', comment_id: '1' }],
    },
  } });
  expect(calls.some((call) => call.cmd === 'workbench_upsert_session' && JSON.stringify(call.args).includes('delete_comment'))).toBe(true);
  await mockTauriCommand(page, 'glass_docx_file_status', () => ({ status: 'changed', current_revision: null }));
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await expect(comment.getByRole('button', { name: 'Delete comment', exact: true })).toBeDisabled();
});

test('a refused paragraph review keeps that scope when narrowing by author', async ({ page }) => {
  const reader = await openDocument(page);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await reader.getByTestId('glass-docx-show-changes').click();
  await mockTauriCommand(page, 'glass_docx_apply', () => {
    throw new Error('edit 1 of 1 (accept_changes): refused, 1 change(s) cannot be resolved: '
      + '[1] word/document.xml: w:del by Commenter (id 241) at w:document/w:body/w:p/w:del: '
      + 'dropping its content would remove comment reference 0; delete the comment first');
  });
  await reader.getByRole('button', { name: 'Accept changes in Paragraph 3', exact: true }).click();
  const refusal = reader.getByTestId('glass-docx-refusal');
  await expect(refusal).toContainText('Nothing was changed');
  await refusal.getByRole('button', { name: 'Accept paragraph changes by Reviewer (1)', exact: true }).click();
  const applies = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_apply');
  expect(applies).toHaveLength(2);
  expect(applies[1].args).toMatchObject({ request: { transaction: { edits: [{
    op: 'accept_changes', scope: { paragraph_id: 'AAAA0003' }, by_author: 'Reviewer',
  }] } } });
  expect((await getTauriCalls(page)).some((call) => call.cmd === 'workbench_upsert_session')).toBe(false);
});


test('exact review lists structural changes and grouped moves and submits only the inspected identity', async ({ page }) => {
  const reader = await openDocument(page, true);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await reader.getByTestId('glass-docx-show-changes').click();
  const panel = reader.getByTestId('glass-docx-review-panel');
  await expect(panel.getByTestId('glass-docx-review-change')).toHaveCount(3);
  await expect(panel.getByText('Table grid change', { exact: true })).toBeVisible();
  await expect(panel.getByText('Move paired text', { exact: true })).toBeVisible();
  await panel.getByRole('combobox', { name: 'Filter changes by author' }).click();
  await page.getByRole('option', { name: 'Formatter', exact: true }).click();
  await expect(panel.getByTestId('glass-docx-review-change')).toHaveCount(1);
  await panel.getByRole('button', { name: 'Reject change: Table grid change', exact: true }).click();
  await expect(page.getByText('Saved memo_v02.docx', { exact: true })).toBeVisible();
  const calls = await getTauriCalls(page);
  expect(calls.find((call) => call.cmd === 'glass_docx_apply')?.args).toMatchObject({ request: { transaction: {
    base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: false,
    edits: [{ op: 'resolve_change', action: 'reject', identity: {
      revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, part: 'word/document.xml', members: [{ start: 310, id: '8', kind: 'table_grid_change' }],
    } }],
  } } });
});

test('a version the agent saved beside the document opens here and keeps the session', async ({ page }) => {
  const reader = await openDocument(page);
  await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
    setTimeout(() => {
      (window as any).__TAURI_MOCK_EMIT__?.('agent:done', { sessionId, content: 'Saved memo_v03.docx.' });
    }, 0);
    return null;
  });
  // Recorded by the loop's file watch, so the chip offers a Workbench action.
  await mockTauriCommand(page, 'artifact_version_latest_for_runs', ({ request }) =>
    ((request as { runIds?: string[] }).runIds ?? []).map((runId) => ({
      id: `av-memo-${runId}`, projectId: 'cp1', taskId: runId, surface: 'workroom', artifactType: 'docx',
      versionType: 'draft', title: 'memo_v03.docx', path: '/tmp/model-project/memo_v03.docx', versionNumber: 3,
      metadataJson: '{"source":"simple_loop_file_watch","changeType":"created"}', createdAt: 1767225600,
    })));
  // The default import answers xlsx; the Word workspace routes by format.
  await mockTauriCommand(page, 'artifact_mode_import', ({ request }) => {
    const path = (request as { path: string }).path;
    return {
      kind: 'word', path, title: path.split('/').pop(), format: 'docx', summary: 'Imported memo', textPreview: '',
      spreadsheet: null, slides: null, document: { paragraphs: [] },
    };
  });

  const main = page.locator('main');
  const composer = main.getByPlaceholder(/GlassWork can work natively in this document/i);
  await composer.fill('Tighten the memo');
  await main.getByRole('button', { name: 'Send to Workbench' }).click();
  await main.getByRole('button', { name: 'Show conversation history' }).click();
  const chip = main.getByTestId('workmate-chat-transcript').getByRole('button', { name: 'Open here', exact: true }).first();
  await expect(chip).toHaveAttribute('title', 'Open memo_v03.docx here. Your current file stays in Versions.');

  // Before any click, the next run is told where the latest save is.
  await composer.fill('Now shorten it');
  await main.getByRole('button', { name: 'Send to Workbench' }).click();
  await expect.poll(async () => (await getTauriCalls(page)).some((call) =>
    call.cmd === 'agent_start'
    && String((call.args as { task?: string }).task).includes(
      'The open Word document is the file /tmp/model-project/memo.docx.\nThe latest saved version from this conversation is /tmp/model-project/memo_v03.docx.'
    )
  )).toBe(true);
  await chip.click();

  await expect.poll(async () => (await getTauriCalls(page)).some((call) => {
    if (call.cmd !== 'workbench_upsert_session') return false;
    const request = (call.args as { request?: { eventType?: string; actor?: string; session?: { id?: string; sourcePath?: string } } }).request;
    return request?.eventType === 'workbench.artifact_exported' && request.actor === 'agent'
      && request.session?.id === 'docx-ribbon' && request.session.sourcePath === '/tmp/model-project/memo_v03.docx';
  })).toBe(true);
  await expect.poll(async () => (await getTauriCalls(page)).some((call) =>
    call.cmd === 'glass_docx_open'
    && (call.args as { request?: { path?: string } }).request?.path === '/tmp/model-project/memo_v03.docx'
  )).toBe(true);
  await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);
});


test('table extraction binds selection to source revision and requires explicit reselection after a stale refusal', async ({ page }, testInfo) => {
  const reader = await openDocument(page);
  await mockTauriCommand(page, 'document_table_list', () => {
    const state = window as unknown as { tableLists?: number };
    state.tableLists = (state.tableLists ?? 0) + 1;
    return { sourceHash: (state.tableLists === 1 ? 'a' : 'b').repeat(64), tables: [{
      id: 'docx:word/document.xml:0', sourceKind: 'docx', label: 'Table 1',
      anchor: { sourceKind: 'docx', part: 'word/document.xml', tableOrdinal: 0 },
      rowCount: 4, columnCount: 3, confidence: 1, extractionNote: 'Structural table', preview: [['Metric', 'Actual', 'Budget']],
    }, { id: 'docx:word/document.xml:1', sourceKind: 'docx', label: 'Table 2',
      anchor: { sourceKind: 'docx', part: 'word/document.xml', tableOrdinal: 1 }, rowCount: 2, columnCount: 2,
      confidence: 1, extractionNote: 'Structural table', preview: [['Check', 'Value']] }] };
  });
  await mockTauriCommand(page, 'document_table_export', () => {
    const state = window as unknown as { tableExports?: number };
    state.tableExports = (state.tableExports ?? 0) + 1;
    if (state.tableExports === 1) throw new Error('The source document changed after its tables were listed. Reopen Extract table and select the table again; nothing was exported.');
    return { export: { status: 'cancelled', path: null, format: 'xlsx', message: 'Cancelled' }, table: {}, sourceHash: 'b'.repeat(64) };
  });
  await reader.getByRole('tab', { name: 'Insert', exact: true }).click();
  const choose = async () => {
    await reader.getByRole('button', { name: 'Extract table to spreadsheet', exact: true }).click();
    await expect(page.getByRole('menuitem', { name: /Table 1/ })).toContainText('Metric · Actual · Budget');
    await expect(page.getByRole('menuitem', { name: /Table 2/ })).toContainText('Check · Value');
    await page.screenshot({ path: testInfo.outputPath('table-selection-menu.png') });
    await page.getByRole('menuitem', { name: /Table 1/ }).click();
    await page.getByRole('menuitem', { name: 'Open in GlassSheet', exact: true }).click();
  };
  await choose();
  await expect(page.getByText('Could not export table', { exact: true })).toBeVisible();
  let calls = (await getTauriCalls(page)).filter((call) => call.cmd === 'document_table_export');
  expect(calls).toHaveLength(1);
  expect(calls[0].args).toEqual({ request: { path: '/tmp/model-project/memo.docx', tableId: 'docx:word/document.xml:0', expectedSourceHash: 'a'.repeat(64) } });
  await choose();
  calls = (await getTauriCalls(page)).filter((call) => call.cmd === 'document_table_export');
  expect(calls).toHaveLength(2);
  expect(calls[1].args.request).toMatchObject({ expectedSourceHash: 'b'.repeat(64) });
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'artifact_mode_import')).toHaveLength(0);
});
