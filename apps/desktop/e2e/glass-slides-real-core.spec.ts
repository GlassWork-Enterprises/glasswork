import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';
import { expect, test, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';
import { buildSlidesCli, exposeSlidesCoreBridge, packageDiff, slidesCoreHandlers, startSlidesCoreBridge, zipEntries, zipPart, type SlidesCoreBridge } from './support/slides-core-bridge';

/**
 * The GlassSlides reader against the REAL retained core.
 *
 * Every other slides spec answers IPC from constants. Here `glass_slides_*`
 * is bridged to the `glassslides` CLI over a scratch copy of the corpus
 * report, so what these tests assert last is the file on disk: read back by
 * the core, and compared part by part with the source without it.
 */
type Preservation = { parts_patched: string[]; parts_added: string[]; parts_removed: string[]; parts_copied: number; untouched_parts_byte_identical: boolean; mismatched_parts: string[] };

let bridge: SlidesCoreBridge;
test.beforeAll(() => {
  test.setTimeout(15 * 60_000);
  buildSlidesCli();
});
test.afterEach(() => bridge?.close());

/** The Workbench of a project whose one session is the bridge's deck. */
async function openWorkbench(page: Page, opened: SlidesCoreBridge) {
  bridge = opened;
  await bypassOnboarding(page);
  await exposeSlidesCoreBridge(page, bridge);
  await page.addInitScript((source) => { (window as unknown as { __SLIDES_SOURCE__: string }).__SLIDES_SOURCE__ = source; }, bridge.sourcePath);
  await installTauriMock(page, { defaults: {
    ...slidesCoreHandlers,
    list_projects: () => [{ id: 'deck-project', name: 'Deck project', workingDirectory: '/tmp/deck-project', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
    workbench_list_sessions: () => [{ id: 'deck', projectId: 'deck-project', kind: 'slides', title: 'report.pptx', sourcePath: (window as unknown as { __SLIDES_SOURCE__: string }).__SLIDES_SOURCE__,
      importModel: { format: 'pptx', summary: 'Retained PPTX', textPreview: '', spreadsheet: null, document: null, slides: { slides: [] } },
      createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-02T00:00:00Z', currentVersionId: 'deck:v1',
      versions: [{ id: 'deck:v1', label: 'v1', title: 'report.pptx', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported source' }], patches: [], comments: [], links: [], provenance: [], commands: [] }],
  } });
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Deck project/i }).click();
  await page.getByRole('button', { name: /^Workbench$/i }).click();
}

async function openReader(page: Page, opened: SlidesCoreBridge) {
  await openWorkbench(page, opened);
  await page.getByTestId('workbench-home-session').filter({ hasText: 'report.pptx' }).click();
  const reader = page.getByTestId('glass-slides-reader');
  await expect(reader.getByTestId('glass-slides-shape').first()).toBeVisible();
  return reader;
}

/** Each receipt the ledger recorded, in order. */
const recordedReceipts = async (page: Page) => (await getTauriCalls(page))
  .map((call) => call.args.request as { eventType?: string; payload?: { path: string; receipt: { preservation: Preservation; verification: { passed: boolean } } } } | undefined)
  .filter((request) => request?.eventType === 'workbench.slides_applied')
  .map((request) => request!.payload!);

/** The receipt says exactly what happened to the package on disk, read
 *  without the core: what it patched changed, and every other part is
 *  stored byte for byte as before. */
function expectReceiptMatchesFiles(preservation: Preservation, source: string, output: string) {
  const diff = packageDiff(source, output);
  expect(preservation.untouched_parts_byte_identical).toBe(true);
  expect(preservation.mismatched_parts).toEqual([]);
  expect([...preservation.parts_patched].sort()).toEqual(diff.changed);
  expect([...preservation.parts_added].sort()).toEqual(diff.added);
  expect([...preservation.parts_removed].sort()).toEqual(diff.removed);
  expect(preservation.parts_copied).toBe(diff.identical);
}

const shapeText = (bridgeDeck: ReturnType<SlidesCoreBridge['inspect']>, part: string, shapeId: string) => bridgeDeck.slides.find((slide) => slide.part === part)!
  .shapes.find((shape) => shape.anchor.shape_id === shapeId)!.paragraphs.map((paragraph) => paragraph.runs.map((run) => run.text).join('')).join('\n');

test('edits a real deck: the saved version reads back through the core, its receipt matches the files, and notes save in place', async ({ page }) => {
  const reader = await openReader(page, startSlidesCoreBridge('report.pptx'));
  const source = bridge.sourcePath;
  const working = source.replace(/\.pptx$/, '_v02.pptx');
  const sourceHash = bridge.sha(source);

  // The titles the core reads, not a fixture's constants.
  const thumbnails = reader.getByTestId('workbench-slide-thumbnail');
  await expect(thumbnails).toHaveText(['1. Quarterly results — actual source', '2. Table and link']);
  const stage = reader.getByTestId('glass-slides-stage').locator('img');
  await expect.poll(() => stage.evaluate((image: HTMLImageElement) => image.complete ? image.naturalWidth : 0)).toBeGreaterThan(0);

  await reader.getByRole('button', { name: 'Select Title 1' }).click();
  const text = reader.getByLabel('Selected shape text');
  await expect(text).toHaveValue('Quarterly results — actual source');
  await text.fill('Quarterly results — restated');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByTestId('glass-slides-verification')).toBeVisible();

  // The fork is on disk, the core reads the new title in it, and the
  // opened deck is byte for byte what it was.
  expect(existsSync(working)).toBe(true);
  expect(shapeText(bridge.inspect(working), 'ppt/slides/slide1.xml', '2')).toBe('Quarterly results — restated');
  expect(zipPart(working, 'ppt/slides/slide1.xml')).toContain('Quarterly results — restated');
  expect(bridge.sha(source)).toBe(sourceHash);
  const [textSave] = await recordedReceipts(page);
  expect(textSave.path).toBe(working);
  expect(textSave.receipt.verification.passed).toBe(true);
  expectReceiptMatchesFiles(textSave.receipt.preservation, source, working);
  await expect(thumbnails.first()).toHaveText('1. Quarterly results — restated');

  // Notes save INTO the working version, then survive a reload from disk.
  const beforeNotes = `${working}.before-notes`;
  copyFileSync(working, beforeNotes);
  await reader.getByRole('tab', { name: 'View', exact: true }).click();
  await reader.getByTestId('glass-slides-toggle-notes').click();
  const notes = reader.getByLabel('Speaker notes', { exact: true });
  await expect(notes).toHaveValue('Original speaker note & source context');
  await notes.fill('Restated after the audit');
  await reader.getByRole('tab', { name: 'Home', exact: true }).click();
  await reader.getByRole('button', { name: 'Edit notes', exact: true }).click();
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect.poll(async () => (await recordedReceipts(page)).length).toBe(2);
  expect(existsSync(source.replace(/\.pptx$/, '_v03.pptx'))).toBe(false);
  const notesSave = (await recordedReceipts(page))[1];
  expect(notesSave.path).toBe(working);
  expectReceiptMatchesFiles(notesSave.receipt.preservation, beforeNotes, working);
  expect(bridge.inspect(working).slides[0].notes).toBe('Restated after the audit');

  await reader.getByRole('tab', { name: 'File', exact: true }).click();
  await reader.getByTestId('glass-slides-reload').click();
  await reader.getByRole('tab', { name: 'View', exact: true }).click();
  await expect(notes).toHaveValue('Restated after the audit');
  await expect(thumbnails.first()).toHaveText('1. Quarterly results — restated');
  expect(bridge.sha(source)).toBe(sourceHash);
});

test('the reader refuses to record a version whose receipt says untouched parts changed', async ({ page }) => {
  const reader = await openReader(page, startSlidesCoreBridge('report.pptx', {
    tamperReceipt: (receipt) => { receipt.preservation.untouched_parts_byte_identical = false; },
  }));
  await reader.getByRole('button', { name: 'Select Title 1' }).click();
  await reader.getByLabel('Selected shape text').fill('Tampered title');
  await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
  await reader.getByRole('button', { name: 'Apply batch' }).click();
  await expect(reader.getByRole('alert')).toContainText('Presentation verification did not pass.');
  expect(await recordedReceipts(page)).toEqual([]);
  await expect(reader.getByTestId('glass-slides-verification')).toHaveCount(0);
  await expect(reader.getByTestId('workbench-slide-thumbnail').first()).toHaveText('1. Quarterly results — actual source');
});

test('the receipt check fails on a tampered receipt and on wrong bytes', () => {
  bridge = startSlidesCoreBridge('report.pptx');
  const source = bridge.sourcePath;
  const output = source.replace(/\.pptx$/, '_v02.pptx');
  const { receipt } = bridge.call('glass_slides_apply', {
    path: source, save: 'new_version',
    transaction: { base_revision: bridge.inspect(source).revision, edits: [{ op: 'set_text', anchor: { part: 'ppt/slides/slide1.xml', shape_id: '2' }, text: 'Checked title' }] },
  }) as { receipt: { preservation: Preservation } };
  expectReceiptMatchesFiles(receipt.preservation, source, output);

  // A receipt that hides a patched part, or claims an extra one, fails.
  expect(() => expectReceiptMatchesFiles({ ...receipt.preservation, parts_patched: [] }, source, output)).toThrow();
  expect(() => expectReceiptMatchesFiles({ ...receipt.preservation, parts_copied: receipt.preservation.parts_copied + 1 }, source, output)).toThrow();

  // One flipped byte inside an untouched part's stored data fails it too.
  const untouched = zipEntries(output).get('ppt/slides/slide2.xml')!;
  const bytes = readFileSync(output);
  const at = bytes.indexOf(untouched.compressed);
  bytes[at] ^= 0xff;
  writeFileSync(output, bytes);
  expect(packageDiff(source, output).changed).toEqual(['ppt/slides/slide1.xml', 'ppt/slides/slide2.xml']);
  expect(() => expectReceiptMatchesFiles(receipt.preservation, source, output)).toThrow();
});

/**
 * Analyst workflow step 5 (build and revise the deck) as a PROXY:
 * Playwright drives the reader against the real core, standing in for a
 * person in the packaged app (not approved for computer use here). With
 * GLASSSLIDES_E2E_KEEP_DIR set, the decks each test saved are copied there
 * for `interop-check.py --corpus`, the independent LibreOffice check.
 */
test.describe('analyst step 5 proxy', () => {
  const FIT_NOTICE = 'Text exceeds its frame in this preview, measured in Carlito (Calibri widths). Review in the original application before delivery.';

  const keepOutputs = (...paths: string[]) => {
    const keep = process.env.GLASSSLIDES_E2E_KEEP_DIR;
    if (!keep) return;
    mkdirSync(keep, { recursive: true });
    for (const path of paths) copyFileSync(path, join(keep, basename(path)));
  };

  /** Each undo or redo the ledger recorded, in order. */
  const historySteps = async (page: Page) => (await getTauriCalls(page))
    .map((call) => call.args.request as { eventType?: string; payload?: { path: string; from_revision: { content_hash: string }; revision: { content_hash: string } } } | undefined)
    .filter((request) => request?.eventType === 'workbench.slides_undo' || request?.eventType === 'workbench.slides_redo');

  test('creates a blank deck, inserts a slide, and writes its title, body and notes into one working version', async ({ page }) => {
    await openWorkbench(page, startSlidesCoreBridge('report.pptx'));
    await page.locator('main').getByRole('button', { name: /Add Sources/i }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Blank presentation' }).click();
    const created = join(dirname(bridge.sourcePath), 'Untitled presentation.pptx');
    const working = created.replace(/\.pptx$/, '_v02.pptx');
    const reader = page.getByTestId('glass-slides-reader');
    const thumbnails = reader.getByTestId('workbench-slide-thumbnail');
    await expect(thumbnails).toHaveText(['1. Untitled presentation']);
    const createdHash = bridge.sha(created);
    // The session keeps the import model the host returns for this deck
    // (the core's plain text, parsed by artifact_import.rs).
    const sessionSaves = (await getTauriCalls(page)).filter((call) => call.cmd === 'workbench_upsert_session')
      .map((call) => (call.args.request as { session: { sourcePath: string | null; importModel: unknown } }).session);
    expect(sessionSaves.find((session) => session.sourcePath === created)?.importModel).toMatchObject({
      textPreview: '[slide 1]\nUntitled presentation\n', slides: { slides: [{ number: 1, title: 'Untitled presentation', body: '' }] },
    });

    // Revise: a Title and Content slide after the first, opened as slide 2.
    await reader.getByTestId('glass-slides-new-slide').click();
    await page.getByRole('menuitem', { name: 'Title and Content' }).click();
    await reader.getByRole('button', { name: 'Apply batch' }).click();
    await expect(thumbnails).toHaveCount(2);
    await expect(thumbnails.nth(1)).toHaveAttribute('aria-selected', 'true');
    const [insertSave] = await recordedReceipts(page);
    expect(insertSave.path).toBe(working);
    expectReceiptMatchesFiles(insertSave.receipt.preservation, created, working);

    // The task's known answers as one batch: title, body, and notes on a
    // slide that has no notes page yet.
    const body = 'Revenue 1250 against budget 1200\nCosts 800 against budget 850\nOperating profit 450 against budget 350';
    const speakerNotes = 'Variances: revenue 50, costs -50, operating profit 100';
    const beforeText = `${working}.before-text`;
    copyFileSync(working, beforeText);
    const text = reader.getByLabel('Selected shape text');
    // The fresh slide's render shows no fit notice, so the one after the
    // batch comes from the batch.
    await expect(reader.getByTestId('glass-slides-stage').getByRole('img', { name: /^Slide 2:/ })).toBeVisible();
    await expect(reader.getByRole('button', { name: 'Select Title 1' })).toBeVisible();
    await expect(reader.getByTestId('glass-slides-fit-notice')).toHaveCount(0);
    await reader.getByRole('button', { name: 'Select Title 1' }).click();
    await text.fill('Operating profit beat budget by 100');
    await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
    await reader.getByRole('button', { name: 'Select Content Placeholder 2' }).click();
    await text.fill(body);
    await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
    await reader.getByRole('tab', { name: 'View', exact: true }).click();
    await reader.getByTestId('glass-slides-toggle-notes').click();
    await reader.locator('summary', { hasText: 'Speaker notes' }).click();
    await reader.getByLabel('Speaker notes', { exact: true }).fill(speakerNotes);
    await reader.getByRole('tab', { name: 'Home', exact: true }).click();
    await reader.getByRole('button', { name: 'Edit notes', exact: true }).click();
    await expect(reader.getByTestId('glass-slides-staged-edit')).toHaveCount(3);
    await reader.getByRole('button', { name: 'Apply batch' }).click();
    await expect.poll(async () => (await recordedReceipts(page)).length).toBe(2);
    const textSave = (await recordedReceipts(page))[1];
    expect(textSave.path).toBe(working);
    expect(existsSync(created.replace(/\.pptx$/, '_v03.pptx'))).toBe(false);
    expectReceiptMatchesFiles(textSave.receipt.preservation, beforeText, working);
    const saved = bridge.inspect(working);
    expect(saved.slides.map((slide) => [slide.title, slide.notes])).toEqual([['Untitled presentation', ''], ['Operating profit beat budget by 100', speakerNotes]]);
    expect(shapeText(saved, 'ppt/slides/slide2.xml', '3')).toBe(body);
    // At the title's inherited 44 pt the core measures two lines in a
    // one-line box, the body fits, and the reader says so.
    const { text_fit: fit } = bridge.call('glass_slides_render', { path: working, expected_revision: saved.revision, slide_index: 1, cached_faces: [] }) as { text_fit: { shape_id: string; status: string; lines: number }[] };
    expect(fit.map(({ shape_id, status, lines }) => [shape_id, status, lines])).toEqual([['2', 'overflow', 2], ['3', 'fits_preview', 3]]);
    await expect(reader.getByTestId('glass-slides-fit-notice')).toHaveText(FIT_NOTICE);

    await reader.getByRole('tab', { name: 'File', exact: true }).click();
    await reader.getByTestId('glass-slides-reload').click();
    await expect(thumbnails).toHaveText(['1. Untitled presentation', '2. Operating profit beat budget by 100']);
    expect(bridge.sha(created)).toBe(createdHash);
    keepOutputs(created, working);
  });

  test('edits an imported deck\'s title and notes in one batch, undoes and redoes it, and reopens it', async ({ page }) => {
    const reader = await openReader(page, startSlidesCoreBridge('report.pptx'));
    const source = bridge.sourcePath;
    const working = source.replace(/\.pptx$/, '_v02.pptx');
    const sourceHash = bridge.sha(source);
    const thumbnails = reader.getByTestId('workbench-slide-thumbnail');

    // The core's warnings for this deck reach the reader.
    await expect(reader.getByTestId('glass-slides-fit-notice')).toHaveText(FIT_NOTICE);
    await expect(reader.locator('details', { hasText: 'Preview fidelity and preserved objects' }))
      .toContainText('Title 1 shrinks text on overflow, but its text overflows at the stored 100% scale');

    await reader.getByRole('button', { name: 'Select Title 1' }).click();
    await reader.getByLabel('Selected shape text').fill('Quarterly results — restated');
    await reader.getByRole('button', { name: 'Edit text', exact: true }).click();
    await reader.getByRole('tab', { name: 'View', exact: true }).click();
    await reader.getByTestId('glass-slides-toggle-notes').click();
    const notes = reader.getByLabel('Speaker notes', { exact: true });
    await notes.fill('Restated after the audit');
    await reader.getByRole('tab', { name: 'Home', exact: true }).click();
    await reader.getByRole('button', { name: 'Edit notes', exact: true }).click();
    await expect(reader.getByTestId('glass-slides-staged-edit')).toHaveCount(2);
    await reader.getByRole('button', { name: 'Apply batch' }).click();
    await expect(reader.getByTestId('glass-slides-verification')).toBeVisible();

    // One version holds both edits. Only the slide and its notes page
    // changed: the picture, relationships, macro and opaque parts are
    // stored exactly as in the source.
    const [save] = await recordedReceipts(page);
    expect(save.path).toBe(working);
    expectReceiptMatchesFiles(save.receipt.preservation, source, working);
    expect(packageDiff(source, working).changed).toEqual(['ppt/notesSlides/notesSlide1.xml', 'ppt/slides/slide1.xml']);
    const edited = bridge.inspect(working).slides[0];
    expect([edited.title, edited.notes]).toEqual(['Quarterly results — restated', 'Restated after the audit']);
    const editedHash = bridge.sha(working);

    // Undo takes back the whole batch and redo restores it; each step
    // starts from the file's live revision and the reader rereads the file.
    await reader.getByRole('tab', { name: 'File', exact: true }).click();
    await reader.getByTestId('glass-slides-undo').click();
    await expect(thumbnails.first()).toHaveText('1. Quarterly results — actual source');
    await expect(notes).toHaveValue('Original speaker note & source context');
    const undone = bridge.inspect(working).slides[0];
    expect([undone.title, undone.notes]).toEqual(['Quarterly results — actual source', 'Original speaker note & source context']);
    const undoneHash = bridge.sha(working);
    await reader.getByTestId('glass-slides-redo').click();
    await expect(thumbnails.first()).toHaveText('1. Quarterly results — restated');
    await expect(notes).toHaveValue('Restated after the audit');
    expect((await historySteps(page)).map((step) => [step!.eventType, step!.payload!.path, step!.payload!.from_revision.content_hash, step!.payload!.revision.content_hash])).toEqual([
      ['workbench.slides_undo', working, editedHash, undoneHash],
      ['workbench.slides_redo', working, undoneHash, bridge.sha(working)],
    ]);

    await reader.getByTestId('glass-slides-reload').click();
    await expect(thumbnails.first()).toHaveText('1. Quarterly results — restated');
    await expect(notes).toHaveValue('Restated after the audit');
    expect(bridge.sha(source)).toBe(sourceHash);
    keepOutputs(working);
  });
});
