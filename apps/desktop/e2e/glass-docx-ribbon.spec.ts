import { expect, test, type Page } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock, mockTauriCommand } from './support/tauri-mock';
import { docxCoreHandlers, startDocxCoreBridge, type DocxCoreBridge } from './support/docx-core-bridge';

/**
 * The Word-shaped ribbon — Home, Insert, Layout, Review — against the REAL
 * retained core. Each test drives the controls a user would and then reads
 * the saved file back through the core: the claim under test is always
 * "the document on disk is what the ribbon said it did".
 */
let bridge: DocxCoreBridge;

test.beforeEach(async () => {
  bridge = await startDocxCoreBridge('report.docx');
  lastSaved = null;
});
test.afterEach(async () => {
  await bridge.close();
});

async function openReader(page: Page) {
  await bypassOnboarding(page);
  await page.addInitScript(({ url, source, image }) => {
    Object.assign(window, { __DOCX_CORE_BRIDGE__: url, __DOCX_SOURCE__: source, __DOCX_IMAGE__: image });
  }, { url: bridge.url, source: bridge.sourcePath, image: bridge.imagePath });
  await installTauriMock(page, { defaults: {
    ...docxCoreHandlers,
    // The file chooser answers with the bridge's PNG.
    'plugin:dialog|open': () => (window as unknown as { __DOCX_IMAGE__: string }).__DOCX_IMAGE__,
    list_projects: () => [{ id: 'ribbon-project', name: 'Ribbon project', workingDirectory: '/tmp/ribbon-project', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
    workbench_list_sessions: () => [{ id: 'ribbon-doc', projectId: 'ribbon-project', kind: 'word', title: 'Conformance report', sourcePath: (window as unknown as { __DOCX_SOURCE__: string }).__DOCX_SOURCE__,
      importModel: { format: 'docx', summary: 'Retained DOCX', textPreview: '', spreadsheet: null, slides: null, document: { paragraphs: [] } },
      createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-03T00:00:00Z', currentVersionId: 'ribbon-doc:v1',
      versions: [{ id: 'ribbon-doc:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Imported.' }], patches: [], comments: [], links: [], provenance: [], commands: [] }],
  } });
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Ribbon project/i }).click();
  await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
  await page.getByTestId('workbench-home-session').filter({ hasText: 'Conformance report' }).click();
  const reader = page.getByTestId('glass-docx-reader');
  // The real core renders the long fixture first; on the Windows CI runner
  // that alone has taken longer than the default 5s.
  await expect(reader.locator('p[data-docx-editable]').first()).toBeVisible({ timeout: 20_000 });
  return reader;
}

/** Select `[start, end)` of the paragraph reading `text`, or place a caret. */
async function select(page: Page, text: string, start: number, end = start) {
  await page.evaluate(({ text, start, end }) => {
    const node = Array.from(document.querySelectorAll<HTMLElement>('[data-testid="glass-docx-render-root"] p[data-docx-editable]'))
      .find((candidate) => candidate.textContent === text);
    if (!node) throw new Error(`no editable paragraph reads ${text}`);
    const locate = (offset: number) => {
      const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
      let remaining = offset;
      let current = walker.nextNode();
      while (current && remaining > (current.textContent ?? '').length) {
        remaining -= (current.textContent ?? '').length;
        current = walker.nextNode();
      }
      return { node: current!, offset: remaining };
    };
    const range = document.createRange();
    const from = locate(start);
    const to = locate(end);
    range.setStart(from.node, from.offset);
    range.setEnd(to.node, to.offset);
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    document.querySelector<HTMLElement>('[data-testid="glass-docx-render-root"]')!.focus();
  }, { text, start, end });
}

const workingVersion = () => bridge.sourcePath.replace(/\.docx$/, '_v02.docx');
const saved = () => bridge.inspect(workingVersion()).descriptor.paragraphs as unknown as SavedParagraph[];
interface SavedParagraph {
  text: string; style_id: string | null; alignment: string | null; numbering_id: string | null; numbering_level: number | null;
  list_label: { format: string; text: string | null; level: number } | null; part_kind: string;
  runs: {
    text: string; bold: boolean; italic: boolean; hyperlink: string | null; change: { kind: string } | null;
    font_family?: string; font_size_half_points?: number; color?: string; highlight?: string; vertical_align?: string;
  }[];
  layout?: {
    indent?: { left_twips?: number; right_twips?: number; first_line_twips?: number };
    spacing?: { before_twips?: number; after_twips?: number; line?: { kind: string; lines_x100?: number; twips?: number } };
    keep_with_next?: boolean; keep_lines?: boolean; page_break_before?: boolean;
  };
  explicit_page_breaks: number;
}
const paragraph = (text: string) => saved().find((candidate) => candidate.text === text)!;
const applyCount = async (page: Page) => (await getTauriCalls(page)).filter((entry) => ['glass_docx_apply', 'glass_docx_insert_image', 'glass_docx_replace_image', 'glass_docx_set_header_footer_image'].includes(entry.cmd)).length;
const savedHash = () => { try { return bridge.sha(workingVersion()); } catch { return null; } };
let lastSaved: string | null = null;
/** The edit is SAVED: the working version on disk has changed since the
 *  last one. Counting calls would pass on an edit the core refused. */
const settled = async (page: Page, count: number) => {
  await expect.poll(savedHash, { timeout: 15_000 }).not.toBe(lastSaved);
  lastSaved = savedHash();
  expect(await applyCount(page)).toBe(count);
  await expect(page.getByText(/refused|could not/i)).toHaveCount(0);
  // The pages for that save are up, and typing is allowed again.
  await expect(page.locator('[data-testid="glass-docx-render-root"][contenteditable]')).toBeVisible({ timeout: 15_000 });
};

test('Home: bold, a style, alignment and lists land in the saved document', async ({ page }) => {
  const reader = await openReader(page);
  await select(page, 'Bulleted beta', 9, 13);
  const bold = reader.getByTestId('glass-docx-format-bold');
  await expect(bold).toBeEnabled();
  await expect(bold).toHaveAttribute('aria-pressed', 'false');
  await bold.click();
  await settled(page, 1);
  expect(paragraph('Bulleted beta').runs.map((run) => [run.text, run.bold])).toEqual([['Bulleted ', false], ['beta', true]]);
  // The selection came back with the new pages, so the button reads
  // pressed and the keyboard shortcut can carry straight on.
  await expect(bold).toHaveAttribute('aria-pressed', 'true');
  await page.keyboard.press(process.platform === 'darwin' ? 'Meta+i' : 'Control+i');
  await settled(page, 2);
  expect(paragraph('Bulleted beta').runs.find((run) => run.text === 'beta')).toMatchObject({ bold: true, italic: true });

  // Paragraph formatting needs only a caret.
  await select(page, '1.1 Lists', 3);
  await reader.getByTestId('glass-docx-style-gallery').click();
  await page.getByTestId('glass-docx-style-Heading1').click();
  await settled(page, 3);
  expect(paragraph('1.1 Lists').style_id).toBe('Heading1');

  await select(page, '1.1 Lists', 3);
  await reader.getByTestId('glass-docx-align-center').click();
  await settled(page, 4);
  expect(paragraph('1.1 Lists').alignment).toBe('center');
  await expect(reader.getByTestId('glass-docx-align-center')).toHaveAttribute('aria-pressed', 'true');

  await select(page, '1.1 Lists', 3);
  await reader.getByTestId('glass-docx-list-numbered').click();
  await settled(page, 5);
  expect(paragraph('1.1 Lists').list_label).toMatchObject({ format: 'decimal', text: '1.' });
  // Every one of those saves went into the single working version.
  expect((await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_docx_apply').every((entry) => (entry.args as { request: { save: string } }).request.save === 'working_version')).toBe(true);
});

/** Mark the pages that are up; the answer names what is still there: the
 *  pages when an edit was drawn into them, nothing after a full render. */
async function markPages(page: Page, text: string) {
  await page.evaluate((text) => {
    const root = document.querySelector<HTMLElement>('[data-testid="glass-docx-render-root"]')!;
    const paragraphs = Array.from(root.querySelectorAll<HTMLElement>('section.glassdocx p'));
    const target = paragraphs.find((node) => node.textContent === text)!;
    performance.clearMeasures('glasswork:docx:edit');
    Object.assign(window, { __MARKED__: { target, others: paragraphs.filter((node) => node !== target) } });
  }, text);
  return () => page.evaluate(() => {
    const { target, others } = (window as unknown as { __MARKED__: { target: HTMLElement; others: HTMLElement[] } }).__MARKED__;
    const shown = (node: HTMLElement) => document.querySelector('[data-testid="glass-docx-render-root"]')!.contains(node);
    return { target: shown(target), others: others.filter(shown).length === others.length ? 'all' : others.filter(shown).length ? 'some' : 'none' };
  });
}
const editMeasures = (page: Page) => page.evaluate(() => performance.getEntriesByName('glasswork:docx:edit', 'measure').length);

test('Bold then Italic without reselecting redraws that paragraph alone; typing and undo carry on from it', async ({ page }) => {
  test.slow();
  const reader = await openReader(page);
  await select(page, 'Bulleted beta', 9, 13);
  let marked = await markPages(page, 'Bulleted beta');
  await reader.getByTestId('glass-docx-format-bold').click();
  await settled(page, 1);
  expect(await marked()).toEqual({ target: false, others: 'all' });
  await expect.poll(() => editMeasures(page)).toBe(1);
  expect(await page.evaluate(() => getSelection()!.toString())).toBe('beta');

  marked = await markPages(page, 'Bulleted beta');
  await page.keyboard.press('ControlOrMeta+i');
  await settled(page, 2);
  expect(await marked()).toEqual({ target: false, others: 'all' });
  await expect.poll(() => editMeasures(page)).toBe(1);
  expect(await page.evaluate(() => getSelection()!.toString())).toBe('beta');
  expect(paragraph('Bulleted beta').runs.map((run) => [run.text, run.bold, run.italic])).toEqual([['Bulleted ', false, false], ['beta', true, true]]);

  // Typing goes on from the selection, in its format, and is saved.
  const root = page.getByTestId('glass-docx-render-root');
  const caret = () => page.evaluate(() => {
    const range = getSelection()!.getRangeAt(0);
    const node = (range.startContainer instanceof Element ? range.startContainer : range.startContainer.parentElement!).closest('p')!;
    const before = document.createRange();
    before.setStart(node, 0);
    before.setEnd(range.startContainer, range.startOffset);
    return { text: node.textContent, offset: before.toString().length, collapsed: range.collapsed };
  });
  await page.keyboard.press('ArrowRight');
  await page.keyboard.insertText(' two');
  await expect(root.getByText('Bulleted beta two')).toBeVisible();
  expect(await caret()).toEqual({ text: 'Bulleted beta two', offset: 17, collapsed: true });
  await expect.poll(() => { try { return paragraph('Bulleted beta two')?.runs.map((run) => [run.text, run.bold, run.italic]); } catch { return null; } }, { timeout: 15_000 })
    .toEqual([['Bulleted ', false, false], ['beta', true, true], [' two', true, true]]);

  // Undo takes the typing back and leaves the formatting, on the page and on
  // disk; the next ones take Italic, then Bold.
  const item = root.locator('p', { hasText: 'Bulleted beta' });
  const undone = async (text: string, runs: [string, boolean, boolean][]) => {
    await page.keyboard.press('ControlOrMeta+z');
    await expect.poll(() => { try { return paragraph(text)?.runs.map((run) => [run.text, run.bold, run.italic]); } catch { return null; } }, { timeout: 15_000 }).toEqual(runs);
    await expect(item).toHaveText(text);
    await expect(page.locator('[data-testid="glass-docx-render-root"][contenteditable]')).toBeVisible({ timeout: 15_000 });
    await expect(reader.getByTestId('glass-docx-redo')).toBeEnabled({ timeout: 15_000 });
  };
  await undone('Bulleted beta', [['Bulleted ', false, false], ['beta', true, true]]);
  expect((await caret()).text).toBe('Bulleted beta');
  await undone('Bulleted beta', [['Bulleted ', false, false], ['beta', true, false]]);
  await undone('Bulleted beta', [['Bulleted beta', false, false]]);
  await expect(page.getByText(/refused|could not/i)).toHaveCount(0);
});

for (const [why, text, end] of [
  ['holds a footnote mark', 'Footnoted claim.1', 9], ['is in a table', 'Quarter', 7],
] as const) {
  test(`Bold in a paragraph that ${why} is drawn by a full render`, async ({ page }) => {
    const reader = await openReader(page);
    await select(page, text, 0, end);
    const marked = await markPages(page, text);
    await reader.getByTestId('glass-docx-format-bold').click();
    await settled(page, 1);
    expect(await marked()).toEqual({ target: false, others: 'none' });
    await expect.poll(() => editMeasures(page)).toBe(1);
  });
}

test('a ribbon edit that writes another part is drawn by a full render', async ({ page }) => {
  const reader = await openReader(page);
  await select(page, 'Bulleted beta', 13);
  const marked = await markPages(page, 'Bulleted beta');
  await reader.getByTestId('glass-docx-list-numbered').click();
  await settled(page, 1);
  expect(await marked()).toEqual({ target: false, others: 'none' });
});

test('Home: Replace All changes every body match in one saved step, and tracked it records each', async ({ page }) => {
  const reader = await openReader(page);
  await reader.getByTestId('glass-docx-replace').click();
  const popover = page.getByTestId('glass-docx-replace-popover');
  // Before a search, only Replace All is on: Replace changes the result on show.
  await expect(popover.getByTestId('glass-docx-replace-one')).toBeDisabled();
  await popover.getByLabel('Find what').fill('Bulleted');
  await popover.getByLabel('Replace with').fill('Dotted');
  // Enter is Replace, which needs a result on show: it never replaces all.
  await popover.getByLabel('Replace with').press('Enter');
  expect(await applyCount(page)).toBe(0);
  await popover.getByTestId('glass-docx-replace-all').click();
  await settled(page, 1);
  const body = () => saved().filter((candidate) => candidate.part_kind === 'main_document').map((candidate) => candidate.text);
  expect(body().filter((text) => text.startsWith('Dotted'))).toEqual(['Dotted alpha', 'Dotted beta', 'Dotted gamma']);
  expect(body().some((text) => text.includes('Bulleted'))).toBe(false);
  await expect(page.getByText('Replaced 3 of "Bulleted" as e2e-user · verification passed')).toBeVisible();
  const [apply] = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_docx_apply');
  expect((apply.args as { request: { transaction: { edits: unknown[] } } }).request.transaction.edits).toEqual([{
    op: 'replace_all_text', find: 'Bulleted', replace: 'Dotted', match_case: false, whole_word: false, scope: null, max_replacements: null,
  }]);

  // Tracked, and whole words: "Figures" is not "figure". The reviewer's own
  // tracked insertion "the revised figure" is left to review, and the
  // step names it; the deleted "the original figure" is not a match.
  await reader.getByRole('tab', { name: 'Review' }).click();
  await reader.getByTestId('glass-docx-track-changes').click();
  await reader.getByRole('tab', { name: 'Home' }).click();
  await reader.getByTestId('glass-docx-replace').click();
  await popover.getByLabel('Find what').fill('figure');
  await popover.getByLabel('Replace with').fill('chart');
  await popover.getByTestId('glass-docx-replace-whole-word').check();
  await popover.getByTestId('glass-docx-replace-all').click();
  await settled(page, 2);
  await expect(page.getByText('Replaced 1 of "figure"; skipped 1 as e2e-user · verification passed')).toBeVisible();
  const caption = saved().find((candidate) => candidate.text.startsWith('Figurechart'))!;
  expect(caption.runs.map((run) => [run.text, run.change?.kind ?? null])).toEqual([
    ['Figure', 'deleted'], ['chart', 'inserted'], [' 1: ', null], ['quarterly figures', null],
  ]);
  expect(body()).toContain('2. Figures');
});

test('a word typed a moment ago can be made bold without waiting for the autosave', async ({ page }) => {
  const reader = await openReader(page);
  await select(page, 'Bulleted gamma', 14);
  await page.keyboard.type(' fresh');
  await select(page, 'Bulleted gamma fresh', 15, 20);
  await reader.getByTestId('glass-docx-format-bold').click();
  await expect.poll(() => {
    try { return paragraph('Bulleted gamma fresh')?.runs.find((run) => run.text === 'fresh')?.bold ?? false; } catch { return false; }
  }, { timeout: 15_000 }).toBe(true);
});

test('a footnote in a paragraph the typing left alone is written while that typing is unsaved', async ({ page }) => {
  const reader = await openReader(page);
  await select(page, 'Bulleted gamma', 14);
  await page.keyboard.type(' fresh');
  // The caret names this paragraph at the revision before the typing saved.
  await select(page, 'Bulleted beta', 13);
  await reader.getByRole('tab', { name: 'Insert' }).click();
  await reader.getByTestId('glass-docx-insert-footnote').click();
  await page.getByRole('textbox', { name: 'Footnote text' }).fill('Beta follows alpha.');
  await page.getByRole('button', { name: 'Insert footnote' }).click();
  await expect.poll(() => { try { return saved().filter((candidate) => candidate.part_kind === 'footnotes').map((note) => note.text.trim()); } catch { return []; } }, { timeout: 15_000 }).toContain('Beta follows alpha.');
  expect(paragraph('Bulleted gamma fresh')).toBeTruthy();
  const sent = await sentEdits(page);
  // The footnote's anchor was re-read: it carries the revision the typing saved as.
  expect(sent.map((transaction) => transaction.edits.map((edit) => edit.op))).toEqual([['insert_text'], ['insert_note']]);
  await expect(page.getByText(/DOCX edit refused/i)).toHaveCount(0);
});

test('a table inserted while typing is still saving keeps the typing and inserts the table', async ({ page }) => {
  const reader = await openReader(page);
  // The typing's save is held until the table has been asked for, so it is
  // in flight when the ribbon edit starts, however slow the machine.
  let reached!: () => void;
  const inFlight = new Promise<void>((resolve) => { reached = resolve; });
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  await page.route((url) => url.href === `${bridge.url}/glass_docx_apply`, async (route) => {
    reached();
    await held;
    await route.continue();
  }, { times: 1 });
  await select(page, 'Bulleted gamma', 14);
  await page.keyboard.type(' fresh');
  // After a paragraph the typing leaves alone: one it changed is refused by name.
  await select(page, 'Image above is a one-pixel PNG part.', 0);
  await reader.getByRole('tab', { name: 'Insert' }).click();
  await reader.getByTestId('glass-docx-insert-table').click();
  const popover = page.getByRole('dialog').filter({ has: page.getByLabel('Table cells') });
  await popover.getByLabel('Table cells').fill('Metric\tValue\nRevenue\t125');
  await popover.getByRole('button', { name: 'Insert table' }).click();
  await inFlight;
  // A key while the edit waits for the typing is refused, not saved beside it.
  await select(page, 'Numbered one', 12);
  await page.keyboard.type('X');
  await expect(page.getByText('Wait for the edit to finish.')).toBeVisible();
  // The click's render and effects run before the typing's save lands.
  await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  release();
  await expect.poll(() => { try { return bridge.inspect(workingVersion()).descriptor.structure.table_count; } catch { return -1; } }, { timeout: 15_000 }).toBe(2);
  expect(paragraph('Bulleted gamma fresh')).toBeTruthy();
  expect(paragraph('Numbered one')).toBeTruthy();
  expect((await sentEdits(page)).map((transaction) => transaction.edits.map((edit) => edit.op))).toEqual([['insert_text'], ['insert_table']]);
  await expect(page.getByText(/could not be saved/i)).toHaveCount(0);
});

test('Home: a size, a colour, a font, a highlight and superscript land on exactly the selected run', async ({ page }) => {
  const reader = await openReader(page);
  await select(page, 'Bulleted beta', 9, 13);
  // A run with no size of its own shows blank: its size comes from a style.
  await expect(reader.getByTestId('glass-docx-font-size')).toHaveText('');
  await expect(reader.getByTestId('glass-docx-font-size')).toHaveAttribute('aria-label', 'Font size');
  await reader.getByTestId('glass-docx-font-size').click();
  await page.getByTestId('glass-docx-font-size-14').click();
  await settled(page, 1);
  await reader.getByTestId('glass-docx-font-color').click();
  await page.getByTestId('glass-docx-font-color-FF0000').click();
  await settled(page, 2);
  const body = bridge.part(workingVersion(), 'word/document.xml');
  const beta = body.slice(body.lastIndexOf('<w:r>', body.indexOf('>beta</w:t>')), body.indexOf('>beta</w:t>'));
  expect(beta).toContain('<w:sz w:val="28"/>');
  expect(beta).toContain('<w:color w:val="FF0000"/>');
  // The core leaves a value the run does not set out of its JSON.
  expect(paragraph('Bulleted beta').runs.map((run) => [run.text, run.font_size_half_points ?? null, run.color ?? null])).toEqual([['Bulleted ', null, null], ['beta', 28, 'FF0000']]);
  // The selection came back with the new pages, and the ribbon reads it.
  await expect(reader.getByTestId('glass-docx-font-size')).toHaveText('14');
  // A screen reader hears the value, not only the control's name.
  await expect(reader.getByTestId('glass-docx-font-size')).toHaveAttribute('aria-label', 'Font size: 14');
  await expect(reader.getByTestId('glass-docx-font-color')).toHaveAttribute('aria-label', 'Font color: Red');

  // The document's own fonts come first.
  await reader.getByTestId('glass-docx-font').click();
  await expect(page.getByRole('menuitem').first()).toHaveText('Symbol');
  await page.getByTestId('glass-docx-font-Cambria').click();
  await settled(page, 3);
  await reader.getByTestId('glass-docx-highlight').click();
  await page.getByTestId('glass-docx-highlight-yellow').click();
  await settled(page, 4);
  await reader.getByTestId('glass-docx-format-superscript').click();
  await settled(page, 5);
  expect(paragraph('Bulleted beta').runs.find((run) => run.text === 'beta')).toMatchObject({
    font_family: 'Cambria', font_size_half_points: 28, color: 'FF0000', highlight: 'yellow', vertical_align: 'superscript',
  });
  await expect(reader.getByTestId('glass-docx-font')).toHaveText('Cambria');
  await expect(reader.getByTestId('glass-docx-font')).toHaveAttribute('aria-label', 'Font: Cambria');
  await expect(reader.getByTestId('glass-docx-format-superscript')).toHaveAttribute('aria-pressed', 'true');
});

test('the caret shows inherited and explicit fonts without selecting text', async ({ page }) => {
  const reader = await openReader(page);
  await select(page, 'Bulleted beta', 3);
  await expect(reader.getByTestId('glass-docx-font')).not.toHaveText('');
  await expect(reader.getByTestId('glass-docx-font-size')).toHaveText('11');
  await select(page, 'Bulleted beta', 9, 13);
  await reader.getByTestId('glass-docx-font-size').click();
  await page.getByTestId('glass-docx-font-size-14').click();
  await settled(page, 1);
  await select(page, 'Bulleted beta', 11);
  await expect(reader.getByTestId('glass-docx-font-size')).toHaveText('14');
  await select(page, 'Bulleted beta', 3);
  await expect(reader.getByTestId('glass-docx-font-size')).toHaveText('11');
});

// ---- Header & Footer, as Word's: in place on the page -------------------

/** Select `[start, end)` of the header or footer paragraph reading `text`
 *  (its copy on page `pageIndex`, from 0, or else its first copy), or place
 *  a caret there. Such a paragraph is an editing host of its own inside the
 *  read-only header, so it takes the focus. */
async function selectHeaderFooter(page: Page, text: string, start: number, end = start, pageIndex?: number) {
  await page.evaluate(({ text, start, end, pageIndex }) => {
    const root = document.querySelector('[data-testid="glass-docx-render-root"]')!;
    const scope = pageIndex === undefined ? root : root.querySelectorAll('section.glassdocx')[pageIndex];
    const node = Array.from(scope.querySelectorAll<HTMLElement>(':is(header, footer) p[data-docx-editable]'))
      .find((candidate) => candidate.textContent === text);
    if (!node) throw new Error(`no editable header or footer paragraph reads ${text}`);
    const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
    const locate = (offset: number) => {
      walker.currentNode = node;
      let remaining = offset;
      let current = walker.nextNode();
      while (current && remaining > (current.textContent ?? '').length) {
        remaining -= (current.textContent ?? '').length;
        current = walker.nextNode();
      }
      return { node: current!, offset: remaining };
    };
    node.focus();
    const range = document.createRange();
    const from = locate(start);
    const to = locate(end);
    range.setStart(from.node, from.offset);
    range.setEnd(to.node, to.offset);
    window.getSelection()!.removeAllRanges();
    window.getSelection()!.addRange(range);
  }, { text, start, end, pageIndex });
}

/** Double-click a word on the page, as a person would: in its copy on page
 *  `pageIndex` (from 0), or else its first copy. */
async function doubleClickWord(page: Page, region: 'header' | 'footer', word: string, pageIndex?: number) {
  const box = await page.evaluate(({ region, word, pageIndex }) => {
    const root = document.querySelector('[data-testid="glass-docx-render-root"]')!;
    const scope = pageIndex === undefined ? root : root.querySelectorAll('section.glassdocx')[pageIndex];
    const node = Array.from(scope.querySelectorAll<HTMLElement>(`${region} p[data-docx-editable]`))
      .find((candidate) => candidate.textContent?.includes(word));
    node?.scrollIntoView({ block: 'center' });
    const walker = node && document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
    for (let text = walker?.nextNode(); text; text = walker!.nextNode()) {
      const at = (text.textContent ?? '').indexOf(word);
      if (at < 0) continue;
      const range = document.createRange();
      range.setStart(text, at);
      range.setEnd(text, at + word.length);
      const { x, y, width, height } = range.getBoundingClientRect();
      return { x: x + width / 2, y: y + height / 2 };
    }
    throw new Error(`no editable ${region} paragraph shows ${word}`);
  }, { region, word, pageIndex });
  await page.mouse.dblclick(box.x, box.y);
}

const pages = (page: Page) => page.getByTestId('glass-docx-render-root').locator('section.glassdocx');
/** Double-click a page's top or bottom margin, above or below any text. */
async function doubleClickMargin(page: Page, index: number, where: 'top' | 'bottom') {
  const at = pages(page).nth(index);
  // The margin itself in view: a page is taller than the viewport.
  await at.evaluate((element, where) => element.scrollIntoView({ block: where === 'top' ? 'start' : 'end' }), where);
  const height = await at.evaluate((element) => element.getBoundingClientRect().height);
  await at.dblclick({ position: { x: 180, y: where === 'top' ? 20 : height - 20 } });
}
const headerFooterTab = (page: Page) => page.getByTestId('glass-docx-ribbon-tab-headerFooter');
/** Where the caret is: the page region holding the selection's anchor. */
const caretRegion = (page: Page) => page.evaluate(() => {
  const anchor = window.getSelection()?.anchorNode;
  const element = anchor instanceof Element ? anchor : anchor?.parentElement;
  return element?.closest('header') ? 'header' : element?.closest('footer') ? 'footer' : element?.closest('article') ? 'body' : null;
});
/** The part of the paragraph holding the selection's anchor. */
const caretPart = (page: Page) => page.evaluate(() => {
  const anchor = window.getSelection()?.anchorNode;
  const element = anchor instanceof Element ? anchor : anchor?.parentElement;
  return element?.closest<HTMLElement>('p[data-docx-part]')?.dataset.docxPart ?? null;
});
/** The `data-page-number` of the page holding the selection's anchor. */
const caretPage = (page: Page) => page.evaluate(() => {
  const anchor = window.getSelection()?.anchorNode;
  const element = anchor instanceof Element ? anchor : anchor?.parentElement;
  return element?.closest<HTMLElement>('.glass-docx-page')?.dataset.pageNumber ?? null;
});
const savedPart = (kind: string) => saved().filter((entry) => entry.part_kind === kind);
/** What each page draws in its header or footer, lines joined. */
const regionTexts = (page: Page, region: 'header' | 'footer') => pages(page).evaluateAll((sections, region) => sections.map((section) =>
  Array.from(section.querySelectorAll(`${region} p`), (node) => node.textContent ?? '').join('\n')), region);

test('Header & Footer: double-clicking the header edits it in place, with the Home ribbon, until Close', async ({ page }) => {
  const reader = await openReader(page);
  const root = reader.getByTestId('glass-docx-render-root');
  await doubleClickMargin(page, 0, 'top');
  // Word's contextual tab, and no panel over the page.
  await expect(headerFooterTab(page)).toHaveAttribute('aria-selected', 'true');
  await expect(page.locator('[data-radix-popper-content-wrapper]')).toHaveCount(0);
  await expect(root).toHaveAttribute('data-header-footer-editing', '');
  expect(await root.locator('article').first().evaluate((element) => getComputedStyle(element).opacity)).toBe('0.5');
  expect(await caretRegion(page)).toBe('header');

  // Bold, a size, a colour and an alignment act on the header's own part.
  const line = 'GlassDocx corpus — header';
  await selectHeaderFooter(page, line, 0, 9);
  await reader.getByRole('tab', { name: 'Home', exact: true }).click();
  await reader.getByTestId('glass-docx-format-bold').click();
  await settled(page, 1);
  await selectHeaderFooter(page, line, 0, 9);
  await reader.getByTestId('glass-docx-font-size').click();
  await page.getByTestId('glass-docx-font-size-14').click();
  await settled(page, 2);
  await selectHeaderFooter(page, line, 0, 9);
  await reader.getByTestId('glass-docx-font-color').click();
  await page.getByTestId('glass-docx-font-color-FF0000').click();
  await settled(page, 3);
  await selectHeaderFooter(page, line, 3);
  await reader.getByTestId('glass-docx-align-center').click();
  await settled(page, 4);
  const edits = (await sentEdits(page)).map((transaction) => transaction.edits[0] as { op: string; anchor: { part: string } });
  expect(edits.map((edit) => [edit.op, edit.anchor.part])).toEqual([
    ['format_text_range', 'word/header1.xml'], ['format_text_range', 'word/header1.xml'],
    ['format_text_range', 'word/header1.xml'], ['format_paragraph', 'word/header1.xml'],
  ]);
  const [header] = savedPart('header');
  expect(header.alignment).toBe('center');
  expect(header.runs.map((run) => [run.text, run.bold, run.font_size_half_points ?? null, run.color ?? null])).toEqual([
    ['GlassDocx', true, 28, 'FF0000'], [' corpus — header', false, null, null],
  ]);
  expect(bridge.part(workingVersion(), 'word/header1.xml')).toContain('<w:jc w:val="center"/>');
  // Still editing the header once each save's pages are up.
  await expect(headerFooterTab(page)).toBeVisible();

  await headerFooterTab(page).click();
  await reader.getByTestId('glass-docx-close-header-footer').click();
  await expect(headerFooterTab(page)).toHaveCount(0);
  await expect(reader.getByRole('tab', { name: 'Home', exact: true })).toHaveAttribute('aria-selected', 'true');
  await expect(root).not.toHaveAttribute('data-header-footer-editing');
  expect(await caretRegion(page)).toBe('body');
});

test('Header & Footer: Go to Footer moves to the same page\'s footer, and Escape leaves it', async ({ page }) => {
  const reader = await openReader(page);
  const root = reader.getByTestId('glass-docx-render-root');
  await doubleClickMargin(page, 0, 'top');
  await expect(headerFooterTab(page)).toHaveAttribute('aria-selected', 'true');
  const go = reader.getByTestId('glass-docx-goto-header-footer');
  await expect(go).toHaveAccessibleName('Go to Footer');
  await go.click();
  expect(await caretRegion(page)).toBe('footer');
  await expect(go).toHaveAccessibleName('Go to Header');
  await expect(root).toHaveAttribute('data-header-footer-editing', '');
  await page.keyboard.press('Escape');
  await expect(headerFooterTab(page)).toHaveCount(0);
  await expect(root).not.toHaveAttribute('data-header-footer-editing');
  expect(await caretRegion(page)).toBe('body');
  expect(await applyCount(page)).toBe(0);
});

test('Header & Footer: a page with no header gets a blank one to type in, and Insert > Footer one with Page X of Y', async ({ page }) => {
  // Four real save/inspect/render cycles on the long fixture exceed the
  // default 30s on CI. Keep all per-operation assertions and deadlines.
  test.setTimeout(90_000);
  await bridge.close();
  bridge = await startDocxCoreBridge('long.docx');
  const reader = await openReader(page);
  await doubleClickMargin(page, 0, 'top');
  await settled(page, 1);
  expect((await sentEdits(page))[0].edits).toEqual([{ op: 'set_header_footer', kind: 'header', text: '', page_number: false, alignment: null }]);
  const [blank] = bridge.inspect(workingVersion()).sections!;
  expect(blank.headers[0].part).not.toBeNull();
  // The caret is in the new, empty header, on the Header & Footer tab.
  await expect(headerFooterTab(page)).toHaveAttribute('aria-selected', 'true');
  await expect.poll(() => caretRegion(page)).toBe('header');
  await page.keyboard.type('Acme');
  await settled(page, 2);
  expect(savedPart('header').map((entry) => entry.text)).toEqual(['Acme']);
  expect(bridge.part(workingVersion(), blank.headers[0].part!)).toContain('Acme');
  await expect(pages(page).nth(1).locator('header')).toHaveText('Acme', { timeout: 15_000 });

  // From a caret in the body, Insert > Footer goes to that page's footer.
  await select(page, 'Section 1', 3);
  await expect(headerFooterTab(page)).toHaveCount(0);
  await reader.getByRole('tab', { name: 'Insert', exact: true }).click();
  // Page Number waits for a caret in a header or footer.
  await expect(reader.getByTestId('glass-docx-insert-page-number')).toBeDisabled();
  await reader.getByTestId('glass-docx-insert-footer').click();
  await settled(page, 3);
  expect((await sentEdits(page))[2].edits).toEqual([{ op: 'set_header_footer', kind: 'footer', text: '', page_number: false, alignment: null }]);
  await expect.poll(() => caretRegion(page)).toBe('footer');
  await reader.getByTestId('glass-docx-page-number').click();
  await page.getByTestId('glass-docx-page-number-of-pages').click();
  await settled(page, 4);
  const footer = bridge.inspect(workingVersion()).sections![0].footers[0].part!;
  expect((await sentEdits(page))[3].edits).toEqual([expect.objectContaining({
    op: 'insert_field', anchor: expect.objectContaining({ part: footer }), offset: 0, field: { kind: 'page_number', page_count: true },
  })]);
  expect(bridge.part(workingVersion(), footer)).toMatch(/ PAGE [\s\S]* of [\s\S]* NUMPAGES /);
});

test('Header & Footer: Pictures at the start of a header line goes above it, an inch tall at most', async ({ page }) => {
  const reader = await openReader(page);
  await selectHeaderFooter(page, 'GlassDocx corpus — header', 0);
  await headerFooterTab(page).click();
  await reader.getByTestId('glass-docx-insert-image').click();
  const popover = page.getByTestId('glass-docx-insert-image-popover');
  await expect(popover).toContainText('Above the header or footer line the caret is in, at most an inch tall.');
  // Opaque enough to read over the white page it opens on.
  const alpha = await popover.evaluate((element) => Number(getComputedStyle(element).backgroundColor.match(/rgba?\(([^)]+)\)/)![1].split(',')[3] ?? 1));
  expect(alpha).toBeGreaterThanOrEqual(0.9);
  await page.getByTestId('glass-docx-choose-image').click();
  await page.getByRole('button', { name: 'Insert picture' }).click();
  await settled(page, 1);
  const sent = (await getTauriCalls(page)).find((entry) => entry.cmd === 'glass_docx_insert_image')!;
  expect((sent.args as { request: { after: unknown; before: { part: string } } }).request).toMatchObject({ after: null, before: { part: 'word/header1.xml' } });
  const placements = (bridge.inspect(workingVersion()).image_placements ?? []).filter((placement) => placement.anchor.part === 'word/header1.xml');
  expect(placements).toHaveLength(1);
  expect(placements[0].geometry.edit_size_twips!.height_twips).toBeLessThanOrEqual(1440);
  expect(savedPart('header').map((entry) => entry.text)).toEqual(['', 'GlassDocx corpus — header']);
});

test('Header & Footer: Different First Page and Odd & Even Pages turn their switches and keep every part; Page X of Y goes in a footer', async ({ page }) => {
  // Section 1 of 3 has a different first page, and odd and even pages differ.
  await bridge.close();
  bridge = await startDocxCoreBridge('sections.docx');
  const parts = () => bridge.inspect(workingVersion()).sections!;
  const reader = await openReader(page);
  await doubleClickMargin(page, 0, 'top');
  expect(await caretRegion(page)).toBe('header');
  const firstPage = reader.getByTestId('glass-docx-different-first-page');
  const oddEven = reader.getByTestId('glass-docx-different-odd-even');
  await expect(firstPage).toBeChecked();
  await expect(oddEven).toBeChecked();

  await firstPage.click();
  await settled(page, 1);
  expect((await sentEdits(page))[0].edits).toEqual([{ op: 'set_header_footer_options', section: 0, different_first_page: false }]);
  expect(parts()[0]).toMatchObject({ title_page: false, headers: [expect.anything(), { variant: 'first', part: 'word/header2.xml', shown: false }, expect.anything()] });
  expect(bridge.part(workingVersion(), 'word/header2.xml')).toContain('First-page header');
  // Page 1 shows the default header now, and the caret is in it.
  await expect(pages(page).first().locator('header')).toHaveText('Default header');
  await expect(firstPage).not.toBeChecked();
  await firstPage.click();
  await settled(page, 2);
  expect(parts()[0].title_page).toBe(true);
  await expect(pages(page).first().locator('header')).toHaveText('First-page header');
  await expect(firstPage).toBeChecked();

  await oddEven.click();
  await settled(page, 3);
  expect((await sentEdits(page))[2].edits).toEqual([{ op: 'set_header_footer_options', different_odd_even: false }]);
  expect(parts()[0].headers[2]).toMatchObject({ variant: 'even', part: 'word/header3.xml', shown: false });
  await expect(pages(page).nth(1).locator('header')).toHaveText('Default header');
  await expect(oddEven).not.toBeChecked();
  await oddEven.click();
  await settled(page, 4);
  expect(parts()[0].headers[2].shown).toBe(true);
  await expect(pages(page).nth(1).locator('header')).toHaveText('Even-page header');

  // Section 3's own footer: Page X of Y at the caret, in that part.
  const footers = bridge.inspect(workingVersion()).descriptor.structure.footer_count;
  await selectHeaderFooter(page, 'Section three footer', 20);
  await headerFooterTab(page).click();
  await reader.getByTestId('glass-docx-page-number').click();
  await page.getByTestId('glass-docx-page-number-of-pages').click();
  await settled(page, 5);
  expect((await sentEdits(page))[4].edits).toEqual([expect.objectContaining({
    op: 'insert_field', anchor: expect.objectContaining({ part: 'word/footer1.xml' }), offset: 20, field: { kind: 'page_number', page_count: true },
  })]);
  expect(bridge.part(workingVersion(), 'word/footer1.xml')).toMatch(/Section three footer[\s\S]* PAGE [\s\S]* of [\s\S]* NUMPAGES /);
  expect(bridge.inspect(workingVersion()).descriptor.structure.footer_count).toBe(footers);
});

test('Header & Footer: a double-click on a later line keeps its native selection; a footer table takes formatting, not a picture', async ({ page }) => {
  // A logo paragraph, then the company's name; a footer line, then a table.
  await bridge.close();
  bridge = await startDocxCoreBridge('letterhead.docx');
  const reader = await openReader(page);
  await doubleClickWord(page, 'header', 'Holdings');
  expect(await page.evaluate(() => window.getSelection()?.toString())).toBe('Holdings');
  await expect(headerFooterTab(page)).toHaveAttribute('aria-selected', 'true');
  await page.keyboard.type('Group');
  await settled(page, 1);
  expect(savedPart('header').map((entry) => entry.text)).toEqual(['', 'Acme Group']);

  await doubleClickWord(page, 'footer', 'Street');
  expect(await page.evaluate(() => window.getSelection()?.toString())).toBe('Street');
  await expect(headerFooterTab(page)).toHaveAttribute('aria-selected', 'true');
  // A footer table cell is not a line a picture goes beside.
  await expect(reader.getByTestId('glass-docx-insert-image')).toBeDisabled();
  await expect(reader.getByTestId('glass-docx-insert-image')).toHaveAttribute('title', 'Pictures go beside a header or footer line, not in its table or text box');
  await reader.getByRole('tab', { name: 'Home', exact: true }).click();
  await reader.getByTestId('glass-docx-format-bold').click();
  await settled(page, 2);
  expect(savedPart('footer').find((entry) => entry.text === '1 Main Street, Springfield')!.runs.map((run) => [run.text, run.bold]))
    .toEqual([['1 Main ', false], ['Street', true], [', Springfield', false]]);
});

test('Header & Footer: a margin whose page names no section says so and saves nothing', async ({ page }) => {
  await bridge.close();
  bridge = await startDocxCoreBridge('sections.docx');
  const originalHash = bridge.sha(bridge.sourcePath);
  const reader = await openReader(page);
  const laterPage = pages(page).nth(3);
  await expect(laterPage).toContainText('Section two: A4 landscape');
  await laterPage.evaluate((element) => {
    // Empty/image-only paragraphs intentionally have no text anchors. Model
    // that rendered state on this existing multi-section fixture, without
    // changing the retained package or adding a test document writer.
    element.querySelectorAll('article p[data-docx-ordinal]').forEach((paragraph) => paragraph.removeAttribute('data-docx-ordinal'));
    const rect = element.getBoundingClientRect();
    element.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, clientX: rect.left + 100, clientY: rect.bottom - 10 }));
  });
  await expect(page.getByText('This page’s section could not be identified. Click in this page’s body text, then use Insert > Header or Footer.', { exact: true })).toBeVisible();
  await expect(headerFooterTab(page)).toHaveCount(0);
  await expect(reader.getByTestId('glass-docx-render-root')).not.toHaveAttribute('data-header-footer-editing');
  expect(await applyCount(page)).toBe(0);
  expect(bridge.sha(bridge.sourcePath)).toBe(originalHash);
  expect(savedHash()).toBeNull();
});

test('Header & Footer: with Track changes on, a new first-page header and an option save untracked and say so', async ({ page }) => {
  const reader = await openReader(page);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await reader.getByTestId('glass-docx-track-changes').click();
  await doubleClickMargin(page, 0, 'top');
  const firstPage = reader.getByTestId('glass-docx-different-first-page');
  // Page 1 has no first-page header: one save turns the option on and
  // creates it, and the caret goes in.
  await firstPage.click();
  await settled(page, 1);
  expect((await sentEdits(page))[0]).toMatchObject({ track_changes: true, edits: [{ op: 'set_header_footer', kind: 'header', text: '', variant: 'first' }] });
  await expect(page.getByText(/the header was changed directly; header and footer changes are not recorded as tracked changes/)).toBeVisible();
  const [section] = bridge.inspect(workingVersion()).sections!;
  expect(section.title_page).toBe(true);
  expect(section.headers[1].part).not.toBeNull();
  await expect.poll(() => caretPart(page)).toBe(section.headers[1].part);
  await expect(firstPage).toBeChecked();
  // Turned off, only the switch changes.
  await firstPage.click();
  await settled(page, 2);
  expect((await sentEdits(page))[1]).toMatchObject({ track_changes: true, edits: [{ op: 'set_header_footer_options', different_first_page: false }] });
  await expect(page.getByText(/header and footer options were changed directly; they are not recorded as tracked changes/)).toBeVisible();
});

test('Header & Footer: entered from a later section\'s page that draws no copy of the header it links to, the tab acts on that section, though the caret is in an earlier page\'s copy', async ({ page }) => {
  // Section 3 links to section 1's default header, which the renderer draws
  // on page 3 only (it draws no linked header), and has a footer of its own.
  await bridge.close();
  bridge = await startDocxCoreBridge('sections.docx');
  const reader = await openReader(page);
  const last = (await pages(page).count()) - 1;
  await expect(pages(page).nth(last)).toContainText('Section three');
  await doubleClickMargin(page, last, 'top');
  await expect(headerFooterTab(page)).toHaveAttribute('aria-selected', 'true');
  await expect.poll(() => caretPart(page)).toBe('word/header1.xml');
  expect(await caretPage(page)).toBe('3');
  // Section 3 has no different first page, whatever section 1 has.
  const firstPage = reader.getByTestId('glass-docx-different-first-page');
  await expect(firstPage).not.toBeChecked();
  // Its own footer, on its own page, not a new blank one for section 1.
  await reader.getByTestId('glass-docx-goto-header-footer').click();
  await expect.poll(() => caretPart(page)).toBe('word/footer1.xml');
  expect(await caretPage(page)).toBe(String(last + 1));
  expect(await applyCount(page)).toBe(0);
  // No section has a first-page footer: one save turns section 3's option
  // on and creates its own, and the caret goes in on its first page.
  await firstPage.click();
  await settled(page, 1);
  expect((await sentEdits(page))[0].edits).toEqual([{ op: 'set_header_footer', kind: 'footer', text: '', page_number: false, alignment: null, variant: 'first', section: 2 }]);
  const sections = bridge.inspect(workingVersion()).sections!;
  expect(sections.map((section) => section.title_page)).toEqual([true, false, true]);
  expect(sections[2].footers[1].part).not.toBeNull();
  await expect.poll(() => caretPart(page)).toBe(sections[2].footers[1].part);
  expect(await caretPage(page)).toBe(String(last + 1));
});

// running-header.docx: one default header and footer, drawn on three pages.
test('Header & Footer: entered on page 3, typing, Go to Footer and Bold from page 2 each stay on the page they were done on', async ({ page }) => {
  await bridge.close();
  bridge = await startDocxCoreBridge('running-header.docx');
  const reader = await openReader(page);
  const root = reader.getByTestId('glass-docx-render-root');
  await doubleClickMargin(page, 2, 'top');
  await expect(headerFooterTab(page)).toHaveAttribute('aria-selected', 'true');
  await expect.poll(() => caretPart(page)).toBe('word/header1.xml');
  expect(await caretPage(page)).toBe('3');
  await expect(pages(page).nth(2).locator('header p')).toBeInViewport();
  await page.keyboard.type(' x');
  await settled(page, 1);
  expect(savedPart('header').map((entry) => entry.text)).toEqual(['Running header x']);
  await expect.poll(() => regionTexts(page, 'header'), { timeout: 15_000 }).toEqual(Array(3).fill('Running header x'));
  await expect.poll(() => caretPage(page)).toBe('3');
  // The same page's footer.
  await reader.getByTestId('glass-docx-goto-header-footer').click();
  await expect.poll(() => caretPart(page)).toBe('word/footer1.xml');
  expect(await caretPage(page)).toBe('3');
  expect(await applyCount(page)).toBe(1);
  // Bold from page 2's copy acts on the part every page draws, and the
  // selection comes back on page 2 once the pages are laid out again.
  await selectHeaderFooter(page, 'Running header x', 0, 7, 1);
  await reader.getByRole('tab', { name: 'Home', exact: true }).click();
  await reader.getByTestId('glass-docx-format-bold').click();
  await settled(page, 2);
  expect((await sentEdits(page))[1].edits).toEqual([expect.objectContaining({ op: 'format_text_range', anchor: expect.objectContaining({ part: 'word/header1.xml' }) })]);
  expect(savedPart('header')[0].runs.map((run) => [run.text, run.bold])).toEqual([['Running', true], [' header', false], [' x', false]]);
  // Every page's copy draws it once the pages are laid out again.
  const boldCopies = () => root.locator('header p').evaluateAll((nodes) => nodes.filter((node) => Array.from(node.querySelectorAll('span'))
    .some((span) => span.textContent === 'Running' && Number(getComputedStyle(span).fontWeight) >= 700)).length);
  await expect.poll(boldCopies, { timeout: 15_000 }).toBe(3);
  await expect.poll(() => caretPage(page)).toBe('2');
  expect(await page.evaluate(() => window.getSelection()?.toString())).toBe('Running');
  await expect(root).toHaveAttribute('data-header-footer-editing', '');
});

// Word's Different First Page, from a document with none: page 1 gets a
// blank header and footer of its own, and the other pages keep theirs.
test('Header & Footer: Different First Page gives page 1 a blank header and footer to type in, pages 2 and 3 keep theirs, and off brings them back to page 1', async ({ page }) => {
  await bridge.close();
  bridge = await startDocxCoreBridge('running-header.docx');
  const sections = () => bridge.inspect(workingVersion()).sections!;
  const header = bridge.part(bridge.sourcePath, 'word/header1.xml');
  const reader = await openReader(page);
  await doubleClickMargin(page, 0, 'top');
  const firstPage = reader.getByTestId('glass-docx-different-first-page');
  await expect(firstPage).not.toBeChecked();

  // On: one save turns it on and creates page 1's blank header, and the
  // caret goes in; page 1's footer draws blank too.
  await firstPage.click();
  await settled(page, 1);
  expect((await sentEdits(page))[0].edits).toEqual([{ op: 'set_header_footer', kind: 'header', text: '', page_number: false, alignment: null, variant: 'first' }]);
  const cover = sections()[0].headers[1].part!;
  expect(sections()[0]).toMatchObject({ title_page: true, headers: [expect.anything(), { variant: 'first', shown: true, part: cover }, expect.anything()] });
  expect(cover).not.toBe('word/header1.xml');
  await expect.poll(() => regionTexts(page, 'header'), { timeout: 15_000 }).toEqual(['', 'Running header', 'Running header']);
  expect(await regionTexts(page, 'footer')).toEqual(['', 'Running footer', 'Running footer']);
  await expect(pages(page).first().locator('footer p')).toHaveCount(0);
  await expect(firstPage).toBeChecked();
  await expect.poll(() => caretPart(page)).toBe(cover);
  expect(await caretPage(page)).toBe('1');
  // Page 1's top margin goes to that header, saving nothing, never to the
  // default one; typing there leaves the default header's part untouched.
  await doubleClickMargin(page, 0, 'top');
  await expect.poll(() => caretPart(page)).toBe(cover);
  expect(await applyCount(page)).toBe(1);
  await page.keyboard.type('Cover header');
  await settled(page, 2);
  expect(bridge.part(workingVersion(), cover)).toContain('Cover header');
  expect(bridge.part(workingVersion(), 'word/header1.xml')).toBe(header);

  // Go to Footer creates page 1's own footer.
  await reader.getByTestId('glass-docx-goto-header-footer').click();
  await settled(page, 3);
  expect((await sentEdits(page))[2].edits).toEqual([{ op: 'set_header_footer', kind: 'footer', text: '', page_number: false, alignment: null, variant: 'first' }]);
  const coverFooter = sections()[0].footers[1].part!;
  await expect.poll(() => caretPart(page)).toBe(coverFooter);
  expect(await caretPage(page)).toBe('1');
  await page.keyboard.type('Cover footer');
  await settled(page, 4);
  await expect.poll(() => regionTexts(page, 'footer'), { timeout: 15_000 }).toEqual(['Cover footer', 'Running footer', 'Running footer']);

  // Pages 2 and 3 type into the default parts; page 1 keeps its own.
  await doubleClickMargin(page, 2, 'top');
  await expect.poll(() => caretPart(page)).toBe('word/header1.xml');
  expect(await caretPage(page)).toBe('3');
  await page.keyboard.type(' v2');
  await settled(page, 5);
  await expect.poll(() => regionTexts(page, 'header'), { timeout: 15_000 }).toEqual(['Cover header', 'Running header v2', 'Running header v2']);
  await doubleClickMargin(page, 1, 'bottom');
  await expect.poll(() => caretPart(page)).toBe('word/footer1.xml');
  expect(await caretPage(page)).toBe('2');
  await page.keyboard.type(' v2');
  await settled(page, 6);
  await expect.poll(() => regionTexts(page, 'footer'), { timeout: 15_000 }).toEqual(['Cover footer', 'Running footer v2', 'Running footer v2']);

  // Off: page 1 shows the default parts again; its own are kept.
  await expect(firstPage).toBeChecked();
  await firstPage.click();
  await settled(page, 7);
  expect((await sentEdits(page))[6].edits).toEqual([{ op: 'set_header_footer_options', different_first_page: false }]);
  expect(sections()[0].headers[1]).toMatchObject({ shown: false, part: cover });
  expect(sections()[0].footers[1]).toMatchObject({ shown: false, part: coverFooter });
  await expect.poll(() => regionTexts(page, 'header'), { timeout: 15_000 }).toEqual(Array(3).fill('Running header v2'));
  expect(await regionTexts(page, 'footer')).toEqual(Array(3).fill('Running footer v2'));
  // On again: the kept parts come back, and no part is created.
  await firstPage.click();
  await settled(page, 8);
  expect((await sentEdits(page))[7].edits).toEqual([{ op: 'set_header_footer_options', different_first_page: true }]);
  await expect.poll(() => regionTexts(page, 'header'), { timeout: 15_000 }).toEqual(['Cover header', 'Running header v2', 'Running header v2']);
  expect(await regionTexts(page, 'footer')).toEqual(['Cover footer', 'Running footer v2', 'Running footer v2']);
});

// A page number is a field: the renderer draws its stored result, the same
// on every page, and the paragraph holding it is read-only on every copy.
test('Header & Footer: a page number put in from page 3 reaches every page, its line is read-only on each, and page 3 types on in its header', async ({ page }) => {
  await bridge.close();
  bridge = await startDocxCoreBridge('running-header.docx');
  const reader = await openReader(page);
  const root = reader.getByTestId('glass-docx-render-root');
  // The final footer cannot scroll past the floating conversation.
  await page.getByRole('button', { name: 'Minimize conversation' }).click();
  await expect(page.getByTestId('workmate-chat-dock')).toBeHidden();
  await doubleClickMargin(page, 2, 'bottom');
  await expect.poll(() => caretPart(page)).toBe('word/footer1.xml');
  expect(await caretPage(page)).toBe('3');
  await reader.getByTestId('glass-docx-page-number').click();
  await page.getByTestId('glass-docx-page-number-plain').click();
  await settled(page, 1);
  expect((await sentEdits(page))[0].edits).toEqual([expect.objectContaining({
    op: 'insert_field', anchor: expect.objectContaining({ part: 'word/footer1.xml' }), offset: 14, field: { kind: 'page_number' },
  })]);
  expect(bridge.part(workingVersion(), 'word/footer1.xml')).toMatch(/Running footer[\s\S]* PAGE /);
  // Every copy draws the same stored result, and none takes typing.
  const footers = root.locator('footer p[data-docx-ordinal]');
  await expect(footers).toHaveCount(3);
  await expect.poll(async () => new Set(await footers.allTextContents()).size, { timeout: 15_000 }).toBe(1);
  expect((await footers.first().textContent())!.startsWith('Running footer')).toBe(true);
  for (const copy of await footers.all()) await expect(copy).not.toHaveAttribute('data-docx-editable');
  await expect.poll(() => caretPage(page)).toBe('3');
  await page.keyboard.type('x');
  await expect(page.locator('[data-sonner-toast]', { hasText: 'does not show as text, such as a field' })).toBeVisible();
  // The header on the same page still types, into its own part.
  await reader.getByTestId('glass-docx-goto-header-footer').click();
  await expect.poll(() => caretPart(page)).toBe('word/header1.xml');
  expect(await caretPage(page)).toBe('3');
  await page.keyboard.type(' x');
  await settled(page, 2);
  expect(savedPart('header').map((entry) => entry.text)).toEqual(['Running header x']);
  expect(bridge.part(workingVersion(), 'word/footer1.xml')).toMatch(/ PAGE /);
});

test('Header & Footer: Remove Footer clears a page-number footer the page cannot type in, to a line that takes typing and a page number again', async ({ page }) => {
  const reader = await openReader(page);
  const footer = 'word/footer1.xml';
  expect(bridge.part(bridge.sourcePath, footer)).toContain('PAGE');
  await doubleClickMargin(page, 0, 'bottom');
  await expect(headerFooterTab(page)).toHaveAttribute('aria-selected', 'true');
  const remove = reader.getByTestId('glass-docx-remove-header-footer');
  await expect(remove).toHaveAccessibleName('Remove Footer');
  await remove.click();
  await settled(page, 1);
  expect((await sentEdits(page))[0].edits).toEqual([{ op: 'set_header_footer', kind: 'footer', text: '', page_number: false, alignment: null }]);
  expect(savedPart('footer').map((entry) => entry.text)).toEqual(['']);
  expect(bridge.part(workingVersion(), footer)).not.toContain('PAGE');
  // Still editing the footer, in its one empty line.
  await expect(headerFooterTab(page)).toHaveAttribute('aria-selected', 'true');
  await expect.poll(() => caretPart(page)).toBe(footer);
  await page.keyboard.type('Confidential ');
  await settled(page, 2);
  expect(savedPart('footer').map((entry) => entry.text)).toEqual(['Confidential ']);
  await reader.getByTestId('glass-docx-page-number').click();
  await page.getByTestId('glass-docx-page-number-plain').click();
  await settled(page, 3);
  expect((await sentEdits(page))[2].edits).toEqual([expect.objectContaining({
    op: 'insert_field', anchor: expect.objectContaining({ part: footer }), offset: 13, field: { kind: 'page_number' },
  })]);
  expect(bridge.part(workingVersion(), footer)).toMatch(/Confidential [\s\S]* PAGE /);
});

test('Header & Footer: a double-click on a word while editing the header keeps the tab the user chose', async ({ page }) => {
  const reader = await openReader(page);
  const home = reader.getByRole('tab', { name: 'Home', exact: true });
  await doubleClickMargin(page, 0, 'top');
  await expect(headerFooterTab(page)).toHaveAttribute('aria-selected', 'true');
  await home.click();
  await doubleClickWord(page, 'header', 'corpus');
  // On Windows a double-click also takes the space after the word, as Word
  // does there; Bold then covers exactly what was selected.
  const selected = await page.evaluate(() => window.getSelection()?.toString() ?? '');
  expect(['corpus', 'corpus ']).toContain(selected);
  await expect(home).toHaveAttribute('aria-selected', 'true');
  await reader.getByTestId('glass-docx-format-bold').click();
  await settled(page, 1);
  const rest = ' — header'.slice(selected.length - 'corpus'.length);
  expect(savedPart('header')[0].runs.map((run) => [run.text, run.bold]))
    .toEqual([['GlassDocx ', false], [selected, true], [rest, false]]);
});

test('Home: Align center over a selection across a page break leaves the footer and header between them alone', async ({ page }) => {
  const reader = await openReader(page);
  // Each page draws its header, body and footer in that order, so the range
  // passes over page 1's footer and page 2's header.
  await page.evaluate(() => {
    const root = document.querySelector<HTMLElement>('[data-testid="glass-docx-render-root"]')!;
    const drawn = root.querySelectorAll('section.glassdocx');
    const from = Array.from(drawn[0].querySelectorAll<HTMLElement>('article p[data-docx-editable]')).at(-1)!;
    const to = drawn[1].querySelector<HTMLElement>('article p[data-docx-editable]')!;
    const range = document.createRange();
    range.setStart(from, 0);
    range.setEnd(to, to.childNodes.length);
    window.getSelection()!.removeAllRanges();
    window.getSelection()!.addRange(range);
    root.focus();
  });
  await reader.getByTestId('glass-docx-align-center').click();
  await settled(page, 1);
  const named = JSON.stringify((await sentEdits(page))[0].edits).match(/"part":"[^"]+"/g) ?? [];
  expect(named.length).toBeGreaterThanOrEqual(2);
  expect(new Set(named)).toEqual(new Set(['"part":"word/document.xml"']));
  for (const part of ['word/header1.xml', 'word/footer1.xml']) {
    expect(bridge.part(workingVersion(), part)).toBe(bridge.part(bridge.sourcePath, part));
  }
});

test('Home: line spacing and indent steps, and Layout: paragraph settings, land on the caret paragraph', async ({ page }) => {
  const reader = await openReader(page);
  const text = 'Image above is a one-pixel PNG part.';
  await select(page, text, 5);
  await expect(reader.getByTestId('glass-docx-indent-decrease')).toBeDisabled();
  await reader.getByTestId('glass-docx-line-spacing').click();
  await page.getByTestId('glass-docx-line-spacing-150').click();
  await settled(page, 1);
  const body = bridge.part(workingVersion(), 'word/document.xml');
  const own = body.slice(body.lastIndexOf('<w:p>', body.indexOf(text)), body.indexOf(text));
  expect(own).toContain('<w:spacing w:line="360" w:lineRule="auto"/>');
  expect(paragraph(text).layout).toEqual({ spacing: { line: { kind: 'multiple', lines_x100: 150 } } });
  await expect(reader.getByTestId('glass-docx-line-spacing')).toHaveAttribute('aria-label', 'Line spacing: 1.5');

  await select(page, text, 5);
  await reader.getByTestId('glass-docx-indent-increase').click();
  await settled(page, 2);
  await select(page, text, 5);
  await reader.getByTestId('glass-docx-indent-increase').click();
  await settled(page, 3);
  expect(paragraph(text).layout?.indent).toEqual({ left_twips: 1440 });
  await select(page, text, 5);
  await reader.getByTestId('glass-docx-indent-decrease').click();
  await settled(page, 4);
  expect(paragraph(text).layout?.indent).toEqual({ left_twips: 720 });

  // Word's Paragraph dialog, in brief: only what is changed is written.
  await select(page, text, 5);
  await reader.getByRole('tab', { name: 'Layout' }).click();
  await reader.getByTestId('glass-docx-paragraph-settings').click();
  const form = page.getByTestId('glass-docx-paragraph-settings-popover');
  await expect(form.getByTestId('glass-docx-paragraph-left')).toHaveValue('0.5');
  await expect(form.getByTestId('glass-docx-paragraph-before')).toHaveValue('');
  await form.getByTestId('glass-docx-paragraph-before').fill('12');
  await form.getByTestId('glass-docx-paragraph-after').fill('6');
  await form.getByTestId('glass-docx-paragraph-special').click();
  await page.getByRole('option', { name: 'Hanging' }).click();
  await form.getByTestId('glass-docx-paragraph-by').fill('0.25');
  await form.getByTestId('glass-docx-paragraph-keepWithNext').check();
  await form.getByTestId('glass-docx-paragraph-pageBreakBefore').check();
  // A setting the paragraph does not set itself opens mixed, and two
  // clicks (on, then off) send an explicit off.
  const keepLines = form.getByTestId('glass-docx-paragraph-keepLines');
  expect(await keepLines.evaluate((box: HTMLInputElement) => box.indeterminate)).toBe(true);
  await keepLines.click();
  await keepLines.click();
  expect(await keepLines.evaluate((box: HTMLInputElement) => box.indeterminate)).toBe(false);
  await form.getByRole('button', { name: 'Apply' }).click();
  await settled(page, 5);
  expect(paragraph(text).layout).toEqual({
    indent: { left_twips: 720, first_line_twips: -360 },
    spacing: { before_twips: 240, after_twips: 120, line: { kind: 'multiple', lines_x100: 150 } },
    keep_with_next: true, keep_lines: false, page_break_before: true,
  });
  expect(paragraph(text).text).toBe(text);
});

test('Home: Bullets starts a nine-level list whose items Increase Indent, Tab and Shift+Tab move a level', async ({ page }) => {
  const reader = await openReader(page);
  const text = 'Image above is a one-pixel PNG part.';
  const level = () => [paragraph(text).numbering_level, paragraph(text).list_label?.text];
  // Tab's save keeps typing on, so `settled` returns before its pages are
  // laid out again; a key pressed while they are swapped in can be lost.
  // The level is drawn only on the new pages.
  const drawn = (listLevel: number) => expect(reader.locator('[data-testid="glass-docx-render-root"][contenteditable] p[data-docx-editable]', { hasText: text }))
    .toHaveClass(new RegExp(`-num-\\S+-${listLevel}(\\s|$)`), { timeout: 15_000 });
  await select(page, text, 5);
  await reader.getByTestId('glass-docx-list-bullet').click();
  await settled(page, 1);
  expect(level()).toEqual([0, '•']);
  // A list the ribbon starts defines all nine levels.
  const numbering = bridge.part(workingVersion(), 'word/numbering.xml');
  const definition = numbering.slice(numbering.lastIndexOf('<w:abstractNum '));
  expect(definition.slice(0, definition.indexOf('</w:abstractNum>')).match(/<w:lvl /g)).toHaveLength(9);

  await select(page, text, 5);
  await expect(reader.getByTestId('glass-docx-indent-increase')).toHaveAttribute('title', /moves a list item a level/);
  await reader.getByTestId('glass-docx-indent-increase').click();
  await settled(page, 2);
  expect(level()).toEqual([1, 'o']);
  expect(paragraph(text).layout?.indent).toBeUndefined();

  // Tab at the item's start, once the caret is placed in the page.
  await select(page, text, 1);
  await page.keyboard.press('ArrowLeft');
  await page.keyboard.press('Tab');
  await settled(page, 3);
  expect(level()).toEqual([2, '\u25aa']);
  await drawn(2);
  await select(page, text, 1);
  await page.keyboard.press('ArrowLeft');
  await page.keyboard.press('Shift+Tab');
  await settled(page, 4);
  expect(level()).toEqual([1, 'o']);
  await drawn(1);
  await select(page, text, 5);
  await reader.getByTestId('glass-docx-indent-decrease').click();
  await settled(page, 5);
  expect(level()).toEqual([0, '•']);
  expect(paragraph(text).text).toBe(text);

  // report.docx's own bullets are a one-level list: the core refuses a
  // level it does not define, by name, and nothing is saved.
  await select(page, 'Bulleted beta', 3);
  await reader.getByTestId('glass-docx-indent-increase').click();
  await expect(page.getByText(/list 1 does not define list_level 1/).first()).toBeVisible();
  expect(await applyCount(page)).toBe(6);
  expect(savedHash()).toBe(lastSaved);
  expect(paragraph('Bulleted beta').numbering_level).toBe(0);
});

/** Holds the next call to the core bridge's `command` until `release`.
 *  The route is never let go: a page's last route expiring switches request
 *  interception off, which lets every other held request through. */
async function holdNext(page: Page, command: string) {
  let reached!: () => void;
  const held = new Promise<void>((resolve) => { reached = resolve; });
  let release!: () => void;
  const released = new Promise<void>((resolve) => { release = resolve; });
  let taken = false;
  await page.route((url) => url.href === `${bridge.url}/${command}`, async (route) => {
    if (taken) return route.continue();
    taken = true;
    reached();
    await released;
    await route.continue();
  });
  return { held, release };
}

test('Shift+Tab saved while Tab\'s pages are being laid out again is not taken for a change outside GlassWork', async ({ page }) => {
  const reader = await openReader(page);
  const text = 'Image above is a one-pixel PNG part.';
  const level = () => [paragraph(text).numbering_level, paragraph(text).list_label?.text];
  await select(page, text, 5);
  await reader.getByTestId('glass-docx-list-bullet').click();
  await settled(page, 1);
  // Every failure toast, however briefly it shows; and the pages up now
  // marked, so the ones laid out again can be told apart.
  await page.evaluate(() => {
    const win = window as unknown as { __FAILURES__: string[] };
    win.__FAILURES__ = [];
    new MutationObserver((records) => {
      for (const node of records.flatMap((record) => [...record.addedNodes])) {
        if (!(node instanceof HTMLElement)) continue;
        const toasts = [...(node.matches('[data-sonner-toast]') ? [node] : []), ...node.querySelectorAll('[data-sonner-toast]')];
        win.__FAILURES__.push(...toasts.map((toast) => toast.textContent ?? '').filter((text) => /refused|could not/i.test(text)));
      }
    }).observe(document.body, { childList: true, subtree: true });
    document.querySelector<HTMLElement>('[data-testid="glass-docx-render-root"]')!.dataset.typedPage = 'true';
  });

  // Tab's save asks for the pages to be laid out again; that read of the
  // file is held.
  const read = await holdNext(page, 'glass_docx_read_source');
  await select(page, text, 1);
  await page.keyboard.press('ArrowLeft');
  await page.keyboard.press('Tab');
  await read.held;
  expect(level()).toEqual([1, 'o']);

  // Shift+Tab saves over that file. Its reopen is held, so the read comes
  // back before the reader has heard that its own save moved the file on.
  const reopen = await holdNext(page, 'glass_docx_open');
  await select(page, text, 1);
  await page.keyboard.press('ArrowLeft');
  await page.keyboard.press('Shift+Tab');
  await reopen.held;
  expect(level()).toEqual([0, '•']);
  const answered = page.waitForResponse((response) => response.url() === `${bridge.url}/glass_docx_read_source`);
  read.release();
  await answered;
  reopen.release();

  // The newer save lays the pages out again itself, and nothing blamed the
  // file changing outside GlassWork.
  await expect(page.locator('[data-testid="glass-docx-render-root"]:not([data-typed-page])').locator('p[data-docx-editable]', { hasText: text })).toBeVisible({ timeout: 15_000 });
  expect(await page.evaluate(() => (window as unknown as { __FAILURES__: string[] }).__FAILURES__)).toEqual([]);
  expect(await applyCount(page)).toBe(3);
});

/** Stops the page in the task that swaps re-rendered pages in, until
 *  `release`: a key pressed meanwhile waits, as one pressed during a long
 *  layout does, and reaches the page only once that task has finished —
 *  and before the next frame, as it can: no animation frame runs until the
 *  key has. */
async function holdSwap(page: Page) {
  let reached!: () => void;
  const held = new Promise<void>((resolve) => { reached = resolve; });
  let release!: () => void;
  const released = new Promise<void>((resolve) => { release = resolve; });
  await page.route('**/__glass-docx-hold-swap', async (route) => {
    reached();
    await released;
    await route.fulfill({ status: 204 });
  });
  await page.evaluate(() => {
    // The new pages land in the hidden host just before the swap, in the
    // same task.
    const staging = document.querySelector('[data-testid="document-page-viewport"] .glass-docx-staging')!;
    const observer = new MutationObserver(() => {
      observer.disconnect();
      const frame = window.requestAnimationFrame;
      const frames: FrameRequestCallback[] = [];
      window.requestAnimationFrame = (callback) => frames.push(callback);
      window.addEventListener('keydown', () => {
        window.requestAnimationFrame = frame;
        setTimeout(() => frames.forEach((callback) => frame(callback)));
      }, { capture: true, once: true });
      const request = new XMLHttpRequest();
      request.open('GET', '/__glass-docx-hold-swap', false);
      request.send();
    });
    observer.observe(staging, { childList: true });
  });
  return { held, release };
}

test('A letter typed while Tab\'s pages are swapped in is typed into the new pages', async ({ page }) => {
  const reader = await openReader(page);
  const text = 'Image above is a one-pixel PNG part.';
  await select(page, text, 5);
  await reader.getByTestId('glass-docx-list-bullet').click();
  await settled(page, 1);
  await select(page, text, 5);
  await reader.getByTestId('glass-docx-indent-increase').click();
  await settled(page, 2);
  await expect(page.getByTestId('glass-docx-render-root')).toBeFocused();
  await select(page, text, 1);
  await page.keyboard.press('ArrowLeft');

  // Tab's save lays the pages out again. Its read is held, then the page is
  // held in the task that swaps the new pages in, and a letter is typed.
  const read = await holdNext(page, 'glass_docx_read_source');
  await page.keyboard.press('Tab');
  await read.held;
  await settled(page, 3);
  const swap = await holdSwap(page);
  read.release();
  await swap.held;
  let delivered = false;
  const typed = page.keyboard.press('x').then(() => { delivered = true; });
  // Not `page.waitForTimeout`: it waits on the page, which is held.
  await new Promise((resolve) => setTimeout(resolve, 300));
  expect(delivered).toBe(false);
  swap.release();
  await typed;

  // The letter is on the new pages, at the caret, and saved.
  await expect(reader.locator('[data-testid="glass-docx-render-root"] p[data-docx-editable]', { hasText: text })).toHaveText(`x${text}`);
  await settled(page, 4);
  expect(paragraph(`x${text}`)).toMatchObject({ numbering_level: 2, list_label: { text: '\u25aa' } });
});

/** Select from `start` of the paragraph reading `from` to `end` of the one
 *  reading `to`: a selection across paragraphs. */
async function selectAcross(page: Page, from: string, start: number, to: string, end: number) {
  await page.evaluate(({ from, start, to, end }) => {
    const text = (content: string) => {
      const node = Array.from(document.querySelectorAll<HTMLElement>('[data-testid="glass-docx-render-root"] p[data-docx-editable]'))
        .find((candidate) => candidate.textContent === content);
      if (!node) throw new Error(`no editable paragraph reads ${content}`);
      return document.createTreeWalker(node, NodeFilter.SHOW_TEXT).nextNode()!;
    };
    const range = document.createRange();
    range.setStart(text(from), start);
    range.setEnd(text(to), end);
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    document.querySelector<HTMLElement>('[data-testid="glass-docx-render-root"]')!.focus();
  }, { from, start, to, end });
}

/** The paragraph formats the last save sent, in edit order. */
const sentFormats = async (page: Page) => {
  const applies = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_docx_apply');
  return (applies.at(-1)!.args as { request: { transaction: { edits: { format: Record<string, unknown> }[] } } })
    .request.transaction.edits.map((edit) => edit.format);
};

// The reader decides whether Bullets and Numbering start a list (and send
// list_level 0) or join one (and send the list alone); the core decides
// which list. This holds the reader's copy of the neighbour rule to the
// core's, on every branch: a join from above and from below at the item's
// own level, and a selection that starts or extends a list as one run.
test('Home: Bullets and Numbering join a same-kind item beside them at its level, and a selection lists as one run', async ({ page }) => {
  // Eight real-core saves: about 15 s alone on one worker, past the 30 s
  // default beside other workers' core runs.
  test.slow();
  const reader = await openReader(page);
  const at = (text: string) => [paragraph(text).numbering_id, paragraph(text).numbering_level, paragraph(text).list_label?.text];

  // Bullets on the plain paragraph directly below a nested bullet.
  const nested = 'Image above is a one-pixel PNG part.';
  const below = 'External reference: example.com';
  await select(page, nested, 5);
  await reader.getByTestId('glass-docx-list-bullet').click();
  await settled(page, 1);
  await select(page, nested, 5);
  await reader.getByTestId('glass-docx-indent-increase').click();
  await settled(page, 2);
  const bullets = paragraph(nested).numbering_id;
  expect(at(nested)).toEqual([bullets, 1, 'o']);
  await select(page, below, 3);
  await reader.getByTestId('glass-docx-list-bullet').click();
  await settled(page, 3);
  expect(await sentFormats(page)).toEqual([{ list: 'bullet' }]);
  expect(at(below)).toEqual([bullets, 1, 'o']);

  // Bullets on the paragraph directly above report.docx's own one-level
  // bullets joins them at level 0.
  await select(page, '1.1 Lists', 3);
  await reader.getByTestId('glass-docx-list-bullet').click();
  await settled(page, 4);
  expect(await sentFormats(page)).toEqual([{ list: 'bullet' }]);
  expect(at('1.1 Lists')).toEqual([paragraph('Bulleted alpha').numbering_id, 0, '•']);

  // Numbering over two plain paragraphs below a nested numbered item: the
  // first joins that item's list and the second joins the first, both at
  // the item's level.
  const title = 'GlassDocx conformance report';
  const purpose = '1. Purpose';
  const body = 'This document exercises the retained-package reader with styles, runs, tables, lists, images, links, notes and review markup. '
    + 'Curly quotes \u201clike these\u201d, an em dash \u2014 and \u00a31.00 for caf\u00e9 survive.';
  await select(page, title, 3);
  await reader.getByTestId('glass-docx-list-numbered').click();
  await settled(page, 5);
  await select(page, title, 3);
  await reader.getByTestId('glass-docx-indent-increase').click();
  await settled(page, 6);
  const numbers = paragraph(title).numbering_id;
  expect(at(title)).toEqual([numbers, 1, 'a.']);
  await selectAcross(page, purpose, 1, body, 4);
  await reader.getByTestId('glass-docx-list-numbered').click();
  await settled(page, 7);
  expect(await sentFormats(page)).toEqual([{ list: 'numbered' }, { list: 'numbered' }]);
  expect([at(purpose), at(body)]).toEqual([[numbers, 1, 'b.'], [numbers, 1, 'c.']]);

  // Two plain paragraphs with no list beside them start one nine-level list
  // at the first; the second joins it.
  const heading = '4. Closing';
  const closing = 'Closing paragraph on page two with bold and italic runs.';
  await selectAcross(page, heading, 1, closing, 4);
  await reader.getByTestId('glass-docx-list-numbered').click();
  await settled(page, 8);
  expect(await sentFormats(page)).toEqual([{ list: 'numbered', list_level: 0 }, { list: 'numbered' }]);
  const started = paragraph(heading).numbering_id;
  expect(started).not.toBe(numbers);
  expect([at(heading), at(closing)]).toEqual([[started, 0, '1.'], [started, 0, '2.']]);
});

test('Insert: a link, a footnote and a picture', async ({ page }) => {
  const reader = await openReader(page);
  await reader.getByRole('tab', { name: 'Insert' }).click();

  await select(page, 'Bulleted alpha', 9, 14);
  await reader.getByTestId('glass-docx-insert-link').click();
  await page.getByRole('textbox', { name: 'Link address' }).fill('https://example.com/alpha');
  await page.getByRole('button', { name: 'Add link' }).click();
  await settled(page, 1);
  expect(paragraph('Bulleted alpha').runs.find((run) => run.text === 'alpha')?.hyperlink).toBe('https://example.com/alpha');

  await select(page, 'Bulleted beta', 13);
  await reader.getByTestId('glass-docx-insert-footnote').click();
  await page.getByRole('textbox', { name: 'Footnote text' }).fill('Beta follows alpha.');
  await page.getByRole('button', { name: 'Insert footnote' }).click();
  await settled(page, 2);
  expect(saved().filter((candidate) => candidate.part_kind === 'footnotes').map((note) => note.text.trim())).toContain('Beta follows alpha.');
  // At the caret, and numbered 1: it is now the first reference in the
  // document, so the report's own note moved to 2. Ids follow reference
  // order, as Word leaves them — LibreOffice pairs notes by that order.
  const body = bridge.part(workingVersion(), 'word/document.xml');
  expect(body).toMatch(/Bulleted beta<\/w:t><\/w:r><w:r><w:rPr><w:rStyle w:val="FootnoteReference"\/><\/w:rPr><w:footnoteReference w:id="1"\/>/);
  expect([...body.matchAll(/footnoteReference w:id="(\d+)"/g)].map((match) => match[1])).toEqual(['1', '2']);

  await select(page, 'Bulleted gamma', 3);
  await reader.getByTestId('glass-docx-insert-image').click();
  await page.getByTestId('glass-docx-choose-image').click();
  await expect(page.getByRole('textbox', { name: 'Picture description' })).toHaveValue('quarterly chart');
  await page.getByRole('button', { name: 'Insert picture' }).click();
  await settled(page, 3);
  // After the caret's paragraph, which a body picture's request names.
  expect((await getTauriCalls(page)).find((entry) => entry.cmd === 'glass_docx_insert_image')!.args).toMatchObject({
    request: { after: { part: 'word/document.xml' }, before: null },
  });
  const structure = bridge.inspect(workingVersion()).descriptor.structure;
  expect(structure.image_count).toBe((bridge.inspect(bridge.sourcePath).descriptor.structure.image_count as number) + 1);
  // The ledger row names the edit but carries none of the picture's bytes.
  const recorded = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'workbench_upsert_session').map((entry) => JSON.stringify(entry.args));
  expect(recorded.some((row) => row.includes('insert_image') && row.includes('"bytes":[]'))).toBe(true);
});

test('Insert: Change picture swaps the figure for the chosen file, with no pixels in the ledger', async ({ page }) => {
  const placements = bridge.inspect(bridge.sourcePath).image_placements!;
  expect(placements).toHaveLength(1);
  const [figure] = placements;
  expect(figure).toMatchObject({ paragraph_image_only: true, alt_text: null });
  const reader = await openReader(page);
  await reader.getByRole('tab', { name: 'Insert' }).click();
  const change = reader.getByTestId('glass-docx-change-image');
  // The visible label is short; the accessible name says what changes.
  await expect(change).toHaveAccessibleName('Change picture');
  // Alone in its paragraph, the figure's <p> has no text to stamp it by.
  const picture = reader.locator('[data-testid="glass-docx-render-root"] article p:not([data-docx-ordinal]) img');
  await expect(picture).toHaveCount(1);

  // A caret in text has no picture to change.
  await select(page, 'Bookmarked terms paragraph.', 3);
  await expect(change).toBeDisabled();
  await expect(change).toHaveAttribute('title', 'Click a picture to change it');

  await picture.click();
  await expect(change).toBeEnabled();
  await change.click();
  const description = page.getByRole('textbox', { name: 'Picture description' });
  await expect(description).toHaveValue('');
  await page.getByTestId('glass-docx-choose-image').click();
  await expect(description).toHaveValue('quarterly chart');
  await description.fill('Quarterly chart, redrawn');
  await page.getByTestId('glass-docx-change-image-popover').getByRole('button', { name: 'Change picture' }).click();
  await settled(page, 1);

  // The saved file shows the chosen file's bytes where the figure was, with
  // the new description. The size is the bridge's (the old frame), not the
  // host's: the host's own Rust test proves `fitted_within`.
  const [changed] = bridge.inspect(workingVersion()).image_placements!;
  expect(changed.paragraph_ordinal).toBe(figure.paragraph_ordinal);
  expect(changed.media!.content_hash).toBe(bridge.sha(bridge.imagePath));
  expect(changed.media!.content_hash).not.toBe(figure.media!.content_hash);
  expect(changed.alt_text).toBe('Quarterly chart, redrawn');
  const recorded = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'workbench_upsert_session').map((entry) => JSON.stringify(entry.args));
  expect(recorded.some((row) => row.includes('replace_image') && row.includes('"bytes":[]'))).toBe(true);

  // The saved picture's description is where the next change starts.
  await picture.click();
  await change.click();
  await expect(description).toHaveValue('Quarterly chart, redrawn');
  await page.keyboard.press('Escape');

  // With Track changes on, the change is the old picture's deletion and the
  // new one's insertion, which the saved file keeps for review (report.docx
  // holds two tracked changes of its own).
  const changesBefore = bridge.inspect(workingVersion()).descriptor.structure.tracked_change_count as number;
  await reader.getByRole('tab', { name: 'Review' }).click();
  await reader.getByTestId('glass-docx-track-changes').click();
  await reader.getByRole('tab', { name: 'Insert' }).click();
  await picture.click();
  await expect(change).toBeEnabled();
  await change.click();
  await page.getByTestId('glass-docx-choose-image').click();
  await page.getByTestId('glass-docx-change-image-popover').getByRole('button', { name: 'Change picture' }).click();
  await settled(page, 2);
  const sent = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_docx_replace_image').at(-1)!;
  expect((sent.args as { request: { track_changes: boolean } }).request.track_changes).toBe(true);
  expect(bridge.inspect(workingVersion()).descriptor.structure.tracked_change_count).toBe(changesBefore + 2);
  const xml = bridge.part(workingVersion(), 'word/document.xml');
  expect(xml).toMatch(/<w:del [^>]*w:author="[^"]+"[^>]*><w:r>(?:<w:rPr>.*?<\/w:rPr>)?<w:drawing>/);
  expect(xml).toMatch(/<w:ins [^>]*w:author="[^"]+"[^>]*><w:r>(?:<w:rPr>.*?<\/w:rPr>)?<w:drawing>/);
});

const savedPictures = () => bridge.inspect(workingVersion()).image_placements!;

test('Layout: Picture resizes, describes and moves floating and inline pictures, and changes one beside text', async ({ page }) => {
  await bridge.close();
  // An inline picture alone in its paragraph, then a picture floating by
  // offset and one aligned to the margin, each beside text; all 720 twips.
  bridge = await startDocxCoreBridge('drawings.docx');
  const before = bridge.inspect(bridge.sourcePath).image_placements!;
  expect(before.map((placement) => [placement.kind, placement.paragraph_image_only])).toEqual([['inline', true], ['floating', false], ['floating', false]]);
  const [inline, offset, aligned] = before;
  const reader = await openReader(page);
  await reader.getByRole('tab', { name: 'Layout' }).click();
  const format = reader.getByTestId('glass-docx-format-picture');
  const change = reader.getByTestId('glass-docx-change-image');
  const popover = page.getByTestId('glass-docx-format-picture-popover');
  const apply = popover.getByRole('button', { name: 'Apply' });
  // Outside a picture's paragraph the group is not offered.
  await select(page, 'Closing paragraph of the drawings corpus.', 3);
  await expect(format).toHaveCount(0);

  // The floating picture beside text: twice the width, the height follows
  // the lock; a new description; one inch right of its column.
  const offsetText = 'Offset picture: this paragraph anchors a picture placed by offset.';
  await select(page, offsetText, 3);
  await expect(format).toBeEnabled();
  await expect(change).toBeEnabled();
  await format.click();
  await expect(popover.getByTestId('glass-docx-picture-width')).toHaveValue('0.5');
  await expect(popover.getByTestId('glass-docx-picture-alt-text')).toHaveValue('Green square placed by offset');
  await expect(popover.getByLabel('Right from column (inches)')).toHaveValue('2');
  await expect(popover.getByLabel('Below from paragraph (inches)')).toHaveValue('0.25');
  await popover.getByTestId('glass-docx-picture-width').fill('1');
  await expect(popover.getByTestId('glass-docx-picture-height')).toHaveValue('1');
  await popover.getByTestId('glass-docx-picture-alt-text').fill('Green logo');
  await popover.getByTestId('glass-docx-picture-horizontal').fill('1');
  await apply.click();
  await settled(page, 1);
  let saved = savedPictures()[offset.placement_index];
  expect(saved.geometry.edit_size_twips).toEqual({ width_twips: 1440, height_twips: 1440 });
  expect(saved.alt_text).toBe('Green logo');
  // Only the axis asked for moved; the other kept its saved offset. These
  // offsets are whole 0.01 inches; `docxPicture.test.ts` holds the case
  // whose display rounds (370 twips shown as 0.26").
  expect(saved.position).toEqual({
    horizontal: { relative_from: 'column', offset_twips: 1440, align: null },
    vertical: { ...offset.position!.vertical },
  });
  expect(saved.media).toEqual(offset.media);
  const recorded = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'workbench_upsert_session').map((entry) => JSON.stringify(entry.args));
  expect(recorded.some((row) => row.includes('set_image_properties') && row.includes(`"placement_index":${offset.placement_index}`))).toBe(true);

  // The aligned picture: an offset names both axes, so one field alone is
  // not enough; both replace the alignment from the same frames.
  await select(page, 'Aligned picture: this paragraph anchors a picture aligned to the right margin.', 3);
  await format.click();
  const across = popover.getByLabel('Right from margin (inches)');
  await expect(across).toHaveValue('');
  await expect(across.locator('xpath=ancestor::label')).toHaveAttribute('title', 'Aligned right; an offset replaces the alignment');
  await across.fill('0.5');
  await expect(apply).toBeDisabled();
  const hint = popover.getByTestId('glass-docx-picture-position-hint');
  await expect(hint).toHaveText('An offset sets both axes; fill in Right and Below, each within 22 inches.');
  await popover.getByLabel('Below from margin (inches)').fill('0.25');
  await expect(hint).toHaveCount(0);
  await apply.click();
  await settled(page, 2);
  saved = savedPictures()[aligned.placement_index];
  expect(saved.position).toEqual({
    horizontal: { relative_from: 'margin', offset_twips: 720, align: null },
    vertical: { relative_from: 'margin', offset_twips: 360, align: null },
  });

  // The inline picture alone in its paragraph: resized by height, no
  // position to offer.
  await reader.locator('[data-testid="glass-docx-render-root"] article p:not([data-docx-ordinal]) img').click();
  await format.click();
  await expect(popover.getByTestId('glass-docx-picture-horizontal')).toHaveCount(0);
  await popover.getByTestId('glass-docx-picture-height').fill('0.25');
  await expect(popover.getByTestId('glass-docx-picture-width')).toHaveValue('0.25');
  await apply.click();
  await settled(page, 3);
  expect(savedPictures()[inline.placement_index].geometry.edit_size_twips).toEqual({ width_twips: 360, height_twips: 360 });

  // Change picture on the floating picture beside text: its frame, its
  // position and the paragraph's text stay; the image is the chosen file.
  await select(page, offsetText, 3);
  await change.click();
  const description = page.getByRole('textbox', { name: 'Picture description' });
  await expect(description).toHaveValue('Green logo');
  await page.getByTestId('glass-docx-choose-image').click();
  await page.getByTestId('glass-docx-change-image-popover').getByRole('button', { name: 'Change picture' }).click();
  await settled(page, 4);
  saved = savedPictures()[offset.placement_index];
  expect(saved.kind).toBe('floating');
  expect(saved.media!.content_hash).toBe(bridge.sha(bridge.imagePath));
  expect(saved.position!.horizontal.offset_twips).toBe(1440);
  expect(saved.paragraph_ordinal).toBe(offset.paragraph_ordinal);
  expect((bridge.inspect(workingVersion()).descriptor.paragraphs).find((paragraph) => paragraph.ordinal === offset.paragraph_ordinal)!.text).toBe(offsetText);
});

const savedTable = () => (bridge.inspect(workingVersion()).descriptor as unknown as {
  tables: { header_rows: number; rows: { cells: { text: string }[] }[] }[];
}).tables[0];

test('Layout: Rows & Columns inserts, repeats and deletes rows of a Word-saved table around the caret', async ({ page }) => {
  await bridge.close();
  // GlassDocx's table as Word for Mac saved it (native-word corpus).
  bridge = await startDocxCoreBridge('native-word/table-roundtrip.docx');
  const before = (bridge.inspect(bridge.sourcePath).descriptor as unknown as { tables: { header_rows: number; rows: unknown[] }[] }).tables[0];
  expect(before.header_rows).toBe(1);
  const reader = await openReader(page);
  await reader.getByRole('tab', { name: 'Layout' }).click();
  // Outside a table the group is not offered.
  await select(page, 'Quarterly operating summary', 3);
  await expect(reader.getByTestId('glass-docx-table-insert-below')).toHaveCount(0);

  await select(page, 'Revenue', 3);
  await expect(reader.getByTestId('glass-docx-table-header-rows')).toHaveAttribute('aria-pressed', 'false');
  await reader.getByTestId('glass-docx-table-insert-below').click();
  await settled(page, 1);
  expect(savedTable().rows).toHaveLength(before.rows.length + 1);
  expect(savedTable().rows[2].cells.map((cell) => cell.text)).toEqual(['', '', '']);

  await select(page, 'Revenue', 3);
  await reader.getByTestId('glass-docx-table-header-rows').click();
  await settled(page, 2);
  expect(savedTable().header_rows).toBe(2);
  await select(page, 'Revenue', 3);
  await expect(reader.getByTestId('glass-docx-table-header-rows')).toHaveAttribute('aria-pressed', 'true');

  await select(page, 'Costs', 2);
  await reader.getByTestId('glass-docx-table-delete').click();
  await page.getByTestId('glass-docx-table-delete-row').click();
  await settled(page, 3);
  expect(savedTable().rows.map((row) => row.cells[0].text)).toEqual(['Metric', 'Revenue', '', 'Operating profit']);

  // Tracked, the row is recorded as Word records one: the row and each
  // cell's paragraph mark are insertions by the host's author.
  await reader.getByRole('tab', { name: 'Review' }).click();
  await reader.getByTestId('glass-docx-track-changes').click();
  await reader.getByRole('tab', { name: 'Layout' }).click();
  await select(page, 'Operating profit', 3);
  await reader.getByTestId('glass-docx-table-insert-above').click();
  await settled(page, 4);
  expect(savedTable().rows).toHaveLength(5);
  const tracked = (bridge.inspect(workingVersion()).descriptor as unknown as { tracked_changes: { description: string }[] }).tracked_changes;
  expect(tracked.map((change) => change.description).sort()).toEqual(['paragraph mark insertion', 'paragraph mark insertion', 'paragraph mark insertion', 'row insertion']);
});

type SavedCells = { tables: { column_widths_twips: number[]; rows: { cells: { text: string; column_span: number; vertical_merge?: string }[] }[] }[] };
const savedCells = () => (bridge.inspect(workingVersion()).descriptor as unknown as SavedCells).tables[0];
const rowTexts = () => savedCells().rows.map((row) => row.cells.map((cell) => cell.text));

test('Layout: Rows & Columns and Merge insert and delete columns, merge a selected rectangle and split it', async ({ page }) => {
  await bridge.close();
  bridge = await startDocxCoreBridge('native-word/table-roundtrip.docx');
  const reader = await openReader(page);
  await reader.getByRole('tab', { name: 'Layout' }).click();
  await select(page, 'Actual', 3);
  await expect(reader.getByTestId('glass-docx-table-merge')).toHaveAttribute('title', 'Select two or more cells to merge');
  await expect(reader.getByTestId('glass-docx-table-split')).toBeDisabled();
  await reader.getByTestId('glass-docx-table-insert-right').click();
  await settled(page, 1);
  // Word's new column copies the one it pushes right: Budget's 1800 twips.
  expect(savedCells().column_widths_twips).toEqual([3600, 1800, 1800, 1800]);
  expect(rowTexts()[0]).toEqual(['Metric', 'Actual', '', 'Budget']);

  await select(page, '1,250', 2);
  await reader.getByTestId('glass-docx-table-delete').click();
  await page.getByTestId('glass-docx-table-delete-column').click();
  await settled(page, 2);
  expect(rowTexts().map((row) => row.join('|'))).toEqual(['Metric||Budget', 'Revenue||1,200', 'Costs||850', 'Operating profit||350']);

  // A selection from one cell to another merges the rectangle between them.
  await selectAcross(page, '1,200', 0, '850', 3);
  await expect(reader.getByTestId('glass-docx-table-merge')).toBeEnabled();
  await reader.getByTestId('glass-docx-table-merge').click();
  await settled(page, 3);
  expect(savedCells().rows[1].cells[2]).toMatchObject({ text: '1,200\n850', vertical_merge: 'restart' });
  expect(savedCells().rows[2].cells[2]).toMatchObject({ text: '', vertical_merge: 'continue' });

  // Across the header row, the empty cell adds nothing; Split Cells undoes
  // the merge across columns.
  await selectAcross(page, 'Metric', 0, 'Budget', 6);
  await reader.getByTestId('glass-docx-table-merge').click();
  await settled(page, 4);
  expect(savedCells().rows[0].cells).toMatchObject([{ text: 'Metric\nBudget', column_span: 3 }]);
  await select(page, 'Metric', 2);
  await expect(reader.getByTestId('glass-docx-table-split')).toHaveAttribute('title', 'Split into 3 cells, one per column');
  await reader.getByTestId('glass-docx-table-split').click();
  await settled(page, 5);
  expect(rowTexts()[0]).toEqual(['Metric\nBudget', '', '']);

  // Word records none of these as a tracked change, so with Track changes
  // on they say so instead of offering an edit the core would refuse.
  await reader.getByRole('tab', { name: 'Review' }).click();
  await reader.getByTestId('glass-docx-track-changes').click();
  await reader.getByRole('tab', { name: 'Layout' }).click();
  await select(page, 'Revenue', 3);
  const untracked = 'Column, merge and split edits are not recorded as tracked changes yet; turn off Track changes to make one';
  await expect(reader.getByTestId('glass-docx-table-insert-left')).toBeDisabled();
  await expect(reader.getByTestId('glass-docx-table-insert-left')).toHaveAttribute('title', untracked);
  await expect(reader.getByTestId('glass-docx-table-split')).toHaveAttribute('title', untracked);
  await expect(reader.getByTestId('glass-docx-table-insert-below')).toBeEnabled();
});

test('Layout: landscape turns the rendered page', async ({ page }) => {
  const reader = await openReader(page);
  const pageBox = () => reader.locator('[data-testid="glass-docx-render-root"] section.glassdocx').first().boundingBox();
  const before = await pageBox();
  expect(before!.height).toBeGreaterThan(before!.width);
  await reader.getByRole('tab', { name: 'Layout' }).click();
  await reader.getByTestId('glass-docx-layout-orientation').click();
  await page.getByTestId('glass-docx-orientation-landscape').click();
  await settled(page, 1);
  expect(bridge.part(workingVersion(), 'word/document.xml')).toContain('w:orient="landscape"');
  await expect.poll(async () => { const box = await pageBox(); return box!.width > box!.height; }, { timeout: 15_000 }).toBe(true);
});

const pageBreaks = (xml: string) => xml.match(/<w:br w:type="page"\/>/g)?.length ?? 0;
const sentEdits = async (page: Page) => (await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_docx_apply')
  .map((entry) => (entry.args as { request: { transaction: { edits: Record<string, unknown>[]; track_changes: boolean } } }).request.transaction);

test('Layout: Breaks puts a page break at the caret, then a section break whose section alone turns landscape', async ({ page }) => {
  const reader = await openReader(page);
  const source = bridge.part(bridge.sourcePath, 'word/document.xml');
  await select(page, 'Bookmarked terms paragraph.', 10);
  await reader.getByRole('tab', { name: 'Layout' }).click();
  await reader.getByTestId('glass-docx-layout-breaks').click();
  await page.getByTestId('glass-docx-break-page').click();
  await settled(page, 1);
  expect(pageBreaks(bridge.part(workingVersion(), 'word/document.xml'))).toBe(pageBreaks(source) + 1);
  expect(paragraph('Bookmarked\n terms paragraph.').explicit_page_breaks).toBe(1);
  // Drawn across two pages, the paragraph is read-only there, as the menu said.
  await expect(reader.locator('p[data-docx-editable]', { hasText: 'terms paragraph.' })).toHaveCount(0);

  // One section: no "Apply to" yet. A section break at the start of the
  // closing paragraph gives it a section of its own.
  const closing = 'Closing paragraph on page two with bold and italic runs.';
  await select(page, closing, 0);
  await reader.getByTestId('glass-docx-layout-orientation').click();
  await expect(page.getByTestId('glass-docx-apply-section')).toHaveCount(0);
  await page.keyboard.press('Escape');
  await select(page, closing, 0);
  await reader.getByTestId('glass-docx-layout-breaks').click();
  await page.getByTestId('glass-docx-break-section-next-page').click();
  await settled(page, 2);
  const [first, second] = bridge.inspect(workingVersion()).sections!;
  expect([first.start, second.start]).toEqual(['next_page', 'next_page']);
  expect(saved()[second.first_paragraph_ordinal!].text).toBe(closing);

  // Apply to: this section (2 of 2), then Landscape turns only that one.
  await select(page, closing, 3);
  await reader.getByTestId('glass-docx-layout-orientation').click();
  await page.getByTestId('glass-docx-apply-section').click();
  await expect(page.getByTestId('glass-docx-apply-section')).toHaveText('This section (2 of 2)');
  await page.getByTestId('glass-docx-orientation-landscape').click();
  await settled(page, 3);
  expect((await sentEdits(page)).map((transaction) => transaction.edits[0])).toEqual([
    expect.objectContaining({ op: 'insert_break', offset: 10, kind: 'page' }),
    expect.objectContaining({ op: 'insert_break', offset: 0, kind: 'section_next_page' }),
    { op: 'set_page_setup', setup: { orientation: 'landscape' }, section: 1 },
  ]);
  const turned = bridge.inspect(workingVersion()).sections!;
  expect(turned.map((section) => section.page.orientation)).toEqual(['portrait', 'landscape']);
});

test('Layout: a tracked page break is an insertion; section breaks are off while tracking', async ({ page }) => {
  const reader = await openReader(page);
  await reader.getByRole('tab', { name: 'Review' }).click();
  await reader.getByTestId('glass-docx-track-changes').click();
  await reader.getByRole('tab', { name: 'Layout' }).click();
  await select(page, 'Bookmarked terms paragraph.', 10);
  await reader.getByTestId('glass-docx-layout-breaks').click();
  await expect(page.getByTestId('glass-docx-break-sections')).toHaveText('Section breaks are not recorded as tracked changes yet; turn off Track changes to add one');
  for (const kind of ['next-page', 'continuous', 'even-page', 'odd-page']) {
    await expect(page.getByTestId(`glass-docx-break-section-${kind}`)).toHaveAttribute('data-disabled', '');
  }
  await page.getByTestId('glass-docx-break-page').click();
  await settled(page, 1);
  expect((await sentEdits(page))[0].track_changes).toBe(true);
  const run = paragraph('Bookmarked\n terms paragraph.').runs.find((candidate) => candidate.text === '\n')!;
  expect(run.change?.kind).toBe('inserted');
  expect(bridge.part(workingVersion(), 'word/document.xml')).toMatch(/<w:ins [^>]*><w:r>(<w:rPr>.*?<\/w:rPr>)?<w:br w:type="page"\/><\/w:r><\/w:ins>/);
});

test('Ctrl+Enter saves a page break at the caret through the typing session', async ({ page }) => {
  const reader = await openReader(page);
  await select(page, 'Bookmarked terms paragraph.', 10);
  await page.keyboard.type(' key');
  await page.keyboard.press('Control+Enter');
  await expect.poll(() => { try { return pageBreaks(bridge.part(workingVersion(), 'word/document.xml')); } catch { return -1; } }, { timeout: 15_000 })
    .toBe(pageBreaks(bridge.part(bridge.sourcePath, 'word/document.xml')) + 1);
  // What was typed first is saved first, then the break after it.
  expect((await sentEdits(page)).map((transaction) => transaction.edits.map((edit) => edit.op))).toEqual([['insert_text'], ['insert_break']]);
  await expect.poll(() => paragraph('Bookmarked key\n terms paragraph.')?.explicit_page_breaks, { timeout: 15_000 }).toBe(1);
  // The pages are laid out again: the paragraph now spans two pages.
  await expect(reader.locator('p[data-docx-editable]', { hasText: 'terms paragraph.' })).toHaveCount(0, { timeout: 15_000 });
});

test('typing straight after Ctrl+Enter is saved after the page break', async ({ page }) => {
  await openReader(page);
  await select(page, 'Bookmarked terms paragraph.', 10);
  // The break's save is held until the keys are in, as a user types while
  // the save is in flight. Unheld, keys slowed by a loaded machine can
  // arrive after the pages are laid out again: the paragraph is then drawn
  // across two pages, read-only, and the keys land nowhere (or straddle the
  // 2 s save timer and save twice).
  let release!: () => void;
  const held = new Promise<void>((resolve) => { release = resolve; });
  await page.route((url) => url.href === `${bridge.url}/glass_docx_apply`, async (route) => {
    await held;
    await route.continue();
  }, { times: 1 });
  await page.keyboard.press('Control+Enter');
  await page.keyboard.type('Next');
  release();
  // Until the held save lands there is no working version to read.
  await expect.poll(() => { try { return paragraph('Bookmarked\nNext terms paragraph.')?.explicit_page_breaks; } catch { return -1; } }, { timeout: 15_000 }).toBe(1);
  expect((await sentEdits(page)).map((transaction) => transaction.edits.map((edit) => edit.op))).toEqual([['insert_break'], ['insert_text']]);
  await expect(page.getByText(/could not be saved/i)).toHaveCount(0);
});

test('after Ctrl+Enter, a key typed once the pages are laid out again says why and saves nothing', async ({ page }) => {
  const reader = await openReader(page);
  await select(page, 'Bookmarked terms paragraph.', 10);
  await page.keyboard.press('Control+Enter');
  await expect.poll(() => { try { return paragraph('Bookmarked\n terms paragraph.')?.explicit_page_breaks; } catch { return -1; } }, { timeout: 15_000 }).toBe(1);
  // The pages are laid out again, typing is back on, and the caret is back
  // in the paragraph, now drawn on two pages and read-only.
  await expect(reader.locator('p[data-docx-editable]', { hasText: 'terms paragraph.' })).toHaveCount(0, { timeout: 15_000 });
  await expect(page.locator('[data-testid="glass-docx-render-root"][contenteditable]')).toBeVisible();
  await expect.poll(() => page.evaluate(() => {
    const node = getSelection()?.anchorNode;
    const element = node instanceof Element ? node : node?.parentElement;
    return element?.closest('p[data-docx-ordinal]')?.textContent ?? null;
  }), { timeout: 15_000 }).toBe('Bookmarked');
  await page.keyboard.type('x');
  await expect(page.getByText('This paragraph runs across two pages, so it is read-only on the page.')).toBeVisible();
  // Nothing was typed, so nothing more is saved.
  await page.waitForTimeout(2_500);
  expect((await sentEdits(page)).map((transaction) => transaction.edits.map((edit) => edit.op))).toEqual([['insert_break']]);
  expect(paragraph('Bookmarked\n terms paragraph.').explicit_page_breaks).toBe(1);
});

/** Insert > Field: open the popover, pick the kind and its option, insert. */
async function insertField(page: Page, kind: 'date' | 'doc_property' | 'ref', option: string | null) {
  const reader = page.getByTestId('glass-docx-reader');
  await reader.getByRole('tab', { name: 'Insert' }).click();
  await reader.getByTestId('glass-docx-insert-field').click();
  const popover = page.getByTestId('glass-docx-insert-field-popover');
  await popover.getByTestId(`glass-docx-field-kind-${kind}`).click();
  if (option) {
    await popover.getByTestId({ date: 'glass-docx-field-date-format', doc_property: 'glass-docx-field-property', ref: 'glass-docx-field-bookmark' }[kind]).click();
    await page.getByRole('option', { name: option }).click();
  }
  await popover.getByRole('button', { name: 'Insert field' }).click();
}

test('Insert: Field puts a date, a document property and a cross-reference at the caret', async ({ page }) => {
  const reader = await openReader(page);
  const settings = bridge.part(bridge.sourcePath, 'word/settings.xml');
  await select(page, 'Figure 1: quarterly figures', 27);
  await insertField(page, 'date', null);
  await settled(page, 1);
  // Read-only now: the paragraph's text holds the code the page does not draw.
  await expect(reader.locator('p[data-docx-editable]', { hasText: 'quarterly figures' })).toHaveCount(0);
  await select(page, 'Closing paragraph on page two with bold and italic runs.', 0);
  await insertField(page, 'doc_property', 'Title');
  await settled(page, 2);
  await select(page, 'Image above is a one-pixel PNG part.', 0);
  await insertField(page, 'ref', 'terms');
  await settled(page, 3);

  const edits = (await sentEdits(page)).map((transaction) => transaction.edits[0]);
  const date = (edits[0] as { field: { result: string } }).field.result;
  expect(date).toMatch(/^\d{1,2}\/\d{1,2}\/\d{4}$/);
  expect(edits).toEqual([
    expect.objectContaining({ op: 'insert_field', offset: 27, field: { kind: 'date', format: 'M/d/yyyy', result: date } }),
    expect.objectContaining({ op: 'insert_field', offset: 0, field: { kind: 'doc_property', name: 'title' } }),
    expect.objectContaining({ op: 'insert_field', offset: 0, field: { kind: 'ref', bookmark: 'terms' } }),
  ]);
  // The saved file: each paragraph reads its field's code, then the result
  // the core cached, and nothing asks Word to update fields.
  expect(paragraph(`Figure 1: quarterly figures DATE \\@ "M/d/yyyy" ${date}`)).toBeTruthy();
  expect(paragraph(' DOCPROPERTY Title GlassDocx conformance reportClosing paragraph on page two with bold and italic runs.')).toBeTruthy();
  expect(paragraph(' REF terms \\h Bookmarked terms paragraph.Image above is a one-pixel PNG part.')).toBeTruthy();
  expect(bridge.part(workingVersion(), 'word/settings.xml')).toBe(settings);
});

test('Insert: a cross-reference names the bookmark picked, not the first one listed', async ({ page }) => {
  // review.docx lists "inside", in a tracked deletion a REF refuses, before
  // "terms": a popover that sent its default would be refused.
  await bridge.close();
  bridge = await startDocxCoreBridge('review.docx');
  const reader = await openReader(page);
  await select(page, 'Reviewed table:', 0);
  await reader.getByRole('tab', { name: 'Insert' }).click();
  await reader.getByTestId('glass-docx-insert-field').click();
  const popover = page.getByTestId('glass-docx-insert-field-popover');
  await popover.getByTestId('glass-docx-field-kind-ref').click();
  const bookmark = popover.getByTestId('glass-docx-field-bookmark');
  await expect(bookmark).toHaveText('inside');
  await bookmark.click();
  await expect(page.getByRole('option')).toHaveText(['inside', 'terms']);
  await page.getByRole('option', { name: 'terms' }).click();
  await popover.getByRole('button', { name: 'Insert field' }).click();
  await settled(page, 1);
  expect((await sentEdits(page))[0].edits[0]).toMatchObject({ op: 'insert_field', offset: 0, field: { kind: 'ref', bookmark: 'terms' } });
  expect(paragraph(' REF terms \\h Terms target.Reviewed table:')).toBeTruthy();
});

test('Insert: a tracked field is one insertion, and a property the file lacks is refused by name', async ({ page }) => {
  const reader = await openReader(page);
  await reader.getByRole('tab', { name: 'Review' }).click();
  await reader.getByTestId('glass-docx-track-changes').click();
  await select(page, 'Closing paragraph on page two with bold and italic runs.', 0);
  await insertField(page, 'doc_property', 'Author');
  await settled(page, 1);
  expect((await sentEdits(page))[0].track_changes).toBe(true);
  const runs = paragraph(' DOCPROPERTY Author GlassWork fixturesClosing paragraph on page two with bold and italic runs.').runs;
  expect(runs.filter((run) => run.change?.kind === 'inserted')).toHaveLength(5);
  expect(bridge.part(workingVersion(), 'word/document.xml').match(/<w:ins [^>]*>(?:(?!<\/w:ins>).)*DOCPROPERTY Author(?:(?!<\/w:ins>).)*<\/w:ins>/)?.[0])
    .toMatch(/fldCharType="begin".*fldCharType="separate".*GlassWork fixtures.*fldCharType="end"/);

  // report.docx names no company: the core says so, and nothing is saved.
  await select(page, 'Image above is a one-pixel PNG part.', 0);
  await insertField(page, 'doc_property', 'Company');
  await expect(page.getByText(/no Company property/)).toBeVisible();
  await expect(page.getByTestId('glass-docx-insert-field-popover')).toBeVisible();
  expect(bridge.sha(workingVersion())).toBe(lastSaved);
});

test('Review: tracked typing is stepped to and accepted from the ribbon', async ({ page }) => {
  const reader = await openReader(page);
  const tracked = bridge.inspect(bridge.sourcePath).descriptor.structure.tracked_change_count as number;
  await reader.getByRole('tab', { name: 'Review' }).click();
  await reader.getByTestId('glass-docx-track-changes').click();
  await select(page, 'Bulleted alpha', 14);
  await page.keyboard.type(' tracked');
  await expect.poll(() => { try { return bridge.inspect(workingVersion()).descriptor.structure.tracked_change_count; } catch { return -1; } }, { timeout: 15_000 }).toBe(tracked + 1);
  await expect(reader.getByTestId('glass-docx-change-position')).toHaveText(`– / ${tracked + 1}`, { timeout: 15_000 });

  // "No markup" is a way of looking: nothing is saved by it.
  const applies = await applyCount(page);
  await reader.getByTestId('glass-docx-markup').click();
  await page.getByTestId('glass-docx-markup-none').click();
  await expect(reader.getByTestId('document-page-viewport')).toHaveClass(/glass-docx-no-markup/);
  expect(await applyCount(page)).toBe(applies);

  // Step to the user's own insertion and accept just that one.
  const position = reader.getByTestId('glass-docx-change-position');
  for (let step = 0; step <= tracked; step += 1) {
    await reader.getByTestId('glass-docx-change-next').click();
    const index = Number((await position.textContent())!.split('/')[0].trim()) - 1;
    const change = bridge.inspect(workingVersion()).descriptor as unknown as { tracked_changes: { author: string }[] };
    if (change.tracked_changes[index]?.author === 'e2e-user') break;
  }
  await reader.getByTestId('glass-docx-change-accept').click();
  await expect.poll(() => applyCount(page)).toBe(applies + 1);
  const resolution = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_docx_apply').at(-1)!;
  const request = (resolution.args as { request: {
    path: string; transaction: { base_revision: unknown; edits: { identity: { revision: unknown } }[] };
  } }).request;
  // Autosave can replace the live editor while Accept flushes it. Its
  // identity, base revision and file must all name the saved version.
  expect(request.path).toBe(workingVersion());
  expect(request.transaction.base_revision).toEqual(request.transaction.edits[0].identity.revision);
  await expect.poll(() => bridge.inspect(workingVersion()).descriptor.structure.tracked_change_count, { timeout: 15_000 }).toBe(tracked);
  const accepted = paragraph('Bulleted alpha tracked');
  expect(accepted.runs.every((run) => run.change === null)).toBe(true);
});

interface CoreLimitation { code: string; detail: string }
const limitations = (path: string) =>
  (bridge.inspect(path).descriptor as unknown as { limitations: CoreLimitation[] }).limitations;

test('the core\'s limitations say where page setup reaches before any edit', async ({ page }) => {
  // A different first page in section 1, separate odd and even pages, three sections.
  await bridge.close();
  bridge = await startDocxCoreBridge('sections.docx');
  const listed = limitations(bridge.sourcePath);
  expect(listed.map((entry) => entry.code)).toEqual(['first_page_header_footer', 'even_page_header_footer', 'multiple_sections', 'legacy_comment_compatibility']);
  const reader = await openReader(page);

  // With several sections, page setup asks where it applies instead: the
  // whole document, or the caret's section once the caret is in the body.
  await reader.getByRole('tab', { name: 'Layout' }).click();
  for (const menu of ['margins', 'orientation', 'size']) {
    await reader.getByTestId(`glass-docx-layout-${menu}`).click();
    await expect(page.getByTestId('glass-docx-layout-scope')).toHaveCount(0);
    await expect(page.getByTestId('glass-docx-apply-document')).toHaveAttribute('data-state', 'checked');
    await expect(page.getByTestId('glass-docx-apply-section')).toHaveAttribute('data-disabled', '');
    await page.keyboard.press('Escape');
  }
  await select(page, 'Closing paragraph of the sections corpus.', 3);
  await reader.getByTestId('glass-docx-layout-margins').click();
  await expect(page.getByTestId('glass-docx-apply-section')).toHaveText('This section (3 of 3)');
  await expect(page.getByTestId('glass-docx-apply-section')).not.toHaveAttribute('data-disabled', '');
});

test('a Word 2010 document says replies and resolve refuse before anyone tries', async ({ page }) => {
  // report.docx declares compatibility mode 14; the core refuses replies and resolve there.
  const legacy = limitations(bridge.sourcePath).find((entry) => entry.code === 'legacy_comment_compatibility')!;
  expect(legacy.detail).toContain('compatibility mode 15');
  const reader = await openReader(page);
  await reader.getByRole('tab', { name: 'Review', exact: true }).click();
  await reader.getByTestId('glass-docx-show-comments').click();
  const panel = reader.getByTestId('glass-docx-review-panel');
  for (const name of ['Reply', 'Resolve']) {
    const button = panel.getByRole('button', { name, exact: true }).first();
    await expect(button).toBeDisabled();
    await expect(button).toHaveAttribute('title', legacy.detail);
  }
  // Deleting a comment works in any format.
  await expect(panel.getByRole('button', { name: 'Delete comment', exact: true }).first()).toBeEnabled();
});

test('Track changes: a link is off, and a table and a footnote are tracked', async ({ page }) => {
  const reader = await openReader(page);
  await reader.getByRole('tab', { name: 'Review' }).click();
  await reader.getByTestId('glass-docx-track-changes').click();
  await expect(reader.getByTestId('glass-docx-track-changes')).toHaveAttribute('aria-pressed', 'true');
  await reader.getByRole('tab', { name: 'Insert' }).click();
  // Word's tracked link rejects away the text it links, so the core refuses
  // one and the control says why.
  const link = reader.getByTestId('glass-docx-insert-link');
  await expect(link).toBeDisabled();
  await expect(link).toHaveAttribute('title', 'A tracked link would take its text with it when rejected; turn off Track changes to add one');
  await expect(reader.getByTestId('glass-docx-insert-image')).toBeEnabled();

  // A table is recorded as the author's insertion: every row and cell.
  const tablesBefore = bridge.inspect(bridge.sourcePath).descriptor.structure.table_count as number;
  const changesBefore = bridge.inspect(bridge.sourcePath).descriptor.structure.tracked_change_count as number;
  await reader.getByTestId('glass-docx-insert-table').click();
  await page.getByRole('textbox', { name: 'Table cells' }).fill('Metric\tValue\nRevenue\t125');
  await page.getByRole('dialog').getByRole('button', { name: 'Insert table' }).click();
  await settled(page, 1);
  const structure = bridge.inspect(workingVersion()).descriptor.structure;
  expect(structure.table_count).toBe(tablesBefore + 1);
  // Two rows, four cell marks and four cell texts.
  expect(structure.tracked_change_count).toBe(changesBefore + 10);
  expect(bridge.part(workingVersion(), 'word/document.xml')).toMatch(/<w:trPr><w:cantSplit\/><w:tblHeader\/><w:ins [^>]*\/><\/w:trPr>/);

  // A footnote is the author's insertion twice: its reference in the body
  // and its text in the notes part.
  await select(page, 'Bulleted beta', 13);
  await reader.getByTestId('glass-docx-insert-footnote').click();
  await page.getByRole('textbox', { name: 'Footnote text' }).fill('Beta follows alpha.');
  await page.getByRole('button', { name: 'Insert footnote' }).click();
  await settled(page, 2);
  const sentNote = (await getTauriCalls(page)).filter((entry) => entry.cmd === 'glass_docx_apply').at(-1)!;
  expect((sentNote.args as { request: { transaction: { track_changes: boolean } } }).request.transaction.track_changes).toBe(true);
  expect(bridge.inspect(workingVersion()).descriptor.structure.tracked_change_count).toBe(changesBefore + 12);
  expect(bridge.part(workingVersion(), 'word/document.xml')).toMatch(/Bulleted beta<\/w:t><\/w:r><w:ins [^>]*w:author="[^"]+"[^>]*><w:r><w:rPr><w:rStyle w:val="FootnoteReference"\/><\/w:rPr><w:footnoteReference w:id="1"\/><\/w:r><\/w:ins>/);
  expect(bridge.part(workingVersion(), 'word/footnotes.xml')).toMatch(/<w:ins [^>]*w:author="[^"]+"[^>]*><w:r><w:rPr><w:rStyle w:val="FootnoteReference"\/><\/w:rPr><w:footnoteRef\/><\/w:r><w:r><w:t xml:space="preserve"> Beta follows alpha\.<\/w:t><\/w:r><\/w:ins>/);

  // Tracking off gives the inserts back.
  await reader.getByRole('tab', { name: 'Review' }).click();
  await reader.getByTestId('glass-docx-track-changes').click();
  await reader.getByRole('tab', { name: 'Insert' }).click();
  await expect(reader.getByTestId('glass-docx-insert-image')).toBeEnabled();
  await expect(reader.getByTestId('glass-docx-insert-table')).toBeEnabled();
});

test('DOCX File ribbon prepares all saved pages for PDF export and retains its fidelity notice', async ({ page }) => {
  const reader = await openReader(page);
  await mockTauriCommand(page, 'glass_docx_export_pdf', () => ({
    path: '/tmp/model-project/memo_v02.pdf', source_path: '/tmp/model-project/memo.docx',
    page_count: 2, warnings: ['Word pagination may differ.'], fidelity: 'GlassDocx final-text layout.',
  }));
  await reader.getByRole('tab', { name: 'File', exact: true }).click();
  await reader.getByRole('button', { name: 'Export PDF', exact: true }).click();
  await expect(page.getByText('Comments and tracked-change markup are omitted.', { exact: false })).toBeVisible();
  await page.getByRole('button', { name: 'Save PDF', exact: true }).click();
  await expect(page.getByTestId('document-conversion-saved')).toContainText('memo_v02.pdf');
  await expect(page.getByTestId('document-conversion-saved').locator('..').getByText('Word pagination may differ.', { exact: true })).toBeVisible();
  const requests = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_export_pdf');
  expect(requests).toHaveLength(1);
  const request = requests[0].args.request as { html: string; pages: unknown[] };
  expect(request).toMatchObject({ path: bridge.sourcePath,
    expected_revision: { content_hash: bridge.sha(bridge.sourcePath) } });
  expect(request.pages.length).toBeGreaterThan(0);
  expect(request.html).toContain('Bulleted beta');
  expect(request.html).not.toMatch(/<(?:script|iframe|meta)\b/i);
  await expect(reader).toBeVisible();
});

test('DOCX PDF export includes typing that was just saved into a working version', async ({ page }) => {
  const reader = await openReader(page);
  await mockTauriCommand(page, 'glass_docx_export_pdf', ({ request }) => ({
    path: '/tmp/report_v02.pdf', source_path: (request as { path: string }).path,
    page_count: 2, warnings: [], fidelity: 'glassdocx_browser_layout',
  }));
  await select(page, 'Bulleted beta', 13);
  await page.keyboard.type(' Fresh export text');
  await expect(reader.getByTestId('glass-docx-save-status')).toContainText('Saved to report_v02.docx');
  await reader.getByRole('tab', { name: 'File', exact: true }).click();
  await reader.getByRole('button', { name: 'Export PDF', exact: true }).click();
  await page.getByRole('button', { name: 'Save PDF', exact: true }).click();
  await expect(page.getByTestId('document-conversion-saved')).toBeVisible();
  const calls = (await getTauriCalls(page)).filter((call) => call.cmd === 'glass_docx_export_pdf');
  expect(calls).toHaveLength(1);
  const request = calls[0].args.request as { path: string; html: string; expected_revision: { content_hash: string } };
  expect(request.path).toBe(workingVersion());
  expect(request.expected_revision.content_hash).toBe(bridge.sha(workingVersion()));
  expect(request.html).toContain('Fresh export text');
});

test('DOCX PDF notes fit their authored page without browser list margins adding a page', async ({ page }) => {
  const reader = await openReader(page);
  await mockTauriCommand(page, 'glass_docx_export_pdf', ({ request }) => ({
    path: '/tmp/report_v02.pdf', source_path: (request as { path: string }).path,
    page_count: 2, warnings: [], fidelity: 'glassdocx_browser_layout',
  }));
  await select(page, 'GlassDocx conformance report', 'GlassDocx conformance report'.length);
  await page.keyboard.type(' — save test');
  await expect(reader.getByTestId('glass-docx-save-status')).toContainText('Saved to report_v02.docx');
  await reader.getByRole('tab', { name: 'File', exact: true }).click();
  await reader.getByRole('button', { name: 'Export PDF', exact: true }).click();
  await page.getByRole('button', { name: 'Save PDF', exact: true }).click();
  await expect(page.getByTestId('document-conversion-saved')).toBeVisible();
  const call = (await getTauriCalls(page)).find((candidate) => candidate.cmd === 'glass_docx_export_pdf');
  const request = call!.args.request as { html: string; pages: { width_points: number; height_points: number }[]; expected_text: string[] };
  expect(request.pages).toEqual([{ width_points: 612, height_points: 792 }, { width_points: 612, height_points: 792 }]);
  expect(request.expected_text.join(' ')).toContain('Source: the GlassDocx corpus generator.');
  // report.docx is Letter, 1.25in horizontal margins. Match the host's
  // standards-mode wrapper; rendering a fragment in quirks mode hid this bug.
  const print = await page.context().newPage();
  await print.setViewportSize({ width: 576, height: 1056 });
  await print.setContent(`<!doctype html><html><head><meta charset="utf-8"></head><body>${request.html}</body></html>`);
  await print.emulateMedia({ media: 'print' });
  const pages = await print.locator('section.glassdocx').evaluateAll((sections) => sections.map((section) => ({
    height: section.getBoundingClientRect().height,
    overflow: getComputedStyle(section).overflow,
    notes: Array.from(section.querySelectorAll(':scope > .glass-docx-notes')).map((note) => ({
      bottom: note.getBoundingClientRect().bottom - section.getBoundingClientRect().top,
    })),
  })));
  expect(pages).toHaveLength(2);
  for (const printed of pages) {
    // The export exposes the header/footer band inside the @page area:
    // 792pt minus two 36pt outer margins = 960 CSS pixels, without scaling.
    expect(printed.height).toBeLessThanOrEqual(960);
    expect(printed.overflow).toBe('visible');
    for (const note of printed.notes) expect(note.bottom).toBeLessThanOrEqual(960);
  }
  await print.close();
});

test('right-click insertion uses the clicked Word table cell', async ({ page }) => {
  await bridge.close();
  bridge = await startDocxCoreBridge('native-word/table-roundtrip.docx');
  const reader = await openReader(page);
  await reader.getByTestId('glass-docx-render-root').locator('td p').filter({ hasText: /^Revenue$/ }).first().click({ button: 'right' });
  await page.getByRole('button', { name: 'Insert row below' }).click();
  await settled(page, 1);
  expect(savedTable().rows[2].cells.map((cell) => cell.text)).toEqual(['', '', '']);
});
