import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Slide, SlidesDescriptor, SlidesResourceLimits, SlidesSearchHit } from '@/lib/ipc/glassSlides';
import { api } from '@/lib/tauri';
import type { SlideTextFit } from '@/lib/ipc/glassSlides';
import { fontSizeRefusal, geometryInheritedFrom, glassSlidesService, inheritedFontSizeLabel, layoutRemapSummary, openFailure, searchSlides, slideShapeFontSize, slideShapeMirror, textFitNotice } from './glassSlidesService';

vi.mock('@/lib/tauri', () => ({ api: { glassSlidesOpen: vi.fn(), glassSlidesRender: vi.fn(), glassSlidesResolveAnchor: vi.fn(), glassSlidesFileStatus: vi.fn(), glassSlidesOpenExternal: vi.fn(), glassSlidesApply: vi.fn(), glassSlidesUndo: vi.fn(), glassSlidesRedo: vi.fn() } }));

// What the core's search finds in report.pptx, and the descriptor fields it
// read. slides_contract_locks.rs fails when the core stops producing this
// file, so the workspace search is always checked against the live rule.
const searchGolden: { limits: SlidesResourceLimits; slides: SlidesDescriptor['slides']; cases: Array<{ query: string; hits: SlidesSearchHit[] }> } = JSON.parse(
  readFileSync(resolve(process.cwd(), 'src-tauri/fixtures/slides/search_golden.json'), 'utf8'),
);

describe('GlassSlides shared core contract', () => {
  beforeEach(() => { vi.clearAllMocks(); });
  it('binds human edits and rendered evidence to the opened revision', async () => {
    const descriptor = { revision: { byte_size: 128, content_hash: 'exact-source' } } as SlidesDescriptor;
    const edit = { op: 'set_text' as const, anchor: { part: 'ppt/slides/slide2.xml', shape_id: '7' }, text: 'Revised source' };
    await glassSlidesService.apply('/source.pptx', descriptor, [edit]);
    // One batch, one transaction, into the reader's working version.
    expect(api.glassSlidesApply).toHaveBeenCalledWith({ path: '/source.pptx', transaction: { base_revision: descriptor.revision, edits: [edit] }, save: 'working_version' });
    vi.mocked(api.glassSlidesRender).mockResolvedValueOnce({ svg: '<svg><style></style></svg>', warnings: [], text_fit: [], faces: [], face_css: {} });
    await glassSlidesService.render('/source.pptx', descriptor, 1);
    expect(api.glassSlidesRender).toHaveBeenCalledWith({ path: '/source.pptx', expected_revision: descriptor.revision, slide_index: 1, cached_faces: [] });
  });
  it('receives each face once and fills every render with the faces it names', async () => {
    const descriptor = { revision: { byte_size: 128, content_hash: 'faces' } } as SlidesDescriptor;
    const render = (svg: string, faces: string[], face_css: Record<string, string>) => ({ svg, warnings: [], text_fit: [], faces, face_css });
    vi.mocked(api.glassSlidesRender)
      .mockResolvedValueOnce(render('<svg><style></style><text>$&amp;</text></svg>', ['Face-A', 'Face-B'], { 'Face-A': '@font-face{a$&}', 'Face-B': '@font-face{b}' }))
      .mockResolvedValueOnce(render('<svg><style></style></svg>', ['Face-B'], {}));
    const first = await glassSlidesService.render('/deck.pptx', descriptor, 0);
    expect(first.svg).toBe('<svg><style>@font-face{a$&}@font-face{b}</style><text>$&amp;</text></svg>');
    const second = await glassSlidesService.render('/deck.pptx', descriptor, 1);
    expect(api.glassSlidesRender).toHaveBeenLastCalledWith(expect.objectContaining({ cached_faces: expect.arrayContaining(['Face-A', 'Face-B']) }));
    expect(second.svg).toBe('<svg><style>@font-face{b}</style></svg>');
    expect(second).not.toHaveProperty('face_css');
    // A face the host never sent fails loudly instead of drawing a fallback font.
    vi.mocked(api.glassSlidesRender).mockResolvedValueOnce(render('<svg><style></style></svg>', ['Face-Unsent'], {}));
    await expect(glassSlidesService.render('/deck.pptx', descriptor, 2)).rejects.toThrow('Face-Unsent');
  });
  it('steps the working version against the revision the workspace shows', async () => {
    const descriptor = { revision: { byte_size: 128, content_hash: 'working' } } as SlidesDescriptor;
    await glassSlidesService.undo('/source_v02.pptx', descriptor);
    expect(api.glassSlidesUndo).toHaveBeenCalledWith({ path: '/source_v02.pptx', expected_revision: descriptor.revision });
    await glassSlidesService.redo('/source_v02.pptx', descriptor);
    expect(api.glassSlidesRedo).toHaveBeenCalledWith({ path: '/source_v02.pptx', expected_revision: descriptor.revision });
  });
  it('resolves a citation anchor against the revision the workspace shows', async () => {
    const descriptor = { revision: { byte_size: 128, content_hash: 'exact-source' } } as SlidesDescriptor;
    const anchor = { part: 'ppt/slides/slide2.xml', shape_id: '3' };
    await glassSlidesService.resolveAnchor('/source.pptx', descriptor, anchor);
    expect(api.glassSlidesResolveAnchor).toHaveBeenCalledWith({ path: '/source.pptx', expected_revision: descriptor.revision, anchor });
  });
  it.each(searchGolden.cases)('finds what the core finds for $query', ({ query, hits }) => {
    expect(searchSlides(searchGolden, query)).toEqual(hits);
  });
  it('covers table cells, a linked cell and text box, a group, a capped excerpt and a hidden merged cell', () => {
    const hits = searchGolden.cases.flatMap((entry) => entry.hits);
    expect(hits.some((hit) => hit.source === 'table_cell' && hit.editable && hit.cell?.row === 1 && hit.cell.column === 0)).toBe(true);
    expect(hits.some((hit) => hit.source === 'table_cell' && !hit.editable && hit.cell?.row === 1 && hit.cell.column === 1)).toBe(true);
    expect(hits.some((hit) => hit.source === 'shape_text' && !hit.editable)).toBe(true);
    expect(hits.some((hit) => hit.source === 'retained_text' && !hit.editable)).toBe(true);
    expect(hits.some((hit) => Array.from(hit.text).length === searchGolden.limits.max_search_excerpt_chars)).toBe(true);
    expect(hits.some((hit) => hit.text.includes('hidden by the merge'))).toBe(false);
  });
  it('stops at the core hit cap read from the descriptor', () => {
    const limits = { ...searchGolden.limits, max_search_hits: 1 };
    expect(searchSlides({ slides: searchGolden.slides, limits }, 'revenue')).toHaveLength(1);
  });
  it('names the placeholders a rebound layout had no slot for from the core receipt', () => {
    const part = 'ppt/slides/slide1.xml';
    const slides = [{ part, shapes: [{ anchor: { part, shape_id: '2' }, name: 'Title 1' }, { anchor: { part, shape_id: '3' }, name: 'Content Placeholder 2' }] }] as unknown as Slide[];
    const entry = (shape_id: string, matched: boolean) => ({ anchor: { part, shape_id }, matched, materialized_geometry: false });
    expect(layoutRemapSummary([entry('2', true), entry('3', true)], slides)).toBeNull();
    expect(layoutRemapSummary([entry('2', true), entry('3', false)], slides))
      .toBe('The new layout has no slot for Content Placeholder 2. It keeps its position, and its text style now follows the slide master.');
    expect(layoutRemapSummary([entry('2', false), entry('9', false)], slides))
      .toBe('The new layout has no slot for Title 1, object 9. They keep their position, and their text style now follows the slide master.');
  });
  it('refuses font sizes exactly where the core limits do', () => {
    const limits = { min_font_size: 1, max_font_size: 400, font_size_decimals: 2 } as SlidesResourceLimits;
    for (const accepted of [1, 400, 32.25, 0.07 + 12]) expect(fontSizeRefusal(limits, accepted)).toBeNull();
    for (const refused of [0.99, 400.01, 12.001, Number.NaN, Number.POSITIVE_INFINITY]) {
      expect(fontSizeRefusal(limits, refused)).toBe('Use 1–400 points with at most 2 decimal places');
    }
    const tighter = { min_font_size: 8, max_font_size: 72, font_size_decimals: 0 } as SlidesResourceLimits;
    for (const refused of [7, 73, 12.5]) expect(fontSizeRefusal(tighter, refused)).toBe('Use 8–72 points with at most 0 decimal places');
    expect(fontSizeRefusal(tighter, 12)).toBeNull();
  });
  it('reports mixed or missing font sizes without inventing a uniform size', () => {
    const shape = { paragraphs: [{ runs: [{ size: 18, size_source: 'run' }, { size: 18, size_source: 'run' }] }, { runs: [{ size: 18, size_source: 'run' }] }] } as SlidesDescriptor['slides'][number]['shapes'][number];
    expect(slideShapeFontSize(shape)).toEqual({ size: 18, source: 'run' });
    shape.paragraphs[1].runs[0].size = 24;
    expect(slideShapeFontSize(shape)).toBeNull();
    shape.paragraphs = [];
    expect(slideShapeFontSize(shape)).toBeNull();
  });
  it('reads the host\'s typed open refusal and keeps a transport failure\'s text', () => {
    expect(openFailure({ kind: 'missing' })).toEqual({ kind: 'missing' });
    expect(openFailure({ kind: 'failed', message: 'not a deck' })).toEqual({ kind: 'failed', message: 'not a deck' });
    expect(openFailure('IPC channel closed')).toEqual({ kind: 'failed', message: 'IPC channel closed' });
    expect(openFailure(null)).toEqual({ kind: 'failed', message: 'null' });
  });
  it('says where an inherited size comes from and stays silent for sizes the runs set', () => {
    const title = { paragraphs: [{ runs: [{ size: 44, size_source: 'master' }] }] } as SlidesDescriptor['slides'][number]['shapes'][number];
    const size = slideShapeFontSize(title);
    expect(size).toEqual({ size: 44, source: 'master' });
    expect(inheritedFontSizeLabel(size)).toBe('Inherited from the slide master');
    expect(inheritedFontSizeLabel({ size: 13, source: 'shape' })).toBe('Inherited from this shape\u2019s text style');
    expect(inheritedFontSizeLabel({ size: 14, source: 'paragraph' })).toBe('Inherited from this paragraph\u2019s style');
    title.paragraphs[0].runs.push({ ...title.paragraphs[0].runs[0], size_source: 'run' });
    expect(slideShapeFontSize(title)).toEqual({ size: 44, source: 'mixed' });
    expect(inheritedFontSizeLabel(slideShapeFontSize(title))).toBe('Some runs inherit this size');
    title.paragraphs[0].runs = [{ ...title.paragraphs[0].runs[0], size_source: 'run' }];
    expect(inheritedFontSizeLabel(slideShapeFontSize(title))).toBeNull();
    expect(inheritedFontSizeLabel(null)).toBeNull();
  });
  it('names the part a placeholder inherits its box from and stays silent for its own box', () => {
    type Shape = SlidesDescriptor['slides'][number]['shapes'][number];
    const shape = (geometry_source: Shape['geometry_source']) => ({ geometry_source }) as Shape;
    expect(geometryInheritedFrom(shape('master'))).toBe('the slide master');
    expect(geometryInheritedFrom(shape('layout'))).toBe('the slide layout');
    expect(geometryInheritedFrom(shape('explicit'))).toBeNull();
    expect(geometryInheritedFrom(shape(null))).toBeNull();
  });
  it('names the axes a read-only flip mirrors', () => {
    type Shape = SlidesDescriptor['slides'][number]['shapes'][number];
    const shape = (flip_h: boolean, flip_v: boolean) => ({ flip_h, flip_v }) as Shape;
    expect(slideShapeMirror(shape(true, false))).toBe('Mirrored horizontally');
    expect(slideShapeMirror(shape(false, true))).toBe('Mirrored vertically');
    expect(slideShapeMirror(shape(true, true))).toBe('Mirrored horizontally and vertically');
    expect(slideShapeMirror(shape(false, false))).toBeNull();
  });
  it('names the faces an overflow was measured with and never calls unmeasured text a fit', () => {
    const fit = (status: SlideTextFit['status'], faces: SlideTextFit['measuring_faces']): SlideTextFit => ({ shape_id: '2', status, measured_width: 1, measured_height: 1, lines: 1, line_widths: [1], measuring_faces: faces });
    const carlito = { face: 'Carlito', source_family: 'Calibri', metrics: 'metric_compatible' as const };
    const inter = { face: 'Inter', source_family: 'Segoe UI', metrics: 'inter_substitute' as const };
    expect(textFitNotice([fit('fits_preview', [carlito])])).toBeNull();
    expect(textFitNotice([fit('shrunk_by_autofit', [carlito])])).toBeNull();
    expect(textFitNotice([fit('overflow', [carlito, inter]), fit('overflow', [carlito])])).toBe('Text exceeds its frame in this preview, measured in Carlito (Calibri widths), Inter substitute metrics for Segoe UI. Review in the original application before delivery.');
    expect(textFitNotice([fit('unmeasured_glyphs', [carlito]), fit('unsupported_layout', [inter])])).toBe('2 text objects are not measured: the preview fonts lack some characters, or the text is vertical, in columns, or follows a bullet the preview cannot place. Review in the original application before delivery.');
  });
});
