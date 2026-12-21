import type { DocxHeaderFooterKind, DocxHeaderFooterRef, DocxHeaderFooterVariant, DocxSection } from '@/lib/ipc/glassDocx';

/** One rendered page, as `pageHeaderFooterSlot` needs it. */
export interface DocxPageFacts {
  /** One-based, in the order the pages are drawn. */
  pageNumber: number;
  /** The body paragraph ordinals the page draws, in order. */
  bodyOrdinals: number[];
  /** The highest body paragraph ordinal any earlier page draws; null when
   *  none does. A paragraph split over pages repeats its ordinal on the
   *  next, and an empty or picture-only paragraph is drawn with none. */
  previousOrdinal: number | null;
}

/** Which section's header or footer, and which variant of it, a page
 *  shows: Word's rule, read from the core's `sections`. */
export interface DocxPageSlot {
  /** Zero-based, as `sections` numbers them. */
  section: number;
  variant: DocxHeaderFooterVariant;
}

/**
 * The header or footer slot a page shows. Its section is the one holding
 * the page's first body paragraph (its last, for a footer). Its variant is
 * `first` on the page that starts a section with a different first page,
 * `even` on an even page while odd and even pages differ, and `default`
 * otherwise. Null when the document has several sections and none holds
 * the page's paragraphs: guessing section 1 would edit another section's
 * header. One section is section 1 whatever the page draws.
 *
 * Page 1 starts every section it shows. A later page starts a later
 * section when no earlier page draws that section's paragraphs, read from
 * ordinals rather than from the section's first paragraph, which may be
 * empty or a picture and so drawn with none. Section 1 starts on page 1
 * only, so a cover page drawn with no ordinal leaves page 2 its default.
 */
export function pageHeaderFooterSlot(sections: DocxSection[], kind: DocxHeaderFooterKind, page: DocxPageFacts): DocxPageSlot | null {
  const ordinal = kind === 'header' ? page.bodyOrdinals[0] : page.bodyOrdinals.at(-1);
  const matched = ordinal === undefined ? -1 : sections.findIndex((entry) => entry.firstParagraphOrdinal !== null
    && entry.lastParagraphOrdinal !== null && entry.firstParagraphOrdinal <= ordinal && ordinal <= entry.lastParagraphOrdinal);
  if (matched < 0 && sections.length > 1) return null;
  const section = Math.max(0, matched);
  const entry = sections[section];
  const first = entry?.firstParagraphOrdinal ?? null;
  const startsSection = page.pageNumber === 1
    || (section > 0 && first !== null && (page.previousOrdinal === null || page.previousOrdinal < first));
  if (entry?.titlePage && startsSection) return { section, variant: 'first' };
  const even = slotsOf(entry, kind)?.find((slot) => slot.variant === 'even');
  return { section, variant: page.pageNumber % 2 === 0 && even?.shown ? 'even' : 'default' };
}

/** A section's header or footer slot of one variant. */
export function headerFooterSlotOf(sections: DocxSection[], kind: DocxHeaderFooterKind, slot: DocxPageSlot): DocxHeaderFooterRef | null {
  return slotsOf(sections[slot.section], kind)?.find((entry) => entry.variant === slot.variant) ?? null;
}

function slotsOf(section: DocxSection | undefined, kind: DocxHeaderFooterKind): DocxHeaderFooterRef[] | undefined {
  return kind === 'header' ? section?.headers : section?.footers;
}
