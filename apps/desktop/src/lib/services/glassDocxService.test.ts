import { beforeEach, describe, expect, it, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import type { GlassDocxApplyResponse, WireDocxTransaction } from '@/lib/ipc/glassDocx';

const mocks = vi.hoisted(() => ({
  glassDocxApply: vi.fn(), glassDocxInsertImage: vi.fn(), glassDocxReplaceImage: vi.fn(), glassDocxResolveAnchor: vi.fn(), glassDocxOpen: vi.fn(),
  glassDocxReadSource: vi.fn(), glassDocxSetHeaderFooterImage: vi.fn(), glassDocxUndo: vi.fn(), glassDocxRedo: vi.fn(),
}));

vi.mock('@/lib/tauri', () => ({ api: {
  glassDocxApply: mocks.glassDocxApply,
  glassDocxInsertImage: mocks.glassDocxInsertImage,
  glassDocxReplaceImage: mocks.glassDocxReplaceImage,
  glassDocxResolveAnchor: mocks.glassDocxResolveAnchor,
  glassDocxOpen: mocks.glassDocxOpen,
  glassDocxReadSource: mocks.glassDocxReadSource,
  glassDocxSetHeaderFooterImage: mocks.glassDocxSetHeaderFooterImage,
  glassDocxUndo: mocks.glassDocxUndo,
  glassDocxRedo: mocks.glassDocxRedo,
} }));

import { glassDocxService, toWireAnchor, toWireTransaction } from '@/lib/services/glassDocxService';
import {
  commentTransaction, deleteCommentTransaction, deleteParagraphTransaction, editTableTransaction, insertParagraphTransaction,
  replaceAllTransaction, replaceParagraphTransaction, resolveChangeTransaction, reviewTransaction, textRangeTransaction,
} from '@/lib/glassDocxTransactions';

const fixture = JSON.parse(
  readFileSync(
    resolve(process.cwd(), 'src-tauri/fixtures/docx/facade_transactions.json'),
    'utf8'
  )
) as Record<string, WireDocxTransaction>;

// The e2e Tauri mock's `glass_docx_apply` answer, shaped exactly as the
// command serializes it: the sent transaction with author/date stamped.
function applyResponse(transaction: WireDocxTransaction): GlassDocxApplyResponse {
  return {
    output_path: '/tmp/proj/memo_v02.docx',
    saved_in_place: false,
    revision: { byte_size: 2400, modified_millis: 2, content_hash: 'mock-docx-hash-2' },
    transaction: { ...transaction, author: 'mock-user', date: '2026-09-07T00:00:00Z' },
    receipt: {
      base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' },
      output_revision: { byte_size: 2400, content_hash: 'mock-docx-hash-2' },
      base_revision_guarded: true,
      steps: [],
      preservation: {
        parts_patched: ['word/document.xml'], parts_added: [], parts_removed: [], parts_copied: 9,
        untouched_parts_byte_identical: true, mismatched_parts: [],
      },
      verification: {
        reopened: true, structure: {}, checks_run: 1, checks_failed: [], passed: true,
      },
    },
  };
}

const descriptor = {
  path: '/tmp/proj/memo.docx',
  format: 'docx',
  revision: { byteSize: 2309, modifiedMillis: 1, contentHash: 'mock-docx-hash' },
} as Parameters<typeof glassDocxService.apply>[0];

beforeEach(() => {
  vi.clearAllMocks();
  mocks.glassDocxApply.mockImplementation(async (request: { transaction: WireDocxTransaction }) =>
    applyResponse(request.transaction)
  );
});

describe('glassDocxService.readSource', () => {
  it('wraps the host\'s bytes without copying them', async () => {
    const file = Uint8Array.from([0x50, 0x4b, 3, 4, 0, 255]).buffer;
    mocks.glassDocxReadSource.mockResolvedValue(file);

    const bytes = await glassDocxService.readSource(descriptor);

    expect(bytes.buffer).toBe(file);
    expect(bytes.byteLength).toBe(6);
    expect(mocks.glassDocxReadSource).toHaveBeenCalledWith({
      path: '/tmp/proj/memo.docx',
      expected_revision: { byte_size: 2309, modified_millis: 1, content_hash: 'mock-docx-hash' },
    });
  });

  it('passes on the host\'s refusal of a changed file', async () => {
    const refusal = 'The DOCX changed outside GlassWork before rendering. Reload the document.';
    mocks.glassDocxReadSource.mockRejectedValue(refusal);

    await expect(glassDocxService.readSource(descriptor)).rejects.toBe(refusal);
  });
});

describe('glassDocxService.apply', () => {
  it('round-trips the inspected text contract marker before sending offsets', async () => {
    const anchor = { kind: 'docx' as const, part: 'word/document.xml', paragraphId: 'p1', textVersion: 2 };
    const transaction = textRangeTransaction({ revision: descriptor.revision, anchor,
      range: { start: 7, end: 8, expectedText: '‑' }, text: '-', comment: false });
    const result = await glassDocxService.apply(descriptor, transaction, 'working_version');
    expect(mocks.glassDocxApply.mock.calls[0][0].transaction.edits[0].anchor.text_version).toBe(2);
    expect(result.transaction.edits[0]).toMatchObject({ anchor: { textVersion: 2 } });
  });

  it('round-trips the revision an anchor was read from', async () => {
    const anchor = { kind: 'docx' as const, part: 'word/document.xml', paragraphId: 'p1', revision: '0123456789abcdef' };
    const transaction = textRangeTransaction({ revision: descriptor.revision, anchor,
      range: { start: 0, end: 1, expectedText: 'A' }, text: 'B', comment: false });
    const result = await glassDocxService.apply(descriptor, transaction, 'working_version');
    expect(mocks.glassDocxApply.mock.calls[0][0].transaction.edits[0].anchor.revision).toBe('0123456789abcdef');
    expect(result.transaction.edits[0]).toMatchObject({ anchor: { revision: '0123456789abcdef' } });
  });

  it.each([false, true])('round-trips exact character replacement/comment (comment=%s)', async (comment) => {
    const transaction = textRangeTransaction({
      revision: descriptor.revision, anchor: { kind: 'docx', part: 'word/document.xml', paragraphId: 'p1' },
      range: { start: 2, end: 4, expectedText: 'é🦀' }, text: 'updated', comment, trackChanges: true,
    });
    const result = await glassDocxService.apply(descriptor, transaction);
    expect(result.transaction.edits).toEqual(transaction.edits);
    expect(result.wire.transaction.edits[0]).toMatchObject({
      op: comment ? 'add_comment_text_range' : 'replace_text_range', start: 2, end: 4, expected_text: 'é🦀',
    });
    expect(result.wire.transaction.edits[0]).not.toHaveProperty('expectedText');
  });
  it.each(['replace_paragraph', 'insert_paragraph', 'delete_paragraph', 'accept_paragraph', 'delete_comment', 'resolve_change', 'edit_table_insert_rows', 'edit_table_column_widths', 'edit_table_insert_column', 'edit_table_merge_cells', 'replace_all_text', 'replace_in_paragraph'])(
    'round-trips the %s operation through the host and retains its replay wire record',
    async (name) => {
      const anchor = {
        kind: 'docx' as const, part: 'word/document.xml', paragraphId: 'AAAA0003',
        text: 'Cash generation remained strong.',
      };
      const args = { revision: descriptor.revision, anchor, trackChanges: true };
      const transactions = {
        resolve_change: resolveChangeTransaction({ revision: descriptor.revision, action: 'accept', identity: {
          revision: { byteSize: 2309, contentHash: 'mock-docx-hash' }, part: 'word/document.xml',
          members: [{ start: 120, id: '7', kind: 'run_insertion' }],
        } }),
        replace_paragraph: replaceParagraphTransaction({ ...args, text: 'Cash generation exceeded the forecast.' }),
        insert_paragraph: insertParagraphTransaction({ ...args, after: anchor, text: 'Updated outlook', style: 'Heading1' }),
        delete_paragraph: deleteParagraphTransaction(args),
        delete_comment: deleteCommentTransaction({ revision: descriptor.revision, commentId: '0' }),
        accept_paragraph: reviewTransaction({ revision: descriptor.revision, action: 'accept_changes', scope: anchor }),
        edit_table_insert_rows: editTableTransaction({ ...args, action: { kind: 'insert_rows', position: 'below', count: 1 } }),
        edit_table_column_widths: editTableTransaction({
          revision: descriptor.revision, anchor, action: { kind: 'set_column_widths', widthsTwips: [2880, 2160, 2160] },
        }),
        edit_table_insert_column: editTableTransaction({
          revision: descriptor.revision, anchor, action: { kind: 'insert_column', position: 'right' },
        }),
        edit_table_merge_cells: editTableTransaction({
          revision: descriptor.revision, anchor, action: { kind: 'merge_cells', rows: 1, columns: 2 },
        }),
        replace_all_text: replaceAllTransaction({ ...args, find: 'strong', replace: 'robust', wholeWord: true }),
        replace_in_paragraph: replaceAllTransaction({ revision: descriptor.revision, find: 'Cash', replace: 'Free cash', matchCase: true, scope: anchor }),
      };
      const transaction = transactions[name as keyof typeof transactions];
      const result = await glassDocxService.apply(descriptor, transaction);
      // A version per edit unless the caller asks for a working version:
      // the default is spelled out on the wire, never left to the host.
      expect(mocks.glassDocxApply).toHaveBeenCalledWith({
        path: descriptor.path, transaction: fixture[name], save: 'new_version',
      });
      expect(result.transaction.edits).toEqual(transaction.edits);
      expect(toWireTransaction(result.transaction)).toEqual({
        ...fixture[name], author: 'mock-user', date: '2026-09-07T00:00:00Z',
      });
      expect(result.wire.transaction).toEqual(toWireTransaction(result.transaction));
    }
  );

  it('carries a replace-all step\'s counts from the wire receipt', async () => {
    const transaction = replaceAllTransaction({ revision: descriptor.revision, find: 'strong', replace: 'robust' });
    const response = applyResponse(toWireTransaction(transaction));
    response.receipt.steps = [{
      op: 'replace_all_text', part: 'word/document.xml', anchor: null, tracked: false, warnings: [], verified: true,
      detail: 'replaced 2 matches in 2 paragraphs; skipped 0', replacements: { replaced: 2, skipped: 0 },
    }];
    mocks.glassDocxApply.mockResolvedValueOnce(response);
    const result = await glassDocxService.apply(descriptor, transaction);
    expect(result.receipt.steps[0].replacements).toEqual({ replaced: 2, skipped: 0 });
  });

  // Typing is saved the way an online editor saves: the reader asks for a
  // working version and the HOST decides whether that forks or saves in place.
  const anchor = { kind: 'docx' as const, part: 'word/document.xml', paragraphId: 'AAAA0003', text: 'Cash generation remained strong.' };

  it('asks for a working version and reports whether the host saved in place', async () => {
    const transaction = commentTransaction({ revision: descriptor.revision, anchor, text: 'Check against the ledger.' });
    mocks.glassDocxApply.mockResolvedValueOnce({ ...applyResponse(toWireTransaction(transaction)), saved_in_place: true });
    const result = await glassDocxService.apply(descriptor, transaction, 'working_version');
    expect(mocks.glassDocxApply).toHaveBeenLastCalledWith(expect.objectContaining({ save: 'working_version' }));
    expect(result.savedInPlace).toBe(true);
  });

  // A ledger row reads back as the format the reader built, field by field.
  it('reads the font, size, colour, highlight and position back from the wire transaction', async () => {
    mocks.glassDocxApply.mockResolvedValueOnce(applyResponse(fixture.format_text_range_face));
    const result = await glassDocxService.apply(descriptor, { baseRevision: descriptor.revision, trackChanges: false, author: null, edits: [] });
    expect(result.transaction.edits[0]).toMatchObject({ op: 'format_text_range', format: {
      fontFamily: 'Georgia', fontSizeHalfPoints: 28, color: 'FF0000', highlight: 'light_gray', verticalAlign: 'superscript',
    } });
    expect(toWireTransaction(result.transaction).edits).toEqual(fixture.format_text_range_face.edits);
  });

  // A picture is named by FILE. Its bytes never pass through the page, and
  // the transaction the ledger gets back carries none either.
  it('inserts an image by path against the opened revision', async () => {
    const wire = { base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: false, author: null,
      edits: [{ op: 'insert_image' as const, after: null, image: { bytes: [], format: 'png' as const, width_twips: 3000, height_twips: 1500, alt_text: 'Chart' } }] };
    mocks.glassDocxInsertImage.mockResolvedValueOnce(applyResponse(wire));
    const result = await glassDocxService.insertImage(descriptor, { imagePath: '/tmp/chart.png', altText: 'Chart', after: anchor }, 'working_version');
    expect(mocks.glassDocxInsertImage).toHaveBeenCalledWith({
      path: descriptor.path, base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' },
      after: expect.objectContaining({ paragraph_id: 'AAAA0003' }), before: null, image_path: '/tmp/chart.png', alt_text: 'Chart', track_changes: false, save: 'working_version',
    });
    expect(result.transaction.edits[0]).toMatchObject({ op: 'insert_image', image: { bytes: [], widthTwips: 3000, altText: 'Chart' } });
  });

  // A picture at the start of a line goes above it: `before` in place of
  // `after`, and back from the ledger row the same way.
  it('inserts an image before a paragraph', async () => {
    const wire = { base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: false, author: null,
      edits: [{ op: 'insert_image' as const, after: null, before: toWireAnchor(anchor), image: { bytes: [], format: 'png' as const, width_twips: 720, height_twips: 1440, alt_text: 'Logo' } }] };
    mocks.glassDocxInsertImage.mockResolvedValueOnce(applyResponse(wire));
    const result = await glassDocxService.insertImage(descriptor, { imagePath: '/tmp/logo.png', altText: 'Logo', after: null, before: anchor }, 'working_version');
    expect(mocks.glassDocxInsertImage).toHaveBeenLastCalledWith(expect.objectContaining({
      after: null, before: expect.objectContaining({ paragraph_id: 'AAAA0003' }),
    }));
    expect(result.transaction.edits[0]).toMatchObject({ op: 'insert_image', after: null, before: expect.objectContaining({ paragraphId: 'AAAA0003' }) });
    expect(toWireTransaction(result.transaction).edits[0]).toEqual(wire.edits[0]);
  });

  // An agent replacement comes back in the ledger transaction; the page
  // must read it (anchor and image) rather than drop an op it cannot name.
  it('reads a replaced image back from the wire transaction', async () => {
    const wire = { base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: false, author: null,
      edits: [{ op: 'replace_image' as const, anchor: toWireAnchor(anchor),
        image: { bytes: [], format: 'png' as const, width_twips: 3000, height_twips: 1500, alt_text: 'Revenue 2016–Q2 2026' } }] };
    mocks.glassDocxInsertImage.mockResolvedValueOnce(applyResponse(wire));
    const result = await glassDocxService.insertImage(descriptor, { imagePath: '/tmp/chart.png', altText: 'Chart', after: anchor }, 'working_version');
    expect(result.transaction.edits[0]).toMatchObject({
      op: 'replace_image', anchor: expect.objectContaining({ paragraphId: 'AAAA0003' }), image: { widthTwips: 3000, altText: 'Revenue 2016–Q2 2026' },
    });
    expect(toWireTransaction(result.transaction).edits[0]).toEqual(wire.edits[0]);
  });

  // An agent's picture edits by placement come back in the ledger: the
  // index, size, alt text and offsets survive the round trip both ways.
  it('reads picture edits by placement back from the wire transaction', async () => {
    const wire = { base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: false, author: null,
      edits: [
        { op: 'replace_image' as const, anchor: toWireAnchor(anchor), placement_index: 2,
          image: { bytes: [], format: 'png' as const, width_twips: 720, height_twips: 360, alt_text: 'Logo' } },
        { op: 'set_image_properties' as const, anchor: toWireAnchor(anchor), placement_index: 1,
          size_twips: { width_twips: 1440, height_twips: 720 }, alt_text: 'Chart',
          offset_twips: { horizontal_twips: -360, vertical_twips: 720 } },
        { op: 'set_image_properties' as const, anchor: toWireAnchor(anchor), placement_index: 0,
          size_twips: null, alt_text: 'Only the description', offset_twips: null },
      ] };
    mocks.glassDocxApply.mockResolvedValueOnce(applyResponse(wire));
    const result = await glassDocxService.apply(descriptor, { baseRevision: descriptor.revision, trackChanges: false, author: null, edits: [] });
    expect(result.transaction.edits[0]).toMatchObject({ op: 'replace_image', placementIndex: 2 });
    expect(result.transaction.edits[1]).toEqual({
      op: 'set_image_properties', anchor: expect.objectContaining({ paragraphId: 'AAAA0003' }), placementIndex: 1,
      sizeTwips: { widthTwips: 1440, heightTwips: 720 }, altText: 'Chart', offsetTwips: { horizontalTwips: -360, verticalTwips: 720 },
    });
    expect(toWireTransaction(result.transaction).edits).toEqual(wire.edits);
  });

  // An agent's header and footer edits come back in the ledger: variant,
  // section, lines, page count and the logo survive both ways, and an old
  // one-line row keeps exactly the fields it was written with.
  it('reads header and footer slots, lines and logos back from the wire transaction', async () => {
    const wire = { base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: false, author: null,
      edits: [
        { op: 'set_header_footer' as const, kind: 'footer' as const, text: '', page_number: true, alignment: 'center' as const,
          variant: 'first' as const, section: 2, lines: ['Acme', 'Page '], page_count: true },
        { op: 'set_header_footer' as const, kind: 'header' as const, text: 'Draft', page_number: false, alignment: null },
        { op: 'set_header_footer_image' as const, kind: 'header' as const, variant: 'even' as const, section: 1,
          image: { bytes: [], format: 'png' as const, width_twips: 1440, height_twips: 720, alt_text: 'Logo' } },
      ] };
    mocks.glassDocxApply.mockResolvedValueOnce(applyResponse(wire));
    const result = await glassDocxService.apply(descriptor, { baseRevision: descriptor.revision, trackChanges: false, author: null, edits: [] });
    expect(result.transaction.edits[0]).toEqual({
      op: 'set_header_footer', kind: 'footer', text: '', pageNumber: true, alignment: 'center',
      variant: 'first', section: 2, lines: ['Acme', 'Page '], pageCount: true,
    });
    expect(result.transaction.edits[1]).toEqual({ op: 'set_header_footer', kind: 'header', text: 'Draft', pageNumber: false, alignment: null });
    expect(result.transaction.edits[2]).toMatchObject({ op: 'set_header_footer_image', variant: 'even', section: 1, image: { widthTwips: 1440, altText: 'Logo' } });
    expect(toWireTransaction(result.transaction).edits).toEqual(wire.edits);
  });

  // Breaks and one section's page setup come back in the ledger, and a
  // whole-document page setup keeps exactly the fields it was written with.
  it('reads breaks and section page setup back from the wire transaction', async () => {
    const wire = { base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: false, author: null,
      edits: [
        { op: 'insert_break' as const, anchor: toWireAnchor(anchor), offset: 4, kind: 'section_continuous' as const },
        { op: 'set_page_setup' as const, setup: { orientation: 'landscape' as const }, section: 1 },
        { op: 'set_page_setup' as const, setup: { margins: { top_twips: 720, right_twips: 720, bottom_twips: 720, left_twips: 720 } } },
      ] };
    mocks.glassDocxApply.mockResolvedValueOnce(applyResponse(wire));
    const result = await glassDocxService.apply(descriptor, { baseRevision: descriptor.revision, trackChanges: false, author: null, edits: [] });
    expect(result.transaction.edits[0]).toEqual({
      op: 'insert_break', anchor: expect.objectContaining({ paragraphId: 'AAAA0003' }), offset: 4, kind: 'section_continuous',
    });
    expect(result.transaction.edits[1]).toMatchObject({ op: 'set_page_setup', section: 1, setup: { orientation: 'landscape' } });
    expect(result.transaction.edits[2]).not.toHaveProperty('section');
    expect(toWireTransaction(result.transaction).edits).toEqual(wire.edits);
  });

  // A field row comes back from the ledger as the public operation, each
  // kind's fields intact.
  it('reads inserted fields back from the wire transaction', async () => {
    const wire = { base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: true, author: null,
      edits: [
        { op: 'insert_field' as const, anchor: toWireAnchor(anchor), offset: 4, field: { kind: 'date' as const, format: 'MMMM d, yyyy', result: 'September 29, 2026' } },
        { op: 'insert_field' as const, anchor: toWireAnchor(anchor), offset: 0, field: { kind: 'doc_property' as const, name: 'company' as const } },
        { op: 'insert_field' as const, anchor: toWireAnchor(anchor), offset: 1, field: { kind: 'ref' as const, bookmark: '_Ref123' } },
      ] };
    mocks.glassDocxApply.mockResolvedValueOnce(applyResponse(wire));
    const result = await glassDocxService.apply(descriptor, { baseRevision: descriptor.revision, trackChanges: true, author: null, edits: [] });
    expect(result.transaction.edits[0]).toEqual({
      op: 'insert_field', anchor: expect.objectContaining({ paragraphId: 'AAAA0003' }), offset: 4,
      field: { kind: 'date', format: 'MMMM d, yyyy', result: 'September 29, 2026' },
    });
    expect(result.transaction.edits[1]).toMatchObject({ field: { kind: 'doc_property', name: 'company' } });
    expect(result.transaction.edits[2]).toMatchObject({ offset: 1, field: { kind: 'ref', bookmark: '_Ref123' } });
    expect(toWireTransaction(result.transaction).edits).toEqual(wire.edits);
  });

  // A span row names two carets: each keeps its anchor and offset both ways.
  it('reads a span replacement back from the wire transaction', async () => {
    const wire = { base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: false, author: null,
      edits: [{
        op: 'replace_text_span' as const,
        start: { anchor: toWireAnchor(anchor), offset: 6 },
        end: { anchor: { ...toWireAnchor(anchor), paragraph_id: 'AAAA0005' }, offset: 8 },
        expected_text: 'paragraph text.\nCharlie ', text: 'x',
      }] };
    mocks.glassDocxApply.mockResolvedValueOnce(applyResponse(wire));
    const result = await glassDocxService.apply(descriptor, { baseRevision: descriptor.revision, trackChanges: false, author: null, edits: [] });
    expect(result.transaction.edits[0]).toEqual({
      op: 'replace_text_span',
      start: { anchor: expect.objectContaining({ paragraphId: 'AAAA0003' }), offset: 6 },
      end: { anchor: expect.objectContaining({ paragraphId: 'AAAA0005' }), offset: 8 },
      expectedText: 'paragraph text.\nCharlie ', text: 'x',
    });
    expect(toWireTransaction(result.transaction).edits).toEqual(wire.edits);
  });

  // Typing beside a note mark or picture names its side; typing elsewhere
  // sends no side at all, as before.
  it('reads the side of typing beside a note mark or picture back from the wire transaction', async () => {
    const wire = { base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: false, author: null,
      edits: [
        { op: 'insert_text' as const, anchor: toWireAnchor(anchor), offset: 16, text: ' More.', after_objects: 1 },
        { op: 'insert_text' as const, anchor: { ...toWireAnchor(anchor), paragraph_id: 'AAAA0005' }, offset: 2, text: 'x' },
      ] };
    mocks.glassDocxApply.mockResolvedValueOnce(applyResponse(wire));
    const result = await glassDocxService.apply(descriptor, { baseRevision: descriptor.revision, trackChanges: false, author: null, edits: [] });
    expect(result.transaction.edits[0]).toMatchObject({ op: 'insert_text', offset: 16, text: ' More.', afterObjects: 1 });
    expect(result.transaction.edits[1]).not.toHaveProperty('afterObjects');
    expect(toWireTransaction(result.transaction).edits).toEqual(wire.edits);
  });

  // A formatted paste's runs read back from the wire as camelCase formats,
  // an unformatted run as `{}`, and write back to the same row.
  it('reads a formatted paste back from the wire transaction', async () => {
    const wire = { base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: false, author: null,
      edits: [{
        op: 'insert_formatted_text' as const, anchor: toWireAnchor(anchor), offset: 16, after_objects: 1,
        runs: [{ text: 'a', format: { bold: true, font_size_half_points: 28 } }, { text: ' b', format: {} }],
      }] };
    mocks.glassDocxApply.mockResolvedValueOnce(applyResponse(wire));
    const result = await glassDocxService.apply(descriptor, { baseRevision: descriptor.revision, trackChanges: false, author: null, edits: [] });
    expect(result.transaction.edits[0]).toMatchObject({
      op: 'insert_formatted_text', offset: 16, afterObjects: 1,
      runs: [{ text: 'a', format: { bold: true, fontSizeHalfPoints: 28 } }, { text: ' b', format: {} }],
    });
    expect(toWireTransaction(result.transaction).edits).toEqual(wire.edits);
  });

  // Change picture names the paragraph and the FILE, against the revision
  // of the descriptor that named the paragraph: its anchor and base agree.
  it('changes a picture by path against the revision that named its paragraph', async () => {
    const wire = { base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: false, author: null,
      edits: [{ op: 'replace_image' as const, anchor: toWireAnchor(anchor),
        image: { bytes: [], format: 'png' as const, width_twips: 720, height_twips: 360, alt_text: 'Chart' } }] };
    mocks.glassDocxReplaceImage.mockResolvedValueOnce(applyResponse(wire));
    const result = await glassDocxService.replaceImage(descriptor, { anchor, placementIndex: 2, imagePath: '/tmp/chart.png', altText: 'Chart', trackChanges: true }, 'working_version');
    expect(mocks.glassDocxReplaceImage).toHaveBeenCalledWith({
      path: descriptor.path, base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' },
      anchor: toWireAnchor(anchor), placement_index: 2, image_path: '/tmp/chart.png', alt_text: 'Chart', track_changes: true, save: 'working_version',
    });
    expect(result.transaction.edits[0]).toMatchObject({ op: 'replace_image', image: { bytes: [], widthTwips: 720, heightTwips: 360 } });
  });

  // A logo names its slot and the FILE; the ledger row comes back without pixels.
  it('sets a header logo by path in the slot the reader chose', async () => {
    const wire = { base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' }, track_changes: false, author: null,
      edits: [{ op: 'set_header_footer_image' as const, kind: 'header' as const, variant: 'first' as const, section: 1,
        image: { bytes: [], format: 'png' as const, width_twips: 720, height_twips: 1440, alt_text: 'Crest' } }] };
    mocks.glassDocxSetHeaderFooterImage.mockResolvedValueOnce(applyResponse(wire));
    const result = await glassDocxService.setHeaderFooterImage(descriptor,
      { kind: 'header', variant: 'first', section: 1, imagePath: '/tmp/crest.png', altText: 'Crest' }, 'working_version');
    expect(mocks.glassDocxSetHeaderFooterImage).toHaveBeenCalledWith({
      path: descriptor.path, base_revision: { byte_size: 2309, content_hash: 'mock-docx-hash' },
      kind: 'header', variant: 'first', section: 1, image_path: '/tmp/crest.png', alt_text: 'Crest', track_changes: false, save: 'working_version',
    });
    expect(result.transaction.edits[0]).toMatchObject({ op: 'set_header_footer_image', variant: 'first', section: 1, image: { bytes: [], heightTwips: 1440 } });
  });

  // The ledger row must hold what the core accepts: `DocxTransaction`
  // denies unknown fields, so a row carrying `baseRevision` could never be
  // replayed. The wire record is the command's own objects, untouched.
  it('returns the wire transaction and receipt for the ledger, unchanged from the command', async () => {
    const result = await glassDocxService.apply(
      descriptor,
      commentTransaction({
        revision: descriptor.revision,
        anchor: {
          kind: 'docx',
          part: 'word/document.xml',
          paragraphId: 'AAAA0003',
          text: 'Cash generation remained strong.',
        },
        text: 'Check against the ledger.',
      })
    );

    const response = await mocks.glassDocxApply.mock.results[0].value as GlassDocxApplyResponse;
    expect(result.wire.transaction).toBe(response.transaction);
    expect(result.wire.receipt).toBe(response.receipt);
    expect(result.wire.transaction).toEqual({
      ...fixture.comment,
      author: 'mock-user',
      date: '2026-09-07T00:00:00Z',
    });
    expect(Object.keys(result.wire.transaction)).not.toContain('baseRevision');
    // The camelCase objects stay for the UI only.
    expect(result.transaction.baseRevision).toEqual({ byteSize: 2309, contentHash: 'mock-docx-hash' });
    expect(result.receipt.baseRevisionGuarded).toBe(true);
  });

  it('refuses an output whose hash is not the verified output revision', async () => {
    mocks.glassDocxApply.mockImplementation(async (request: { transaction: WireDocxTransaction }) => {
      const response = applyResponse(request.transaction);
      return { ...response, revision: { ...response.revision!, content_hash: 'something-else' } };
    });
    await expect(
      glassDocxService.apply(
        descriptor,
        commentTransaction({
          revision: descriptor.revision,
          anchor: { kind: 'docx', part: 'word/document.xml', paragraphId: 'AAAA0003' },
          text: 'x',
        })
      )
    ).rejects.toThrow(/does not match the verified output revision/);
  });
});

describe('glassDocxService paragraphs', () => {
  // A text box Word saved twice: the UI must know which copy a paragraph is,
  // or it offers edits the core refuses on the legacy copy.
  it.each([
    [{ branch: 'fallback', twin_ordinal: 3 }, { branch: 'fallback', twinOrdinal: 3 }],
    [{ branch: 'choice', twin_ordinal: null }, { branch: 'choice', twinOrdinal: null }],
    [null, null],
  ] as const)('carries the text-box copy %j', async (wire, expected) => {
    const anchor = { kind: 'docx', part: 'word/document.xml', paragraph_id: 'gw-1', text: 'Margins held steady.' };
    mocks.glassDocxResolveAnchor.mockResolvedValue({
      anchor,
      paragraph: {
        anchor, ordinal: 7, parent_paragraph_id: 'gw-9', part_kind: 'main_document', text: 'Margins held steady.',
        runs: [], mark_change: null, bookmarks: [], comment_ids: [], explicit_page_breaks: 0, in_table: false,
        alternate: wire,
      },
      label: 'Paragraph 8',
    });
    const resolved = await glassDocxService.resolveAnchor('/tmp/proj/box.docx', { kind: 'docx', part: 'word/document.xml', paragraphId: 'gw-1' });
    expect(resolved.paragraph.alternate).toEqual(expected);
  });
});

describe('glassDocxService.open', () => {
  it('maps each table\'s counts, header rows, grid widths and vertical merges', async () => {
    mocks.glassDocxOpen.mockResolvedValueOnce({
      path: '/tmp/proj/memo.docx', title: null, format: 'docx', capabilities: {}, limits: {}, structure: {},
      paragraphs: [], images: [], links: [], comments: [], limitations: [], limitations_complete: true,
      image_placements: [],
      tables: [{
        ordinal: 0, part: 'word/document.xml', row_count: 2, cell_count: 5, paragraph_ordinals: [3, 4],
        rows: [
          { ordinal: 0, cells: [{ ordinal: 0, text: 'Merged', paragraph_ordinals: [3], column_span: 2, vertical_merge: 'restart' }] },
          { ordinal: 1, cells: [{ ordinal: 0, text: '', paragraph_ordinals: [4], column_span: 2, vertical_merge: 'continue' }] },
        ],
        header_rows: 1, column_widths_twips: [2880, 1440],
      }],
      revision: { byte_size: 2309, modified_millis: 1, content_hash: 'mock-docx-hash' },
      reader_compatibility: { renderer: 'docx_preview_0_4', pagination: 'source_declared_breaks', fidelity_warnings: [] },
    });
    const { tables } = await glassDocxService.open('/tmp/proj/memo.docx');
    expect(tables[0]).toMatchObject({ rowCount: 2, cellCount: 5, headerRows: 1, columnWidthsTwips: [2880, 1440] });
    expect(tables[0].rows.map((row) => row.cells[0].verticalMerge)).toEqual(['restart', 'continue']);
  });

  const opened = (imagePlacements: unknown) => ({
    path: '/tmp/proj/memo.docx', title: null, format: 'docx', capabilities: {}, limits: {}, structure: {},
    paragraphs: [], tables: [], images: [], links: [], comments: [], limitations: [], limitations_complete: true,
    image_placements: imagePlacements,
    revision: { byte_size: 2309, modified_millis: 1, content_hash: 'mock-docx-hash' },
    reader_compatibility: { renderer: 'docx_preview_0_4', pagination: 'source_declared_breaks', fidelity_warnings: [] },
  });

  // Many counts, limits and flags of one type sit side by side: distinct
  // values are what tells a swapped pair apart (tsc and the field-name
  // locks cannot). Each wire name arrives as its own camelCase one.
  const camel = (key: string) => key.replace(/_([a-z])/g, (_, letter: string) => letter.toUpperCase());
  const numbered = (keys: string[], from: number) => Object.fromEntries(keys.map((key, index) => [key, from + index]));
  const renamed = (wire: Record<string, unknown>) => Object.fromEntries(Object.entries(wire).map(([key, value]) => [camel(key), value]));

  it('maps every structure count and limit to its own field', async () => {
    const structure = { ...numbered([
      'part_count', 'expanded_bytes', 'section_count', 'paragraph_count', 'run_count', 'table_count', 'table_row_count',
      'table_cell_count', 'image_count', 'link_count', 'header_count', 'footer_count', 'comment_count',
      'tracked_change_count', 'bookmark_count', 'explicit_page_break_count',
    ], 101), has_macros: true };
    const limits = numbered(['max_source_bytes', 'max_parts', 'max_part_bytes', 'max_expanded_bytes', 'max_paragraphs'], 201);
    mocks.glassDocxOpen.mockResolvedValueOnce({ ...opened(null), structure, limits });
    const document = await glassDocxService.open('/tmp/proj/memo.docx');
    expect(document.structure).toEqual(renamed(structure));
    expect(document.limits).toEqual(renamed(limits));
  });

  it('maps every capability to its own flag', async () => {
    const flags = ['retained_package', 'semantic_inspection', 'search', 'text_selection', 'links', 'stable_citations',
      'comments', 'tracked_changes', 'edits', 'review', 'versioned_saving'];
    for (const on of flags) {
      const capabilities = Object.fromEntries(flags.map((flag) => [flag, flag === on]));
      mocks.glassDocxOpen.mockResolvedValueOnce({ ...opened(null), capabilities });
      expect((await glassDocxService.open('/tmp/proj/memo.docx')).capabilities).toEqual(renamed(capabilities));
    }
  });

  it('sends each page margin to its own side', () => {
    const transaction = toWireTransaction({ baseRevision: descriptor.revision, trackChanges: false, author: null, edits: [
      { op: 'set_page_setup', setup: { size: { widthTwips: 1, heightTwips: 2 }, margins: { topTwips: 3, rightTwips: 4, bottomTwips: 5, leftTwips: 6 } } },
    ] });
    expect(transaction.edits).toEqual([{ op: 'set_page_setup', setup: {
      size: { width_twips: 1, height_twips: 2 }, margins: { top_twips: 3, right_twips: 4, bottom_twips: 5, left_twips: 6 },
    } }]);
  });

  // Where each picture sits, every field, so Change picture can say which
  // one it is on and why it may not change it.
  it('maps each picture placement the host reports', async () => {
    mocks.glassDocxOpen.mockResolvedValueOnce(opened([{
      placement_index: 0, anchor: { kind: 'docx', part: 'word/document.xml', paragraph_id: 'gw-4b', text: '' },
      paragraph_image_only: true, paragraph_ordinal: 22, part_kind: 'main_document', in_table: false,
      parent_paragraph_id: null, kind: 'inline', relationship_id: 'rId11',
      media: { part: 'word/media/image1.png', content_type: 'image/png', byte_size: 68, content_hash: '4373' },
      external_target: null, alt_text: null,
      geometry: { width_emu: '457200', height_emu: '457200', status: 'valid', edit_size_twips: { width_twips: 720, height_twips: 720 },
        rounded_to_whole_twips: false, fits_insert_image_size_limits: true },
      position: {
        horizontal: { relative_from: 'column', offset_twips: 2880, align: null },
        vertical: { relative_from: 'margin', offset_twips: null, align: 'top' },
      },
      warnings: ['a note'],
    }]));
    const { imagePlacements } = await glassDocxService.open('/tmp/proj/memo.docx');
    expect(imagePlacements).toEqual([{
      placementIndex: 0, anchor: { kind: 'docx', part: 'word/document.xml', paragraphId: 'gw-4b', text: '', runStart: undefined, runEnd: undefined, bookmark: undefined },
      paragraphImageOnly: true, paragraphOrdinal: 22, partKind: 'main_document', inTable: false,
      parentParagraphId: null, kind: 'inline', relationshipId: 'rId11',
      media: { part: 'word/media/image1.png', contentType: 'image/png', byteSize: 68, contentHash: '4373' },
      externalTarget: null, altText: null,
      geometry: { widthEmu: '457200', heightEmu: '457200', status: 'valid', editSizeTwips: { widthTwips: 720, heightTwips: 720 },
        roundedToWholeTwips: false, fitsInsertImageSizeLimits: true },
      position: {
        horizontal: { relativeFrom: 'column', offsetTwips: 2880, align: null },
        vertical: { relativeFrom: 'margin', offsetTwips: null, align: 'top' },
      },
      warnings: ['a note'],
    }]);
  });

  // A ledger row reads back as the paragraph format the reader built.
  it('reads indents, spacing, line rules and pagination back from the wire transaction', async () => {
    mocks.glassDocxApply.mockResolvedValueOnce(applyResponse(fixture.format_paragraph_layout));
    const result = await glassDocxService.apply(descriptor, { baseRevision: descriptor.revision, trackChanges: false, author: null, edits: [] });
    expect(result.transaction.edits[0]).toEqual({ op: 'format_paragraph', anchor: expect.anything(), format: {
      indent: { leftTwips: 720, rightTwips: 360, firstLineTwips: -360 },
      spacing: { beforeTwips: 240, afterTwips: 0, line: { kind: 'multiple', linesX100: 150 } },
      keepWithNext: true, keepLines: false, pageBreakBefore: false,
    } });
    expect(toWireTransaction(result.transaction).edits).toEqual(fixture.format_paragraph_layout.edits);
  });

  it('reads a list level back from the wire transaction', async () => {
    mocks.glassDocxApply.mockResolvedValueOnce(applyResponse(fixture.format_paragraph_list_level));
    const result = await glassDocxService.apply(descriptor, { baseRevision: descriptor.revision, trackChanges: false, author: null, edits: [] });
    expect(result.transaction.edits[0]).toEqual({ op: 'format_paragraph', anchor: expect.anything(), format: { list: 'bullet', listLevel: 2 } });
    expect(toWireTransaction(result.transaction).edits).toEqual(fixture.format_paragraph_list_level.edits);
  });

  // A paragraph's own layout; the core leaves out what it does not set.
  it('maps each paragraph layout field', async () => {
    const paragraph = { anchor: { kind: 'docx', part: 'word/document.xml', paragraph_id: 'p1' }, ordinal: 0, part_kind: 'main_document', text: 'x',
      runs: [], bookmarks: [], comment_ids: [] };
    mocks.glassDocxOpen.mockResolvedValueOnce({ ...opened(null), paragraphs: [{ ...paragraph, layout: {
      indent: { left_twips: -144, right_twips: 360, first_line_twips: 720 },
      spacing: { before_twips: 240, after_twips: 0, line: { kind: 'at_least', twips: 280 } },
      keep_with_next: false, keep_lines: true, page_break_before: true,
    } }, { ...paragraph, ordinal: 1, layout: { spacing: { line: { kind: 'multiple', lines_x100: 115 } } } }, { ...paragraph, ordinal: 2 }] });
    const { paragraphs } = await glassDocxService.open('/tmp/proj/memo.docx');
    expect(paragraphs[0].layout).toEqual({
      indent: { leftTwips: -144, rightTwips: 360, firstLineTwips: 720 },
      spacing: { beforeTwips: 240, afterTwips: 0, line: { kind: 'at_least', twips: 280 } },
      keepWithNext: false, keepLines: true, pageBreakBefore: true,
    });
    expect(paragraphs[1].layout).toEqual({ indent: null, spacing: { line: { kind: 'multiple', linesX100: 115 } }, keepWithNext: null, keepLines: null, pageBreakBefore: null });
    // A paragraph that sets none, or a reply from an older core, reads as none set.
    expect(paragraphs[2].layout).toEqual({ indent: null, spacing: null, keepWithNext: null, keepLines: null, pageBreakBefore: null });
  });

  // A run's direct font, size, colour, highlight and position, and the
  // font table the font picker offers first.
  it('maps each run format field and the document fonts', async () => {
    const run = { index: 0, text: 'x', bold: false, italic: false, underline: false, strike: false,
      font_family: 'Georgia', font_size_half_points: 28, color: 'FF0000', highlight: 'yellow', vertical_align: 'subscript',
      change: null, hyperlink: null };
    mocks.glassDocxOpen.mockResolvedValueOnce({ ...opened(null), fonts: ['Cambria'], paragraphs: [{
      anchor: { kind: 'docx', part: 'word/document.xml', paragraph_id: 'p1' }, ordinal: 0, part_kind: 'main_document', text: 'x',
      runs: [run, { ...run, index: 1, font_family: undefined, font_size_half_points: undefined, color: undefined, highlight: undefined, vertical_align: undefined }],
      bookmarks: [], comment_ids: [],
    }] });
    const { fonts, paragraphs } = await glassDocxService.open('/tmp/proj/memo.docx');
    expect(fonts).toEqual(['Cambria']);
    expect(paragraphs[0].runs[0]).toMatchObject({ fontFamily: 'Georgia', fontSizeHalfPoints: 28, color: 'FF0000', highlight: 'yellow', verticalAlign: 'subscript' });
    // A reply from an older core, without the fields, reads as none set.
    expect(paragraphs[0].runs[1]).toMatchObject({ fontFamily: null, fontSizeHalfPoints: null, color: null, highlight: null, verticalAlign: null });
  });

  // A list the core could not read is not an empty one: the reader says so.
  it('keeps an unreadable placement list as null', async () => {
    mocks.glassDocxOpen.mockResolvedValueOnce(opened(null));
    const { imagePlacements, sections } = await glassDocxService.open('/tmp/proj/memo.docx');
    expect(imagePlacements).toBeNull();
    expect(sections).toBeNull();
  });

  // Each section's slots, every field, so the header popover can say which
  // it sets, where it shows and why it may not.
  it('maps each section and its header and footer slots', async () => {
    const slot = { variant: 'first', shown: false, part: 'word/header2.xml', inherited_from: 0, replaceable: true, text: 'First-page header' };
    mocks.glassDocxOpen.mockResolvedValueOnce({ ...opened(null), sections: [{
      ordinal: 1, first_paragraph_ordinal: 7, last_paragraph_ordinal: 8, start: 'next_page',
      page: { orientation: 'landscape', size: { width_twips: 15840, height_twips: 12240 }, margins: { top_twips: 1440, right_twips: 720, bottom_twips: 1080, left_twips: 360 } },
      title_page: false, headers: [slot], footers: [{ ...slot, variant: 'even', shown: true, part: null, inherited_from: null, replaceable: false, text: '' }],
    }, {
      ordinal: 2, first_paragraph_ordinal: null, last_paragraph_ordinal: null, start: 'continuous', page: {}, title_page: true, headers: [], footers: [],
    }] });
    const { sections } = await glassDocxService.open('/tmp/proj/memo.docx');
    expect(sections).toEqual([{
      ordinal: 1, firstParagraphOrdinal: 7, lastParagraphOrdinal: 8, start: 'next_page',
      page: { orientation: 'landscape', size: { widthTwips: 15840, heightTwips: 12240 }, margins: { topTwips: 1440, rightTwips: 720, bottomTwips: 1080, leftTwips: 360 } },
      titlePage: false,
      headers: [{ variant: 'first', shown: false, part: 'word/header2.xml', inheritedFrom: 0, replaceable: true, text: 'First-page header' }],
      footers: [{ variant: 'even', shown: true, part: null, inheritedFrom: null, replaceable: false, text: '' }],
    }, {
      ordinal: 2, firstParagraphOrdinal: null, lastParagraphOrdinal: null, start: 'continuous', page: {}, titlePage: true, headers: [], footers: [],
    }]);
  });

  it('sends undo and redo against the revision the reader holds and trusts only the bytes they name', async () => {
    const descriptor = {
      path: '/tmp/proj/memo_v02.docx',
      revision: { byteSize: 2400, modifiedMillis: 2, contentHash: 'saved-2' },
    } as unknown as Parameters<typeof glassDocxService.undo>[0];
    const response = (to: string) => ({
      output_path: '/tmp/proj/memo_v02.docx',
      revision: { byte_size: 2309, modified_millis: 3, content_hash: to },
      from_revision: { byte_size: 2400, content_hash: 'saved-2' },
      to_revision: { byte_size: 2309, content_hash: 'saved-1' },
      history: { can_undo: true, can_redo: true, save: 7 },
    });
    mocks.glassDocxUndo.mockResolvedValueOnce(response('saved-1'));
    const undone = await glassDocxService.undo(descriptor, 12);
    expect(mocks.glassDocxUndo).toHaveBeenCalledWith({
      path: '/tmp/proj/memo_v02.docx',
      expected_revision: { byte_size: 2400, modified_millis: 2, content_hash: 'saved-2' },
      before: 12,
    });
    expect(undone).toEqual({
      outputPath: '/tmp/proj/memo_v02.docx',
      revision: { byteSize: 2309, modifiedMillis: 3, contentHash: 'saved-1' },
      history: { canUndo: true, canRedo: true, save: 7 },
      // The ledger row records the wire revisions as the host sent them.
      wire: { from_revision: { byte_size: 2400, content_hash: 'saved-2' }, to_revision: { byte_size: 2309, content_hash: 'saved-1' } },
    });
    mocks.glassDocxRedo.mockResolvedValueOnce(response('saved-1'));
    await glassDocxService.redo(descriptor);
    expect(mocks.glassDocxRedo).toHaveBeenCalledWith({
      path: '/tmp/proj/memo_v02.docx',
      expected_revision: { byte_size: 2400, modified_millis: 2, content_hash: 'saved-2' },
    });
    // A file that does not hash to the revision the host says it restored.
    mocks.glassDocxUndo.mockResolvedValueOnce(response('something-else'));
    await expect(glassDocxService.undo(descriptor)).rejects.toThrow(/does not match the revision it names/);
  });
});
