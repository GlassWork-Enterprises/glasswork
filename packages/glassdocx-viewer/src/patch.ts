import type { WordDocument } from 'docx-preview';
import type { DocxDescriptor, DocxParagraph } from '@glasswork/glassdocx/types';
import { renderedDocxText } from './selection.js';

/**
 * What a session keeps of the document it drew, so that `patchParagraphs`
 * can tell which paragraphs a save changed, and be sure nothing else did.
 * Everything here fails closed: a part, block or paragraph this cannot
 * account for means a full render.
 */

interface ModelElement {
  type?: string;
  className?: string;
  children?: ModelElement[];
  break?: string;
  fieldRun?: boolean;
  sectionProps?: unknown;
  pageBreakBefore?: boolean;
}

/** The body of docx-preview's parsed model. */
export interface BodyModel { props?: unknown; cssStyle?: unknown; children: ModelElement[] }

export interface DrawnDocument {
  /** Each package entry but the main document: its checksum and size. */
  entries: Map<string, string> | null;
  /** The page setup and background, which belong to no block. */
  body: string;
  /** Each top-level block as parsed, before the renderer changed it. */
  blocks: string[];
  /** For each top-level paragraph, its place among all the body's
   *  paragraphs in closing order, as the core numbers them; null for a
   *  table or another block. */
  places: (number | null)[];
  paragraphCount: number;
}

/** The most paragraphs one patch redraws. */
export const PATCH_LIMIT = 20;
export const MAIN_DOCUMENT = 'word/document.xml';

export function bodyModel(document: WordDocument): BodyModel {
  return (document as unknown as { documentPart: { body: BodyModel } }).documentPart.body;
}

/** Read before the model is marked or drawn: both change it. */
export function readDrawnDocument(document: WordDocument): DrawnDocument {
  const body = bodyModel(document);
  let paragraphCount = 0;
  const count = (element: ModelElement): void => {
    element.children?.forEach(count);
    if (element.type === 'paragraph') paragraphCount += 1;
  };
  const places = body.children.map((block) => {
    count(block);
    return block.type === 'paragraph' ? paragraphCount - 1 : null;
  });
  return {
    entries: packageEntries(document),
    body: fingerprint([body.props, body.cssStyle]),
    blocks: body.children.map(fingerprint),
    places,
    paragraphCount,
  };
}

/** `parent` points back up the tree. */
function fingerprint(value: unknown): string {
  return JSON.stringify(value, (key, child: unknown) => (key === 'parent' ? undefined : child));
}

/** JSZip keeps each entry's CRC-32 and size from the zip directory; null
 *  when one cannot be read. */
function packageEntries(document: WordDocument): Map<string, string> | null {
  const files = (document as unknown as {
    _package?: { _zip?: { files?: Record<string, { dir?: boolean; _data?: { crc32?: number; uncompressedSize?: number } }> } };
  })._package?._zip?.files;
  if (!files) return null;
  const entries = new Map<string, string>();
  for (const [name, file] of Object.entries(files)) {
    if (file.dir || name === MAIN_DOCUMENT) continue;
    const { crc32, uncompressedSize } = file._data ?? {};
    if (crc32 === undefined || uncompressedSize === undefined) return null;
    entries.set(name, `${crc32}:${uncompressedSize}`);
  }
  return entries;
}

/** The top-level blocks that differ, or null when anything outside them
 *  does: another part, the page setup, or the number of paragraphs. */
export function changedBlocks(before: DrawnDocument, after: DrawnDocument): number[] | null {
  if (!before.entries || !after.entries || before.entries.size !== after.entries.size) return null;
  for (const [name, entry] of after.entries) if (before.entries.get(name) !== entry) return null;
  if (before.body !== after.body || before.paragraphCount !== after.paragraphCount
    || before.blocks.length !== after.blocks.length
    || before.places.some((place, index) => place !== after.places[index])) return null;
  return after.blocks.flatMap((block, index) => (block === before.blocks[index] ? [] : [index]));
}

/** The body paragraphs the renderer draws, in the order it draws them. */
export function drawnParagraphs(paragraphs: DocxParagraph[]): DocxParagraph[] {
  return paragraphs.filter((paragraph) => paragraph.partKind === 'main_document' && paragraph.alternate?.branch !== 'fallback');
}

/** The paragraphs that differ in anything but the revision their anchor was
 *  read from, which every save moves; null when they are not the same
 *  paragraphs in the same order. */
export function changedParagraphs(before: DocxParagraph[], after: DocxParagraph[]): DocxParagraph[] | null {
  if (before.length !== after.length
    || before.some((paragraph, index) => paragraph.ordinal !== after[index].ordinal || paragraph.partKind !== after[index].partKind)) return null;
  return after.filter((paragraph, index) => !same(before[index], paragraph));
}

/** `null` and an absent field are the same on the wire. */
function same(left: unknown, right: unknown): boolean {
  if (left === right || (left == null && right == null)) return true;
  if (typeof left !== 'object' || typeof right !== 'object' || !left || !right) return false;
  if (Array.isArray(left) || Array.isArray(right)) {
    return Array.isArray(left) && Array.isArray(right) && left.length === right.length && left.every((item, index) => same(item, right[index]));
  }
  const a = left as Record<string, unknown>;
  const b = right as Record<string, unknown>;
  return [...new Set([...Object.keys(a), ...Object.keys(b)])].every((key) => key === 'revision' || same(a[key], b[key]));
}

const runText = (paragraph: DocxParagraph) => paragraph.runs.map((run) => run.text).join('');

/** Whether the core reads this as plain body text a patch may redraw. */
export function isPlainParagraph(paragraph: DocxParagraph): boolean {
  return paragraph.partKind === 'main_document' && !paragraph.inTable && !paragraph.parentParagraphId && !paragraph.alternate
    && !paragraph.markChange && paragraph.runs.every((run) => !run.change)
    && paragraph.commentIds.length === 0 && paragraph.explicitPageBreaks === 0 && !paragraph.layout?.pageBreakBefore
    // The full render stamps by text, so a paragraph with none has no stamp.
    && runText(paragraph).trim() !== '';
}

/** Whether `after` may take `before`'s place: its list is the same, and it
 *  cannot start or stop starting a page. */
export function keepsPlace(before: DocxParagraph, after: DocxParagraph, node: HTMLElement): boolean {
  if (!same([before.numberingId, before.numberingLevel, before.listLabel], [after.numberingId, after.numberingLevel, after.listLabel])) return false;
  // A style can start a page. The one it had may be why this is first on
  // its page (`PAGE_BREAK_PROBE` answers for the one it has now).
  return same(before.styleId, after.styleId) || node.previousElementSibling !== null || node.closest('section')?.previousElementSibling?.tagName !== 'SECTION';
}

const PLAIN_INLINE = new Set(['bookmarkStart', 'bookmarkEnd', 'text', 'noBreakHyphen', 'symbol']);

/** Whether the renderer's own model of a paragraph holds only text, links,
 *  bookmarks and line breaks: no field, note mark, picture, comment, tracked
 *  change, tab, page break or section break. */
export function isPlainModel(element: ModelElement): boolean {
  if (element.type === 'paragraph') {
    if (element.sectionProps || element.pageBreakBefore) return false;
  } else if (element.type === 'break') {
    return element.break === 'textWrapping';
  } else if (element.type !== 'run' && element.type !== 'hyperlink') {
    return PLAIN_INLINE.has(element.type ?? '');
  }
  return !element.fieldRun && (element.children ?? []).every(isPlainModel);
}

const PLAIN_MARKUP = new Set(['SPAN', 'A', 'BR', 'SUP', 'SUB']);

/** Whether a drawn paragraph reads as the core's, in plain text markup. */
export function isPlainNode(node: HTMLElement, paragraph: DocxParagraph): boolean {
  return node.tagName === 'P' && node.parentElement?.tagName === 'ARTICLE'
    && node.dataset.docxReconstructed === undefined
    && Array.from(node.querySelectorAll('*')).every((element) => PLAIN_MARKUP.has(element.tagName) && !element.matches('.glassdocx-object, .glassdocx-tab-stop, .glassdocx-comment-ref'))
    && !node.ownerDocument.createTreeWalker(node, NodeFilter.SHOW_COMMENT).nextNode()
    && renderedDocxText(node) === runText(paragraph);
}

/** Whether a list numbers the node: the renderer's own class for it. */
export function numberingClass(node: Element): string {
  return Array.from(node.classList).filter((name) => name.startsWith('glassdocx-num-')).join(' ');
}

/** An empty paragraph drawn before each redrawn one: a style that starts a
 *  page (`pageBreakBefore`) then cuts the pages, which the caller sees. */
export const PAGE_BREAK_PROBE = (): ModelElement => ({ type: 'paragraph', children: [] });

/** Paragraphs a tracked change reaches, its formatting changes included. */
export function trackedOrdinals(descriptor: DocxDescriptor): Set<number> {
  return new Set((descriptor.trackedChanges ?? []).flatMap((change) => [...change.paragraphOrdinals, change.paragraphOrdinal ?? -1]));
}

const BODY_MARK = /^glassdocx-body-(\d+)(?: |$)/;

/** Class each top-level paragraph with its block's index, so its node can be
 *  named exactly: text cannot, since paragraphs repeat. */
export function markBodyParagraphs(document: WordDocument): void {
  bodyModel(document).children.forEach((block, index) => {
    if (block.type === 'paragraph') block.className = [`glassdocx-body-${index}`, block.className].filter(Boolean).join(' ');
  });
}

/** Each block's drawn paragraphs (two when a page break splits it), the
 *  marks taken off again. */
export function takeBodyMarks(nodes: Node[]): Map<number, HTMLElement[]> {
  const drawn = new Map<number, HTMLElement[]>();
  for (const section of nodes) {
    if (!(section instanceof HTMLElement)) continue;
    for (const node of section.querySelectorAll<HTMLElement>('article > p')) {
      const classes = node.getAttribute('class') ?? '';
      const mark = BODY_MARK.exec(classes);
      if (!mark) continue;
      const rest = classes.slice(mark[0].length);
      if (rest) node.setAttribute('class', rest);
      else node.removeAttribute('class');
      const index = Number(mark[1]);
      drawn.set(index, [...drawn.get(index) ?? [], node]);
    }
  }
  return drawn;
}
