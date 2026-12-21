import { describe, expect, it } from 'vitest';
import type { DocxHeaderFooterRef, DocxSection } from '@/lib/ipc/glassDocx';
import { headerFooterSlotOf, pageHeaderFooterSlot } from '@/lib/docxPageSlot';

const slot = (variant: DocxHeaderFooterRef['variant'], fields: Partial<DocxHeaderFooterRef> = {}): DocxHeaderFooterRef => ({
  variant, shown: true, part: null, inheritedFrom: null, replaceable: true, text: '', ...fields,
});
const section = (ordinal: number, first: number, last: number, fields: Partial<DocxSection> = {}): DocxSection => ({
  ordinal, firstParagraphOrdinal: first, lastParagraphOrdinal: last, start: 'next_page', page: {}, titlePage: false,
  headers: [slot('default', { part: 'word/header1.xml' }), slot('first', { shown: false }), slot('even', { shown: false })],
  footers: [slot('default'), slot('first', { shown: false }), slot('even', { shown: false })],
  ...fields,
});
/** By default the page before drew every ordinal up to this page's first. */
const page = (pageNumber: number, bodyOrdinals: number[], previousOrdinal: number | null = bodyOrdinals[0] > 0 ? bodyOrdinals[0] - 1 : null) => (
  { pageNumber, bodyOrdinals, previousOrdinal });

// Like sections.docx: section 1 (paragraphs 0-5) has a different first page
// and odd and even pages differ; section 2 (6-8) inherits.
const evenSlots = [slot('default', { part: 'word/header1.xml' }), slot('first', { part: 'word/header2.xml' }), slot('even', { part: 'word/header3.xml' })];
const sections = [
  section(0, 0, 5, { titlePage: true, headers: evenSlots }),
  section(1, 6, 8, { headers: [slot('default', { part: 'word/header1.xml', inheritedFrom: 0 }), slot('first', { shown: false }), slot('even', { part: 'word/header3.xml', inheritedFrom: 0 })] }),
];

describe('pageHeaderFooterSlot', () => {
  it('gives the first page of a section with a different first page its first-page slot', () => {
    expect(pageHeaderFooterSlot(sections, 'header', page(1, [0, 1]))).toEqual({ section: 0, variant: 'first' });
  });

  it('gives an even page its even slot while odd and even pages differ, and every other page the default', () => {
    expect(pageHeaderFooterSlot(sections, 'header', page(2, [2, 3]))).toEqual({ section: 0, variant: 'even' });
    expect(pageHeaderFooterSlot(sections, 'header', page(3, [4, 5]))).toEqual({ section: 0, variant: 'default' });
    // Section 2 has no different first page; its even pages still differ.
    expect(pageHeaderFooterSlot(sections, 'header', page(4, [6, 7]))).toEqual({ section: 1, variant: 'even' });
    expect(pageHeaderFooterSlot(sections, 'header', page(5, [8]))).toEqual({ section: 1, variant: 'default' });
    // Without odd and even pages an even page is a default one.
    const plain = [section(0, 0, 5)];
    expect(pageHeaderFooterSlot(plain, 'footer', page(2, [2, 3]))).toEqual({ section: 0, variant: 'default' });
  });

  it('gives a section\'s first paragraph split over two pages the first-page slot on its first page only', () => {
    expect(pageHeaderFooterSlot(sections, 'header', page(1, [0]))).toEqual({ section: 0, variant: 'first' });
    expect(pageHeaderFooterSlot(sections, 'header', page(3, [0, 1], 0))).toEqual({ section: 0, variant: 'default' });
    // The same in a later section: its first paragraph started on the page before.
    const later = [section(0, 0, 5), section(1, 6, 8, { titlePage: true })];
    expect(pageHeaderFooterSlot(later, 'header', page(4, [6, 7], 5))).toEqual({ section: 1, variant: 'first' });
    expect(pageHeaderFooterSlot(later, 'header', page(5, [6, 7], 6))).toEqual({ section: 1, variant: 'default' });
  });

  it('gives a section whose first paragraph is empty, and so drawn with no ordinal, its first-page slot on its first page', () => {
    // A cover page that opens with a blank line: ordinal 0 is drawn unstamped.
    const cover = [section(0, 0, 3, { titlePage: true })];
    expect(pageHeaderFooterSlot(cover, 'header', page(1, [1, 2], null))).toEqual({ section: 0, variant: 'first' });
    expect(pageHeaderFooterSlot(cover, 'header', page(2, [3], 2))).toEqual({ section: 0, variant: 'default' });
    // A later section opening with a blank line: no earlier page drew 6 or beyond.
    const later = [section(0, 0, 5), section(1, 6, 8, { titlePage: true })];
    expect(pageHeaderFooterSlot(later, 'header', page(3, [7, 8], 5))).toEqual({ section: 1, variant: 'first' });
  });

  it('starts a one-section document on page 1 only, whatever its pages draw', () => {
    const one = [section(0, 0, 3, { titlePage: true })];
    // A footer on page 1 with no body paragraph stamped: still page 1.
    expect(pageHeaderFooterSlot(one, 'footer', page(1, [], null))).toEqual({ section: 0, variant: 'first' });
    // A picture-only cover page draws no ordinal; page 2 is not the first.
    expect(pageHeaderFooterSlot(one, 'header', page(2, [0, 1], null))).toEqual({ section: 0, variant: 'default' });
    expect(pageHeaderFooterSlot(one, 'header', page(3, [], 3))).toEqual({ section: 0, variant: 'default' });
  });

  it('reads the section from the page\'s first body paragraph for a header and its last for a footer', () => {
    // Page 3 runs from section 1 into section 2.
    expect(pageHeaderFooterSlot(sections, 'header', page(3, [5, 6]))).toEqual({ section: 0, variant: 'default' });
    expect(pageHeaderFooterSlot(sections, 'footer', page(3, [5, 6]))).toEqual({ section: 1, variant: 'default' });
  });

  it('names no section for an unmapped page of several sections, and section 1 for a one-section document', () => {
    expect(pageHeaderFooterSlot(sections, 'header', page(4, []))).toBeNull();
    expect(pageHeaderFooterSlot(sections, 'header', page(4, [40]))).toBeNull();
    expect(pageHeaderFooterSlot([section(0, 0, 5)], 'header', page(4, []))).toEqual({ section: 0, variant: 'default' });
  });
});

describe('headerFooterSlotOf', () => {
  it('is the section\'s slot of that kind and variant, inherited parts included', () => {
    expect(headerFooterSlotOf(sections, 'header', { section: 1, variant: 'default' })).toMatchObject({ part: 'word/header1.xml', inheritedFrom: 0 });
    expect(headerFooterSlotOf(sections, 'footer', { section: 0, variant: 'first' })).toMatchObject({ part: null, shown: false });
    expect(headerFooterSlotOf(sections, 'header', { section: 4, variant: 'default' })).toBeNull();
  });
});
