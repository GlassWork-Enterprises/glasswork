import { expect, test, type Locator, type Page } from '@playwright/test';
import {
  bypassOnboarding,
  getTauriCalls,
  installTauriMock,
  mockTauriCommand,
} from './support/tauri-mock';

// The PDF reader's editing paths at the UI/IPC boundary: a sticky note, a
// highlight, undo and redo, revert to the original, re-wording and deleting
// a comment, overlay text, a form fill, a failed verification and a stale
// file. The
// default mock host (support/tauri-mock.ts) answers by markers in the
// opened path — 'editable', 'verify-fails', 'stale' — and remembers what a
// verified apply wrote, so every assertion reads what the reader sent or
// what it shows, never the mock's answer on its own.

const CHANGED_BANNER =
  'The source file changed outside GlassWork. Reload to view the external version.';

type Rect = [number, number, number, number];

/** Handlers are serialized, so the spec hands its source path over here. */
type SpecWindow = typeof window & { __pdfSpecSourcePath: string };

/** The wire request: snake_case, as the host's serde reads it. */
interface ApplyRequest {
  pdf_id: string;
  transaction: {
    base_revision: { byte_size: number; content_hash: string };
    edits: Array<Record<string, unknown>>;
  };
  save?: string;
}

interface LedgerRequest {
  session: { title: string; sourcePath: string; versions: Array<{ path?: string; summary?: string }> };
  eventType: string;
  payload: {
    path?: string;
    step?: string;
    revision?: { byte_size: number; content_hash: string };
    transaction?: { actor?: string };
    receipt?: { output_revision: { byte_size: number; content_hash: string } };
  };
}

const HISTORY_LIFETIME = 'Edit history lasts until GlassWork quits.';

test('PDF conversion offers both modes, keeps warnings visible and blocks duplicate exports', async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 600 });
  const reader = await openPdf(page, '/tmp/pdf-project/editable.pdf');
  await mockTauriCommand(page, 'document_convert_pdf_to_docx', async ({ request }) => {
    const mode = (request as { mode: string }).mode;
    await new Promise((resolve) => setTimeout(resolve, 300));
    return { path: `/tmp/pdf-project/${mode}_v02.docx`, source_path: '/tmp/pdf-project/editable.pdf',
      page_count: 2, fidelity: mode === 'page_images' ? 'Pages as images; text is not editable.' : 'Selectable text only.',
      warnings: ['Review the converted document before sharing.'] };
  });
  await reader.getByRole('button', { name: 'Convert to DOCX', exact: true }).click();
  await expect(page.getByText('Layout, images, tables and scanned text', { exact: false })).toBeVisible();
  await page.getByRole('button', { name: 'Editable text', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Preserve appearance', exact: true })).toBeDisabled();
  await expect(page.getByTestId('document-conversion-saved')).toContainText('editable_text_v02.docx');
  await expect(page.getByRole('dialog', { name: 'Convert to DOCX', exact: true }).getByText('Review the converted document before sharing.', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Preserve appearance', exact: true }).click();
  await expect(page.getByTestId('document-conversion-saved')).toContainText('page_images_v02.docx');
  const requests = (await getTauriCalls(page)).filter((call) => call.cmd === 'document_convert_pdf_to_docx')
    .map((call) => call.args.request);
  expect(requests).toHaveLength(2);
  expect(requests[0]).toMatchObject({ mode: 'editable_text', pdf_id: expect.any(String),
    expected_revision: { content_hash: expect.any(String), modified_millis: expect.any(Number), byte_size: expect.any(Number) } });
  expect(requests[1]).toMatchObject({ mode: 'page_images' });
  // The source remains open until the user explicitly opens the saved copy.
  await expect(reader).toBeVisible();
});

test('PDF conversion shows host errors without claiming that a file was saved', async ({ page }) => {
  const reader = await openPdf(page, '/tmp/pdf-project/editable.pdf');
  await mockTauriCommand(page, 'document_convert_pdf_to_docx', () => {
    throw { kind: 'changed' };
  });
  await reader.getByRole('button', { name: 'Convert to DOCX', exact: true }).click();
  await page.getByRole('button', { name: 'Editable text', exact: true }).click();
  await expect(page.getByRole('alert')).toContainText('The source file changed outside GlassWork. Reload to view the external version.');
  await expect(page.getByTestId('document-conversion-saved')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Editable text', exact: true })).toBeEnabled();
});

/** Opens `path` as a Workbench PDF session from Workbench Home. The session
 *  handler is serialized, so the path reaches it through the window. */
async function openPdf(page: Page, path: string): Promise<Locator> {
  await bypassOnboarding(page);
  await page.addInitScript((sourcePath) => {
    (window as SpecWindow).__pdfSpecSourcePath = sourcePath;
  }, path);
  await installTauriMock(page, {
    defaults: {
      list_projects: () => [
        {
          id: 'pdf-project',
          name: 'PDF project',
          workingDirectory: '/tmp/pdf-project',
          additionalDirectories: [],
          pinned: false,
          sortOrder: 0,
          collapsed: false,
          permissionLevel: 'standard',
          projectType: 'workroom',
          createdAt: '2026-01-01T00:00:00Z',
          lastActivityAt: '2026-01-01T00:00:00Z',
        },
      ],
      workbench_list_sessions: () => {
        const sourcePath = (window as SpecWindow).__pdfSpecSourcePath;
        const title = sourcePath.split('/').pop();
        return [
          {
            id: 'pdf-session',
            projectId: 'pdf-project',
            kind: 'word',
            title,
            sourcePath,
            importModel: {
              format: 'pdf',
              summary: 'Imported PDF',
              textPreview: 'Mock selectable PDF text',
              spreadsheet: null,
              document: null,
              slides: null,
            },
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-02T00:00:00Z',
            currentVersionId: 'pdf-session:v1',
            versions: [
              {
                id: 'pdf-session:v1',
                label: 'v1',
                path: sourcePath,
                title,
                createdAt: '2026-01-01T00:00:00Z',
                author: 'user',
                summary: 'Imported source',
              },
            ],
            patches: [],
            comments: [],
            links: [],
            provenance: [],
            commands: [],
          },
        ];
      },
    },
  });
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /PDF project/i }).click();
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  const fileName = path.split('/').pop() ?? path;
  await page.getByTestId('workbench-home-session').filter({ hasText: fileName }).click();
  const reader = page.getByTestId('glass-pdf-reader');
  await expect(reader.getByTestId('document-page').first()).toBeVisible();
  return reader;
}

async function applyRequests(page: Page): Promise<ApplyRequest[]> {
  return (await getTauriCalls(page))
    .filter((call) => call.cmd === 'glass_pdf_apply_edits')
    .map((call) => call.args.request as ApplyRequest);
}

async function openedPaths(page: Page): Promise<string[]> {
  return (await getTauriCalls(page))
    .filter((call) => call.cmd === 'glass_pdf_open')
    .map((call) => (call.args.request as { path: string }).path);
}

/** What the host was told to record: the `workbench.pdf_applied` rows. */
async function appliedLedger(page: Page): Promise<LedgerRequest[]> {
  return ledger(page, 'workbench.pdf_applied');
}

async function ledger(page: Page, eventType: string): Promise<LedgerRequest[]> {
  return (await getTauriCalls(page))
    .filter((call) => call.cmd === 'workbench_upsert_session')
    .map((call) => call.args.request as LedgerRequest)
    .filter((request) => request.eventType === eventType);
}

/** The commands the reader sent, in order, from the `index`th onward. */
async function commandsSince(page: Page, index: number): Promise<string[]> {
  return (await getTauriCalls(page)).slice(index).map((call) => call.cmd);
}

/** Clicks the page at a fraction of its box and returns the PDF point that
 *  click lands on (bottom-left origin, a 612 x 792 pt page) together with
 *  one screen pixel's size in points, the tolerance a rounded mouse
 *  coordinate can move it by. */
async function clickPageAt(
  reader: Locator,
  fraction: { x: number; y: number },
): Promise<{ at: [number, number]; pixelPoints: number }> {
  const pageBox = reader.getByTestId('document-page').first();
  const box = await pageBox.boundingBox();
  if (!box) throw new Error('page 1 has no box');
  await pageBox.click({ position: { x: box.width * fraction.x, y: box.height * fraction.y } });
  return {
    at: [612 * fraction.x, 792 * (1 - fraction.y)],
    pixelPoints: 612 / box.width,
  };
}

async function addNote(reader: Locator, contents: string) {
  const composer = reader.getByTestId('glass-pdf-note-composer');
  await expect(composer).toBeVisible();
  await composer.getByLabel('Note contents').fill(contents);
  await composer.getByRole('button', { name: 'Add note' }).click();
}

/** The toast whose title and description both match. Two saves of the
 *  same working version share a title, so the description tells them apart. */
function toast(page: Page, title: string, description: string): Locator {
  return page.locator('[data-sonner-toast]').filter({ hasText: title }).filter({ hasText: description });
}

test.describe('PDF reader editing', () => {
  test('a sticky note forks a working version, the reader reopens it, and a highlight saves into it', async ({
    page,
  }) => {
    const source = '/tmp/pdf-project/editable-contract.pdf';
    const version = '/tmp/pdf-project/editable-contract_v02.pdf';
    const reader = await openPdf(page, source);

    const toggle = reader.getByTestId('glass-pdf-edit-toggle');
    await expect(toggle).toHaveAttribute('aria-label', 'Annotate and edit');
    await toggle.click();
    const click = await clickPageAt(reader, { x: 0.25, y: 0.25 });
    await addNote(reader, 'Check the total');

    // The saved file is the session's document now: the reader reopened it,
    // the title tab names it, and the toast says a new version was written.
    await expect(
      toast(page, 'Saved editable-contract_v02.pdf', 'A new version of the document was written.')
    ).toBeVisible();
    await expect.poll(() => openedPaths(page)).toContain(version);
    await expect(
      page.locator('header').getByTestId('workbench-title-tab').filter({ hasText: 'editable-contract_v02.pdf' })
    ).toBeVisible();

    const [note] = await applyRequests(page);
    expect(note).toEqual({
      pdf_id: 'pdf_mock_1',
      transaction: {
        base_revision: { byte_size: 1024, content_hash: 'mock-pdf-v1' },
        edits: [
          {
            op: 'annotate',
            annotations: [
              { kind: 'sticky_note', page: 1, at: [expect.any(Number), expect.any(Number)], contents: 'Check the total' },
            ],
          },
        ],
      },
      save: 'working_version',
    });
    // The note sits where the click was, in PDF points with y flipped.
    const at = (note.transaction.edits[0].annotations as Array<{ at: [number, number] }>)[0].at;
    expect(Math.abs(at[0] - click.at[0])).toBeLessThanOrEqual(click.pixelPoints);
    expect(Math.abs(at[1] - click.at[1])).toBeLessThanOrEqual(click.pixelPoints);

    // The host recorded what ran, with the actor it stamped and its receipt,
    // exactly as the command returned them (snake_case, replayable).
    const [firstSave] = await appliedLedger(page);
    expect(firstSave.payload.path).toBe(version);
    expect(firstSave.payload.transaction?.actor).toBe('Fixture user');
    expect(firstSave.session.sourcePath).toBe(version);

    // Still in the editing session on the reopened version: a highlight over
    // the selected span saves into the same working version, composed
    // against the revision the note wrote.
    await expect(toggle).toHaveAttribute('aria-label', 'Exit edit mode');
    const span = reader.locator('.document-text-span').first();
    await expect(span).toBeVisible();
    const bbox = (await span.getAttribute('data-bbox'))?.split(',').map(Number) as Rect;
    await span.selectText();
    await reader.getByTestId('glass-pdf-highlight-selection').click();

    await expect(
      toast(page, 'Saved editable-contract_v02.pdf', 'Saved into this editing session’s version.')
    ).toBeVisible();
    const [, highlight] = await applyRequests(page);
    expect(highlight).toEqual({
      pdf_id: 'pdf_mock_1',
      transaction: {
        base_revision: firstSave.payload.receipt?.output_revision,
        edits: [{ op: 'annotate', annotations: [{ kind: 'highlight', page: 1, rects: [bbox] }] }],
      },
      save: 'working_version',
    });
    await expect.poll(async () => (await appliedLedger(page))[1]?.payload.path).toBe(version);
    const [, secondSave] = await appliedLedger(page);
    // Saved in place: the session still has two versions, not three.
    expect(secondSave.session.versions.map((entry) => entry.path)).toEqual([source, version]);
  });

  test('undo and redo rewrite the working version, the reader reopens it, and the session records each step', async ({
    page,
  }) => {
    const source = '/tmp/pdf-project/editable-history.pdf';
    const version = '/tmp/pdf-project/editable-history_v02.pdf';
    const reader = await openPdf(page, source);
    await reader.getByTestId('glass-pdf-edit-toggle').click();
    const undo = reader.getByTestId('glass-pdf-undo');
    const redo = reader.getByTestId('glass-pdf-redo');
    // The opened source has no history: both say why, and when it ends.
    await expect(undo).toBeDisabled();
    await expect(undo).toHaveAttribute('aria-label', `Nothing to undo. ${HISTORY_LIFETIME}`);
    await expect(redo).toBeDisabled();
    await expect(redo).toHaveAttribute('aria-label', 'Nothing to redo');

    await clickPageAt(reader, { x: 0.25, y: 0.25 });
    await addNote(reader, 'First note');
    await expect.poll(() => openedPaths(page)).toContain(version);
    await expect(undo).toBeEnabled();
    await expect(undo).toHaveAttribute('aria-label', `Undo last edit. ${HISTORY_LIFETIME}`);
    await clickPageAt(reader, { x: 0.5, y: 0.5 });
    await addNote(reader, 'Second note');
    await expect.poll(async () => (await appliedLedger(page)).length).toBe(2);
    const [firstSave, secondSave] = await appliedLedger(page);
    const firstRevision = firstSave.payload.receipt?.output_revision;
    const secondRevision = secondSave.payload.receipt?.output_revision;
    await expect(undo).toBeEnabled();
    await expect(redo).toBeDisabled();

    // Undo: the host rewrote the version in place, the reader opened it
    // again, and the session recorded the step with the revision it holds.
    const beforeUndo = (await getTauriCalls(page)).length;
    await undo.click();
    await expect(toast(page, 'Undid the last edit', 'editable-history_v02.pdf was saved in place.')).toBeVisible();
    await expect.poll(() => commandsSince(page, beforeUndo)).toEqual(
      expect.arrayContaining(['glass_pdf_undo_edit', 'glass_pdf_open'])
    );
    const undoCall = (await getTauriCalls(page)).find((call) => call.cmd === 'glass_pdf_undo_edit');
    expect(undoCall?.args).toEqual({ request: { pdf_id: 'pdf_mock_1' } });
    await expect.poll(async () => (await ledger(page, 'workbench.pdf_history_step')).length).toBe(1);
    const [undone] = await ledger(page, 'workbench.pdf_history_step');
    expect(undone.payload).toMatchObject({ path: version, step: 'undo', revision: firstRevision });
    expect(undone.session.sourcePath).toBe(version);
    expect(undone.session.versions.at(-1)?.summary).toBe('Undid the last edit.');
    await expect(redo).toBeEnabled();
    await expect(redo).toHaveAttribute('aria-label', 'Redo');

    await redo.click();
    await expect(toast(page, 'Redid the edit', 'editable-history_v02.pdf was saved in place.')).toBeVisible();
    await expect.poll(async () => (await ledger(page, 'workbench.pdf_history_step')).length).toBe(2);
    const [, redone] = await ledger(page, 'workbench.pdf_history_step');
    expect(redone.payload).toMatchObject({ path: version, step: 'redo', revision: secondRevision });
    await expect(redo).toBeDisabled();

    // Back past the first edit: the version holds the original's revision,
    // and an edit from there is composed against it.
    await undo.click();
    await expect.poll(async () => (await ledger(page, 'workbench.pdf_history_step')).length).toBe(3);
    await expect(redo).toBeEnabled();
    await undo.click();
    await expect.poll(async () => (await ledger(page, 'workbench.pdf_history_step')).length).toBe(4);
    const [, , , toOriginal] = await ledger(page, 'workbench.pdf_history_step');
    expect(toOriginal.payload.revision?.content_hash).toBe('mock-pdf-v1');
    await expect(undo).toBeDisabled();
    await expect(undo).toHaveAttribute('aria-label', `Nothing to undo. ${HISTORY_LIFETIME}`);
    await clickPageAt(reader, { x: 0.75, y: 0.75 });
    await addNote(reader, 'Third note');
    await expect.poll(async () => (await applyRequests(page)).length).toBe(3);
    const third = (await applyRequests(page))[2];
    expect(third.transaction.base_revision).toEqual({ byte_size: 1024, content_hash: 'mock-pdf-v1' });
    expect(third.save).toBe('working_version');
    // A new edit after an undo leaves nothing to redo.
    await expect(redo).toBeDisabled();
    expect(new Set(await openedPaths(page))).toEqual(new Set([source, version]));
  });

  test('Revert to original reopens the source and says where the edited version stays', async ({ page }) => {
    const source = '/tmp/pdf-project/editable-revert.pdf';
    const version = '/tmp/pdf-project/editable-revert_v02.pdf';
    const reader = await openPdf(page, source);
    await mockTauriCommand(page, 'artifact_mode_import', ({ request }) => {
      const path = String((request as { path?: string }).path);
      return {
        kind: 'word',
        path,
        title: path.split('/').pop(),
        format: 'pdf',
        summary: 'Imported PDF',
        textPreview: 'Mock selectable PDF text',
        spreadsheet: null,
        document: null,
        slides: null,
      };
    });
    await reader.getByTestId('glass-pdf-edit-toggle').click();
    const revert = reader.getByTestId('glass-pdf-revert-original');
    // Nothing to revert while the original is what the reader shows.
    await expect(revert).toHaveCount(0);

    await clickPageAt(reader, { x: 0.5, y: 0.5 });
    await addNote(reader, 'Edited');
    await expect.poll(() => openedPaths(page)).toContain(version);
    await expect(revert).toBeVisible();
    await expect(revert).toHaveAttribute(
      'title',
      'Reopen the original; your edited version stays saved as editable-revert_v02.pdf'
    );

    const beforeRevert = (await getTauriCalls(page)).length;
    await revert.click();
    await expect(
      toast(page, 'Reopened the original', 'Your edited version stays saved as editable-revert_v02.pdf.')
    ).toBeVisible();
    await expect(
      page.locator('header').getByTestId('workbench-title-tab').filter({ hasText: 'editable-revert.pdf' })
    ).toBeVisible();
    await expect
      .poll(async () =>
        (await getTauriCalls(page))
          .slice(beforeRevert)
          .filter((call) => call.cmd === 'glass_pdf_open')
          .map((call) => (call.args.request as { path: string }).path)
      )
      .toContain(source);
    // The session selected its first version and kept the edited one: no
    // file was deleted and nothing was written.
    const selected = await ledger(page, 'workbench.version_selected');
    expect(selected.at(-1)?.session.sourcePath).toBe(source);
    expect(selected.at(-1)?.session.versions.map((entry) => entry.path)).toEqual([source, version]);
    expect(await applyRequests(page)).toHaveLength(1);
    await expect(revert).toHaveCount(0);
  });

  test('a saved version the session cannot record is still the file the reader shows', async ({
    page,
  }) => {
    const source = '/tmp/pdf-project/editable-unrecorded.pdf';
    const reader = await openPdf(page, source);
    await mockTauriCommand(page, 'workbench_upsert_session', ({ request }) => {
      const req = request as { eventType?: string; session?: unknown };
      if (req.eventType === 'workbench.pdf_applied') throw new Error('database is locked');
      return req.session;
    });
    await reader.getByTestId('glass-pdf-edit-toggle').click();
    await clickPageAt(reader, { x: 0.5, y: 0.5 });
    await addNote(reader, 'Kept anyway');

    // The bytes are written and verified, so the failure is a warning and
    // the reader moves to the saved file even though the session stayed put.
    await expect(
      page
        .locator('[data-sonner-toast]')
        .filter({ hasText: 'Saved editable-unrecorded_v02.pdf, but the session could not record the version' })
    ).toBeVisible();
    await expect.poll(() => openedPaths(page)).toContain('/tmp/pdf-project/editable-unrecorded_v02.pdf');
    await expect(
      page.locator('header').getByTestId('workbench-title-tab').filter({ hasText: 'editable-unrecorded.pdf' })
    ).toBeVisible();
  });

  test('Revert after a save the session could not record reopens the source', async ({ page }) => {
    const source = '/tmp/pdf-project/editable-unrecorded-revert.pdf';
    const version = '/tmp/pdf-project/editable-unrecorded-revert_v02.pdf';
    const reader = await openPdf(page, source);
    await mockTauriCommand(page, 'workbench_upsert_session', ({ request }) => {
      const req = request as { eventType?: string; session?: unknown };
      if (req.eventType === 'workbench.pdf_applied') throw new Error('database is locked');
      return req.session;
    });
    await reader.getByTestId('glass-pdf-edit-toggle').click();
    await clickPageAt(reader, { x: 0.5, y: 0.5 });
    await addNote(reader, 'Kept anyway');
    await expect.poll(() => openedPaths(page)).toContain(version);
    const revert = reader.getByTestId('glass-pdf-revert-original');
    await expect(revert).toBeVisible();

    // The session never left the source, so the host has nothing to move:
    // the reader itself must leave the edited version it shows.
    const beforeRevert = (await getTauriCalls(page)).length;
    await revert.click();
    await expect(
      toast(page, 'Reopened the original', 'Your edited version stays saved as editable-unrecorded-revert_v02.pdf.')
    ).toBeVisible();
    await expect
      .poll(async () =>
        (await getTauriCalls(page))
          .slice(beforeRevert)
          .filter((call) => call.cmd === 'glass_pdf_open')
          .map((call) => (call.args.request as { path: string }).path)
      )
      .toEqual([source]);
    await expect(revert).toHaveCount(0);
    expect(await applyRequests(page)).toHaveLength(1);
  });

  test('the comments panel re-words and deletes a comment by its listed position and relists the saved version', async ({
    page,
  }) => {
    const source = '/tmp/pdf-project/editable-comments.pdf';
    const version = '/tmp/pdf-project/editable-comments_v02.pdf';
    const reader = await openPdf(page, source);
    await reader.getByTestId('glass-pdf-edit-toggle').click();
    const toggle = reader.getByTestId('glass-pdf-comments');
    await expect(toggle).toHaveAttribute('aria-pressed', 'false');
    await toggle.click();
    await expect(toggle).toHaveAttribute('aria-pressed', 'true');

    // One call lists the whole document; the link, the widget and the
    // note's pop-up are not comments.
    const panel = reader.getByTestId('glass-pdf-comments-panel');
    const rows = panel.getByTestId('glass-pdf-comment');
    await expect(rows).toHaveCount(3);
    await expect(panel).toContainText('Comments (3)');
    expect(await rows.evaluateAll((elements) => elements.map((element) => element.getAttribute('data-comment-kind'))))
      .toEqual(['sticky_note', 'highlight', 'stamp']);
    const listCalls = async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_pdf_annotations');
    expect((await listCalls()).map((call) => call.args)).toEqual([{ request: { pdf_id: 'pdf_mock_1' } }]);
    const row = (kind: string) => panel.locator(`[data-testid="glass-pdf-comment"][data-comment-kind="${kind}"]`);
    await expect(row('sticky_note')).toContainText('Check this figure');
    await expect(row('highlight')).toContainText('No text');
    // A GlassPDF free_text is a stamp whose text is drawn into the page:
    // shown, deletable, never re-worded.
    await expect(row('stamp')).toContainText('Approved for filing');
    await expect(row('stamp').getByTestId('glass-pdf-comment-edit')).toHaveCount(0);
    await expect(row('stamp').getByTestId('glass-pdf-comment-delete')).toHaveCount(1);

    // Re-word the note: Save with the text unchanged sends nothing.
    await row('sticky_note').getByTestId('glass-pdf-comment-edit').click();
    const text = row('sticky_note').getByTestId('glass-pdf-comment-text');
    await expect(text).toHaveValue('Check this figure');
    await row('sticky_note').getByTestId('glass-pdf-comment-save').click();
    await expect(text).toHaveCount(0);
    expect(await applyRequests(page)).toHaveLength(0);
    await row('sticky_note').getByTestId('glass-pdf-comment-edit').click();
    await row('sticky_note').getByTestId('glass-pdf-comment-text').fill('  Checked; the total ties out.  ');
    await row('sticky_note').getByTestId('glass-pdf-comment-save').click();

    await expect(
      toast(page, 'Saved editable-comments_v02.pdf', 'A new version of the document was written.')
    ).toBeVisible();
    const [reworded] = await applyRequests(page);
    expect(reworded).toEqual({
      pdf_id: 'pdf_mock_1',
      transaction: {
        base_revision: { byte_size: 1024, content_hash: 'mock-pdf-v1' },
        edits: [
          {
            op: 'update_annotations',
            updates: [{ target: { page: 1, index: 0 }, contents: 'Checked; the total ties out.' }],
          },
        ],
      },
      save: 'working_version',
    });
    // The panel stays open on the reopened version and lists it afresh.
    await expect.poll(() => openedPaths(page)).toContain(version);
    await expect.poll(async () => (await listCalls()).length).toBe(2);
    await expect(rows).toHaveCount(3);
    const [firstSave] = await appliedLedger(page);
    expect(firstSave.session.versions.at(-1)?.summary).toBe('Edited: updated 1 annotation');

    // Delete the highlight, composed against the revision the re-word wrote.
    await row('highlight').getByTestId('glass-pdf-comment-delete').click();
    await expect(
      toast(page, 'Saved editable-comments_v02.pdf', 'Saved into this editing session’s version.')
    ).toBeVisible();
    const [, removed] = await applyRequests(page);
    expect(removed).toEqual({
      pdf_id: 'pdf_mock_1',
      transaction: {
        base_revision: firstSave.payload.receipt?.output_revision,
        edits: [{ op: 'remove_annotations', targets: [{ page: 1, index: 1 }] }],
      },
      save: 'working_version',
    });
    await expect.poll(async () => (await listCalls()).length).toBe(3);

    // Leaving edit mode closes the panel.
    await reader.getByTestId('glass-pdf-edit-toggle').click();
    await expect(panel).toHaveCount(0);
  });

  test('the text tool draws one line where the page is clicked, at the size and alignment chosen', async ({
    page,
  }) => {
    const reader = await openPdf(page, '/tmp/pdf-project/editable-overlay.pdf');
    await reader.getByTestId('glass-pdf-edit-toggle').click();
    const tool = reader.getByTestId('glass-pdf-text-tool');
    await expect(tool).toHaveAttribute('aria-pressed', 'false');
    await tool.click();
    await expect(tool).toHaveAttribute('aria-pressed', 'true');

    // With the text tool on, a click opens the text composer, not a note.
    const click = await clickPageAt(reader, { x: 0.4, y: 0.6 });
    const composer = reader.getByTestId('glass-pdf-text-composer');
    await expect(composer).toBeVisible();
    await expect(reader.getByTestId('glass-pdf-note-composer')).toHaveCount(0);
    const submit = composer.getByTestId('glass-pdf-text-submit');
    await expect(submit).toBeDisabled();
    await expect(composer.getByTestId('glass-pdf-text-align-left')).toHaveAttribute('aria-pressed', 'true');
    await composer.getByTestId('glass-pdf-text-contents').fill('  Paid in full  ');
    await composer.getByTestId('glass-pdf-text-size').selectOption('14');
    await composer.getByTestId('glass-pdf-text-align-center').click();
    await expect(composer.getByTestId('glass-pdf-text-align-center')).toHaveAttribute('aria-pressed', 'true');
    await submit.click();

    await expect(
      toast(page, 'Saved editable-overlay_v02.pdf', 'A new version of the document was written.')
    ).toBeVisible();
    const [overlay] = await applyRequests(page);
    expect(overlay).toEqual({
      pdf_id: 'pdf_mock_1',
      transaction: {
        base_revision: { byte_size: 1024, content_hash: 'mock-pdf-v1' },
        edits: [
          {
            op: 'overlay',
            operations: [
              {
                kind: 'text', page: 1, x: expect.any(Number), y: expect.any(Number),
                text: 'Paid in full', size: 14, align: 'center',
              },
            ],
          },
        ],
      },
      save: 'working_version',
    });
    // The baseline sits where the click was, in PDF points with y flipped.
    const [placed] = overlay.transaction.edits[0].operations as Array<{ x: number; y: number }>;
    expect(Math.abs(placed.x - click.at[0])).toBeLessThanOrEqual(click.pixelPoints);
    expect(Math.abs(placed.y - click.at[1])).toBeLessThanOrEqual(click.pixelPoints);
    const [saved] = await appliedLedger(page);
    expect(saved.session.versions.at(-1)?.summary).toBe('Edited: 1 overlay operation');

    // The tool stays on across the reload and keeps the style; turning it
    // off makes a click place a note again.
    await expect.poll(() => openedPaths(page)).toContain('/tmp/pdf-project/editable-overlay_v02.pdf');
    await expect(tool).toHaveAttribute('aria-pressed', 'true');
    await clickPageAt(reader, { x: 0.4, y: 0.4 });
    await expect(composer.getByTestId('glass-pdf-text-size')).toHaveValue('14');
    await expect(composer.getByTestId('glass-pdf-text-align-center')).toHaveAttribute('aria-pressed', 'true');
    await composer.getByRole('button', { name: 'Cancel' }).click();
    await expect(composer).toHaveCount(0);
    await tool.click();
    await clickPageAt(reader, { x: 0.4, y: 0.4 });
    await expect(reader.getByTestId('glass-pdf-note-composer')).toBeVisible();
    await expect(composer).toHaveCount(0);
    expect(await applyRequests(page)).toHaveLength(1);
  });

  test('the form panel sends only the fields the user changed and never an unfillable one', async ({
    page,
  }) => {
    const reader = await openPdf(page, '/tmp/pdf-project/editable-form.pdf');
    await reader.getByTestId('glass-pdf-edit-toggle').click();
    await reader.getByTestId('glass-pdf-fill-form').click();

    const panel = reader.getByTestId('glass-pdf-form-panel');
    const field = (name: string) =>
      panel.locator(`[data-testid="glass-pdf-form-field"][data-field-name="${name}"]`);
    const input = (name: string) => field(name).getByTestId('glass-pdf-form-field-input');
    const apply = panel.getByTestId('glass-pdf-apply-form');

    await expect(input('Account Number')).toHaveValue('');
    // The host reports an unchecked box as the string 'false'.
    await expect(input('Agree')).not.toBeChecked();
    await expect(field('Agree')).toContainText('Unchecked');
    // A multi-select box has no setter: shown with its value, disabled, and why.
    await expect(input('Tags')).toHaveValue('0');
    await expect(input('Tags').locator('option:checked')).toHaveText('Urgent');
    await expect(input('Tags')).toBeDisabled();
    await expect(field('Tags')).toContainText('read-only');
    await expect(reader.getByTestId('glass-pdf-form-field-marker')).toHaveCount(10);
    await expect(apply).toBeDisabled();
    // Typed and then typed back is no change, so nothing would be sent.
    await input('Account Number').fill('x');
    await expect(apply).toBeEnabled();
    await input('Account Number').fill('');
    await expect(apply).toBeDisabled();

    await input('Account Number').fill('ACCT-0042');
    await apply.click();
    await expect(
      toast(page, 'Saved editable-form_v02.pdf', 'A new version of the document was written.')
    ).toBeVisible();
    const [fill] = await applyRequests(page);
    expect(fill.transaction.edits).toEqual([
      { op: 'fill_form', fields: { 'Account Number': 'ACCT-0042' } },
    ]);

    // The reopened version gets a fresh panel; a checkbox goes as a boolean.
    await expect.poll(() => openedPaths(page)).toContain('/tmp/pdf-project/editable-form_v02.pdf');
    // A plain AcroForm carries no form warnings, so the reader shows none.
    await expect(reader.getByTestId('glass-pdf-edit-form-warnings')).toHaveCount(0);
    await reader.getByTestId('glass-pdf-fill-form').click();
    await input('Agree').check();
    await apply.click();
    await expect(
      toast(page, 'Saved editable-form_v02.pdf', 'Saved into this editing session’s version.')
    ).toBeVisible();
    const [, check] = await applyRequests(page);
    expect(check.transaction.edits).toEqual([{ op: 'fill_form', fields: { Agree: true } }]);
  });

  test('the form panel picks a box option and a radio-group widget and sends them as choice and group_option', async ({
    page,
  }) => {
    const reader = await openPdf(page, '/tmp/pdf-project/editable-form.pdf');
    await reader.getByTestId('glass-pdf-edit-toggle').click();
    await reader.getByTestId('glass-pdf-fill-form').click();

    const panel = reader.getByTestId('glass-pdf-form-panel');
    const inputs = (name: string) =>
      panel.locator(`[data-testid="glass-pdf-form-field"][data-field-name="${name}"]`).getByTestId('glass-pdf-form-field-input');
    const plan = (option: number) => panel.getByRole('radio', { name: `Plan, option ${option} of 3` });
    const apply = panel.getByTestId('glass-pdf-apply-form');

    // A combo box shows its selected option; a list box with none selected
    // says so; the group's checked widget is its second.
    await expect(inputs('State').locator('option:checked')).toHaveText('NY');
    await expect(inputs('State')).toBeEnabled();
    await expect(inputs('Size').locator('option:checked')).toHaveText('No listed option selected');
    await expect(inputs('Size')).toBeEnabled();
    await expect(inputs('Plan')).toHaveCount(3);
    await expect(plan(2)).toBeChecked();
    await expect(plan(1)).not.toBeChecked();

    // Picked and then picked back is no change: the core would find no new
    // ink in the widget and refuse the write.
    await inputs('State').selectOption({ label: 'NJ' });
    await plan(1).check();
    await expect(plan(2)).not.toBeChecked();
    await expect(apply).toBeEnabled();
    await inputs('State').selectOption({ label: 'NY' });
    await plan(2).check();
    await expect(apply).toBeDisabled();

    // A lone radio button turns on and never off: the core refuses `false`
    // for any radio button, which would refuse the whole fill.
    const express = panel.getByRole('radio', { name: 'Express', exact: true });
    await expect(express).toBeChecked();
    await express.click();
    await expect(express).toBeChecked();
    await expect(apply).toBeDisabled();

    await inputs('State').selectOption({ label: 'NJ' });
    await inputs('Size').selectOption({ label: 'Large' });
    await plan(3).check();
    await expect(plan(3)).toBeChecked();
    await expect(plan(2)).not.toBeChecked();
    await panel.getByRole('radio', { name: 'Gift', exact: true }).check();
    await apply.click();
    await expect(
      toast(page, 'Saved editable-form_v02.pdf', 'A new version of the document was written.')
    ).toBeVisible();
    const [fill] = await applyRequests(page);
    // The wire carries the core's own value shapes; group_option counts from 0.
    expect(fill.transaction.edits).toEqual([
      {
        op: 'fill_form',
        fields: { State: { choice: 'NJ' }, Size: { choice: 'Large' }, Plan: { group_option: 2 }, Gift: true },
      },
    ]);
  });

  test('a fill on an XFA form saves and keeps the host form warnings on screen', async ({ page }) => {
    const reader = await openPdf(page, '/tmp/pdf-project/editable-xfa-form.pdf');
    await reader.getByTestId('glass-pdf-edit-toggle').click();
    await reader.getByTestId('glass-pdf-fill-form').click();
    const panel = reader.getByTestId('glass-pdf-form-panel');
    await panel
      .locator('[data-testid="glass-pdf-form-field"][data-field-name="Account Number"]')
      .getByTestId('glass-pdf-form-field-input')
      .fill('ACCT-0042');
    await panel.getByTestId('glass-pdf-apply-form').click();

    await expect.poll(() => openedPaths(page)).toContain('/tmp/pdf-project/editable-xfa-form_v02.pdf');
    const warnings = reader.getByTestId('glass-pdf-edit-form-warnings');
    await expect(warnings).toContainText('Saved and verified, with form warnings:');
    await expect(warnings).toContainText('XFA-aware viewers (Adobe Acrobat/Reader) may show the XFA data');
    await warnings.getByRole('button', { name: 'Dismiss form warnings' }).click();
    await expect(warnings).toHaveCount(0);
  });

  test('a failed verification shows what failed, writes nothing and stays on the file', async ({
    page,
  }) => {
    const source = '/tmp/pdf-project/editable-verify-fails.pdf';
    const reader = await openPdf(page, source);
    await reader.getByTestId('glass-pdf-edit-toggle').click();
    await clickPageAt(reader, { x: 0.5, y: 0.5 });
    await addNote(reader, 'Invisible note');

    const failure = reader.getByTestId('glass-pdf-edit-verification-failure');
    await expect(failure).toContainText(
      'Edits were not saved — verification failed. Nothing was written.'
    );
    await expect(failure).toContainText('Annotations not visible: glasswork-mock');
    // No version was adopted: the reader never left the file it opened and
    // the host was never told to record one.
    expect(new Set(await openedPaths(page))).toEqual(new Set([source]));
    expect(await appliedLedger(page)).toEqual([]);
    await expect(
      page.locator('header').getByTestId('workbench-title-tab').filter({ hasText: 'editable-verify-fails.pdf' })
    ).toBeVisible();
  });

  test('an apply that finds the file changed shows the Reload banner and records nothing', async ({
    page,
  }) => {
    const source = '/tmp/pdf-project/editable-stale.pdf';
    const reader = await openPdf(page, source);
    await expect(reader.getByText(CHANGED_BANNER)).toHaveCount(0);
    await reader.getByTestId('glass-pdf-edit-toggle').click();
    await clickPageAt(reader, { x: 0.5, y: 0.5 });
    await addNote(reader, 'Too late');

    await expect(reader.getByText(CHANGED_BANNER)).toBeVisible();
    await expect(reader.getByLabel('Note contents')).toHaveValue('Too late');
    await expect(reader.getByRole('button', { name: 'Reload' })).toBeDisabled();
    await reader.getByTestId('glass-pdf-note-composer').getByRole('button', { name: 'Cancel' }).click();
    await expect(reader.getByRole('button', { name: 'Reload' })).toBeEnabled();
    // The status check the refusal triggers agrees, so the banner stays: no
    // quiet reload onto a file the user has not seen.
    const afterRefusal = async () => {
      const calls = await getTauriCalls(page);
      return calls.slice(calls.findIndex((call) => call.cmd === 'glass_pdf_apply_edits') + 1);
    };
    await expect
      .poll(async () => (await afterRefusal()).some((call) => call.cmd === 'glass_pdf_file_status'))
      .toBe(true);
    // The mock answers in the turn it records the call, so the reader holds
    // the answer already; a reload that answer started reopens the file
    // within two frames.
    await page.evaluate(
      () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    );
    expect((await afterRefusal()).filter((call) => call.cmd === 'glass_pdf_open')).toEqual([]);
    await expect(reader.getByText(CHANGED_BANNER)).toBeVisible();
    await expect(reader.getByTestId('glass-pdf-edit-verification-failure')).toHaveCount(0);
    expect(new Set(await openedPaths(page))).toEqual(new Set([source]));
    expect(await appliedLedger(page)).toEqual([]);
  });
  for (const marker of ['stale', 'verify-fails']) {
    test(`overlay draft survives ${marker} refusal without a saved version`, async ({ page }) => {
      const source = `/tmp/pdf-project/editable-${marker}.pdf`;
      const reader = await openPdf(page, source);
      await reader.getByTestId('glass-pdf-edit-toggle').click();
      await reader.getByTestId('glass-pdf-text-tool').click();
      await clickPageAt(reader, { x: 0.4, y: 0.6 });
      const draft = reader.getByTestId('glass-pdf-text-contents');
      await draft.fill('Retain this unsaved text');
      await reader.getByTestId('glass-pdf-text-submit').click();
      if (marker === 'stale') {
        await expect(reader.getByText(CHANGED_BANNER)).toBeVisible();
        await expect(reader.getByRole('button', { name: 'Reload' })).toBeDisabled();
      } else {
        await expect(reader.getByTestId('glass-pdf-edit-verification-failure')).toBeVisible();
      }
      await expect(draft).toHaveValue('Retain this unsaved text');
      expect(await appliedLedger(page)).toEqual([]);
      expect(new Set(await openedPaths(page))).toEqual(new Set([source]));
    });
  }

  test('an unapplied PDF text draft survives reload as a recovery copy without executing an edit', async ({ page }) => {
    const source = '/tmp/pdf-project/editable-crash-draft.pdf';
    const reader = await openPdf(page, source);
    await reader.getByTestId('glass-pdf-edit-toggle').click();
    await reader.getByTestId('glass-pdf-text-tool').click();
    await clickPageAt(reader, { x: 0.4, y: 0.6 });
    await reader.getByTestId('glass-pdf-text-contents').fill('Unapplied PDF crash draft');
    await page.reload();
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    const home = page.getByTestId('workbench-home-session').filter({ hasText: 'editable-crash-draft.pdf' });
    await expect(home).toBeVisible();
    await home.click();
    const recovery = reader.getByTestId('glass-pdf-recovery');
    await expect(recovery).toContainText('Recovered unsaved text');
    await recovery.getByText('Show recovery text').click();
    await expect(recovery.getByLabel('Recovered unsaved text')).toHaveValue(/Unapplied PDF crash draft/);
    expect(await applyRequests(page)).toEqual([]);
    expect(await appliedLedger(page)).toEqual([]);
    await recovery.getByRole('button', { name: 'Dismiss recovery copy' }).click();
    await expect(recovery).toHaveCount(0);
  });

});

test('unapplied form values survive reload without replaying a PDF edit', async ({ page }) => {
  const source = '/tmp/pdf-project/editable-form-crash.pdf';
  const reader = await openPdf(page, source);
  await reader.getByTestId('glass-pdf-edit-toggle').click();
  await reader.getByTestId('glass-pdf-fill-form').click();
  const panel = reader.getByTestId('glass-pdf-form-panel');
  await panel.getByLabel('Account Number', { exact: true }).fill('SYNTHETIC-UNSENT-42');
  await panel.getByLabel('Agree', { exact: true }).check();
  await page.reload();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'editable-form-crash.pdf' }).click();
  const recovery = reader.getByTestId('glass-pdf-recovery');
  await expect(recovery).toBeVisible();
  await recovery.getByText('Show recovery text').click();
  await expect(recovery.getByLabel('Recovered unsaved text')).toHaveValue(/Account Number.*SYNTHETIC-UNSENT-42/s);
  await expect(recovery.getByLabel('Recovered unsaved text')).toHaveValue(/Agree.*Checked/s);
  expect(await applyRequests(page)).toEqual([]);
});

test('saving a PDF form resolves its checkpoint while preserving an older recovery copy', async ({ page }) => {
  const source = '/tmp/pdf-project/editable-form-owned.pdf';
  const reader = await openPdf(page, source);
  await page.evaluate((path) => localStorage.setItem(`glasswork:document-recovery:${encodeURIComponent(path)}:retained:older`, JSON.stringify({ path, text: 'OLDER unresolved PDF draft', reason: 'Earlier refusal', savedAt: 1 })), source);
  await reader.getByTestId('glass-pdf-edit-toggle').click();
  await reader.getByTestId('glass-pdf-fill-form').click();
  const panel = reader.getByTestId('glass-pdf-form-panel');
  await panel.getByLabel('Account Number', { exact: true }).fill('NEW committed form');
  await panel.getByTestId('glass-pdf-apply-form').click();
  await expect.poll(() => openedPaths(page)).toContain('/tmp/pdf-project/editable-form-owned_v02.pdf');
  const retained = await page.evaluate((path) => Object.keys(localStorage).filter((key) => key.startsWith(`glasswork:document-recovery:${encodeURIComponent(path)}`)).map((key) => localStorage.getItem(key)), source);
  expect(retained.join('\n')).toContain('OLDER unresolved PDF draft');
  expect(retained.join('\n')).not.toContain('NEW committed form');
});

test('cancelling a PDF text draft does not clear pending form values', async ({ page }) => {
  const source = '/tmp/pdf-project/editable-form-cancel-text.pdf';
  const reader = await openPdf(page, source);
  await reader.getByTestId('glass-pdf-edit-toggle').click();
  await reader.getByTestId('glass-pdf-fill-form').click();
  await reader.getByTestId('glass-pdf-form-panel').getByLabel('Account Number', { exact: true }).fill('FORM must survive text cancellation');
  await reader.getByTestId('glass-pdf-text-tool').click();
  await clickPageAt(reader, { x: 0.4, y: 0.6 });
  await reader.getByTestId('glass-pdf-text-contents').fill('Cancelled overlay text');
  await reader.getByTestId('glass-pdf-text-contents').press('Escape');
  await page.reload();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'editable-form-cancel-text.pdf' }).click();
  const recovery = reader.getByTestId('glass-pdf-recovery');
  await recovery.getByText('Show recovery text').click();
  await expect(recovery.getByLabel('Recovered unsaved text')).toHaveValue(/FORM must survive text cancellation/);
  await expect(recovery.getByLabel('Recovered unsaved text')).not.toHaveValue(/Cancelled overlay text/);
  expect(await applyRequests(page)).toEqual([]);
});


test('fit page follows the asynchronously mounted viewport and available height', async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 800 });
  const reader = await openPdf(page, '/tmp/pdf-project/editable.pdf');
  await reader.getByRole('button', { name: 'Fit page', exact: true }).click();
  const viewport = reader.getByTestId('document-page-viewport');
  const firstPage = reader.getByTestId('document-page').first();
  const bounds = async () => {
    const outer = await viewport.boundingBox();
    const inner = await firstPage.boundingBox();
    if (!outer || !inner) throw new Error('page and viewport must be visible');
    return { outer, inner };
  };
  const expectPageFits = async () => {
    await expect.poll(async () => {
      const { outer, inner } = await bounds();
      return inner.width <= outer.width + 1 && inner.height <= outer.height + 1
        && inner.x >= outer.x - 1 && inner.y >= outer.y - 1
        && inner.x + inner.width <= outer.x + outer.width + 1
        && inner.y + inner.height <= outer.y + outer.height + 1;
    }).toBe(true);
  };
  await expectPageFits();
  const initial = await bounds();
  await page.getByRole('button', { name: 'Collapse Workmate', exact: true }).click();
  await expect.poll(async () => (await bounds()).outer.height).toBeGreaterThan(initial.outer.height);
  await expect.poll(async () => (await bounds()).inner.height).toBeGreaterThan(initial.inner.height);
  await expectPageFits();
  await page.setViewportSize({ width: 800, height: 600 });
  await expectPageFits();
});


test('cancelling a refused PDF form edit unlocks reload and preserves older recovery', async ({ page }) => {
  const source = '/tmp/pdf-project/editable-stale-form-cancel.pdf';
  await page.addInitScript((path) => localStorage.setItem(`glasswork:document-recovery:${encodeURIComponent(path)}:retained:older`, JSON.stringify({ path, text: 'OLDER form review copy', reason: 'Earlier refusal', savedAt: 1 })), source);
  const reader = await openPdf(page, source);
  await reader.getByTestId('glass-pdf-edit-toggle').click();
  await reader.getByTestId('glass-pdf-fill-form').click();
  const panel = reader.getByTestId('glass-pdf-form-panel');
  await panel.getByLabel('Account Number', { exact: true }).fill('CANCEL THIS FORM');
  await panel.getByTestId('glass-pdf-apply-form').click();
  await expect(reader.getByText(CHANGED_BANNER)).toBeVisible();
  await expect(reader.getByRole('button', { name: 'Reload', exact: true })).toBeDisabled();
  await panel.getByRole('button', { name: 'Cancel form edits', exact: true }).click();
  await expect(reader.getByRole('button', { name: 'Reload', exact: true })).toBeEnabled();
  const recovery = reader.getByTestId('glass-pdf-recovery');
  await recovery.getByText('Show recovery text').click();
  await expect(recovery.getByLabel('Recovered unsaved text')).toHaveValue(/OLDER form review copy/);
  await expect(recovery.getByLabel('Recovered unsaved text')).not.toHaveValue(/CANCEL THIS FORM/);
  expect(await applyRequests(page)).toHaveLength(1);
  expect(await appliedLedger(page)).toEqual([]);
  await reader.getByRole('button', { name: 'Reload', exact: true }).click();
  await expect.poll(async () => (await openedPaths(page)).length).toBeGreaterThan(1);
  expect(await applyRequests(page)).toHaveLength(1);
  expect(await appliedLedger(page)).toEqual([]);
});

test('cancelling PDF form edits leaves an independent text draft intact', async ({ page }) => {
  const source = '/tmp/pdf-project/editable-form-cancel-independent.pdf';
  const reader = await openPdf(page, source);
  await reader.getByTestId('glass-pdf-edit-toggle').click();
  await reader.getByTestId('glass-pdf-fill-form').click();
  const panel = reader.getByTestId('glass-pdf-form-panel');
  await panel.getByLabel('Account Number', { exact: true }).fill('CANCEL ONLY FORM');
  await reader.getByTestId('glass-pdf-text-tool').click();
  await clickPageAt(reader, { x: 0.4, y: 0.6 });
  const text = reader.getByTestId('glass-pdf-text-contents');
  await text.fill('KEEP INDEPENDENT TEXT');
  await panel.getByRole('button', { name: 'Cancel form edits', exact: true }).click();
  await expect(text).toHaveValue('KEEP INDEPENDENT TEXT');
  await page.reload();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'editable-form-cancel-independent.pdf' }).click();
  const recovery = reader.getByTestId('glass-pdf-recovery');
  await recovery.getByText('Show recovery text').click();
  await expect(recovery.getByLabel('Recovered unsaved text')).toHaveValue(/KEEP INDEPENDENT TEXT/);
  await expect(recovery.getByLabel('Recovered unsaved text')).not.toHaveValue(/CANCEL ONLY FORM/);
  expect(await applyRequests(page)).toEqual([]);
});

test('conversion restart retains unconfirmed intent, requires review, and never replays it', async ({ page }) => {
  const source = '/tmp/pdf-project/editable-conversion-crash.pdf';
  const reader = await openPdf(page, source);
  await mockTauriCommand(page, 'document_convert_pdf_to_docx', () => new Promise(() => {}));
  await reader.getByRole('button', { name: 'Convert to DOCX', exact: true }).click();
  await page.getByRole('button', { name: 'Editable text', exact: true }).click();
  await expect(page.getByText('Converting…', { exact: true })).toBeVisible();
  await page.reload();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'editable-conversion-crash.pdf' }).click();
  const recovery = reader.getByTestId('document-conversion-recovery');
  await expect(recovery).toContainText('Previous conversion was not confirmed');
  await expect(recovery).toContainText('Nothing will replay automatically');
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'document_convert_pdf_to_docx')).toEqual([]);
  await reader.getByRole('button', { name: 'Convert to DOCX', exact: true }).click();
  await page.getByRole('button', { name: 'Editable text', exact: true }).click();
  await expect(page.getByRole('alert')).toContainText('Review the previous conversion');
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'document_convert_pdf_to_docx')).toEqual([]);
  await recovery.getByRole('button', { name: 'Dismiss notice', exact: true }).click();
  await expect(recovery).not.toContainText('Previous conversion');
  await reader.getByRole('button', { name: 'Convert to DOCX', exact: true }).click();
  await mockTauriCommand(page, 'document_convert_pdf_to_docx', () => ({ path: '/tmp/pdf-project/retried.docx', source_path: '/tmp/pdf-project/editable-conversion-crash.pdf', page_count: 2, warnings: [], fidelity: 'editable_text' }));
  await page.getByRole('button', { name: 'Editable text', exact: true }).click();
  await expect(page.getByTestId('document-conversion-saved')).toContainText('retried.docx');
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'document_convert_pdf_to_docx')).toHaveLength(1);
});

test('acknowledged conversion survives reload with its exact saved path and dismisses only its receipt', async ({ page }) => {
  const source = '/tmp/pdf-project/editable-conversion-saved.pdf';
  const reader = await openPdf(page, source);
  await mockTauriCommand(page, 'document_convert_pdf_to_docx', () => ({ path: '/tmp/pdf-project/verified-copy.docx', source_path: '/tmp/pdf-project/editable-conversion-saved.pdf', page_count: 2, warnings: [], fidelity: 'page_images' }));
  await reader.getByRole('button', { name: 'Convert to DOCX', exact: true }).click();
  await page.getByRole('button', { name: 'Preserve appearance', exact: true }).click();
  await expect(page.getByTestId('document-conversion-saved')).toContainText('verified-copy.docx');
  await page.evaluate(() => localStorage.setItem('unrelated-recovery-sentinel', 'keep'));
  await page.reload();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'editable-conversion-saved.pdf' }).click();
  const recovery = reader.getByTestId('document-conversion-recovery');
  await recovery.getByTestId('conversion-history').locator('summary').first().click();
  await expect(recovery.getByText('Conversion saved', { exact: true })).toBeVisible();
  await expect(recovery).toContainText('/tmp/pdf-project/verified-copy.docx');
  await expect(recovery.getByRole('button', { name: 'Open saved DOCX', exact: true })).toBeVisible();
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'document_convert_pdf_to_docx')).toEqual([]);
  await recovery.getByRole('button', { name: 'Dismiss notice', exact: true }).click();
  await expect(recovery).not.toContainText('Conversion saved');
  expect(await page.evaluate(() => localStorage.getItem('unrelated-recovery-sentinel'))).toBe('keep');
});

test('saved conversion history stays compact while an unconfirmed outcome remains prominent', async ({ page }) => {
  const reader = await openPdf(page, '/tmp/pdf-project/editable-conversion-history.pdf');
  await mockTauriCommand(page, 'document_convert_pdf_to_docx', () => {
    const state = window as typeof window & { conversionOrdinal?: number };
    const number = state.conversionOrdinal = (state.conversionOrdinal ?? 0) + 1;
    return { path: `/tmp/pdf-project/history-${number}.docx`, source_path: '/tmp/pdf-project/editable-conversion-history.pdf', page_count: 2, warnings: [], fidelity: 'editable_text' };
  });
  await reader.getByRole('button', { name: 'Convert to DOCX', exact: true }).click();
  for (let number = 1; number <= 6; number++) {
    await page.getByRole('button', { name: 'Editable text', exact: true }).click();
    await expect(page.getByTestId('document-conversion-saved')).toContainText(`history-${number}.docx`);
  }
  await mockTauriCommand(page, 'document_convert_pdf_to_docx', () => new Promise(() => {}));
  await page.getByRole('button', { name: 'Editable text', exact: true }).click();
  await expect(page.getByText('Converting…', { exact: true })).toBeVisible();
  await page.reload();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'editable-conversion-history.pdf' }).click();
  const recovery = reader.getByTestId('document-conversion-recovery');
  const history = recovery.getByTestId('conversion-history');
  await expect(recovery.getByText('Previous conversion was not confirmed', { exact: true })).toBeVisible();
  await expect(history.locator('summary').first()).toHaveText('Saved conversions (6)');
  expect(await history.evaluate((node) => node.getBoundingClientRect().height)).toBeLessThan(48);
  await expect(history.getByRole('button', { name: 'Open saved DOCX', exact: true })).toHaveCount(0);
  await history.locator('summary').first().click();
  await expect(history.getByRole('button', { name: 'Open saved DOCX', exact: true })).toHaveCount(6);
  const rows = history.getByTestId('conversion-history-rows');
  expect(await rows.evaluate((node) => node.getBoundingClientRect().height)).toBeLessThanOrEqual(192);
  await expect(rows.getByText('/tmp/pdf-project/history-6.docx', { exact: true })).toBeVisible();
  await rows.getByRole('button', { name: 'Dismiss notice', exact: true }).first().click();
  await expect(history.locator('summary').first()).toHaveText('Saved conversions (5)');
  await expect(recovery.getByText('Previous conversion was not confirmed', { exact: true })).toBeVisible();
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'document_convert_pdf_to_docx')).toEqual([]);
});
