import type { WordDocument } from 'docx-preview';

interface ModelElement { type?: string; className?: string; children?: ModelElement[] }
interface HeaderFooterReference { type?: string; id?: string }
interface SectionProperties { headerRefs?: HeaderFooterReference[]; footerRefs?: HeaderFooterReference[]; titlePage?: boolean }

/** A relationship id no package carries: docx-preview finds no part for it
 *  and draws nothing. */
const NO_PART = 'glassdocx-no-first-page-part';

/** The header and footer parts of a parsed model, as marked: each part's
 *  path, and how many paragraphs the renderer read in it. */
export interface HeaderFooterModel {
  paths: string[];
  counts: number[];
}

/** `glassdocx-hf-<part>-<index>`: the part (its place in `paths`) and the
 *  paragraph's place in that part. */
const MARK = /(?:^|\s)glassdocx-hf-(\d+)-(\d+)(?=\s|$)/;

/**
 * Class every paragraph of each header and footer part in the parsed model
 * with its part and its place in that part, in closing order as the core
 * numbers them (a text box's paragraphs before the paragraph holding it).
 * docx-preview draws a paragraph as one `<p>` carrying its model's class,
 * and draws a part again on every page that shows it, so each copy names
 * its paragraph exactly: text cannot, because an empty paragraph has none
 * and two parts may hold the same words.
 */
export function markHeaderFooterParagraphs(document: WordDocument): HeaderFooterModel {
  const model = document as unknown as { parts?: { path?: string; rootElement?: ModelElement }[] };
  const marked: HeaderFooterModel = { paths: [], counts: [] };
  for (const part of model.parts ?? []) {
    const root = part.rootElement;
    if (!part.path || !root || (root.type !== 'header' && root.type !== 'footer')) continue;
    const key = marked.paths.push(part.path) - 1;
    let index = 0;
    const visit = (element: ModelElement): void => {
      (element.children ?? []).forEach(visit);
      if (element.type === 'paragraph') {
        element.className = [element.className, `glassdocx-hf-${key}-${index}`].filter(Boolean).join(' ');
        index += 1;
      }
    };
    (root.children ?? []).forEach(visit);
    marked.counts.push(index);
  }
  return marked;
}

/** Which header or footer paragraph a rendered `<p>` is: its part's path,
 *  its place in that part, and how many the renderer read there. Null for
 *  a node `markHeaderFooterParagraphs` did not mark. */
export function headerFooterPlace(node: Element, model: HeaderFooterModel): { part: string; index: number; count: number } | null {
  const mark = MARK.exec(node.getAttribute('class') ?? '');
  if (!mark) return null;
  const key = Number(mark[1]);
  const part = model.paths[key];
  return part === undefined ? null : { part, index: Number(mark[2]), count: model.counts[key] };
}

/**
 * docx-preview draws a section's even-page header and footer on every even
 * page; it never reads `w:evenAndOddHeaders`, the document's switch for
 * them. Where the core says that switch is off, the even-page references
 * leave the disposable render model, so even pages show the default ones,
 * as Word draws them. The retained OOXML is untouched.
 */
export function hideEvenPageHeaderFooters(document: WordDocument): void {
  const body = (document as unknown as {
    documentPart?: { body?: { props?: SectionProperties; children?: { sectionProps?: SectionProperties }[] } };
  }).documentPart?.body;
  const sections = [body?.props, ...(body?.children ?? []).map((child) => child.sectionProps)];
  for (const section of sections) {
    if (!section) continue;
    if (section.headerRefs) section.headerRefs = section.headerRefs.filter((reference) => reference.type !== 'even');
    if (section.footerRefs) section.footerRefs = section.footerRefs.filter((reference) => reference.type !== 'even');
  }
}

/**
 * A section with a different first page (`w:titlePg`) that declares no
 * first-page header shows the latest earlier section's, as Word links it,
 * or none where no earlier section declares one: Word leaves that first
 * page's header blank, ready to type in. docx-preview draws the section's
 * default header there instead. So each such section gets the reference it
 * shows in the disposable render model: the earlier section's, or one
 * naming no part, which docx-preview draws as nothing. Footers likewise.
 * The retained OOXML is untouched.
 */
export function blankUndeclaredFirstPageHeaderFooters(document: WordDocument): void {
  const body = (document as unknown as {
    documentPart?: { body?: { props?: SectionProperties; children?: { sectionProps?: SectionProperties }[] } };
  }).documentPart?.body;
  // In document order: each section break's properties, then the body's,
  // which close the last section.
  const sections = [...(body?.children ?? []).map((child) => child.sectionProps), body?.props];
  for (const kind of ['headerRefs', 'footerRefs'] as const) {
    let linked: HeaderFooterReference | null = null;
    for (const section of sections) {
      if (!section) continue;
      const own = section[kind]?.find((reference) => reference.type === 'first');
      if (own) linked = own;
      else if (section.titlePage) (section[kind] ??= []).push(linked ?? { type: 'first', id: NO_PART });
    }
  }
}
