import type { DocxAlignment, DocxAnchor, DocxBreakKind, DocxChangeIdentity, DocxFieldSpec, DocxHeaderFooterKind, DocxHeaderFooterVariant, DocxNoteKind, DocxOperation, DocxPageSetup, DocxParagraphFormat, DocxRevision, DocxRunFormat, DocxTableAction, DocxTransaction, DocxTextRange } from '@glasswork/glassdocx/types';
export type { DocxTextRange } from '@glasswork/glassdocx/types';

/** Core character offsets are Unicode scalar values, never DOM UTF-16 units. */


export function textRangeTransaction({ revision, anchor, range, text, comment = false, trackChanges = false }: {
  revision: DocxRevision;
  anchor: DocxAnchor;
  range: DocxTextRange;
  text: string;
  comment?: boolean;
  trackChanges?: boolean;
}): DocxTransaction {
  if (!anchor.paragraphId || anchor.runStart != null || anchor.runEnd != null) {
    throw new Error('Select text in one identified paragraph before editing.');
  }
  if (!Number.isSafeInteger(range.start) || !Number.isSafeInteger(range.end)
      || range.start < 0 || range.end <= range.start
      || Array.from(range.expectedText).length !== range.end - range.start) {
    throw new Error('The selected text range is invalid. Select the text again.');
  }
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges: comment ? false : trackChanges,
    author: null,
    edits: [{ op: comment ? 'add_comment_text_range' : 'replace_text_range', anchor, ...range, text }],
  };
}

/** Replace every match of `find` in the main document body, or in the
 * `scope` paragraph only (the reader's Replace), as one core operation: the
 * core finds the matches, skips the ones it cannot rewrite and names why. */
export function replaceAllTransaction({ revision, find, replace, matchCase = false, wholeWord = false, scope = null, trackChanges = false }: {
  revision: DocxRevision;
  find: string;
  replace: string;
  matchCase?: boolean;
  wholeWord?: boolean;
  scope?: DocxAnchor | null;
  trackChanges?: boolean;
}): DocxTransaction {
  if (!find) throw new Error('Enter the text to find.');
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{ op: 'replace_all_text', find, replace, matchCase, wholeWord, scope, maxReplacements: null }],
  };
}

/** Format exactly the selected characters: a toggle (bold, italic,
 * underline, strike) or a value (font, size, colour, highlight, position). */
export function formatTextRangeTransaction({ revision, anchor, range, format, trackChanges = false }: {
  revision: DocxRevision;
  anchor: DocxAnchor;
  range: DocxTextRange;
  format: DocxRunFormat;
  trackChanges?: boolean;
}): DocxTransaction {
  if (!anchor.paragraphId || anchor.runStart != null || anchor.runEnd != null) {
    throw new Error('Select text in one identified paragraph before formatting.');
  }
  if (!Object.values(format).some((value) => value != null)) throw new Error('Choose a format to apply.');
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{ op: 'format_text_range', anchor, ...range, format }],
  };
}

/** Format one or more whole paragraphs — each its own operation, so every
 * paragraph is verified on reopen. `format` is one format for all, or one
 * per paragraph (Increase Indent steps each from its own indent). Style,
 * alignment and list read the same in both spellings; the layout fields
 * (indent, spacing, keep and page-break settings) are camelCase here. */
export function formatParagraphsTransaction({ revision, anchors, format, trackChanges = false }: {
  revision: DocxRevision;
  anchors: DocxAnchor[];
  format: DocxParagraphFormat | ((anchor: DocxAnchor) => DocxParagraphFormat);
  trackChanges?: boolean;
}): DocxTransaction {
  if (!anchors.length) throw new Error('Place the caret in a paragraph before formatting.');
  const edits = anchors.map((anchor) => {
    const chosen = typeof format === 'function' ? format(anchor) : format;
    if (!Object.values(chosen).some((value) => value != null)) throw new Error('Choose a format to apply.');
    return { op: 'format_paragraph' as const, anchor, format: chosen };
  });
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits,
  };
}

const LINK = /^(https?:\/\/|mailto:)\S+$/i;

/** Make exactly the selected characters a link. `trackChanges` is passed
 * through as asked: the core refuses a tracked link by name rather than
 * saving it untracked, because Word's tracked link rejects away the text
 * it links. */
export function hyperlinkTransaction({ revision, anchor, range, url, trackChanges = false }: {
  revision: DocxRevision;
  anchor: DocxAnchor;
  range: DocxTextRange;
  url: string;
  trackChanges?: boolean;
}): DocxTransaction {
  if (!anchor.paragraphId) throw new Error('Select text in one identified paragraph before adding a link.');
  const address = url.trim();
  if (!LINK.test(address)) throw new Error('Enter an address starting with https://, http:// or mailto:');
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{ op: 'insert_hyperlink', anchor, ...range, url: address }],
  };
}

/** A footnote or endnote whose reference mark sits at the caret. Tracked,
 * the core records the reference and the note's text as insertions, as
 * Word does. */
export function noteTransaction({ revision, kind, anchor, offset, text, trackChanges = false }: {
  revision: DocxRevision;
  kind: DocxNoteKind;
  anchor: DocxAnchor;
  offset: number;
  text: string;
  trackChanges?: boolean;
}): DocxTransaction {
  if (!anchor.paragraphId) throw new Error('Place the caret in a paragraph before adding a note.');
  if (!text.trim()) throw new Error('Write the note before adding it.');
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{ op: 'insert_note', kind, anchor, offset, text: text.trim() }],
  };
}

/** One header or footer slot: section `section`'s `variant` (zero-based
 * as `sections` numbers them; `null` is the first section). `lines` are
 * paragraphs, one each; a single line travels as `text`, and a field left
 * at its default is left out, so a one-line default is the row it always
 * was. Blank (no text, no page number), it leaves the empty header or
 * footer a reader types into: the core clears the text of one the section
 * declares (Word's Remove Header), creates one where it shows none, and
 * refuses where it inherits one. With `trackChanges` the core still saves
 * it, untracked, and its receipt says so; the receipt also warns of pages
 * that do not show it. */
export function headerFooterTransaction({ revision, kind, text = '', lines = [], pageNumber, pageCount = false, alignment = null, variant = 'default', section = null, trackChanges = false }: {
  revision: DocxRevision;
  kind: DocxHeaderFooterKind;
  text?: string;
  lines?: string[];
  pageNumber: boolean;
  /** " of " and the page count after the page number. */
  pageCount?: boolean;
  alignment?: DocxAlignment | null;
  variant?: DocxHeaderFooterVariant;
  section?: number | null;
  trackChanges?: boolean;
}): DocxTransaction {
  const written = lines.length > 1 ? lines : [lines[0] ?? text];
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{
      op: 'set_header_footer', kind, text: written.length > 1 ? '' : written[0], pageNumber, alignment,
      ...(variant === 'default' ? {} : { variant }),
      ...(section == null ? {} : { section }),
      ...(written.length > 1 ? { lines: written } : {}),
      ...(pageCount ? { pageCount } : {}),
    }],
  };
}

/** Word's Header & Footer options for section `section` (zero-based as
 * `sections` numbers them; `null` is the first): Different First Page, and
 * Different Odd & Even Pages for the whole document, each on or off; one
 * left undefined is left alone. Only the switches change: a first-page or
 * even-page header turned off stays and shows again when turned back on.
 * With `trackChanges` the core still saves them, untracked, and its receipt
 * says so. */
export function headerFooterOptionsTransaction({ revision, section = null, differentFirstPage, differentOddEven, trackChanges = false }: {
  revision: DocxRevision;
  section?: number | null;
  differentFirstPage?: boolean;
  differentOddEven?: boolean;
  trackChanges?: boolean;
}): DocxTransaction {
  if (differentFirstPage == null && differentOddEven == null) throw new Error('Choose a header and footer option to change.');
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{
      op: 'set_header_footer_options',
      ...(section == null ? {} : { section }),
      ...(differentFirstPage == null ? {} : { differentFirstPage }),
      ...(differentOddEven == null ? {} : { differentOddEven }),
    }],
  };
}

/** Every section's page, or only `section`'s (zero-based as `sections`
 * numbers them; `null` is every section, the row it always was). With
 * `trackChanges` the core still saves page setup, untracked, and its
 * receipt says so. */
export function pageSetupTransaction({ revision, setup, section = null, trackChanges = false }: {
  revision: DocxRevision;
  setup: DocxPageSetup;
  section?: number | null;
  trackChanges?: boolean;
}): DocxTransaction {
  if (!setup.orientation && !setup.size && !setup.margins) throw new Error('Choose a page setting to change.');
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{ op: 'set_page_setup', setup, ...(section == null ? {} : { section }) }],
  };
}

/** Word's Layout > Breaks at a caret: a page or column break, or a section
 * break that splits the paragraph there. Tracked, a page or column break is
 * an insertion; the core refuses a tracked section break by name. */
export function breakTransaction({ revision, anchor, offset, kind, trackChanges = false }: {
  revision: DocxRevision;
  anchor: DocxAnchor;
  offset: number;
  kind: DocxBreakKind;
  trackChanges?: boolean;
}): DocxTransaction {
  if (!anchor.paragraphId || anchor.runStart != null || anchor.runEnd != null) {
    throw new Error('Place the caret in a paragraph before adding a break.');
  }
  if (!Number.isSafeInteger(offset) || offset < 0) throw new Error('The caret position is invalid.');
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{ op: 'insert_break', anchor, offset, kind }],
  };
}

/** Word's Insert > Field at a caret: a DATE (with the result the host
 * formatted), DOCPROPERTY or REF field whose result the core caches, or
 * Insert > Page Number (Page X, or Page X of Y with `pageCount`) in a
 * header, a footer or body text. The core validates the date picture,
 * reads the property or bookmark, and refuses what it cannot write by
 * name. */
export function fieldTransaction({ revision, anchor, offset, field, trackChanges = false }: {
  revision: DocxRevision;
  anchor: DocxAnchor;
  offset: number;
  field: DocxFieldSpec;
  trackChanges?: boolean;
}): DocxTransaction {
  if (!anchor.paragraphId || anchor.runStart != null || anchor.runEnd != null) {
    throw new Error('Place the caret in a paragraph before inserting a field.');
  }
  if (!Number.isSafeInteger(offset) || offset < 0) throw new Error('The caret position is invalid.');
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{ op: 'insert_field', anchor, offset, field }],
  };
}

export function replyCommentTransaction({ revision, parentId, text }: {
  revision: DocxRevision; parentId: string; text: string;
}): DocxTransaction {
  return { baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash }, trackChanges: false, author: null,
    edits: [{ op: 'reply_comment', parentId, text }] };
}

export function setCommentResolvedTransaction({ revision, commentId, resolved }: {
  revision: DocxRevision; commentId: string; resolved: boolean;
}): DocxTransaction {
  return { baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash }, trackChanges: false, author: null,
    edits: [{ op: 'set_comment_resolved', commentId, resolved }] };
}

/** Paragraph edits use the descriptor's structural anchors. Text is kept
 * verbatim; the core validates supported content and placement before save. */
export function replaceParagraphTransaction({
  revision, anchor, text, trackChanges = false,
}: {
  revision: DocxRevision;
  anchor: DocxAnchor;
  text: string;
  trackChanges?: boolean;
}): DocxTransaction {
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{ op: 'set_paragraph_text', anchor, text }],
  };
}

export function insertParagraphTransaction({
  revision, after = null, text, style = null, trackChanges = false,
}: {
  revision: DocxRevision;
  after?: DocxAnchor | null;
  text: string;
  style?: string | null;
  trackChanges?: boolean;
}): DocxTransaction {
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{ op: 'insert_paragraph', after, text, style }],
  };
}

export function deleteParagraphTransaction({
  revision, anchor, trackChanges = false,
}: {
  revision: DocxRevision;
  anchor: DocxAnchor;
  trackChanges?: boolean;
}): DocxTransaction {
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{ op: 'delete_paragraph', anchor }],
  };
}

/** Already parsed table cells form a rectangular matrix. The
 * core remains the authority for size, shape, placement and XML validity.
 * With `trackChanges` every row, cell mark and cell text is an insertion. */
export function tableTransaction({ revision, after = null, rows, headerRow, trackChanges = false }: {
  revision: DocxRevision;
  after?: DocxAnchor | null;
  rows: string[][];
  headerRow: boolean;
  trackChanges?: boolean;
}): DocxTransaction {
  if (!rows.length || !rows[0].length || !rows.some((row) => row.some((cell) => cell.trim()))) {
    throw new Error('Provide table cells before inserting.');
  }
  if (rows.some((row) => row.length !== rows[0].length)) {
    throw new Error('Each row must have the same number of cells.');
  }
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{ op: 'insert_table', after, table: { rows, headerRows: headerRow ? 1 : 0, columnWidthsTwips: null } }],
  };
}

/** Edit the table holding `anchor`, a paragraph in one of its cells: rows
 * above or below it, rows from it down, the whole table, its header rows or
 * its column widths; a column left or right of its cell, or its cell's
 * columns; a rectangle of cells from it merged, or its merge across columns
 * split. The core refuses what it cannot do by name. */
export function editTableTransaction({ revision, anchor, action, trackChanges = false }: {
  revision: DocxRevision;
  anchor: DocxAnchor;
  action: DocxTableAction;
  trackChanges?: boolean;
}): DocxTransaction {
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges,
    author: null,
    edits: [{ op: 'edit_table', anchor, action }],
  };
}

/**
 * The only place the reader composes DOCX operations. Each builder yields
 * the same `DocxTransaction` the agent's `apply_docx_edits` sends, pinned to the
 * shared fixture `src-tauri/fixtures/docx/facade_transactions.json` by the
 * vitest beside this file, so a human edit and an agent edit are provably
 * one operation. `author: null` lets the host stamp the OS login name.
 */

export function commentTransaction({
  revision,
  anchor,
  text,
}: {
  revision: DocxRevision;
  anchor: DocxAnchor;
  text: string;
}): DocxTransaction {
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges: false,
    author: null,
    edits: [{ op: 'add_comment', anchor, text }],
  };
}

export type DocxReviewAction = 'accept_changes' | 'reject_changes';

/** Remove the exact leaf comment returned by the descriptor. The core
 * removes every linked mark and refuses unsupported comment graphs. */
export function deleteCommentTransaction({ revision, commentId }: {
  revision: DocxRevision;
  commentId: string;
}): DocxTransaction {
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges: false,
    author: null,
    edits: [{ op: 'delete_comment', commentId }],
  };
}

/**
 * Resolve tracked changes across the whole document (scope null) or one
 * descriptor-owned paragraph anchor.
 * `byAuthor` null takes every author; a name takes that author's changes
 * only and must match the `w:author` exactly, as the descriptor's
 * `runs[].change.author` carries it — this is the core's own `by_author`
 * filter, not a reader-side selection.
 */
export function reviewTransaction({
  revision,
  action,
  byAuthor = null,
  scope = null,
}: {
  revision: DocxRevision;
  action: DocxReviewAction;
  byAuthor?: string | null;
  scope?: DocxAnchor | null;
}): DocxTransaction {
  const edit: DocxOperation = action === 'accept_changes'
    ? { op: 'accept_changes', scope, byAuthor }
    : { op: 'reject_changes', scope, byAuthor };
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges: false,
    author: null,
    edits: [edit],
  };
}

/** An exact revision is copied from inspection, never inferred from its author. */
export function resolveChangeTransaction({ revision, identity, action }: {
  revision: DocxRevision;
  identity: DocxChangeIdentity;
  action: 'accept' | 'reject';
}): DocxTransaction {
  if (revision.contentHash !== identity.revision.contentHash || revision.byteSize !== identity.revision.byteSize) {
    throw new Error('This change belongs to an older document revision. Reload it before reviewing.');
  }
  return {
    baseRevision: { byteSize: revision.byteSize, contentHash: revision.contentHash },
    trackChanges: false, author: null,
    edits: [{ op: 'resolve_change', identity, action }],
  };
}
