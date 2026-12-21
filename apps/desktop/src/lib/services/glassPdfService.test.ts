import { beforeEach, describe, expect, it, vi } from 'vitest';
import type {
  GlassPdfOpenResponse,
  WireGlassPdfApplyEditsResponse,
  WireGlassPdfOpenResponse,
  WireGlassPdfRenderPageRequest,
} from '@/lib/ipc/glassPdf';
import {
  fromWireOutcome,
  fromWireReceipt,
  fromWireRevision,
  fromWireTransaction,
  toWireRevision,
  toWireTransaction,
  type WirePdfEditReceipt,
  type WirePdfOperationOutcome,
  type WirePdfPageContent,
} from '@glasswork/glasspdf/wire';

vi.mock('@/lib/tauri', () => ({
  api: {
    glassPdfOpen: vi.fn(),
    glassPdfClose: vi.fn(async () => undefined),
    glassPdfRenderPage: vi.fn(async () => new Uint8Array([1, 2, 3]).buffer),
    glassPdfPageContent: vi.fn(),
    glassPdfSearch: vi.fn(),
    glassPdfFileStatus: vi.fn(),
    glassPdfResolveAnchor: vi.fn(),
    glassPdfOpenExternal: vi.fn(),
    glassPdfApplyEdits: vi.fn(),
    glassPdfFormFields: vi.fn(),
    glassPdfAnnotations: vi.fn(),
    glassPdfUndoEdit: vi.fn(),
    glassPdfRedoEdit: vi.fn(),
  },
}));
vi.mock('@/lib/shell', () => ({ openInBrowser: vi.fn() }));

import { api } from '@/lib/tauri';
import {
  fromWireDescriptor,
  fromWireFileRevision,
  glassPdfService,
  handleFailure,
  toWireFileRevision,
} from './glassPdfService';

function descriptor(hash: string): GlassPdfOpenResponse {
  return {
    pdfId: `pdf_${hash}`,
    path: '/tmp/statement.pdf',
    title: 'statement.pdf',
    format: 'pdf',
    capabilities: {
      rendersPages: true,
      textSelection: true,
      search: true,
      links: true,
      stableCitations: true,
      annotations: false,
      edits: true,
    },
    hostCapabilities: { versionedSaving: false },
    permissions: {
      encrypted: false,
      modifyContents: true,
      annotate: true,
      fillForms: true,
      assemble: true,
      extract: true,
      print: true,
    },
    limits: {
      minRenderWidthPx: 160,
      maxRenderWidthPx: 3200,
      maxRenderPixels: 20_480_000,
      maxSearchResults: 500,
      maxTransactionEdits: 128,
      maxDrawnTextChars: 2000,
      maxInsertedPages: 1000,
      maxRedactAreas: 1000,
      maxImageBytes: 8388608,
      maxImagePixels: 25000000,
    },
    revision: { byteSize: 1024, modifiedMillis: 1, contentHash: hash },
    pages: [],
    preferredExternalApp: null,
    history: { canUndo: false, canRedo: false, limit: null },
  };
}

function render(request: Parameters<typeof glassPdfService.renderPage>[0]): Promise<Blob> {
  return new Promise((resolve, reject) => {
    glassPdfService.renderPage(request, {
      onImage: resolve,
      onError: (failure) => reject(new Error(failure.message)),
    });
  });
}

function renderCalls(): WireGlassPdfRenderPageRequest[] {
  return vi.mocked(api.glassPdfRenderPage).mock.calls.map(([request]) => request);
}

describe('handleFailure', () => {
  it('maps every typed kind and keeps the message of a failed one', () => {
    expect(handleFailure({ kind: 'changed' })).toEqual({
      kind: 'changed',
      message: expect.stringContaining('changed outside GlassWork'),
    });
    expect(handleFailure({ kind: 'missing' }).kind).toBe('missing');
    expect(handleFailure({ kind: 'unknown_handle' }).kind).toBe('unknown_handle');
    expect(handleFailure({ kind: 'failed', message: 'Could not render PDF page 3' })).toEqual({
      kind: 'failed',
      message: 'Could not render PDF page 3',
    });
    expect(handleFailure({ kind: 'failed' }).message).not.toBe('');
  });

  it('keeps the three password kinds, each with the host message that says why', () => {
    expect(handleFailure({ kind: 'password_required' })).toEqual({
      kind: 'password_required',
      message: 'This PDF is protected by a password. Enter it to open the document.',
    });
    expect(handleFailure({ kind: 'password_incorrect' })).toEqual({
      kind: 'password_incorrect',
      message: 'Incorrect password.',
    });
    expect(handleFailure({ kind: 'password_released' })).toEqual({
      kind: 'password_released',
      message: expect.stringContaining('keeps no password'),
    });
  });

  it('treats anything untyped as failed with whatever text it carried', () => {
    expect(handleFailure(new Error('worker died'))).toEqual({
      kind: 'failed',
      message: 'worker died',
    });
    expect(handleFailure('PDF file does not exist: /x.pdf')).toEqual({
      kind: 'failed',
      message: 'PDF file does not exist: /x.pdf',
    });
    expect(handleFailure({ kind: 'not_a_kind' }).kind).toBe('failed');
  });
});

describe('glassPdfService rasters', () => {
  beforeEach(() => {
    // The suite resets mock implementations between tests; the raster mock
    // has to answer with bytes again or the service has nothing to wrap.
    vi.mocked(api.glassPdfRenderPage).mockReset();
    vi.mocked(api.glassPdfRenderPage).mockImplementation(
      async () => new Uint8Array([1, 2, 3]).buffer
    );
    vi.mocked(api.glassPdfClose).mockResolvedValue(undefined);
  });

  it('calls the host by handle id and never by path', async () => {
    const doc = descriptor('rev-a');
    await render({ descriptor: doc, pageNumber: 1, targetWidthPx: 1696 });
    const calls = renderCalls();
    expect(calls.length).toBeGreaterThan(0);
    for (const call of calls) {
      expect(call.pdf_id).toBe('pdf_rev-a');
      expect(call).not.toHaveProperty('path');
    }
    await glassPdfService.close(doc);
    expect(api.glassPdfClose).toHaveBeenCalledWith({ pdf_id: 'pdf_rev-a' });
  });

  it('keeps full-page rasters cached while a sidebar of thumbnails streams past', async () => {
    const doc = descriptor('rev-b');
    await render({ descriptor: doc, pageNumber: 1, targetWidthPx: 1696 });
    const fullRenders = () => renderCalls().filter((call) => call.target_width_px === 1696).length;
    expect(fullRenders()).toBe(1);

    // Forty thumbnails: more than the 24-entry page cache could ever hold.
    for (let page = 1; page <= 40; page += 1) {
      await render({ descriptor: doc, pageNumber: page, targetWidthPx: 150 });
    }
    expect(renderCalls().filter((call) => call.target_width_px === 160)).toHaveLength(40);

    await render({ descriptor: doc, pageNumber: 1, targetWidthPx: 1696 });
    expect(fullRenders()).toBe(1);
  });

  it('asks for a very tall page within the host pixel budget instead of a refused render', async () => {
    const maxRenderPixels = 20_480_000;
    const page = (heightPoints: number) => ({
      pageNumber: 1,
      label: '1',
      widthPoints: 612,
      heightPoints,
      intrinsicRotationDegrees: 0,
    });
    const tall = { ...descriptor('rev-tall'), pages: [page(6000)] };
    await render({ descriptor: tall, pageNumber: 1, targetWidthPx: 3200 });
    const widths = renderCalls().map((call) => call.target_width_px);
    const full = Math.max(...widths);
    expect(full % 32).toBe(0);
    expect(full).toBeLessThan(3200);
    expect(full * Math.ceil((full * 6000) / 612)).toBeLessThanOrEqual(maxRenderPixels);
    // One grid step wider would be over: the width is the widest that fits.
    expect((full + 32) * Math.ceil(((full + 32) * 6000) / 612)).toBeGreaterThan(maxRenderPixels);

    // A Letter page at the widest request is within budget and unchanged.
    const letter = { ...descriptor('rev-letter'), pages: [page(792)] };
    await render({ descriptor: letter, pageNumber: 1, targetWidthPx: 3200 });
    expect(renderCalls().some((call) => call.pdf_id === 'pdf_rev-letter' && call.target_width_px === 3200)).toBe(true);
  });

  it('scopes the cache to the revision, so a reload of unchanged bytes hits', async () => {
    const first = descriptor('rev-c');
    await render({ descriptor: first, pageNumber: 2, targetWidthPx: 1696 });
    const before = renderCalls().length;
    const reloaded = { ...descriptor('rev-c'), pdfId: 'pdf_second_open' };
    await render({ descriptor: reloaded, pageNumber: 2, targetWidthPx: 1696 });
    expect(renderCalls().length).toBe(before);

    const edited = descriptor('rev-d');
    await render({ descriptor: edited, pageNumber: 2, targetWidthPx: 1696 });
    expect(renderCalls().length).toBeGreaterThan(before);
  });
});

/** Every key of a wire object, however deep: the host reads snake_case only
 *  (serde has no camelCase rename left), so a camelCase key is a field the
 *  host silently never sees. */
function camelKeys(value: unknown, path = ''): string[] {
  if (Array.isArray(value)) return value.flatMap((item, index) => camelKeys(item, `${path}[${index}]`));
  if (value && typeof value === 'object') {
    return Object.entries(value).flatMap(([key, child]) => [
      ...(/[a-z][A-Z]/.test(key) ? [`${path}.${key}`] : []),
      ...camelKeys(child, `${path}.${key}`),
    ]);
  }
  return [];
}

/** Every multi-word snake_case key of a mapped object, however deep: the
 *  public types are camelCase, and the tag values (`fill_form`,
 *  `not_applicable`) are values, not keys. */
function snakeKeys(value: unknown, path = ''): string[] {
  if (Array.isArray(value)) return value.flatMap((item, index) => snakeKeys(item, `${path}[${index}]`));
  if (value && typeof value === 'object') {
    return Object.entries(value).flatMap(([key, child]) => [
      ...(key.includes('_') ? [`${path}.${key}`] : []),
      ...snakeKeys(child, `${path}.${key}`),
    ]);
  }
  return [];
}

const wireOpen: WireGlassPdfOpenResponse = {
  path: '/tmp/statement.pdf',
  title: 'statement.pdf',
  format: 'pdf',
  capabilities: {
    renders_pages: true,
    text_selection: true,
    search: true,
    links: true,
    stable_citations: true,
    annotations: false,
    edits: true,
  },
  host_capabilities: { versioned_saving: false },
  permissions: {
    encrypted: false,
    modify_contents: true,
    annotate: true,
    fill_forms: true,
    assemble: true,
    extract: true,
    print: true,
  },
  limits: {
    min_render_width_px: 160,
    max_render_width_px: 3200,
    max_render_pixels: 20_480_000,
    max_search_results: 500,
    max_transaction_edits: 128,
    max_drawn_text_chars: 2000,
    max_inserted_pages: 1000,
    max_redact_areas: 1000,
    max_image_bytes: 8388608,
    max_image_pixels: 25000000,
  },
  revision: { byte_size: 1024, modified_millis: 1, content_hash: 'rev-w' },
  pages: [
    { page_number: 1, label: 'i', width_points: 612, height_points: 792, intrinsic_rotation_degrees: 90 },
  ],
  pdf_id: 'pdf_rev-w',
  preferred_external_app: 'Preview',
  history: { can_undo: true, can_redo: false, limit: 'released' },
};

// One annotation as the core lists it, on the wire and mapped.
const wireNote = {
  id: 'existing-note',
  kind: 'sticky_note' as const,
  subtype: 'Text',
  page: 2,
  index: 1,
  rect: [400, 700, 420, 720] as [number, number, number, number],
  quads: [],
  contents: 'Existing note',
  author: 'Fixture',
  created: null,
  modified: 'D:20260929',
  printed: true,
  hidden: false,
  has_appearance: true,
};
const mappedNote = {
  id: 'existing-note',
  kind: 'sticky_note',
  subtype: 'Text',
  page: 2,
  index: 1,
  rect: [400, 700, 420, 720],
  quads: [],
  contents: 'Existing note',
  author: 'Fixture',
  created: null,
  modified: 'D:20260929',
  printed: true,
  hidden: false,
  hasAppearance: true,
};

const wireReceipt: WirePdfEditReceipt = {
  base_revision: { byte_size: 1024, content_hash: 'rev-w' },
  output_revision: { byte_size: 1536, content_hash: 'rev-x' },
  base_revision_guarded: true,
  steps: [
    {
      op: 'overlay',
      source_revision: { byte_size: 1024, content_hash: 'rev-w' },
      output_revision: { byte_size: 1100, content_hash: 'rev-o' },
      page_count: 3,
      operations: 1,
      texts_extracted: 1,
      texts_missing: [],
      placements: [
        {
          page: 1,
          text: 'Ada',
          bounds: [72, 700, 90, 710],
          collisions: [{ text: 'Name', bbox: [70, 698, 95, 712] }],
          visible_in_render: null,
        },
      ],
      collision_count: 1,
      font: 'Inter (embedded)',
      content_removal_performed: false,
      visual_verification: 'text_measured_rects_not_measured',
    },
    {
      op: 'fill_form',
      source_revision: { byte_size: 1100, content_hash: 'rev-o' },
      output_revision: { byte_size: 1200, content_hash: 'rev-f' },
      filled: [
        { name: 'Agree', kind: 'checkbox', page: 1, read_back: 'true', group_option: null, set_as_requested: true, visible_in_render: true, nearby_text: 'I agree' },
        { name: 'Plan', kind: 'radio_button', page: 1, read_back: '0,2', group_option: 2, set_as_requested: false, visible_in_render: true, nearby_text: null },
      ],
      form: { xfa: 'hybrid', usage_rights_signature: null, sig_flags_append_only: false },
      warnings: ['k'],
      note: 'fill note',
    },
    {
      op: 'rotate',
      source_revision: { byte_size: 1200, content_hash: 'rev-f' },
      output_revision: { byte_size: 1300, content_hash: 'rev-r' },
      degrees: 90,
      pages: [2],
      page_count: 3,
      pages_checked: 3,
      mismatches: [
        {
          output_page: 2,
          source_page: 2,
          expected_size_points: [792, 612],
          found_size_points: [612, 792],
          expected_rotation_degrees: 90,
          found_rotation_degrees: 0,
          text_as_expected: true,
        },
      ],
    },
    {
      op: 'annotate',
      source_revision: { byte_size: 1300, content_hash: 'rev-r' },
      output_revision: { byte_size: 1536, content_hash: 'rev-x' },
      annotations: [
        {
          id: 'glasswork-1',
          kind: 'link',
          subtype: 'Link',
          page: 2,
          index: 0,
          rect: [1, 2, 3, 4],
          quads: [],
          contents_read_back: null,
          author_read_back: 'GlassWork',
          has_appearance: false,
          visible_in_render: { status: 'not_applicable', reason: 'a link draws no appearance' },
          text_fits: null,
          link_read_back: { kind: 'internal_page', page_number: 3 },
        },
      ],
      annotations_before: 0,
      annotations_after: 1,
      note: 'annotate note',
    },
    {
      op: 'update_annotations',
      source_revision: { byte_size: 1536, content_hash: 'rev-x' },
      output_revision: { byte_size: 1540, content_hash: 'rev-u' },
      updated: [
        {
          target: { id: 'existing-note' },
          before: wireNote,
          contents_read_back: 'Updated',
          author_read_back: 'Fixture',
          has_appearance: true,
          updated_as_requested: true,
        },
      ],
      note: 'update note',
    },
    {
      op: 'remove_annotations',
      source_revision: { byte_size: 1540, content_hash: 'rev-u' },
      output_revision: { byte_size: 1536, content_hash: 'rev-x' },
      removed: [
        {
          target: { page: 2, index: 1 },
          removed: wireNote,
          popup: null,
          removed_from_listing: false,
          visible_change_in_render: null,
        },
      ],
      annotations_before: 2,
      annotations_after: 2,
      note: 'remove note',
    },
    {
      op: 'insert_blank_pages',
      source_revision: { byte_size: 1536, content_hash: 'rev-x' },
      output_revision: { byte_size: 1600, content_hash: 'rev-i' },
      page_count_before: 3,
      page_count_after: 4,
      page_map: [1, 3, 4],
      pages_checked: 4,
      mismatches: [
        {
          output_page: 2,
          source_page: null,
          expected_size_points: [612, 792],
          found_size_points: [612, 792],
          expected_rotation_degrees: 0,
          found_rotation_degrees: 0,
          text_as_expected: false,
        },
      ],
      note: 'insert note',
    },
    {
      op: 'delete_pages',
      source_revision: { byte_size: 1600, content_hash: 'rev-i' },
      output_revision: { byte_size: 1500, content_hash: 'rev-d' },
      page_count_before: 4,
      page_count_after: 3,
      page_map: [1, null, 2, 3],
      pages_checked: 3,
      mismatches: [],
      note: 'delete note',
    },
    {
      op: 'reorder_pages',
      source_revision: { byte_size: 1500, content_hash: 'rev-d' },
      output_revision: { byte_size: 1500, content_hash: 'rev-m' },
      page_count_before: 3,
      page_count_after: 3,
      page_map: [3, 1, 2],
      pages_checked: 3,
      mismatches: [],
      note: 'move note',
    },
    {
      op: 'crop',
      source_revision: { byte_size: 1500, content_hash: 'rev-m' },
      output_revision: { byte_size: 1510, content_hash: 'rev-c' },
      rect: [36, 36, 576, 756],
      pages: null,
      page_count: 3,
      pages_checked: 3,
      mismatches: [],
      text_outside_crop_retained: 12,
      content_removal_performed: false,
      note: 'crop note',
    },
    {
      op: 'flatten',
      source_revision: { byte_size: 1510, content_hash: 'rev-c' },
      output_revision: { byte_size: 1490, content_hash: 'rev-l' },
      pages: [1],
      fields_flattened: ['Agree', 'Plan'],
      annotations_flattened: [wireNote],
      pages_checked: [{ page: 1, annotations_left: 0, pixels_lost: 0, pixels_gained: 225, as_expected: true }],
      warnings: ['xfa kept'],
      note: 'flatten note',
    },
    {
      op: 'watermark',
      source_revision: { byte_size: 1490, content_hash: 'rev-l' },
      output_revision: { byte_size: 1600, content_hash: 'rev-w' },
      page_count: 3,
      text: 'DRAFT',
      layer: 'background',
      placements: [
        { page: 1, bounds: [1, 2, 3, 4], text_extracted: true, visible_in_render: null, occluded_text: ['Total'] },
      ],
      font: 'Inter (embedded)',
      text_selectable: true,
      content_removal_performed: false,
    },
    {
      op: 'stamp_image',
      source_revision: { byte_size: 1600, content_hash: 'rev-w' },
      output_revision: { byte_size: 1700, content_hash: 'rev-s' },
      page_count: 3,
      page: 2,
      asset: 'logo.png',
      asset_sha256: 'abc',
      asset_bytes: 190,
      format: 'png',
      width_px: 40,
      height_px: 20,
      placed_bounds: [5, 6, 7, 8],
      visible_in_render: true,
      covered_text: ['Signed:'],
      digital_signature: false,
      note: 'not a signature',
      content_removal_performed: false,
    },
    {
      op: 'redact',
      source_revision: { byte_size: 1700, content_hash: 'rev-s' },
      output_revision: { byte_size: 1650, content_hash: 'rev-r' },
      page_count: 3,
      areas: [{ page: 1, rect: [10, 20, 30, 40] }],
      removed: [{ page: 1, kind: 'text', bounds: [11, 21, 29, 39], text: 'SSN 1', beyond_areas: false }],
      collateral_text: [],
      document_level_dropped: ['/Info title'],
      verification: {
        extraction: { status: 'passed', findings: [], not_run: [] },
        raw_bytes: { status: 'incomplete', findings: [], not_run: ['stored as font codes'] },
        render: { status: 'passed', findings: [], not_run: [] },
        coverage: {
          pages_rendered: 3,
          streams_searched: 4,
          streams_not_decodable: 0,
          texts_searched: 0,
          images_checked: 0,
          images_shown_elsewhere: 0,
          fonts_keeping_removed_glyphs: ['Inter'],
        },
        status: 'incomplete',
        passed: false,
      },
      note: 'removed, not covered',
    },
  ],
  preservation: {
    byte_identical: false,
    byte_identity_reason: 'i',
    untouched_pages: [2, 3],
    text_changed_pages: [3],
    links_changed_pages: [4],
    annotations_changed_pages: [5],
    image_count_changed_pages: [6],
    geometry_changed_pages: [7],
    form_values_changed: ['j'],
    page_count_before: 3,
    page_count_after: 4,
  },
  verification: {
    overlay_texts_missing: ['a'],
    overlay_texts_not_visible: ['a2'],
    overlay_texts_unverified: ['a3'],
    overlay_collisions: 2,
    fields_not_visible: ['b'],
    fields_unverified: ['c'],
    fields_not_set: ['c2'],
    annotations_not_visible: ['d'],
    annotations_unverified: ['e'],
    annotations_text_clipped: ['f'],
    annotations_without_appearance: ['g'],
    annotations_not_removed: ['g2'],
    annotations_not_updated: ['g3'],
    pages_mismatched: ['page 2 (edit 3)'],
    watermarks_missing: ['page 3'],
    stamps_not_visible: ['watermark on page 1'],
    stamps_unverified: ['image logo.png on page 2'],
    text_occluded: ['page 1: Total'],
    redaction_leaks: ['render: page 1'],
    redaction_unverified: ['raw_bytes: stored as font codes'],
    form_warnings: ['h'],
    status: 'failed',
    passed: false,
  },
};

describe('glassPdfService wire mappers', () => {
  it('maps the open response field for field', async () => {
    vi.mocked(api.glassPdfOpen).mockResolvedValue(wireOpen);
    const opened = await glassPdfService.open('/tmp/statement.pdf');
    expect(opened).toEqual({
      ...descriptor('rev-w'),
      revision: { byteSize: 1024, modifiedMillis: 1, contentHash: 'rev-w' },
      pages: [{ pageNumber: 1, label: 'i', widthPoints: 612, heightPoints: 792, intrinsicRotationDegrees: 90 }],
      preferredExternalApp: 'Preview',
      history: { canUndo: true, canRedo: false, limit: 'released' },
    });
    expect(fromWireDescriptor({ ...wireOpen, permissions: null }).permissions).toBeNull();
    expect(api.glassPdfOpen).toHaveBeenLastCalledWith({ path: '/tmp/statement.pdf' });
  });

  it('sends a password only when the reader has one, and only to the host', async () => {
    vi.mocked(api.glassPdfOpen).mockResolvedValue(wireOpen);
    await glassPdfService.open('/tmp/locked.pdf', 'open sesame');
    expect(api.glassPdfOpen).toHaveBeenLastCalledWith({ path: '/tmp/locked.pdf', password: 'open sesame' });
    // An empty answer is still an answer (PDFium accepts an empty password).
    await glassPdfService.open('/tmp/locked.pdf', '');
    expect(api.glassPdfOpen).toHaveBeenLastCalledWith({ path: '/tmp/locked.pdf', password: '' });
    await glassPdfService.open('/tmp/locked.pdf');
    const request = vi.mocked(api.glassPdfOpen).mock.lastCall?.[0];
    expect(request).toEqual({ path: '/tmp/locked.pdf' });
    expect(request && 'password' in request).toBe(false);
  });

  it('round-trips revisions and file revisions', () => {
    const file = { byteSize: 7, modifiedMillis: 8, contentHash: 'abc' };
    expect(fromWireFileRevision(toWireFileRevision(file))).toEqual(file);
    expect(toWireFileRevision(file)).toEqual({ byte_size: 7, modified_millis: 8, content_hash: 'abc' });
    const revision = { byteSize: 7, contentHash: 'abc' };
    expect(fromWireRevision(toWireRevision(revision))).toEqual(revision);
    expect(toWireRevision(revision)).toEqual({ byte_size: 7, content_hash: 'abc' });
  });

  it('maps page content, links and annotations', async () => {
    const wire: WirePdfPageContent = {
      page_number: 3,
      text_spans: [{ text: 'Total', bbox: [1, 2, 3, 4] }],
      links: [
        { bbox: [5, 6, 7, 8], target: { kind: 'internal_page', page_number: 9 } },
        { bbox: [5, 6, 7, 8], target: { kind: 'external_url', uri: 'https://example.com' } },
      ],
      annotations: [
        {
          id: 'n1', kind: 'sticky_note', subtype: 'Text', page: 3, index: 0, rect: [1, 1, 2, 2],
          quads: [], contents: 'c', author: 'a', created: null, modified: 'm', printed: true,
          hidden: false, has_appearance: false,
        },
      ],
    };
    vi.mocked(api.glassPdfPageContent).mockResolvedValue(wire);
    const content = await glassPdfService.pageContent({ descriptor: descriptor('rev-content'), pageNumber: 3 });
    expect(api.glassPdfPageContent).toHaveBeenCalledWith({ pdf_id: 'pdf_rev-content', page_number: 3 });
    expect(content).toEqual({
      pageNumber: 3,
      textSpans: [{ text: 'Total', bbox: [1, 2, 3, 4] }],
      links: [
        { bbox: [5, 6, 7, 8], target: { kind: 'internal_page', pageNumber: 9 } },
        { bbox: [5, 6, 7, 8], target: { kind: 'external_url', uri: 'https://example.com' } },
      ],
      annotations: [
        {
          id: 'n1', kind: 'sticky_note', subtype: 'Text', page: 3, index: 0, rect: [1, 1, 2, 2],
          quads: [], contents: 'c', author: 'a', created: null, modified: 'm', printed: true,
          hidden: false, hasAppearance: false,
        },
      ],
    });
  });

  it('sends snake_case search, status, anchor and form requests and maps the answers', async () => {
    const doc = descriptor('rev-e');
    vi.mocked(api.glassPdfSearch).mockResolvedValue([{ page_number: 2, excerpt: 'x', bboxes: [[1, 2, 3, 4]] }]);
    expect(await glassPdfService.search({ descriptor: doc, query: 'x', maxResults: 5 })).toEqual([
      { pageNumber: 2, excerpt: 'x', bboxes: [[1, 2, 3, 4]] },
    ]);
    expect(api.glassPdfSearch).toHaveBeenCalledWith({ pdf_id: 'pdf_rev-e', query: 'x', max_results: 5 });

    vi.mocked(api.glassPdfFileStatus).mockResolvedValue({
      status: 'changed',
      current_revision: { byte_size: 2, modified_millis: 3, content_hash: 'next' },
    });
    expect(await glassPdfService.fileStatus(doc)).toEqual({
      status: 'changed',
      currentRevision: { byteSize: 2, modifiedMillis: 3, contentHash: 'next' },
    });
    expect(api.glassPdfFileStatus).toHaveBeenCalledWith({
      path: '/tmp/statement.pdf',
      expected_revision: { byte_size: 1024, modified_millis: 1, content_hash: 'rev-e' },
    });
    vi.mocked(api.glassPdfFileStatus).mockResolvedValue({ status: 'missing', current_revision: null });
    expect((await glassPdfService.fileStatus(doc)).currentRevision).toBeNull();

    vi.mocked(api.glassPdfResolveAnchor).mockResolvedValue({ page_number: 4, bboxes: [[1, 2, 3, 4]], label: 'Page 4' });
    expect(await glassPdfService.resolveAnchor(doc, { kind: 'pdf', pageNumber: 4, bbox: [1, 2, 3, 4] })).toEqual({
      pageNumber: 4,
      bboxes: [[1, 2, 3, 4]],
      label: 'Page 4',
    });
    expect(api.glassPdfResolveAnchor).toHaveBeenCalledWith({
      pdf_id: 'pdf_rev-e',
      anchor: { kind: 'pdf', page_number: 4, bbox: [1, 2, 3, 4], text: null },
    });
    // A citation that resolves by its quoted text must send that text.
    await glassPdfService.resolveAnchor(doc, { kind: 'pdf', pageNumber: 5, text: 'net revenue' });
    expect(api.glassPdfResolveAnchor).toHaveBeenLastCalledWith({
      pdf_id: 'pdf_rev-e',
      anchor: { kind: 'pdf', page_number: 5, bbox: null, text: 'net revenue' },
    });

    vi.mocked(api.glassPdfFormFields).mockResolvedValue([
      { name: 'SSN', kind: 'text', page: 1, rect: [1, 2, 3, 4], value: null, fillable: true, max_length: 9, options: [], multiselect: false, index_in_group: null, nearby_text: 'Social security number' },
      { name: 'Color', kind: 'combo_box', page: 1, rect: [1, 2, 3, 4], value: 'Red', fillable: true, max_length: null, options: ['Red', 'Green'], multiselect: false, index_in_group: null, nearby_text: null },
      { name: 'Plan', kind: 'radio_button', page: 1, rect: [1, 2, 3, 4], value: 'false', fillable: true, max_length: null, options: [], multiselect: false, index_in_group: 2, nearby_text: 'Plus' },
    ]);
    expect(await glassPdfService.formFields(doc)).toEqual([
      { name: 'SSN', kind: 'text', page: 1, rect: [1, 2, 3, 4], value: null, fillable: true, maxLength: 9, options: [], multiselect: false, indexInGroup: null, nearbyText: 'Social security number' },
      { name: 'Color', kind: 'combo_box', page: 1, rect: [1, 2, 3, 4], value: 'Red', fillable: true, maxLength: null, options: ['Red', 'Green'], multiselect: false, indexInGroup: null, nearbyText: null },
      { name: 'Plan', kind: 'radio_button', page: 1, rect: [1, 2, 3, 4], value: 'false', fillable: true, maxLength: null, options: [], multiselect: false, indexInGroup: 2, nearbyText: 'Plus' },
    ]);
    expect(api.glassPdfFormFields).toHaveBeenCalledWith({ pdf_id: 'pdf_rev-e' });
  });

  it('lists the document\'s annotations by handle id in one call, mapped field for field', async () => {
    const doc = descriptor('rev-a');
    vi.mocked(api.glassPdfAnnotations).mockResolvedValue([
      {
        id: null, kind: 'stamp', subtype: 'Stamp', page: 2, index: 3, rect: [1, 2, 3, 4],
        quads: [], contents: 'Approved', author: null, created: 'c', modified: null, printed: false,
        hidden: true, has_appearance: true,
      },
    ]);
    expect(await glassPdfService.annotations(doc)).toEqual([
      {
        id: null, kind: 'stamp', subtype: 'Stamp', page: 2, index: 3, rect: [1, 2, 3, 4],
        quads: [], contents: 'Approved', author: null, created: 'c', modified: null, printed: false,
        hidden: true, hasAppearance: true,
      },
    ]);
    expect(api.glassPdfAnnotations).toHaveBeenCalledTimes(1);
    expect(api.glassPdfAnnotations).toHaveBeenCalledWith({ pdf_id: 'pdf_rev-a' });
  });

  it('steps history by handle id through the command for the direction asked', async () => {
    const doc = descriptor('rev-h');
    vi.mocked(api.glassPdfUndoEdit).mockResolvedValue({
      output_path: '/tmp/statement_v02.pdf',
      revision: { byte_size: 9, modified_millis: 8, content_hash: 'undone' },
    });
    vi.mocked(api.glassPdfRedoEdit).mockResolvedValue({
      output_path: '/tmp/statement_v02.pdf',
      revision: { byte_size: 10, modified_millis: 11, content_hash: 'redone' },
    });
    expect(await glassPdfService.stepHistory(doc, 'undo')).toEqual({
      outputPath: '/tmp/statement_v02.pdf',
      revision: { byteSize: 9, modifiedMillis: 8, contentHash: 'undone' },
    });
    expect(api.glassPdfUndoEdit).toHaveBeenCalledWith({ pdf_id: 'pdf_rev-h' });
    expect(api.glassPdfRedoEdit).not.toHaveBeenCalled();
    expect((await glassPdfService.stepHistory(doc, 'redo')).revision.contentHash).toBe('redone');
    expect(api.glassPdfRedoEdit).toHaveBeenCalledWith({ pdf_id: 'pdf_rev-h' });
    expect(api.glassPdfUndoEdit).toHaveBeenCalledTimes(1);
  });

  it('sends the transaction snake_case and keeps the exact wire answer for the ledger', async () => {
    const response: WireGlassPdfApplyEditsResponse = {
      output_path: '/tmp/statement_v02.pdf',
      saved_in_place: false,
      revision: { byte_size: 1536, modified_millis: 2, content_hash: 'rev-x' },
      transaction: {
        base_revision: { byte_size: 1024, content_hash: 'rev-w' },
        actor: 'Ada',
        edits: [{ op: 'rotate', degrees: 90 }],
      },
      receipt: wireReceipt,
      actor: 'Ada',
    };
    vi.mocked(api.glassPdfApplyEdits).mockResolvedValue(response);
    const applied = await glassPdfService.applyEdits({
      descriptor: descriptor('rev-w'),
      transaction: { baseRevision: { byteSize: 1024, contentHash: 'rev-w' }, edits: [{ op: 'rotate', degrees: 90 }] },
      save: 'working_version',
    });
    const [request] = vi.mocked(api.glassPdfApplyEdits).mock.calls[0];
    expect(request).toEqual({
      pdf_id: 'pdf_rev-w',
      transaction: { base_revision: { byte_size: 1024, content_hash: 'rev-w' }, edits: [{ op: 'rotate', degrees: 90 }] },
      save: 'working_version',
    });
    expect(camelKeys(request)).toEqual([]);
    expect(applied.outputPath).toBe('/tmp/statement_v02.pdf');
    expect(applied.savedInPlace).toBe(false);
    expect(applied.revision).toEqual({ byteSize: 1536, modifiedMillis: 2, contentHash: 'rev-x' });
    expect(applied.transaction).toEqual({
      baseRevision: { byteSize: 1024, contentHash: 'rev-w' },
      actor: 'Ada',
      edits: [{ op: 'rotate', degrees: 90 }],
    });
    expect(applied.receipt.verification.annotationsWithoutAppearance).toEqual(['g']);
    expect(applied.wire).toEqual({ transaction: response.transaction, receipt: response.receipt });
  });

  it('maps every receipt and verification field and round-trips a transaction', () => {
    expect(fromWireReceipt(wireReceipt)).toEqual({
      baseRevision: { byteSize: 1024, contentHash: 'rev-w' },
      outputRevision: { byteSize: 1536, contentHash: 'rev-x' },
      baseRevisionGuarded: true,
      steps: [
        {
          op: 'overlay',
          sourceRevision: { byteSize: 1024, contentHash: 'rev-w' },
          outputRevision: { byteSize: 1100, contentHash: 'rev-o' },
          pageCount: 3,
          operations: 1,
          textsExtracted: 1,
          textsMissing: [],
          placements: [
            {
              page: 1,
              text: 'Ada',
              bounds: [72, 700, 90, 710],
              collisions: [{ text: 'Name', bbox: [70, 698, 95, 712] }],
              visibleInRender: null,
            },
          ],
          collisionCount: 1,
          font: 'Inter (embedded)',
          contentRemovalPerformed: false,
          visualVerification: 'text_measured_rects_not_measured',
        },
        {
          op: 'fill_form',
          sourceRevision: { byteSize: 1100, contentHash: 'rev-o' },
          outputRevision: { byteSize: 1200, contentHash: 'rev-f' },
          filled: [
            { name: 'Agree', kind: 'checkbox', page: 1, readBack: 'true', groupOption: null, setAsRequested: true, visibleInRender: true, nearbyText: 'I agree' },
            { name: 'Plan', kind: 'radio_button', page: 1, readBack: '0,2', groupOption: 2, setAsRequested: false, visibleInRender: true, nearbyText: null },
          ],
          form: { xfa: 'hybrid', usageRightsSignature: null, sigFlagsAppendOnly: false },
          warnings: ['k'],
          note: 'fill note',
        },
        {
          op: 'rotate',
          sourceRevision: { byteSize: 1200, contentHash: 'rev-f' },
          outputRevision: { byteSize: 1300, contentHash: 'rev-r' },
          degrees: 90,
          pages: [2],
          pageCount: 3,
          pagesChecked: 3,
          mismatches: [
            {
              outputPage: 2,
              sourcePage: 2,
              expectedSizePoints: [792, 612],
              foundSizePoints: [612, 792],
              expectedRotationDegrees: 90,
              foundRotationDegrees: 0,
              textAsExpected: true,
            },
          ],
        },
        {
          op: 'annotate',
          sourceRevision: { byteSize: 1300, contentHash: 'rev-r' },
          outputRevision: { byteSize: 1536, contentHash: 'rev-x' },
          annotations: [
            {
              id: 'glasswork-1',
              kind: 'link',
              subtype: 'Link',
              page: 2,
              index: 0,
              rect: [1, 2, 3, 4],
              quads: [],
              contentsReadBack: null,
              authorReadBack: 'GlassWork',
              hasAppearance: false,
              visibleInRender: { status: 'not_applicable', reason: 'a link draws no appearance' },
              textFits: null,
              linkReadBack: { kind: 'internal_page', pageNumber: 3 },
            },
          ],
          annotationsBefore: 0,
          annotationsAfter: 1,
          note: 'annotate note',
        },
        {
          op: 'update_annotations',
          sourceRevision: { byteSize: 1536, contentHash: 'rev-x' },
          outputRevision: { byteSize: 1540, contentHash: 'rev-u' },
          updated: [
            {
              target: { id: 'existing-note' },
              before: mappedNote,
              contentsReadBack: 'Updated',
              authorReadBack: 'Fixture',
              hasAppearance: true,
              updatedAsRequested: true,
            },
          ],
          note: 'update note',
        },
        {
          op: 'remove_annotations',
          sourceRevision: { byteSize: 1540, contentHash: 'rev-u' },
          outputRevision: { byteSize: 1536, contentHash: 'rev-x' },
          removed: [
            {
              target: { page: 2, index: 1 },
              removed: mappedNote,
              popup: null,
              removedFromListing: false,
              visibleChangeInRender: null,
            },
          ],
          annotationsBefore: 2,
          annotationsAfter: 2,
          note: 'remove note',
        },
        {
          op: 'insert_blank_pages',
          sourceRevision: { byteSize: 1536, contentHash: 'rev-x' },
          outputRevision: { byteSize: 1600, contentHash: 'rev-i' },
          pageCountBefore: 3,
          pageCountAfter: 4,
          pageMap: [1, 3, 4],
          pagesChecked: 4,
          mismatches: [
            {
              outputPage: 2,
              sourcePage: null,
              expectedSizePoints: [612, 792],
              foundSizePoints: [612, 792],
              expectedRotationDegrees: 0,
              foundRotationDegrees: 0,
              textAsExpected: false,
            },
          ],
          note: 'insert note',
        },
        {
          op: 'delete_pages',
          sourceRevision: { byteSize: 1600, contentHash: 'rev-i' },
          outputRevision: { byteSize: 1500, contentHash: 'rev-d' },
          pageCountBefore: 4,
          pageCountAfter: 3,
          pageMap: [1, null, 2, 3],
          pagesChecked: 3,
          mismatches: [],
          note: 'delete note',
        },
        {
          op: 'reorder_pages',
          sourceRevision: { byteSize: 1500, contentHash: 'rev-d' },
          outputRevision: { byteSize: 1500, contentHash: 'rev-m' },
          pageCountBefore: 3,
          pageCountAfter: 3,
          pageMap: [3, 1, 2],
          pagesChecked: 3,
          mismatches: [],
          note: 'move note',
        },
        {
          op: 'crop',
          sourceRevision: { byteSize: 1500, contentHash: 'rev-m' },
          outputRevision: { byteSize: 1510, contentHash: 'rev-c' },
          rect: [36, 36, 576, 756],
          pages: null,
          pageCount: 3,
          pagesChecked: 3,
          mismatches: [],
          textOutsideCropRetained: 12,
          contentRemovalPerformed: false,
          note: 'crop note',
        },
        {
          op: 'flatten',
          sourceRevision: { byteSize: 1510, contentHash: 'rev-c' },
          outputRevision: { byteSize: 1490, contentHash: 'rev-l' },
          pages: [1],
          fieldsFlattened: ['Agree', 'Plan'],
          annotationsFlattened: [mappedNote],
          pagesChecked: [{ page: 1, annotationsLeft: 0, pixelsLost: 0, pixelsGained: 225, asExpected: true }],
          warnings: ['xfa kept'],
          note: 'flatten note',
        },
        {
          op: 'watermark',
          sourceRevision: { byteSize: 1490, contentHash: 'rev-l' },
          outputRevision: { byteSize: 1600, contentHash: 'rev-w' },
          pageCount: 3,
          text: 'DRAFT',
          layer: 'background',
          placements: [
            { page: 1, bounds: [1, 2, 3, 4], textExtracted: true, visibleInRender: null, occludedText: ['Total'] },
          ],
          font: 'Inter (embedded)',
          textSelectable: true,
          contentRemovalPerformed: false,
        },
        {
          op: 'stamp_image',
          sourceRevision: { byteSize: 1600, contentHash: 'rev-w' },
          outputRevision: { byteSize: 1700, contentHash: 'rev-s' },
          pageCount: 3,
          page: 2,
          asset: 'logo.png',
          assetSha256: 'abc',
          assetBytes: 190,
          format: 'png',
          widthPx: 40,
          heightPx: 20,
          placedBounds: [5, 6, 7, 8],
          visibleInRender: true,
          coveredText: ['Signed:'],
          digitalSignature: false,
          note: 'not a signature',
          contentRemovalPerformed: false,
        },
        {
          op: 'redact',
          sourceRevision: { byteSize: 1700, contentHash: 'rev-s' },
          outputRevision: { byteSize: 1650, contentHash: 'rev-r' },
          pageCount: 3,
          areas: [{ page: 1, rect: [10, 20, 30, 40] }],
          removed: [{ page: 1, kind: 'text', bounds: [11, 21, 29, 39], text: 'SSN 1', beyondAreas: false }],
          collateralText: [],
          documentLevelDropped: ['/Info title'],
          verification: {
            extraction: { status: 'passed', findings: [], notRun: [] },
            rawBytes: { status: 'incomplete', findings: [], notRun: ['stored as font codes'] },
            render: { status: 'passed', findings: [], notRun: [] },
            coverage: {
              pagesRendered: 3,
              streamsSearched: 4,
              streamsNotDecodable: 0,
              textsSearched: 0,
              imagesChecked: 0,
              imagesShownElsewhere: 0,
              fontsKeepingRemovedGlyphs: ['Inter'],
            },
            status: 'incomplete',
            passed: false,
          },
          note: 'removed, not covered',
        },
      ],
      preservation: {
        byteIdentical: false,
        byteIdentityReason: 'i',
        untouchedPages: [2, 3],
        textChangedPages: [3],
        linksChangedPages: [4],
        annotationsChangedPages: [5],
        imageCountChangedPages: [6],
        geometryChangedPages: [7],
        formValuesChanged: ['j'],
        pageCountBefore: 3,
        pageCountAfter: 4,
      },
      verification: {
        overlayTextsMissing: ['a'],
        overlayTextsNotVisible: ['a2'],
        overlayTextsUnverified: ['a3'],
        overlayCollisions: 2,
        fieldsNotVisible: ['b'],
        fieldsUnverified: ['c'],
        fieldsNotSet: ['c2'],
        annotationsNotVisible: ['d'],
        annotationsUnverified: ['e'],
        annotationsTextClipped: ['f'],
        annotationsWithoutAppearance: ['g'],
        annotationsNotRemoved: ['g2'],
        annotationsNotUpdated: ['g3'],
        pagesMismatched: ['page 2 (edit 3)'],
        watermarksMissing: ['page 3'],
        stampsNotVisible: ['watermark on page 1'],
        stampsUnverified: ['image logo.png on page 2'],
        textOccluded: ['page 1: Total'],
        redactionLeaks: ['render: page 1'],
        redactionUnverified: ['raw_bytes: stored as font codes'],
        formWarnings: ['h'],
        status: 'failed',
        passed: false,
      },
    });
    const transaction = {
      baseRevision: { byteSize: 1, contentHash: 'h' },
      actor: 'Ada',
      edits: [
        {
          op: 'fill_form' as const,
          fields: { Name: 'Ada', Agree: true, Color: { choice: 'Green' }, Plan: { group_option: 2 } },
        },
        { op: 'flatten' as const, pages: [1] },
        { op: 'watermark' as const, text: 'DRAFT', rotation_degrees: 30, layer: 'background' as const },
        { op: 'stamp_image' as const, page: 1, rect: [1, 2, 3, 4] as [number, number, number, number], asset: 'logo.png', preserve_aspect: false },
        { op: 'redact' as const, areas: [{ page: 1, rect: [10, 20, 30, 40] as [number, number, number, number] }], text_policy: 'remove_whole_object' as const },
      ],
    };
    // The edit vocabulary crosses unchanged, snake_case keys included.
    expect(toWireTransaction(transaction).edits).toEqual(transaction.edits);
    expect(fromWireTransaction(toWireTransaction(transaction))).toEqual(transaction);
    expect(camelKeys(toWireTransaction(transaction))).toEqual([]);
    expect(() => fromWireTransaction({ edits: [] })).toThrow(/base_revision/);
    // The mapped receipt is camelCase all the way down, steps included.
    expect(camelKeys(wireReceipt)).toEqual([]);
    expect(snakeKeys(fromWireReceipt(wireReceipt))).toEqual([]);
  });

  it('refuses an outcome for an op it does not know rather than dropping it', () => {
    const step = { op: 'teleport_pages', source_revision: { byte_size: 1, content_hash: 'a' }, output_revision: { byte_size: 1, content_hash: 'b' } };
    expect(() => fromWireOutcome(step as unknown as WirePdfOperationOutcome)).toThrow(/unknown op/);
  });
});
