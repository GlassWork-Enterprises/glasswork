import type { PdfRect } from './geometry.js';

/** One page's share of a text selection: the PDF-point bboxes of the
 *  selected text spans, in document order. */
export interface PdfTextSelection {
  pageNumber: number;
  rects: Array<[number, number, number, number]>;
}

/** The `data-bbox` value a selectable text span carries: its PDF-point
 *  bbox, comma-joined. `selectedPageRects` reads it back. */
export function spanBboxAttribute(bbox: PdfRect): string {
  return bbox.join(',');
}

/** The page and span rects a DOM selection covers, or null when the
 *  selection is collapsed or touches no span.
 *
 *  Each span must carry `data-bbox` (`spanBboxAttribute`) and sit inside
 *  an element carrying its page's `data-page-number`. A span counts when
 *  the selection touches any part of it, so the rects are whole spans, not
 *  the selected characters. A selection across pages yields the page
 *  holding the most selected spans, the first such page on a tie. */
export function selectedPageRects(selection: Selection, spans: Iterable<Element>): PdfTextSelection | null {
  if (selection.isCollapsed) return null;
  const byPage = new Map<number, Array<[number, number, number, number]>>();
  for (const span of spans) {
    if (!selection.containsNode(span, true)) continue;
    const bbox = span.getAttribute('data-bbox')?.split(',').map(Number);
    const pageNumber = Number(span.closest('[data-page-number]')?.getAttribute('data-page-number'));
    if (!bbox || bbox.length !== 4 || !bbox.every(Number.isFinite) || !Number.isInteger(pageNumber)) continue;
    const rects = byPage.get(pageNumber) ?? [];
    rects.push(bbox as [number, number, number, number]);
    byPage.set(pageNumber, rects);
  }
  let best: PdfTextSelection | null = null;
  for (const [pageNumber, rects] of byPage) {
    if (!best || rects.length > best.rects.length) best = { pageNumber, rects };
  }
  return best;
}
