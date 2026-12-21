export * from '@glasswork/glassdocx-editor';
import { tableTransaction as buildTableTransaction } from '@glasswork/glassdocx-editor';
import type { DocxAnchor, DocxRevision, DocxTransaction } from '@glasswork/glassdocx/types';
import { parseTsv } from '@/lib/tsv';

/** GlassWork clipboard adapter; the public editor accepts parsed cells. */
export function tableTransaction({ text, ...options }: {
  revision: DocxRevision;
  after?: DocxAnchor | null;
  text: string;
  headerRow: boolean;
  trackChanges?: boolean;
}): DocxTransaction {
  if (!text.trim()) throw new Error('Paste table cells before inserting.');
  return buildTableTransaction({ ...options, rows: parseTsv(text) });
}

/** Whether any search result was read from a revision other than
 *  `revision`. A save (typing, a ribbon edit) leaves results like that: a
 *  hit's anchor carries the query, not its paragraph's text, so
 *  `rereadAnchors` cannot vouch for it and the core refuses a Replace
 *  scoped to it. */
export function searchHitsAreStale(hits: { anchor: DocxAnchor }[], revision: DocxRevision): boolean {
  const current = revision.contentHash.slice(0, 16);
  return hits.some((hit) => hit.anchor.revision != null && hit.anchor.revision !== current);
}

type DocxParagraphRead = { anchor: DocxAnchor; text: string };

/** How a part's paragraph text is compared: as the core compares it when it
 *  derives a paragraph id, with whitespace runs collapsed. */
const sharedTextKey = (part: string, text: string) => `${part}\0${text.trim().split(/\s+/).join(' ')}`;

/** Add to `shared` every text that one part of `paragraphs` holds more than
 *  once. Call it for each revision a reader shows, so `rereadAnchors` knows
 *  which anchors had a twin when they were read. */
export function noteSharedTexts(shared: Set<string>, paragraphs: DocxParagraphRead[]): void {
  const seen = new Set<string>();
  for (const paragraph of paragraphs) {
    const key = sharedTextKey(paragraph.anchor.part, paragraph.text);
    if (seen.has(key)) shared.add(key);
    seen.add(key);
  }
}

/** Re-read a transaction's anchors from `base`, the document it is about to
 *  apply to. An edit composed before unsaved typing was saved carries
 *  anchors stamped with the earlier revision, and the core refuses those.
 *  An anchor is re-read only when `base` still holds exactly one paragraph
 *  with its part, id and text, and that text never had a twin in the part:
 *  not in `base`, and not in any revision noted in `shared`. Ids come from
 *  text and place, so typing in one twin hands its id to the other. Any
 *  other stale anchor is left as it is, for the core to refuse. */
export function rereadAnchors<T>(transaction: T, base: { revision: DocxRevision; paragraphs: DocxParagraphRead[] }, shared: ReadonlySet<string>): T {
  const current = base.revision.contentHash.slice(0, 16);
  const reread = (value: unknown): unknown => {
    if (Array.isArray(value)) return value.map(reread);
    if (!value || typeof value !== 'object') return value;
    const record = value as Record<string, unknown>;
    if (record.kind === 'docx' && typeof record.part === 'string') {
      const anchor = record as unknown as DocxAnchor;
      if (!anchor.revision || anchor.revision === current || !anchor.paragraphId) return value;
      const inPart = base.paragraphs.filter((paragraph) => paragraph.anchor.part === anchor.part);
      const named = inPart.filter((paragraph) => paragraph.anchor.paragraphId === anchor.paragraphId);
      if (named.length !== 1 || named[0].anchor.revision !== current) return value;
      if (anchor.text != null && anchor.text !== named[0].anchor.text) return value;
      const key = sharedTextKey(anchor.part, named[0].text);
      if (shared.has(key)) return value;
      if (inPart.filter((paragraph) => sharedTextKey(anchor.part, paragraph.text) === key).length !== 1) return value;
      return { ...anchor, revision: current, textVersion: named[0].anchor.textVersion ?? anchor.textVersion };
    }
    return Object.fromEntries(Object.entries(record).map(([key, entry]) => [key, reread(entry)]));
  };
  return reread(transaction) as T;
}
