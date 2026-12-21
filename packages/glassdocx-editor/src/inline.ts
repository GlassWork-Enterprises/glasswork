import type { DocxAnchor, DocxOperation, DocxRevision, DocxTextPoint, DocxTextRun, DocxTransaction } from '@glasswork/glassdocx/types';

/**
 * In-document typing, compiled to the same retained operations an agent
 * sends. A live editor holds no document model of its own: it compares what
 * a paragraph READS now with the run text the core reported, and the
 * smallest edit that explains the difference is the operation. Offsets are
 * Unicode scalar values, never DOM UTF-16 units.
 */
export type InlineTextEdit =
  | { kind: 'insert'; offset: number; text: string; afterObjects?: number }
  | { kind: 'replace'; start: number; end: number; expectedText: string; text: string };

/** The smallest single edit turning `original` into `next`, or null when
 * they are equal. Only the changed characters are addressed, so every run
 * outside them keeps its bytes and its formatting. */
export function planInlineTextEdit(original: string, next: string): InlineTextEdit | null {
  if (original === next) return null;
  const before = Array.from(original);
  const after = Array.from(next);
  let prefix = 0;
  while (prefix < before.length && prefix < after.length && before[prefix] === after[prefix]) prefix += 1;
  let suffix = 0;
  while (
    suffix < before.length - prefix
    && suffix < after.length - prefix
    && before[before.length - 1 - suffix] === after[after.length - 1 - suffix]
  ) suffix += 1;
  const removed = before.slice(prefix, before.length - suffix).join('');
  const added = after.slice(prefix, after.length - suffix).join('');
  const edit: InlineTextEdit = removed
    ? { kind: 'replace', start: prefix, end: before.length - suffix, expectedText: removed, text: added }
    : { kind: 'insert', offset: prefix, text: added };
  // The offsets above are this module's own arithmetic. Prove them against
  // the strings before anything is sent: an edit that does not reproduce
  // `next` exactly must never reach a document.
  if (applyInlineTextEdit(original, edit) !== next) {
    throw new Error('The typed change could not be mapped to the paragraph text exactly.');
  }
  return edit;
}

/**
 * The smallest edit turning `original` into what a paragraph reads now,
 * given as its `segments`: the text between the note marks and pictures a
 * reader shows in it, which are no text, so `original` holds none of them.
 * Only `segment` changed; the others still read as in `original`. Typing
 * that lands beside a mark or picture says which side
 * (`afterObjects`: how many of those at the caret it follows), which the
 * text alone cannot: "Claim." reads the same with the typing before or
 * after its footnote mark. Null when nothing changed; throws when the
 * segments do not fit `original` that way.
 */
export function planSegmentedTextEdit(original: string, segments: string[], segment: number): InlineTextEdit | null {
  const next = segments.join('');
  if (original === next) return null;
  const head = segments.slice(0, segment).join('');
  const tail = segments.slice(segment + 1).join('');
  if (!Number.isInteger(segment) || segment < 0 || segment >= segments.length
    || original.length < head.length + tail.length || !original.startsWith(head) || !original.endsWith(tail)) {
    throw new Error('The typed change could not be mapped to the paragraph text exactly.');
  }
  const was = original.slice(head.length, original.length - tail.length);
  const local = planInlineTextEdit(was, segments[segment]);
  if (!local) throw new Error('The typed change could not be mapped to the paragraph text exactly.');
  const shift = Array.from(head).length;
  const edit: InlineTextEdit = local.kind === 'replace'
    ? { ...local, start: local.start + shift, end: local.end + shift }
    : { ...local, offset: local.offset + shift };
  if (edit.kind === 'insert') {
    // The objects at the caret: those before the segment when it types at
    // its start (and before any empty segments there), those after it
    // when at its end. A segment boundary IS an object.
    let before = 0;
    if (local.kind === 'insert' && local.offset === 0) {
      for (let at = segment; at > 0; at -= 1) {
        before += 1;
        if (segments[at - 1] !== '') break;
      }
    }
    let after = 0;
    if (local.kind === 'insert' && local.offset === Array.from(was).length) {
      for (let at = segment; at < segments.length - 1; at += 1) {
        after += 1;
        if (segments[at + 1] !== '') break;
      }
    }
    if (before + after > 0) edit.afterObjects = before;
  }
  if (applyInlineTextEdit(original, edit) !== next) {
    throw new Error('The typed change could not be mapped to the paragraph text exactly.');
  }
  return edit;
}

export function applyInlineTextEdit(original: string, edit: InlineTextEdit): string {
  const scalars = Array.from(original);
  return edit.kind === 'insert'
    ? [...scalars.slice(0, edit.offset), edit.text, ...scalars.slice(edit.offset)].join('')
    : [...scalars.slice(0, edit.start), edit.text, ...scalars.slice(edit.end)].join('');
}

/** A DOM caret is counted in UTF-16 units; the core counts scalars. */
export function scalarOffset(text: string, utf16Offset: number): number {
  return Array.from(text.slice(0, Math.max(0, utf16Offset))).length;
}

function requireParagraph(anchor: DocxAnchor): void {
  if (!anchor.paragraphId || anchor.runStart != null || anchor.runEnd != null) {
    throw new Error('Typing needs one identified paragraph.');
  }
}

export function inlineTextOperation(anchor: DocxAnchor, edit: InlineTextEdit): DocxOperation {
  requireParagraph(anchor);
  return edit.kind === 'insert'
    ? { op: 'insert_text', anchor, offset: edit.offset, text: edit.text, ...(edit.afterObjects == null ? {} : { afterObjects: edit.afterObjects }) }
    : { op: 'replace_text_range', anchor, start: edit.start, end: edit.end, expectedText: edit.expectedText, text: edit.text };
}

/** A paste that keeps its formatting: `runs` in order at a caret, each in
 * the face of the text to the caret's left with its own format over it.
 * `afterObjects` as `insert_text`'s, beside a note mark or picture. */
export function formattedTextOperation(anchor: DocxAnchor, { offset, runs, afterObjects }: {
  offset: number;
  runs: DocxTextRun[];
  afterObjects?: number;
}): DocxOperation {
  requireParagraph(anchor);
  if (!Number.isSafeInteger(offset) || offset < 0) throw new Error('The caret position is invalid.');
  if (!runs.length || runs.some((run) => !run.text)) throw new Error('There is no text to paste.');
  return { op: 'insert_formatted_text', anchor, offset, runs, ...(afterObjects == null ? {} : { afterObjects }) };
}

export function splitParagraphOperation(anchor: DocxAnchor, offset: number): DocxOperation {
  requireParagraph(anchor);
  if (!Number.isSafeInteger(offset) || offset < 0) throw new Error('The caret position is invalid.');
  return { op: 'split_paragraph', anchor, offset };
}

export function joinParagraphOperation(anchor: DocxAnchor): DocxOperation {
  requireParagraph(anchor);
  return { op: 'join_paragraph', anchor };
}

/** Type over, delete or paste across paragraphs: the selection from the
 * `start` caret to the `end` caret, in a later paragraph, becomes `text`.
 * `expectedText` is what the selection reads, paragraphs joined with "\n";
 * the core refuses when the document reads otherwise. `text` holds no line
 * break: split the joined paragraph afterwards to paste several lines. */
export function replaceTextSpanOperation(start: DocxTextPoint, end: DocxTextPoint, expectedText: string, text: string): DocxOperation {
  requireParagraph(start.anchor);
  requireParagraph(end.anchor);
  for (const { offset } of [start, end]) {
    if (!Number.isSafeInteger(offset) || offset < 0) throw new Error('The selection is invalid. Select the text again.');
  }
  if (text.includes('\n')) throw new Error('Text typed across paragraphs holds no line break.');
  return { op: 'replace_text_span', start, end, expectedText, text };
}

/**
 * One transaction of live edits. Give each paragraph at most ONE operation:
 * the core verifies every step against the reopened document, and a second
 * step on the same paragraph changes the text the first one promised.
 */
export function liveEditTransaction({ revision, edits, trackChanges }: {
  revision: DocxRevision;
  edits: DocxOperation[];
  trackChanges: boolean;
}): DocxTransaction {
  if (!edits.length) throw new Error('There is nothing to save.');
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits,
  };
}
