import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { expect, test, type Page } from '@playwright/test';
import JSZip from 'jszip';
import type { DocxRenderEvidence, GlassDocxViewerSession } from '@glasswork/glassdocx-viewer';

/**
 * `patchParagraphs` against the real core: every document here is saved by
 * the CLI, patched into pages already up, and compared with a full render of
 * the same file. The patch may refuse; it may never draw anything else.
 */
const here = fileURLToPath(new URL('.', import.meta.url));
const sdk = resolve(here, '../../../glassdocx');
const corpus = resolve(sdk, 'crates/glassdocx-core/fixtures/docx');
const prepared = resolve(here, '../../.test-fixtures');
const cli = process.env.GLASSDOCX_CLI
  ?? resolve(process.env.CARGO_TARGET_DIR ?? resolve(sdk, 'target'), 'debug', process.platform === 'win32' ? 'glassdocx.exe' : 'glassdocx');

declare global {
  interface Window {
    session: GlassDocxViewerSession;
  }
}

interface Paragraph {
  ordinal: number; part_kind: string; text: string; in_table: boolean; parent_paragraph_id: string | null; alternate: unknown;
  numbering_id: string | null; mark_change: unknown; comment_ids: string[]; explicit_page_breaks: number;
  anchor: Record<string, unknown>; runs: { text: string; change: unknown }[];
}
interface Inspected { revision: { byte_size: number; content_hash: string }; descriptor: { paragraphs: Paragraph[] } }
interface Saved { path: string; document: Inspected; base64: string }
type Edit = Record<string, unknown>;

// Each test has its own page and files, and there is one per document.
test.describe.configure({ mode: 'parallel' });

let scratch = '';
let saves = 0;
test.beforeEach(() => { scratch = mkdtempSync(join(tmpdir(), 'glassdocx-patch-')); });
test.afterEach(() => rmSync(scratch, { recursive: true, force: true }));

function read(path: string): Saved {
  const document = JSON.parse(execFileSync(cli, ['inspect', path], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, stdio: ['ignore', 'pipe', 'pipe'] })) as Inspected;
  return { path, document, base64: readFileSync(path).toString('base64') };
}

/** The core's save of `edits`; it throws where the core refuses them. */
function save(from: Saved, edits: Edit[], track = false): Saved {
  const transaction = join(scratch, `t${saves += 1}.json`);
  const target = join(scratch, `s${saves}.docx`);
  writeFileSync(transaction, JSON.stringify({ base_revision: from.document.revision, track_changes: track, author: 'patch-tests', date: '2026-12-23T00:00:00Z', edits }));
  const applied = JSON.parse(execFileSync(cli, ['apply', from.path, transaction, target], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, stdio: ['ignore', 'pipe', 'pipe'] }));
  if (!applied.receipt.verification.passed) throw new Error(applied.receipt.verification.checks_failed.join('; '));
  return read(target);
}

/** `from` with one part rewritten by hand, for markup no operation writes. */
async function rewrite(from: Saved, part: string, edit: (xml: string) => string): Promise<Saved> {
  const zip = await JSZip.loadAsync(readFileSync(from.path));
  const xml = await zip.file(part)!.async('string');
  const edited = edit(xml);
  if (edited === xml) throw new Error(`${part} was not changed`);
  // Each entry's own date, so the untouched ones keep their bytes.
  zip.file(part, edited);
  const target = join(scratch, `s${saves += 1}.docx`);
  writeFileSync(target, await zip.generateAsync({ type: 'nodebuffer', compression: 'DEFLATE' }));
  return read(target);
}

const scalars = (text: string) => Array.from(text).length;
const runText = (paragraph: Paragraph) => paragraph.runs.map((run) => run.text).join('');
const find = (saved: Saved, text: string) => {
  const found = saved.document.descriptor.paragraphs.find((paragraph) => paragraph.text === text);
  if (!found) throw new Error(`no paragraph reads ${text}`);
  return found;
};
/** Format the first half of a paragraph, so its runs split. */
const half = (paragraph: Paragraph, format: Edit): Edit => {
  const text = runText(paragraph);
  const end = Math.max(1, Math.floor(scalars(text) / 2));
  return { op: 'format_text_range', anchor: paragraph.anchor, start: 0, end, expected_text: Array.from(text).slice(0, end).join(''), format };
};
const align = (paragraph: Paragraph, alignment: string): Edit => ({ op: 'format_paragraph', anchor: paragraph.anchor, format: { alignment } });

async function open(page: Page, saved: Saved) {
  await page.goto('/tests/browser/?fixture=lists.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  await page.evaluate(async ({ document: data, base64 }) => {
    window.viewer.dispose();
    const { source, descriptor } = window.readDocx(data, base64);
    window.session = await window.GlassDocxViewerSession.render(document.querySelector<HTMLElement>('#document')!, source, descriptor, { openExternalUrl: async () => undefined });
    // docx-preview sets tab widths 500 ms after a render.
    if (document.querySelector('#document .glassdocx-tab-stop')) await new Promise((done) => setTimeout(done, 650));
  }, saved);
}

/** Patch `saved` in; whether it did, and whether a refusal left the pages alone. */
const patch = (page: Page, saved: Saved) => page.evaluate(async ({ document: data, base64 }) => {
  const host = document.querySelector<HTMLElement>('#document')!;
  const before = host.innerHTML;
  const evidence = JSON.stringify(window.session.renderEvidence());
  const { source, descriptor } = window.readDocx(data, base64);
  const patched = await window.session.patchParagraphs(source, descriptor);
  return { patched, untouched: host.innerHTML === before && JSON.stringify(window.session.renderEvidence()) === evidence };
}, saved);

/** The pages and evidence on show, and those of a full render of `saved`. */
const compare = (page: Page, saved: Saved) => page.evaluate(async ({ document: data, base64 }) => {
  const host = document.querySelector<HTMLElement>('#document')!;
  const other = document.createElement('div');
  other.className = host.className;
  host.after(other);
  const { source, descriptor } = window.readDocx(data, base64);
  const fresh = await window.GlassDocxViewerSession.render(other, source, descriptor, { openExternalUrl: async () => undefined });
  // docx-preview sizes a drawn shape a frame after a render, and sets tab
  // widths 500 ms after.
  await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
  if (other.querySelector('.glassdocx-tab-stop')) await new Promise((done) => setTimeout(done, 650));
  // Compared apart from the HTML: a full render sizes a page before its list
  // labels are on it, and docx-preview sizes a drawn shape a frame after it
  // starts drawing, whether or not the shape is on the page by then. Typing
  // leaves its marks on the paragraphs until it is next switched on.
  const read = (root: HTMLElement) => Array.from(root.querySelectorAll('section.glassdocx'), (section) => section.outerHTML
    .replace(/contain-intrinsic-size: auto [\d.]+px/, '').replace(/ (contenteditable|data-docx-editable)="[^"]*"/g, '').replace(/(<svg [^>]*?)( width="\d+" height="\d+")>/g, '$1>'));
  const heights = (root: HTMLElement) => Array.from(root.querySelectorAll<HTMLElement>('section.glassdocx'), (section) => {
    section.style.contentVisibility = 'visible';
    const height = Math.round(section.getBoundingClientRect().height);
    section.style.contentVisibility = 'auto';
    return height;
  });
  // Not the page sizes: a full render reads a page the browser skips (it is
  // off screen) as its estimate plus the padding.
  const unsized = (evidence: DocxRenderEvidence) => ({
    ...evidence, renderMillis: 0, pages: evidence.pages.map(({ pageNumber, anchors }) => ({ pageNumber, anchors })),
  });
  const result = { shown: read(host), full: read(other), evidence: unsized(window.session.renderEvidence()), fullEvidence: unsized(fresh.renderEvidence()), heights: heights(host), fullHeights: heights(other) };
  fresh.dispose();
  other.remove();
  return result;
}, saved);

async function expectAsFullRender(page: Page, saved: Saved, label: string) {
  const { shown, full, evidence, fullEvidence, heights, fullHeights } = await compare(page, saved);
  expect(shown.length, label).toBe(full.length);
  shown.forEach((section, index) => expect(section, `${label}, page ${index + 1}`).toBe(full[index]));
  if (!/<svg /.test(full.join(''))) expect(heights, label).toEqual(fullHeights);
  expect(evidence, label).toEqual(fullEvidence);
}

/** Paragraphs the core reads as plain body text, one of each kind there is. */
function candidates(saved: Saved): Paragraph[] {
  const plain = saved.document.descriptor.paragraphs.filter((paragraph) => paragraph.part_kind === 'main_document' && !paragraph.in_table
    && !paragraph.parent_paragraph_id && !paragraph.alternate && !paragraph.mark_change && !paragraph.comment_ids.length
    && !paragraph.explicit_page_breaks && runText(paragraph).trim() && paragraph.runs.every((run) => !run.change));
  return [...new Set([plain[0], plain.find((paragraph) => paragraph.numbering_id), plain[Math.floor(plain.length / 2)], plain[plain.length - 1]])]
    .filter((paragraph) => paragraph !== undefined);
}

const corpusFiles = (directory: string): string[] => (existsSync(directory) ? readdirSync(directory, { withFileTypes: true }) : [])
  .flatMap((entry) => (entry.isDirectory() ? corpusFiles(join(directory, entry.name)) : entry.name.endsWith('.docx') ? [join(directory, entry.name)] : []));
const fixtures = [...corpusFiles(corpus), ...corpusFiles(prepared).filter((path) => !existsSync(join(corpus, basename(path))))];

for (const fixture of fixtures) {
  const name = fixture.startsWith(corpus) ? fixture.slice(corpus.length + 1) : basename(fixture);
  test(`patched ${name} equals a full render after bold, italic, colour, size and alignment`, async ({ page }, testInfo) => {
    // 200 pages, drawn in full after every step.
    if (name === 'long.docx') test.setTimeout(240_000);
    let base: Saved;
    try { base = read(fixture); } catch { test.skip(true, 'the core does not open this file'); return; }
    await open(page, base);
    let patched = 0;
    let refused = 0;
    let splitSteps = 0;
    let current = base;
    /** Save, patch, compare; a refusal leaves the old pages, so render anew. */
    const step = async (label: string, edits: (saved: Saved) => Edit[]) => {
      let next: Saved;
      try { next = save(current, edits(current)); } catch { return; }
      current = next;
      // A paragraph patch cannot recompute measured page boundaries.
      // Split sections must take the full render path without mutating the DOM.
      if (await page.locator('#document > section[data-docx-flow]').count() > 1) splitSteps += 1;
      const result = await patch(page, next);
      if (result.patched) {
        patched += 1;
        await expectAsFullRender(page, next, `${name}: ${label}`);
      } else {
        refused += 1;
        expect(result.untouched, `${name}: ${label}`).toBe(true);
        await open(page, next);
      }
    };
    const picks = candidates(base).map((paragraph) => paragraph.ordinal);
    const at = (saved: Saved, ordinal: number) => saved.document.descriptor.paragraphs.find((paragraph) => paragraph.ordinal === ordinal)!;
    for (const ordinal of picks) {
      for (const format of [{ bold: true }, { italic: true }, { color: 'C00000' }, { font_size_half_points: 40 }]) {
        await step(`${JSON.stringify(format)} on paragraph ${ordinal}`, (saved) => [half(at(saved, ordinal), format)]);
      }
      await step(`centred paragraph ${ordinal}`, (saved) => [align(at(saved, ordinal), 'center')]);
    }
    await step('all of them at once', (saved) => picks.map((ordinal) => half(at(saved, ordinal), { bold: false, underline: true })));
    // Every step on an unsplit plain document must still take the fast path.
    if (['report.docx', 'lists.docx', 'numbering-formats.docx'].includes(name)) {
      expect([patched, refused]).toEqual([picks.length * 5 + 1 - splitSteps, splitSteps]);
    }
    testInfo.annotations.push({ type: 'patched', description: `${patched} patched, ${refused} refused` });
    // eslint-disable-next-line no-console
    if (process.env.GLASSDOCX_PATCH_REPORT) console.log(`${name}: ${patched} patched, ${refused} refused, ${picks.length} paragraphs`);
  });
}

test.describe('refuses, and leaves the pages alone, when', () => {
  const T = 'Image above is a one-pixel PNG part.';
  const report = () => read(join(corpus, 'report.docx'));
  const paragraphXml = `<w:p><w:r><w:t>${T}</w:t></w:r></w:p>`;
  /** The report with that paragraph's markup replaced. */
  const withParagraph = (xml: string, from = report()) => rewrite(from, 'word/document.xml', (document) => document.replace(paragraphXml, xml));
  const inside = (markup: string) => `<w:p><w:r><w:t>${T}</w:t></w:r>${markup}</w:p>`;
  const bold = (saved: Saved, ordinal: number) => save(saved, [half(saved.document.descriptor.paragraphs[ordinal], { bold: true })]);
  const ordinalOf = (saved: Saved) => saved.document.descriptor.paragraphs.find((paragraph) => paragraph.text.startsWith('Image above'))!.ordinal;

  async function expectRefused(page: Page, before: Saved, after: Saved) {
    await open(page, before);
    expect(await patch(page, after)).toEqual({ patched: false, untouched: true });
  }

  const picture = '<w:r><w:drawing><wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><wp:extent cx="457200" cy="457200"/><wp:docPr id="9" name="Picture 9"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="9" name="image.png"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rId11"/></pic:blipFill><pic:spPr/></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>';
  const stamp = 'w:author="Reviewer" w:date="2026-09-07T00:00:00Z"';
  const field = '<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>';
  const kinds: Record<string, string> = {
    'a tracked insertion': inside(`<w:ins w:id="900" ${stamp}><w:r><w:t> Added.</w:t></w:r></w:ins>`),
    'a tracked formatting change': inside(`<w:r><w:rPr><w:i/><w:rPrChange w:id="901" ${stamp}><w:rPr/></w:rPrChange></w:rPr><w:t> Slanted.</w:t></w:r>`),
    'a comment': `<w:p><w:commentRangeStart w:id="0"/><w:r><w:t>${T}</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r></w:p>`,
    'a page break': inside('<w:r><w:br w:type="page"/></w:r>'),
    'a page break before it': `<w:p><w:pPr><w:pageBreakBefore/></w:pPr><w:r><w:t>${T}</w:t></w:r></w:p>`,
    'a section break': `<w:p><w:pPr><w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr></w:pPr><w:r><w:t>${T}</w:t></w:r></w:p>`,
    'a line Word last laid out on the next page': inside('<w:r><w:lastRenderedPageBreak/><w:t> Over the page.</w:t></w:r>'),
    'a picture': inside(picture),
    'a text box': inside('<w:r><w:pict xmlns:v="urn:schemas-microsoft-com:vml"><v:shape id="box" style="width:120pt;height:40pt"><v:textbox><w:txbxContent><w:p><w:r><w:t>Boxed</w:t></w:r></w:p></w:txbxContent></v:textbox></v:shape></w:pict></w:r>'),
    'a footnote mark': inside('<w:r><w:footnoteReference w:id="1"/></w:r>'),
    'a complex field': inside(field),
    'a simple field': inside('<w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple>'),
    'a tab': inside('<w:r><w:tab/><w:t>After</w:t></w:r>'),
  };
  for (const [kind, xml] of Object.entries(kinds)) {
    test(`the changed paragraph has ${kind}`, async ({ page }) => {
      const before = await withParagraph(xml);
      await expectRefused(page, before, bold(before, ordinalOf(before)));
      // It is that paragraph: another one of the same document is patched.
      const other = bold(before, 1);
      expect((await patch(page, other)).patched).toBe(true);
      await expectAsFullRender(page, other, kind);
    });
  }

  test('the changed paragraph is in a table', async ({ page }) => {
    const before = report();
    await expectRefused(page, before, bold(before, find(before, 'Quarter').ordinal));
  });

  test('the change is to the numbering', async ({ page }) => {
    const before = report();
    const item = '<w:pPr><w:pStyle w:val="ListBullet"/></w:pPr><w:r><w:t>Bulleted beta';
    await expectRefused(page, before, await rewrite(before, 'word/document.xml', (xml) => xml.replace(item, '<w:r><w:t>Bulleted beta')));
  });

  test('the paragraph takes a style that starts a page', async ({ page }) => {
    const styled = await rewrite(report(), 'word/styles.xml', (xml) => xml.replace('</w:styles>',
      '<w:style w:type="paragraph" w:customStyle="1" w:styleId="NewPage"><w:name w:val="New Page"/><w:pPr><w:pageBreakBefore/></w:pPr></w:style></w:styles>'));
    const breaking = await withParagraph(`<w:p><w:pPr><w:pStyle w:val="NewPage"/></w:pPr><w:r><w:t>${T}</w:t></w:r></w:p>`, styled);
    await expectRefused(page, styled, breaking);
    // And when it gives that style up.
    await expectRefused(page, breaking, styled);
  });

  test('a paragraph was added or removed', async ({ page }) => {
    const before = report();
    const longer = await withParagraph(`${paragraphXml}<w:p><w:r><w:t>One more.</w:t></w:r></w:p>`);
    await expectRefused(page, before, longer);
    await expectRefused(page, longer, before);
  });

  test('another part changed, came or went', async ({ page }) => {
    const before = report();
    const after = bold(before, ordinalOf(before));
    const footer = await rewrite(after, 'word/footer1.xml', (xml) => xml.replace('</w:p>', '<w:r><w:t>More</w:t></w:r></w:p>'));
    await expectRefused(page, before, footer);
    const zip = await JSZip.loadAsync(readFileSync(after.path));
    zip.file('customXml/item1.xml', '<note/>');
    const target = join(scratch, 'added.docx');
    writeFileSync(target, await zip.generateAsync({ type: 'nodebuffer' }));
    const added = read(target);
    await expectRefused(page, before, added);
    await expectRefused(page, added, before);
  });

  test('the page setup changed', async ({ page }) => {
    const before = report();
    const after = bold(before, ordinalOf(before));
    await expectRefused(page, before, await rewrite(after, 'word/document.xml', (xml) => xml.replace(/<w:pgSz [^>]*>/, '<w:pgSz w:w="15840" w:h="12240"/>')));
  });

  test('more than twenty paragraphs changed, or none', async ({ page }) => {
    const before = read(join(corpus, 'long.docx'));
    const plain = before.document.descriptor.paragraphs.filter((paragraph) => paragraph.part_kind === 'main_document' && paragraph.text.startsWith('Page '));
    const many = (count: number) => save(before, plain.slice(0, count).map((paragraph) => half(paragraph, { italic: true })));
    await expectRefused(page, before, many(21));
    expect(await patch(page, before)).toEqual({ patched: false, untouched: true });
    expect((await patch(page, many(20))).patched).toBe(true);
  });

  test('the file is not the one described, the host moved on, or typing is on', async ({ page }) => {
    const before = report();
    const after = bold(before, ordinalOf(before));
    await open(page, before);
    expect(await patch(page, { ...after, base64: before.base64 })).toEqual({ patched: false, untouched: true });
    const answers = await page.evaluate(async ({ document: data, base64 }) => {
      const { source, descriptor } = window.readDocx(data, base64);
      const host = document.querySelector<HTMLElement>('#document')!;
      const html = host.innerHTML;
      const movedOn = await window.session.patchParagraphs(source, descriptor, () => false);
      const kept = host.innerHTML === html;
      window.session.enableEditing({ onInput: () => undefined, onBlocked: () => undefined, onStructure: () => ({ allow: true }) } as never);
      const typing = await window.session.patchParagraphs(source, descriptor);
      window.session.disableEditing();
      return { movedOn, kept, typing, then: await window.session.patchParagraphs(source, descriptor) };
    }, after);
    expect(answers).toEqual({ movedOn: false, kept: true, typing: false, then: true });
  });
});

test('a patch keeps the selection, the highlight, the other paragraphs and the thumbnail', async ({ page }) => {
  const before = read(join(corpus, 'report.docx'));
  const target = find(before, 'Image above is a one-pixel PNG part.');
  const after = save(before, [half(target, { bold: true, font_size_half_points: 72 })]);
  await open(page, before);
  const result = await page.evaluate(async ({ was, saved, ordinal }) => {
    const host = document.querySelector<HTMLElement>('#document')!;
    const at = () => host.querySelector<HTMLElement>(`p[data-docx-ordinal="${ordinal}"]`)!;
    const strip = document.createElement('div');
    host.after(strip);
    window.session.mountThumbnail(strip, 1, 160);
    const others = Array.from(host.querySelectorAll('p')).filter((node) => node !== at());
    const old = at();
    const page = old.closest<HTMLElement>('section')!;
    const height = page.style.containIntrinsicSize;
    window.session.highlight(window.readDocx(was.document, was.base64).descriptor.paragraphs[ordinal].anchor);
    const text = old.querySelector('span')!.firstChild!;
    // Backwards, so the direction is seen to survive too.
    getSelection()!.setBaseAndExtent(text, 11, text, 6);
    const { source, descriptor } = window.readDocx(saved.document, saved.base64);
    const patched = await window.session.patchParagraphs(source, descriptor);
    const selection = getSelection()!;
    const copy = Array.from(strip.querySelectorAll('p')).find((node) => node.textContent === at().textContent)!;
    return {
      patched, replaced: at() !== old, othersKept: others.every((node) => node.isConnected),
      // The range's text: WebKit reads a selection's own as empty until the
      // next frame, on a page that is off screen and was just measured.
      selected: selection.getRangeAt(0).toString(), backward: selection.anchorOffset > selection.focusOffset,
      highlighted: at().classList.contains('glass-docx-anchor-highlight'), copied: copy.innerHTML.includes('font-weight'),
      grew: parseFloat(page.style.containIntrinsicSize.replace('auto ', '')) >= parseFloat(height.replace('auto ', '')),
    };
  }, { was: before, saved: after, ordinal: target.ordinal });
  expect(result).toEqual({ patched: true, replaced: true, othersKept: true, selected: 'above', backward: true, highlighted: true, copied: true, grew: true });
});

test('a patch grows its page\'s reserved height with the paragraph', async ({ page }) => {
  // One page of text, so what is reserved follows what is on it.
  let saved = read(join(corpus, 'long.docx'));
  const text = saved.document.descriptor.paragraphs.filter((paragraph) => paragraph.text.startsWith('Page 1 ')).map((paragraph) => paragraph.ordinal);
  await open(page, saved);
  const reserved = () => page.evaluate(() => parseFloat(document.querySelector<HTMLElement>('#document section')!.style.containIntrinsicSize.replace('auto ', '')));
  const before = await reserved();
  saved = save(saved, text.map((ordinal) => half(saved.document.descriptor.paragraphs[ordinal], { font_size_half_points: 144 })));
  expect((await patch(page, saved)).patched).toBe(true);
  expect(await reserved()).toBeGreaterThan(before);
  await expectAsFullRender(page, saved, 'tall paragraphs');
});

test('a patch redraws what was typed since the last render, and native undo cannot bring it back', async ({ page }) => {
  const before = read(join(corpus, 'report.docx'));
  const typed = find(before, '3. Review');
  const target = find(before, 'Image above is a one-pixel PNG part.');
  const text = save(before, [{ op: 'insert_text', anchor: typed.anchor, offset: 0, text: 'ab' }]);
  const after = save(text, [half(text.document.descriptor.paragraphs[target.ordinal], { bold: true })]);
  await open(page, before);
  const edit = () => page.evaluate(() => {
    window.editing = window.session.enableEditing({ onInput: () => undefined, onBlocked: () => undefined, onStructure: () => ({ allow: true }), onUndo: () => false, onRedo: () => false } as never);
  });
  await edit();
  const node = page.locator(`#document p[data-docx-ordinal="${typed.ordinal}"]`);
  await node.click();
  // Not the Home key, which scrolls on macOS.
  await page.evaluate((ordinal) => window.editing!.placeCaret({ ordinal, offset: 0 }), typed.ordinal);
  await page.keyboard.type('ab');
  await expect(node).toHaveText('ab3. Review');
  // As a host does once the typing's own save has landed.
  await page.evaluate(({ document: data, base64 }) => {
    window.session.adoptParagraphs(window.readDocx(data, base64).descriptor.paragraphs);
    window.session.disableEditing();
  }, text);
  expect((await patch(page, after)).patched).toBe(true);
  await expectAsFullRender(page, after, 'typed, then bold elsewhere');
  await edit();
  await node.click();
  for (const key of ['ControlOrMeta+z', 'ControlOrMeta+Shift+z']) {
    await page.keyboard.press(key);
    await expect(node).toHaveText('ab3. Review');
  }
});
