import { describe, expect, it, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import type { DocxAnchor } from '@/lib/artifactAnchors';
import {
  commentTransaction, deleteCommentTransaction, deleteParagraphTransaction, insertParagraphTransaction,
  replaceParagraphTransaction, replyCommentTransaction, resolveChangeTransaction, reviewTransaction,
  setCommentResolvedTransaction, tableTransaction, textRangeTransaction,
  editTableTransaction, formatParagraphsTransaction, formatTextRangeTransaction, headerFooterOptionsTransaction, headerFooterTransaction, hyperlinkTransaction,
  breakTransaction, fieldTransaction, formattedTextOperation, inlineTextOperation, joinParagraphOperation, liveEditTransaction, noteTransaction, pageSetupTransaction,
  splitParagraphOperation, replaceAllTransaction, replaceTextSpanOperation, rereadAnchors, noteSharedTexts, searchHitsAreStale,
} from '@/lib/glassDocxTransactions';
import { toWireTransaction } from '@/lib/services/glassDocxService';

vi.mock('@/lib/tauri', () => ({ api: {} }));

// The fixture is shared with the Rust parity test, which deserializes the
// same entries and applies the review ones to report.docx. Equality here is
// what makes "a human edit and an agent edit are the same transaction" a
// measured claim rather than a naming convention.
const fixture = JSON.parse(
  readFileSync(
    resolve(process.cwd(), 'src-tauri/fixtures/docx/facade_transactions.json'),
    'utf8'
  )
) as Record<string, unknown>;

const revision = { byteSize: 2309, modifiedMillis: 1, contentHash: 'mock-docx-hash' };

// Shaped like the e2e mock's AAAA0003 paragraph anchor after fromWireAnchor:
// keys the wire omitted arrive as undefined and must leave as absent.
const anchor: DocxAnchor = {
  kind: 'docx',
  part: 'word/document.xml',
  paragraphId: 'AAAA0003',
  runStart: undefined,
  runEnd: undefined,
  bookmark: undefined,
  text: 'Cash generation remained strong.',
};

describe('exact selection transaction', () => {
  it('matches the exact replacement facade fixture shared with Rust', () => {
    expect(toWireTransaction(textRangeTransaction({ revision, anchor,
      range: { start: 16, end: 31, expectedText: 'remained strong' }, text: 'exceeded the forecast', trackChanges: true,
    }))).toEqual(fixture.replace_text_range);
  });
  it('matches the exact comment facade fixture shared with Rust and the reader', () => {
    expect(toWireTransaction(textRangeTransaction({ revision, anchor, range: { start: 0, end: 15, expectedText: 'Cash generation' }, text: 'Check against the ledger.', comment: true }))).toEqual(fixture.comment_text_range);
  });
  it('replaces every match, or one paragraph\'s, as the shared fixture spells it', () => {
    expect(toWireTransaction(replaceAllTransaction({ revision, find: 'strong', replace: 'robust', wholeWord: true, trackChanges: true })))
      .toEqual(fixture.replace_all_text);
    expect(toWireTransaction(replaceAllTransaction({ revision, find: 'Cash', replace: 'Free cash', matchCase: true, scope: anchor })))
      .toEqual(fixture.replace_in_paragraph);
    expect(() => replaceAllTransaction({ revision, find: '', replace: 'x' })).toThrow('Enter the text to find');
  });
  it('writes exact scalar offsets and expected text to the guarded wire operation', () => {
    const transaction = textRangeTransaction({ revision, anchor, range: { start: 1, end: 3, expectedText: 'é🦀' }, text: 'updated', trackChanges: true });
    expect(toWireTransaction(transaction)).toMatchObject({ base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: true,
      edits: [{ op: 'replace_text_range', anchor: { paragraph_id: 'AAAA0003' }, start: 1, end: 3, expected_text: 'é🦀', text: 'updated' }] });
  });
  it('comments without enabling text tracking and refuses ambiguous ranges', () => {
    expect(textRangeTransaction({ revision, anchor, range: { start: 0, end: 1, expectedText: '🦀' }, text: 'Comment', comment: true, trackChanges: true }).trackChanges).toBe(false);
    expect(() => textRangeTransaction({ revision, anchor, range: { start: 0, end: 2, expectedText: '🦀' }, text: '' })).toThrow('selected text range is invalid');
    expect(() => textRangeTransaction({ revision, anchor: { ...anchor, runStart: 0, runEnd: 1 }, range: { start: 0, end: 1, expectedText: 'a' }, text: 'b' })).toThrow('identified paragraph');
  });
});

describe('reader transactions match the shared facade fixture', () => {
  it('replies to and resolves inspected comment identities through shared transactions', () => {
    expect(toWireTransaction(replyCommentTransaction({ revision, parentId: '0', text: 'Confirmed against the ledger.' })))
      .toEqual(fixture.reply_comment);
    expect(toWireTransaction(setCommentResolvedTransaction({ revision, commentId: '0', resolved: true })))
      .toEqual(fixture.set_comment_resolved);
  });
  it('replaces paragraph text as a tracked, revision-bound operation', () => {
    expect(toWireTransaction(replaceParagraphTransaction({
      revision, anchor, text: 'Cash generation exceeded the forecast.', trackChanges: true,
    }))).toEqual(fixture.replace_paragraph);
  });

  it('inserts a styled, tracked paragraph after the descriptor anchor', () => {
    expect(toWireTransaction(insertParagraphTransaction({
      revision, after: anchor, text: 'Updated outlook', style: 'Heading1', trackChanges: true,
    }))).toEqual(fixture.insert_paragraph);
  });

  it('deletes a paragraph through the same tracked operation as the agent', () => {
    expect(toWireTransaction(deleteParagraphTransaction({ revision, anchor, trackChanges: true })))
      .toEqual(fixture.delete_paragraph);
  });

  it('keeps user whitespace, empty paragraphs, and optional insertion defaults', () => {
    expect(insertParagraphTransaction({ revision, text: '\t  \n' })).toMatchObject({
      trackChanges: false, author: null,
      edits: [{ op: 'insert_paragraph', after: null, text: '\t  \n', style: null }],
    });
    expect(replaceParagraphTransaction({ revision, anchor, text: '' })).toMatchObject({
      trackChanges: false, edits: [{ op: 'set_paragraph_text', anchor, text: '' }],
    });
    expect(deleteParagraphTransaction({ revision, anchor }).trackChanges).toBe(false);
  });

  it('preserves core-owned run ranges without translating them to character offsets', () => {
    const range = { ...anchor, runStart: 0, runEnd: 2 };
    const transaction = replaceParagraphTransaction({ revision, anchor: range, text: 'Revised' });
    expect(transaction.edits[0]).toMatchObject({ anchor: range });
    expect(toWireTransaction(transaction).edits[0]).toMatchObject({
      anchor: { run_start: 0, run_end: 2 },
    });
  });

  it('inserts the shared native table from spreadsheet clipboard cells', () => {
    expect(toWireTransaction(tableTransaction({ revision, text: 'Metric\tValue\r\nRevenue\t125\r\n', headerRow: true }))).toEqual(fixture.table);
  });

  it('preserves quoted multiline cells and empty cells', () => {
    const transaction = tableTransaction({ revision, text: '"Two\nlines"\t\n0\t1', headerRow: false });
    expect(transaction.edits[0]).toMatchObject({ table: { rows: [['Two\nlines', ''], ['0', '1']], headerRows: 0 } });
  });

  it('refuses ragged clipboard rows before submitting an edit', () => {
    expect(() => tableTransaction({ revision, text: 'A\tB\nC', headerRow: false })).toThrow('same number');
    expect(() => tableTransaction({ revision, text: ' ', headerRow: false })).toThrow('Paste table');
  });
  it('comments on a whole paragraph', () => {
    const wire = toWireTransaction(
      commentTransaction({ revision, anchor, text: 'Check against the ledger.' })
    );
    expect(wire).toEqual(fixture.comment);
    // Byte-for-byte, not merely toEqual: no undefined-valued keys survive.
    expect(JSON.stringify(wire)).toBe(JSON.stringify(fixture.comment));
    expect(Object.keys(wire)).not.toContain('date');
  });

  it('deletes the inspected classic comment by exact id through the shared core operation', () => {
    expect(toWireTransaction(deleteCommentTransaction({ revision, commentId: '0' })))
      .toEqual(fixture.delete_comment);
  });

  it('accepts every tracked change', () => {
    expect(
      toWireTransaction(reviewTransaction({ revision, action: 'accept_changes' }))
    ).toEqual(fixture.accept);
  });

  it('rejects every tracked change', () => {
    expect(
      toWireTransaction(reviewTransaction({ revision, action: 'reject_changes' }))
    ).toEqual(fixture.reject);
  });

  it('accepts only changes in the selected paragraph', () => {
    expect(toWireTransaction(reviewTransaction({ revision, action: 'accept_changes', scope: anchor })))
      .toEqual(fixture.accept_paragraph);
  });

  it('combines paragraph scope with the core author filter for rejection', () => {
    expect(toWireTransaction(reviewTransaction({
      revision, action: 'reject_changes', scope: anchor, byAuthor: 'Reviewer',
    })).edits).toEqual([{
      op: 'reject_changes', by_author: 'Reviewer',
      scope: { kind: 'docx', part: 'word/document.xml', paragraph_id: 'AAAA0003', text: anchor.text },
    }]);
  });

  // The refusal affordance: when one change blocks the whole document, the
  // reader offers the core's own by_author filter. The fixture entry the
  // Rust parity test already applies to report.docx pins the wire shape.
  it('accepts one author\'s tracked changes', () => {
    expect(
      toWireTransaction(
        reviewTransaction({ revision, action: 'accept_changes', byAuthor: 'Reviewer' })
      )
    ).toEqual(fixture.accept_by_author);
  });

  it('drops the host mtime from the base revision', () => {
    const wire = toWireTransaction(commentTransaction({ revision, anchor, text: 'x' }));
    expect(wire.base_revision).toEqual({ byte_size: 2309, content_hash: 'mock-docx-hash' });
  });
});

describe('exact change transactions', () => {
  const identity = { revision: { byteSize: 2309, contentHash: 'mock-docx-hash' }, part: 'word/document.xml',
    members: [{ start: 120, id: '7', kind: 'run_insertion' as const }] };
  it('pins the exact identity to the shared Rust fixture without widening selection', () => {
    expect(toWireTransaction(resolveChangeTransaction({ revision, identity, action: 'accept' }))).toEqual(fixture.resolve_change);
  });
  it('refuses an identity from a different source before invoking the host', () => {
    expect(() => resolveChangeTransaction({ revision: { ...revision, contentHash: 'new' }, identity, action: 'reject' })).toThrow('older document revision');
  });
});

// In-document typing and the Word-style ribbon compile to the same shared
// fixture the Rust side deserializes, so a keystroke, a toolbar button and an
// agent's `apply_docx_edits` call are provably one vocabulary.
describe('typing and ribbon transactions match the shared facade fixture', () => {
  const live = (edit: ReturnType<typeof inlineTextOperation>, trackChanges = false) =>
    toWireTransaction(liveEditTransaction({ revision, edits: [edit], trackChanges }));

  it('types, splits and joins through the retained typing operations', () => {
    expect(live(inlineTextOperation(anchor, { kind: 'insert', offset: 16, text: 'has ' }))).toEqual(fixture.insert_text);
    // Beside a note mark or picture, typing names its side.
    expect(live(inlineTextOperation(anchor, { kind: 'insert', offset: 16, text: ' More.', afterObjects: 1 }))).toEqual(fixture.insert_text_after_objects);
    expect(live(splitParagraphOperation(anchor, 16))).toEqual(fixture.split_paragraph);
    expect(live(joinParagraphOperation(anchor), true)).toEqual(fixture.join_paragraph);
  });

  // A paste that keeps bold and italic is one operation: its runs in
  // order, an unformatted one as `{}`, beside a note mark by its side.
  it('pastes formatted runs as one retained operation', () => {
    const edit = formattedTextOperation(anchor, {
      offset: 16, afterObjects: 1,
      runs: [{ text: 'a', format: { bold: true } }, { text: ' b ' }, { text: 'c', format: { italic: true } }],
    });
    expect(live(edit)).toEqual(fixture.insert_formatted_text);
    expect(() => formattedTextOperation(anchor, { offset: 0, runs: [] })).toThrow('no text to paste');
    expect(() => formattedTextOperation(anchor, { offset: 0, runs: [{ text: '' }] })).toThrow('no text to paste');
    expect(() => formattedTextOperation({ ...anchor, paragraphId: null }, { offset: 0, runs: [{ text: 'a' }] })).toThrow('one identified paragraph');
  });

  it('types over a selection across paragraphs as one span operation', () => {
    const next: DocxAnchor = { ...anchor, paragraphId: 'AAAA0004', text: 'Margins held.' };
    expect(live(replaceTextSpanOperation({ anchor, offset: 16 }, { anchor: next, offset: 8 }, 'remained strong.\nMargins ', 'improved; ')))
      .toEqual(fixture.replace_text_span);
    expect(() => replaceTextSpanOperation({ anchor, offset: 16 }, { anchor: next, offset: 8 }, 'x', 'two\nlines')).toThrow('no line break');
    expect(() => replaceTextSpanOperation({ anchor, offset: -1 }, { anchor: next, offset: 8 }, 'x', 'y')).toThrow('selection is invalid');
  });

  it('formats exactly the selected characters, naming only what it changes', () => {
    const transaction = formatTextRangeTransaction({
      revision, anchor, range: { start: 0, end: 15, expectedText: 'Cash generation' },
      format: { bold: true, italic: false, underline: null }, trackChanges: true,
    });
    expect(toWireTransaction(transaction)).toEqual(fixture.format_text_range);
    expect(() => formatTextRangeTransaction({ revision, anchor, range: { start: 0, end: 1, expectedText: 'C' }, format: {} })).toThrow('Choose a format');
  });

  it('spells the font, size, colour, highlight and position fields as the core does', () => {
    const transaction = formatTextRangeTransaction({
      revision, anchor, range: { start: 16, end: 31, expectedText: 'remained strong' },
      format: { fontFamily: 'Georgia', fontSizeHalfPoints: 28, color: 'FF0000', highlight: 'light_gray', verticalAlign: 'superscript', bold: null },
    });
    expect(toWireTransaction(transaction)).toEqual(fixture.format_text_range_face);
  });

  it('formats each selected paragraph as its own verified operation', () => {
    const format = { style: 'Heading1', alignment: 'center', list: 'numbered' } as const;
    expect(toWireTransaction(formatParagraphsTransaction({ revision, anchors: [anchor], format }))).toEqual(fixture.format_paragraph);
    const two = formatParagraphsTransaction({ revision, anchors: [anchor, { ...anchor, paragraphId: 'AAAA0002' }], format: { alignment: 'right' } });
    expect(two.edits).toHaveLength(2);
    expect(() => formatParagraphsTransaction({ revision, anchors: [], format })).toThrow('Place the caret');
  });

  it('spells indents, spacing, line rules and pagination as the core does', () => {
    const transaction = formatParagraphsTransaction({ revision, anchors: [anchor], format: {
      indent: { leftTwips: 720, firstLineTwips: -360, rightTwips: 360 },
      spacing: { beforeTwips: 240, afterTwips: 0, line: { kind: 'multiple', linesX100: 150 } },
      keepWithNext: true, keepLines: false, pageBreakBefore: false,
    } });
    expect(toWireTransaction(transaction)).toEqual(fixture.format_paragraph_layout);
  });

  it('spells a list level as the core does', () => {
    const transaction = formatParagraphsTransaction({ revision, anchors: [anchor], format: { list: 'bullet', listLevel: 2 } });
    expect(toWireTransaction(transaction)).toEqual(fixture.format_paragraph_list_level);
  });

  it('spells table edits as the core does', () => {
    expect(toWireTransaction(editTableTransaction({
      revision, anchor, action: { kind: 'insert_rows', position: 'below', count: 1 }, trackChanges: true,
    }))).toEqual(fixture.edit_table_insert_rows);
    expect(toWireTransaction(editTableTransaction({
      revision, anchor, action: { kind: 'set_column_widths', widthsTwips: [2880, 2160, 2160] },
    }))).toEqual(fixture.edit_table_column_widths);
    expect(toWireTransaction(editTableTransaction({
      revision, anchor, action: { kind: 'insert_column', position: 'right' },
    }))).toEqual(fixture.edit_table_insert_column);
    expect(toWireTransaction(editTableTransaction({
      revision, anchor, action: { kind: 'merge_cells', rows: 1, columns: 2 },
    }))).toEqual(fixture.edit_table_merge_cells);
  });

  it('links, notes, headers and page setup use the shared shapes', () => {
    expect(toWireTransaction(hyperlinkTransaction({ revision, anchor, range: { start: 0, end: 15, expectedText: 'Cash generation' }, url: ' https://example.com/cash ' }))).toEqual(fixture.insert_hyperlink);
    expect(toWireTransaction(noteTransaction({ revision, kind: 'footnote', anchor, offset: 32, text: ' Source: treasury report. ' }))).toEqual(fixture.insert_note);
    expect(toWireTransaction(headerFooterTransaction({ revision, kind: 'footer', text: 'Page ', pageNumber: true, alignment: 'center' }))).toEqual(fixture.set_header_footer);
    expect(toWireTransaction(pageSetupTransaction({ revision, setup: {
      orientation: 'landscape', margins: { topTwips: 720, rightTwips: 1080, bottomTwips: 720, leftTwips: 1080 },
    } }))).toEqual(fixture.set_page_setup);
  });

  // Layout > Breaks and a page setup for one section: a whole-document page
  // setup stays the row it always was, with no `section`.
  it('breaks and a section\'s page setup use the shared shapes', () => {
    expect(toWireTransaction(breakTransaction({ revision, anchor, offset: 15, kind: 'section_continuous' }))).toEqual(fixture.insert_break);
    expect(toWireTransaction(pageSetupTransaction({ revision, setup: { orientation: 'landscape' }, section: 1 }))).toEqual(fixture.set_page_setup_section);
    expect(toWireTransaction(pageSetupTransaction({ revision, setup: { orientation: 'landscape' }, section: null })).edits[0]).not.toHaveProperty('section');
    expect(toWireTransaction(breakTransaction({ revision, anchor, offset: 0, kind: 'page', trackChanges: true })).track_changes).toBe(true);
    expect(() => breakTransaction({ revision, anchor: { ...anchor, paragraphId: null }, offset: 0, kind: 'page' })).toThrow('Place the caret');
    expect(() => breakTransaction({ revision, anchor, offset: -1, kind: 'page' })).toThrow('caret position');
  });

  // Insert > Field: a date with its host-formatted result, and a tracked
  // cross-reference, as the shared rows the Rust side deserializes.
  it('fields use the shared shapes', () => {
    expect(toWireTransaction(fieldTransaction({ revision, anchor, offset: 31,
      field: { kind: 'date', format: 'MMMM d, yyyy', result: 'September 29, 2026' } }))).toEqual(fixture.insert_field);
    expect(toWireTransaction(fieldTransaction({ revision, anchor, offset: 0, field: { kind: 'ref', bookmark: 'terms' }, trackChanges: true })))
      .toEqual(fixture.insert_field_ref);
    expect(() => fieldTransaction({ revision, anchor: { ...anchor, paragraphId: null }, offset: 0, field: { kind: 'ref', bookmark: 'terms' } }))
      .toThrow('Place the caret');
  });

  // Header & Footer > Page Number at a footer caret: Page X of Y travels as
  // the core's `page_count`; a plain page number leaves it out.
  it('a page number uses the shared shape', () => {
    const footer: DocxAnchor = { kind: 'docx', part: 'word/footer1.xml', paragraphId: 'gw-footer-page', text: 'Page ' };
    expect(toWireTransaction(fieldTransaction({ revision, anchor: footer, offset: 5, field: { kind: 'page_number', pageCount: true } })))
      .toEqual(fixture.insert_field_page_number);
    expect(toWireTransaction(fieldTransaction({ revision, anchor: footer, offset: 5, field: { kind: 'page_number' } })).edits[0])
      .toMatchObject({ field: { kind: 'page_number' } });
    expect(toWireTransaction(fieldTransaction({ revision, anchor: footer, offset: 5, field: { kind: 'page_number' } })).edits[0])
      .not.toHaveProperty('field.page_count');
  });

  // Header & Footer > Different First Page: only the option a caller set.
  it('header and footer options use the shared shape', () => {
    expect(toWireTransaction(headerFooterOptionsTransaction({ revision, section: 0, differentFirstPage: false })))
      .toEqual(fixture.set_header_footer_options);
    expect(toWireTransaction(headerFooterOptionsTransaction({ revision, differentOddEven: true, trackChanges: true })))
      .toMatchObject({ track_changes: true, edits: [{ op: 'set_header_footer_options', different_odd_even: true }] });
    expect(toWireTransaction(headerFooterOptionsTransaction({ revision, differentOddEven: true })).edits[0])
      .not.toHaveProperty('section');
    expect(() => headerFooterOptionsTransaction({ revision })).toThrow('Choose a header and footer option');
  });

  // A blank default header is the empty one a reader types into (Remove
  // Header over a declared one); the core refuses it where it is inherited.
  it('a blank default header travels as the core\'s blank row', () => {
    expect(toWireTransaction(headerFooterTransaction({ revision, kind: 'header', lines: [], pageNumber: false })).edits)
      .toEqual([{ op: 'set_header_footer', kind: 'header', text: '', page_number: false, alignment: null }]);
  });

  // The popover's rich slot reaches the core as its serde-default fields.
  it('a header slot with lines, a variant, a section and Page X of Y uses the core\'s field names', () => {
    expect(toWireTransaction(headerFooterTransaction({
      revision, kind: 'header', lines: ['Acme Ltd', 'Board pack'], pageNumber: true, pageCount: true, alignment: 'right', variant: 'even', section: 1,
    })).edits).toEqual([{
      op: 'set_header_footer', kind: 'header', text: '', page_number: true, alignment: 'right',
      variant: 'even', section: 1, lines: ['Acme Ltd', 'Board pack'], page_count: true,
    }]);
  });

  // With Track changes on, the ribbon must not quietly send track_changes
  // false: the core warns that a header or page setup was saved untracked,
  // refuses a tracked link by name, and tracks a note and a table.
  it('passes Track changes through to the core instead of dropping it', () => {
    const range = { start: 0, end: 15, expectedText: 'Cash generation' };
    const tracked = [
      headerFooterTransaction({ revision, kind: 'footer', text: 'Page ', pageNumber: true, alignment: 'center', trackChanges: true }),
      pageSetupTransaction({ revision, setup: { orientation: 'landscape' }, trackChanges: true }),
      hyperlinkTransaction({ revision, anchor, range, url: 'https://example.com/cash', trackChanges: true }),
      noteTransaction({ revision, kind: 'footnote', anchor, offset: 32, text: 'Source.', trackChanges: true }),
      tableTransaction({ revision, text: 'Metric\tValue', headerRow: true, trackChanges: true }),
    ];
    expect(tracked.map((transaction) => toWireTransaction(transaction).track_changes)).toEqual([true, true, true, true, true]);
    // Only the flag differs from the shared shape.
    expect({ ...toWireTransaction(tracked[0]), track_changes: false }).toEqual(fixture.set_header_footer);
  });

  it('refuses addresses and empty inputs before anything reaches the host', () => {
    const range = { start: 0, end: 1, expectedText: 'C' };
    expect(() => hyperlinkTransaction({ revision, anchor, range, url: 'javascript:alert(1)' })).toThrow('https://');
    expect(() => hyperlinkTransaction({ revision, anchor, range, url: 'https://has space.test' })).toThrow('https://');
    expect(() => noteTransaction({ revision, kind: 'endnote', anchor, offset: 0, text: '  ' })).toThrow('Write the note');
    expect(() => pageSetupTransaction({ revision, setup: {} })).toThrow('Choose a page setting');
  });
});

describe('re-reading anchors after typing saved', () => {
  const hash = (seed: string) => seed.repeat(64).slice(0, 64);
  const paragraph = (id: string, text: string, revision: string) => ({
    text, anchor: { kind: 'docx' as const, part: 'word/document.xml', paragraphId: id, text, revision: revision.slice(0, 16), textVersion: 2 },
  });
  const before = hash('a');
  const after = hash('b');
  const base = {
    revision: { byteSize: 1, contentHash: after },
    paragraphs: [paragraph('p-typed-new', 'Typed fresh', after), paragraph('p-kept', 'Left alone', after), paragraph('p-twin-1', 'Same', after), paragraph('p-twin-2', 'Same', after)],
  };
  const edit = (anchor: DocxAnchor) => ({ edits: [{ op: 'insert_table', after: anchor, rows: [['a']] }] });

  it('restamps an anchor of a paragraph the typing left alone', () => {
    const stale = paragraph('p-kept', 'Left alone', before).anchor;
    const result = rereadAnchors(edit(stale), base, new Set());
    expect(result.edits[0].after).toEqual({ ...stale, revision: after.slice(0, 16) });
    expect(stale.revision).toBe(before.slice(0, 16));
  });

  it('leaves a stale anchor the saved document cannot vouch for, so the core refuses it', () => {
    for (const stale of [
      paragraph('p-typed-old', 'Typed', before).anchor, // the typing changed its id
      { ...paragraph('p-kept', 'Left alone', before).anchor, text: 'Other text' }, // the id names other text now
      paragraph('p-twin-1', 'Same', before).anchor, // a twin could have taken the id
    ]) {
      expect(rereadAnchors(edit(stale), base, new Set()).edits[0].after).toEqual(stale);
    }
  });

  it('leaves an anchor whose text had a twin when it was read: the twin holds its id now', () => {
    // No Word paragraph ids: an id comes from the text and its place among
    // equal texts. Typing in the first "Same" hands its id to the second.
    const read = [paragraph('p-twin-1', 'Same', before), paragraph('p-twin-2', 'Same', before)];
    const saved = {
      revision: { byteSize: 1, contentHash: after },
      paragraphs: [paragraph('p-typed-new', 'Same fresh', after), paragraph('p-twin-1', 'Same', after)],
    };
    const shared = new Set<string>();
    noteSharedTexts(shared, read);
    expect(rereadAnchors(edit(read[0].anchor), saved, shared).edits[0].after).toEqual(read[0].anchor);
    // Whitespace does not tell twins apart: the core normalizes it away.
    noteSharedTexts(shared, [paragraph('a', 'Left  alone', before), paragraph('b', ' Left alone', before)]);
    const kept = paragraph('p-kept', 'Left alone', before).anchor;
    expect(rereadAnchors(edit(kept), base, shared).edits[0].after).toEqual(kept);
  });

  it('calls search results from an earlier revision stale, since a hit cannot be restamped', () => {
    // A hit's anchor text is the query, never the paragraph's text.
    const hit = { anchor: { ...paragraph('p-kept', 'Left alone', before).anchor, text: 'alone' } };
    expect(rereadAnchors(edit(hit.anchor), base, new Set()).edits[0].after).toEqual(hit.anchor);
    expect(searchHitsAreStale([hit], base.revision)).toBe(true);
    const fresh = { anchor: { ...hit.anchor, revision: after.slice(0, 16) } };
    expect(searchHitsAreStale([fresh], base.revision)).toBe(false);
    expect(searchHitsAreStale([], base.revision)).toBe(false);
  });

  it('does not touch current anchors, unbound anchors or change identities', () => {
    const current = paragraph('p-kept', 'Left alone', after).anchor;
    const unbound = { ...paragraph('p-kept', 'Left alone', before).anchor, revision: null };
    const transaction = { edits: [{ after: current }, { after: unbound }, { identity: { revision: { byteSize: 1, contentHash: before }, part: 'word/document.xml', members: [] } }] };
    expect(rereadAnchors(transaction, base, new Set())).toEqual(transaction);
  });
});
