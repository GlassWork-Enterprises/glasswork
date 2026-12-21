import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readFile, readdir } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  textRangeTransaction,
  tableTransaction,
  replyCommentTransaction,
  setCommentResolvedTransaction,
  resolveChangeTransaction,
  hyperlinkTransaction,
  noteTransaction,
  headerFooterTransaction,
  headerFooterOptionsTransaction,
  pageSetupTransaction,
  breakTransaction,
  fieldTransaction,
  replaceTextSpanOperation,
  formattedTextOperation,
  planSegmentedTextEdit,
  inlineTextOperation,
  docxReviewPanelModel,
} from '@glasswork/glassdocx-editor';

const revision = { byteSize: 120, contentHash: 'abc' };
const anchor = { kind: 'docx', part: 'word/document.xml', paragraphId: 'p1' };

test('independent ESM consumer composes exact Unicode edits pinned to package content', () => {
  const transaction = textRangeTransaction({ revision, anchor, range: { start: 1, end: 2, expectedText: '🙂' }, text: 'updated', trackChanges: true });
  assert.deepEqual(transaction.baseRevision, revision);
  assert.notEqual(transaction.baseRevision, revision);
  assert.deepEqual(transaction.edits, [{ op: 'replace_text_range', anchor, start: 1, end: 2, expectedText: '🙂', text: 'updated' }]);
  assert.throws(() => textRangeTransaction({ revision, anchor, range: { start: 1, end: 3, expectedText: '🙂' }, text: 'wrong' }), /invalid/);
});

test('table adapter accepts cells independently from a clipboard or desktop parser', () => {
  const rows = [['Name', 'Value'], ['Embedded\nnewline', '2']];
  assert.deepEqual(tableTransaction({ revision, rows, headerRow: true }).edits[0].table, { rows, headerRows: 1, columnWidthsTwips: null });
  assert.throws(() => tableTransaction({ revision, rows: [], headerRow: false }), /cells/);
  assert.throws(() => tableTransaction({ revision, rows: [['One'], ['Two', 'Three']], headerRow: false }), /same number/);
});

test('Track changes reaches the core for every insert and layout builder', () => {
  const range = { start: 0, end: 1, expectedText: 'a' };
  const builders = {
    hyperlink: (options) => hyperlinkTransaction({ revision, anchor, range, url: 'https://example.com', ...options }),
    note: (options) => noteTransaction({ revision, kind: 'footnote', anchor, offset: 1, text: 'Note', ...options }),
    table: (options) => tableTransaction({ revision, rows: [['A']], headerRow: false, ...options }),
    headerFooter: (options) => headerFooterTransaction({ revision, kind: 'header', text: 'Draft', pageNumber: false, ...options }),
    headerFooterOptions: (options) => headerFooterOptionsTransaction({ revision, differentFirstPage: true, ...options }),
    pageSetup: (options) => pageSetupTransaction({ revision, setup: { orientation: 'landscape' }, ...options }),
    pageBreak: (options) => breakTransaction({ revision, anchor, offset: 1, kind: 'page', ...options }),
    field: (options) => fieldTransaction({ revision, anchor, offset: 1, field: { kind: 'doc_property', name: 'title' }, ...options }),
  };
  for (const [name, build] of Object.entries(builders)) {
    // Omitted, it stays false, as consumers built before the option expect.
    assert.equal(build({}).trackChanges, false, name);
    // Asked for, it is passed on: the core warns or refuses by name, never
    // the builder, and never by silently dropping it.
    assert.equal(build({ trackChanges: true }).trackChanges, true, name);
  }
});

test('a header slot sends only the fields a caller set beyond the one-line default', () => {
  const edit = (options) => headerFooterTransaction({ revision, kind: 'footer', pageNumber: false, ...options }).edits[0];
  // One line, first section, default variant: the row it always was.
  assert.deepEqual(edit({ lines: ['Draft'] }), { op: 'set_header_footer', kind: 'footer', text: 'Draft', pageNumber: false, alignment: null });
  assert.deepEqual(edit({ text: 'Draft' }), edit({ lines: ['Draft'] }));
  // Several lines, a variant, a section and Page X of Y.
  assert.deepEqual(edit({ lines: ['Acme', 'Page '], pageNumber: true, pageCount: true, variant: 'first', section: 2 }), {
    op: 'set_header_footer', kind: 'footer', text: '', pageNumber: true, alignment: null,
    variant: 'first', section: 2, lines: ['Acme', 'Page '], pageCount: true,
  });
  // Section 0 is named when a caller names it.
  assert.equal(edit({ text: 'Draft', section: 0 }).section, 0);
  // Any slot may be blank: the core clears, creates or refuses it by name.
  assert.deepEqual(edit({ variant: 'first' }), { op: 'set_header_footer', kind: 'footer', text: '', pageNumber: false, alignment: null, variant: 'first' });
  assert.deepEqual(edit({ lines: [] }), { op: 'set_header_footer', kind: 'footer', text: '', pageNumber: false, alignment: null });
});

test('a break names its kind at a caret, and one section\'s page setup names the section', () => {
  assert.deepEqual(breakTransaction({ revision, anchor, offset: 3, kind: 'section_odd_page' }).edits,
    [{ op: 'insert_break', anchor, offset: 3, kind: 'section_odd_page' }]);
  assert.throws(() => breakTransaction({ revision, anchor: { ...anchor, paragraphId: null }, offset: 0, kind: 'page' }), /caret/);
  assert.deepEqual(pageSetupTransaction({ revision, setup: { orientation: 'landscape' }, section: 0 }).edits,
    [{ op: 'set_page_setup', setup: { orientation: 'landscape' }, section: 0 }]);
  // Every section: the row it always was.
  assert.deepEqual(pageSetupTransaction({ revision, setup: { orientation: 'landscape' } }).edits,
    [{ op: 'set_page_setup', setup: { orientation: 'landscape' } }]);
});

test('a field names its kind and fields at a caret, and the core judges the rest', () => {
  const field = { kind: 'date', format: 'MMMM d, yyyy', result: 'September 29, 2026' };
  assert.deepEqual(fieldTransaction({ revision, anchor, offset: 4, field }).edits,
    [{ op: 'insert_field', anchor, offset: 4, field }]);
  assert.deepEqual(fieldTransaction({ revision, anchor, offset: 0, field: { kind: 'ref', bookmark: 'terms' } }).edits[0].field,
    { kind: 'ref', bookmark: 'terms' });
  assert.throws(() => fieldTransaction({ revision, anchor: { ...anchor, paragraphId: null }, offset: 0, field }), /caret/);
  assert.throws(() => fieldTransaction({ revision, anchor, offset: 1.5, field }), /caret position/);
});

test('a span names both carets and the selection, and refuses a line break', () => {
  const end = { anchor: { ...anchor, paragraphId: 'p3' }, offset: 8 };
  assert.deepEqual(replaceTextSpanOperation({ anchor, offset: 6 }, end, 'tail\nmiddle\nCharlie ', 'x'),
    { op: 'replace_text_span', start: { anchor, offset: 6 }, end, expectedText: 'tail\nmiddle\nCharlie ', text: 'x' });
  assert.throws(() => replaceTextSpanOperation({ anchor: { ...anchor, paragraphId: null }, offset: 0 }, end, 'x', 'y'), /one identified paragraph/);
  assert.throws(() => replaceTextSpanOperation({ anchor, offset: 0 }, end, 'x', 'a\nb'), /no line break/);
});

test('typing beside a note mark or picture names its side, which the text alone cannot', () => {
  // "Claim.¹" reads "Claim.": the mark parts it into "Claim." and "".
  assert.deepEqual(planSegmentedTextEdit('Claim.', ['Claim.', ' More.'], 1), { kind: 'insert', offset: 6, text: ' More.', afterObjects: 1 });
  assert.deepEqual(planSegmentedTextEdit('Claim.', ['Claim. More.', ''], 0), { kind: 'insert', offset: 6, text: ' More.', afterObjects: 0 });
  // "a¹a" with "a" typed at its start reads "aaa"; the text alone would put
  // the typing after the mark (offset 2).
  assert.deepEqual(planSegmentedTextEdit('aa', ['aa', 'a'], 0), { kind: 'insert', offset: 1, text: 'a', afterObjects: 0 });
  // Between two marks: after the first, before the second.
  assert.deepEqual(planSegmentedTextEdit('ab', ['a', 'x', 'b'], 1), { kind: 'insert', offset: 1, text: 'x', afterObjects: 1 });
  // After two adjacent marks ("a¹²|b"), and after the first of two ("a¹|²b").
  assert.deepEqual(planSegmentedTextEdit('ab', ['a', '', 'xb'], 2), { kind: 'insert', offset: 1, text: 'x', afterObjects: 2 });
  assert.deepEqual(planSegmentedTextEdit('ab', ['a', 'x', '', 'b'], 1), { kind: 'insert', offset: 1, text: 'x', afterObjects: 1 });
  // Right after a mark with text beyond it, then away from any mark, and a
  // replacement, which names no side.
  assert.deepEqual(planSegmentedTextEdit('abc', ['ab', 'xc'], 1), { kind: 'insert', offset: 2, text: 'x', afterObjects: 1 });
  assert.deepEqual(planSegmentedTextEdit('abcd', ['ab', 'cxd'], 1), { kind: 'insert', offset: 3, text: 'x' });
  assert.deepEqual(planSegmentedTextEdit('abcd', ['ab', 'xd'], 1), { kind: 'replace', start: 2, end: 3, expectedText: 'c', text: 'x' });
  assert.equal(planSegmentedTextEdit('ab', ['a', 'b'], 1), null);
  // Segments that do not fit the paragraph are refused, never guessed.
  assert.throws(() => planSegmentedTextEdit('ab', ['z', 'bx'], 1), /mapped/);
  assert.deepEqual(inlineTextOperation(anchor, { kind: 'insert', offset: 6, text: ' More.', afterObjects: 1 }),
    { op: 'insert_text', anchor, offset: 6, text: ' More.', afterObjects: 1 });
  assert.equal('afterObjects' in inlineTextOperation(anchor, { kind: 'insert', offset: 6, text: 'x' }), false);
});

test('a formatted paste is one operation holding its runs, and names a side only beside an object', () => {
  const runs = [{ text: 'a', format: { bold: true } }, { text: ' b' }];
  assert.deepEqual(formattedTextOperation(anchor, { offset: 3, runs }), { op: 'insert_formatted_text', anchor, offset: 3, runs });
  assert.deepEqual(formattedTextOperation(anchor, { offset: 3, runs, afterObjects: 0 }), { op: 'insert_formatted_text', anchor, offset: 3, runs, afterObjects: 0 });
  assert.throws(() => formattedTextOperation(anchor, { offset: 3, runs: [] }), /no text to paste/);
  assert.throws(() => formattedTextOperation(anchor, { offset: -1, runs }), /caret position/);
});

test('thread identity and exact revision identity survive independent editor compilation', () => {
  assert.deepEqual(replyCommentTransaction({ revision, parentId: '21', text: 'Reply' }).edits, [{ op: 'reply_comment', parentId: '21', text: 'Reply' }]);
  assert.deepEqual(setCommentResolvedTransaction({ revision, commentId: '21', resolved: false }).edits, [{ op: 'set_comment_resolved', commentId: '21', resolved: false }]);
  const identity = { revision, part: 'word/document.xml', members: [{ start: 100, id: '42', kind: 'run_insertion' }] };
  assert.deepEqual(resolveChangeTransaction({ revision, identity, action: 'accept' }).edits, [{ op: 'resolve_change', identity, action: 'accept' }]);
  const model = docxReviewPanelModel([], [{ id: '21', text: 'Root' }, { id: '22', parentId: '21', text: 'Reply' }]);
  assert.equal(model.commentThreads.length, 1);
  assert.equal(model.commentThreads[0].replies[0].entry.comment.id, '22');
});

test('published editor and public contracts have no desktop or framework dependencies', async () => {
  const packageRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');
  for (const directory of [resolve(packageRoot, 'src'), resolve(packageRoot, '../glassdocx/src')]) {
    for (const file of await readdir(directory)) {
      if (!file.endsWith('.ts')) continue;
      const source = await readFile(resolve(directory, file), 'utf8');
      assert.doesNotMatch(source, /from\s+['"](?:@\/|.*apps\/desktop|react|@tauri)/, file);
    }
  }
});
