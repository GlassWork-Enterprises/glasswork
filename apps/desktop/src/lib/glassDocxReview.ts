import type { DocxParagraph } from '@/lib/ipc/glassDocx';

/**
 * Reading a review REFUSAL back into the user's terms.
 *
 * `accept_changes`/`reject_changes` plan every part before writing any of
 * them, so a change the core cannot resolve refuses the whole transaction
 * and nothing is written. That is designed behaviour, not a failure — but
 * the message the core produces is written for a caller who can read
 * WordprocessingML:
 *
 *   edit 1 of 1 (accept_changes): refused, 1 change(s) cannot be resolved:
 *   [1] word/document.xml: w:del by Commenter (id 241, 2026-09-09T00:00:00Z)
 *   at w:document/w:body/w:p/w:del: dropping its content would remove
 *   comment reference 0; delete the comment in Word first
 *
 * This module keeps that message intact for the disclosure and pulls out
 * the two things a person acts on: how many changes are stuck, and whose
 * they are. It parses, it never rewrites — an entry whose shape it does not
 * recognise keeps its own words.
 */

/** One tracked change the core refused to resolve. */
export interface DocxRefusedChange {
  /** The `w:author` the core named, when it named one. */
  author: string | null;
  /** The core's reason with the part name and the XML path removed. */
  reason: string;
  /** The core's entry verbatim — part, element, revision id and path. */
  raw: string;
}

export interface DocxReviewRefusal {
  /** How many tracked changes could not be resolved. */
  count: number;
  changes: DocxRefusedChange[];
  /** The whole message the core returned. */
  raw: string;
}

/** `refused, N change(s) cannot be resolved: [1] … [2] …` — the shape
 *  `DocxDocument::apply` produces for a review it planned and rejected.
 *  Any other failure (a stale revision, an unreadable file) is an error,
 *  not a refusal, and must keep the error presentation. */
const REFUSAL = /refused,\s*(\d+)\s*change\(s\) cannot be resolved:\s*(.+)$/s;
const ENTRY_SEPARATOR = /\s*\[\d+\]\s*/;
const PART_PREFIX = /^[^\s:]+:\s*/;
/** `[part: ]w:<element>[ by <author>][ (id …, <date>)] at <xpath>: <reason>` */
const ENTRY = /^(?:[^\s:]+:\s*)?w:\w+(?:\s+by\s+(.+?))?(?:\s*\([^)]*\))?\s+at\s+\S+?:\s+(.+)$/s;

export function parseReviewRefusal(message: string): DocxReviewRefusal | null {
  const match = REFUSAL.exec(message);
  if (!match) return null;
  const changes: DocxRefusedChange[] = match[2]
    .split(ENTRY_SEPARATOR)
    .map((entry) => entry.trim())
    .filter(Boolean)
    .map((raw) => {
      const parsed = ENTRY.exec(raw);
      return {
        author: parsed?.[1]?.trim() || null,
        reason: (parsed?.[2] ?? raw.replace(PART_PREFIX, '')).trim(),
        raw,
      };
    });
  if (!changes.length) return null;
  return { count: Number(match[1]) || changes.length, changes, raw: message };
}

export interface DocxChangeAuthor {
  author: string;
  /** Run and paragraph-mark revisions this author owns in the read model. */
  count: number;
}

/**
 * The authors of the tracked changes the READ MODEL carries — run changes
 * and paragraph-mark changes. It is deliberately not a claim about every
 * revision in the package: table row marks, `*Change` property records and
 * `numberingChange` are resolved by the core but have no run to hang on, so
 * an author who owns only those does not appear here. That is why this list
 * is offered as a next step after a refusal rather than as the document's
 * author roster.
 */
export function trackedChangeAuthors(paragraphs: DocxParagraph[]): DocxChangeAuthor[] {
  const counts = new Map<string, number>();
  for (const paragraph of paragraphs) {
    const changes = paragraph.runs.map((run) => run.change).concat(paragraph.markChange);
    for (const change of changes) {
      const author = change?.author?.trim();
      if (author) counts.set(author, (counts.get(author) ?? 0) + 1);
    }
  }
  return [...counts.entries()]
    .map(([author, count]) => ({ author, count }))
    .sort((left, right) => right.count - left.count || left.author.localeCompare(right.author));
}
