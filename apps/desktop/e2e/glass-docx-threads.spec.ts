import { test, expect, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock, mockTauriCommand } from './support/tauri-mock';

async function openDocument(page: Page, warning = false) {
  await bypassOnboarding(page);
  await installTauriMock(page, { defaults: {
    list_projects: () => [{ id: 'cp1', name: 'Document project', workingDirectory: '/tmp/model-project', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
    workbench_list_sessions: () => [{
      id: 'docx-ribbon', projectId: 'cp1', kind: 'word', title: 'Quarterly memo.docx', sourcePath: '/tmp/model-project/memo.docx',
      importModel: { format: 'docx', summary: 'Imported memo', textPreview: '', spreadsheet: null, slides: null, document: { paragraphs: [] } },
      createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z', currentVersionId: 'docx-ribbon:v1',
      versions: [{ id: 'docx-ribbon:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.', sourcePath: '/tmp/model-project/memo.docx' }],
      patches: [], comments: [], links: [], provenance: [], commands: [],
    }],
  } });
  await page.goto('/');
  await page.evaluate(({ warning }) => {
    const ipc = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = ipc.invoke;
    let comments = [
      { id: '1', text: 'Confirm this.', author: 'Reviewer', parent_id: null as string | null, done: false, paragraphs: [{
        anchor: { kind: 'docx', part: 'word/comments.xml', paragraph_id: 'CC000001' }, ordinal: 0, part_kind: 'comments',
        text: 'Confirm this.', runs: [{ index: 0, text: 'Old wording', bold: false, italic: false, underline: false, strike: false,
          change: { kind: 'deleted', author: 'Comment editor', date: '2026-09-18T12:00:00Z' } }], mark_change: null,
        bookmarks: [], comment_ids: [], explicit_page_breaks: 0, in_table: false,
      }] },
      { id: '2', text: 'Verified against the source.', author: 'Second reviewer', parent_id: '1', done: false, paragraphs: [] },
    ];
    ipc.invoke = async (command, args) => {
      const result = await invoke(command, args);
      if (command === 'glass_docx_open') {
        const descriptor = result as { comments: unknown[]; comment_thread_warning: string | null; structure: { comment_count: number } };
        descriptor.comments = comments;
        descriptor.structure.comment_count = comments.length;
        descriptor.comment_thread_warning = warning ? 'An unsupported conversation extension was preserved.' : null;
      }
      if (command === 'glass_docx_apply') {
        const { request } = args as { request: { transaction: { edits: { op: string; parent_id?: string; text?: string; comment_id?: string; resolved?: boolean }[] } } };
        for (const edit of request.transaction.edits) {
          if (edit.op === 'reply_comment') comments = [...comments, { id: '3', text: edit.text!, author: 'Fixture user', parent_id: edit.parent_id!, done: false, paragraphs: [] }];
          if (edit.op === 'set_comment_resolved') comments = comments.map((comment) => comment.id === edit.comment_id ? { ...comment, done: Boolean(edit.resolved) } : comment);
          if (edit.op === 'delete_comment') comments = comments.filter((comment) => comment.id !== edit.comment_id);
        }
      }
      return result;
    };
  }, { warning });
  await page.locator('aside').first().getByRole('button', { name: /Document project/i }).click();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'Quarterly memo.docx' }).click();
  const reader = page.getByTestId('glass-docx-reader');
  await expect(reader.getByTestId('glass-docx-render-root').locator('section.glassdocx')).toHaveCount(2);
  return reader;
}

test('native comment conversations keep replies nested and preserve drafts on refusal', async ({ page }) => {
  const reader = await openDocument(page);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await reader.getByTestId('glass-docx-show-comments').click();
  const panel = reader.getByTestId('glass-docx-review-panel');
  const parent = panel.locator('[data-comment-id="1"]');
  const reply = panel.locator('[data-comment-id="2"]');
  await expect(parent.getByRole('list', { name: 'Replies to comment 1', exact: true })).toContainText('Verified against the source.');
  await expect(parent.getByRole('button', { name: 'Delete comment', exact: true }).first()).toBeDisabled();
  await expect(reply.getByRole('button', { name: 'Delete comment', exact: true })).toBeEnabled();
  await parent.getByText('Comment revision history', { exact: true }).click();
  await expect(parent.getByRole('list', { name: 'Comment text revisions' })).toContainText('Old wording');
  await expect(parent.getByRole('list', { name: 'Comment text revisions' })).toContainText('Comment editor');
  await reply.getByRole('button', { name: 'Reply', exact: true }).click();
  const draft = reply.getByRole('textbox', { name: 'Reply to comment 2', exact: true });
  await expect(draft).toBeFocused();
  await draft.fill('Follow-up with the supporting evidence.');
  await mockTauriCommand(page, 'glass_docx_apply', () => { throw new Error('The document revision changed. Reload before saving.'); });
  await reply.getByRole('button', { name: 'Save reply', exact: true }).click();
  await expect(page.getByText('DOCX edit refused', { exact: true })).toBeVisible();
  await expect(draft).toHaveValue('Follow-up with the supporting evidence.');
  const calls = await getTauriCalls(page);
  expect(calls.find((call) => call.cmd === 'glass_docx_apply')?.args).toMatchObject({ request: { transaction: {
    base_revision: { content_hash: 'mock-docx-hash' }, track_changes: false,
    edits: [{ op: 'reply_comment', parent_id: '2', text: 'Follow-up with the supporting evidence.' }],
  } } });
  expect(calls.some((call) => call.cmd === 'workbench_upsert_session')).toBe(false);
});

test('resolved conversations reopen before reply and leaf deletion preserves the parent', async ({ page }, testInfo) => {
  const reader = await openDocument(page);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await reader.getByTestId('glass-docx-show-comments').click();
  const panel = reader.getByTestId('glass-docx-review-panel');
  const parent = panel.locator('[data-comment-id="1"]');
  await parent.getByRole('button', { name: 'Resolve', exact: true }).click();
  await expect(parent.getByText('Resolved', { exact: true })).toBeVisible();
  await expect(parent.getByRole('button', { name: 'Reply', exact: true }).first()).toBeDisabled();
  await parent.getByRole('button', { name: 'Reopen', exact: true }).click();
  await expect(parent.getByRole('button', { name: 'Reply', exact: true }).first()).toBeEnabled();
  await parent.getByRole('button', { name: 'Reply', exact: true }).first().click();
  await parent.getByRole('textbox', { name: 'Reply to comment 1', exact: true }).fill('Ready for approval.');
  await parent.getByRole('button', { name: 'Save reply', exact: true }).click();
  await expect(panel.locator('[data-comment-id="3"]')).toContainText('Ready for approval.');
  await expect(panel.getByRole('textbox', { name: 'Reply to comment 1', exact: true })).toHaveCount(0);
  await panel.locator('[data-comment-id="2"]').getByRole('button', { name: 'Delete comment', exact: true }).click();
  await expect(panel.locator('[data-comment-id="2"]')).toHaveCount(0);
  await expect(parent).toContainText('Confirm this.');
  await expect(parent).toContainText('Ready for approval.');
  const edits = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_apply').map((call) => (call.args as {request: {transaction: {edits: unknown[]}}}).request.transaction.edits[0]);
  expect(edits).toEqual([
    { op: 'set_comment_resolved', comment_id: '1', resolved: true },
    { op: 'set_comment_resolved', comment_id: '1', resolved: false },
    { op: 'reply_comment', parent_id: '1', text: 'Ready for approval.' },
    { op: 'delete_comment', comment_id: '2' },
  ]);
  await page.setViewportSize({ width: 1024, height: 768 });
  await expect.poll(() => panel.evaluate((element) => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
  await page.screenshot({ path: testInfo.outputPath('comment-thread.png') });
});

test('unsupported comment graphs remain readable with explicit disabled mutation controls', async ({ page }) => {
  const reader = await openDocument(page, true);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await reader.getByTestId('glass-docx-show-comments').click();
  const panel = reader.getByTestId('glass-docx-review-panel');
  await expect(panel.getByRole('status')).toContainText('An unsupported conversation extension was preserved.');
  await expect(panel.getByRole('list', { name: 'Comment records', exact: true })).toContainText('Verified against the source.');
  for (const button of await panel.getByRole('button', { name: /^(Reply|Resolve|Delete comment)$/ }).all()) await expect(button).toBeDisabled();
  expect((await getTauriCalls(page)).some((call) => call.cmd === 'glass_docx_apply')).toBe(false);
});
