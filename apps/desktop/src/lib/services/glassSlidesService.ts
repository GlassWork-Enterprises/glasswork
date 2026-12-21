import { api } from '@/lib/tauri';
import { SLIDE_FACE_SLOT } from '@/lib/ipc/glassSlides';
import type { Slide, SlideMeasuringFace, SlideRender, SlideShape, SlideTextFit, SlideTextSizeSource, SlidesAnchor, SlidesDescriptor, SlidesOpenError, SlidesOperation, SlidesPlaceholderRemap, SlidesResourceLimits, SlidesSearchHit, SlidesSearchSource, SlidesTableCellRef } from '@/lib/ipc/glassSlides';

// Each bundled face's `@font-face` rule by name, kept for the webview's
// life: a rule is 0.08–1.1 MB and the same in every render, so the host
// sends it once and every later render names it instead.
const faceRules = new Map<string, string>();

/** `svg` with its face slot holding the rule of each face in `faces`, in order: the self-contained SVG an `<img>` needs. */
function withFaces(svg: string, faces: string[]): string {
  const rules = faces.map((face) => {
    const rule = faceRules.get(face);
    if (rule === undefined) throw new Error(`The slide render needs the ${face} face, which the host did not send`);
    return rule;
  });
  return svg.replace(SLIDE_FACE_SLOT, () => `<style>${rules.join('')}</style>`);
}

export const glassSlidesService = {
  open: (path: string) => api.glassSlidesOpen({ path }),
  /** The slide's self-contained SVG; the host sends only the faces this webview has not received yet. */
  render: async (path: string, descriptor: SlidesDescriptor, slideIndex: number): Promise<SlideRender> => {
    const { face_css: rules, ...render } = await api.glassSlidesRender({ path, expected_revision: descriptor.revision, slide_index: slideIndex, cached_faces: [...faceRules.keys()] });
    for (const [face, rule] of Object.entries(rules)) faceRules.set(face, rule);
    return { ...render, svg: withFaces(render.svg, render.faces) };
  },
  /** Rereads the file, so it suits a citation click, not typing; refuses when the file is no longer `descriptor`'s revision. */
  resolveAnchor: (path: string, descriptor: SlidesDescriptor, anchor: SlidesAnchor) =>
    api.glassSlidesResolveAnchor({ path, expected_revision: descriptor.revision, anchor }),
  fileStatus: (path: string, descriptor: SlidesDescriptor) =>
    api.glassSlidesFileStatus({ path, expected_revision: descriptor.revision }),
  openExternal: (path: string) => api.glassSlidesOpenExternal({ path }),
  /** One batch, one transaction, saved as the reader's working version: the first forks a `_vNN`, later ones save into it. */
  apply: (path: string, descriptor: SlidesDescriptor, edits: SlidesOperation[]) =>
    api.glassSlidesApply({ path, transaction: { base_revision: descriptor.revision, edits }, save: 'working_version' }),
  /**
   * Puts the picture file the user picked on top of slide `part` as a batch of its own, in the reader's working
   * version, at its natural size fitted to the slide. The host reads the file; the returned transaction has
   * the picture's bytes emptied, so its ledger row names the picture without carrying it.
   */
  insertImage: (path: string, descriptor: SlidesDescriptor, part: string, image: { imagePath: string; altText: string }) =>
    api.glassSlidesInsertImage({ path, base_revision: descriptor.revision, part, image_path: image.imagePath, alt_text: image.altText, save: 'working_version' }),
  /** Steps the working version back one applied batch; refuses unless the file is still `descriptor`'s revision. */
  undo: (path: string, descriptor: SlidesDescriptor) =>
    api.glassSlidesUndo({ path, expected_revision: descriptor.revision }),
  redo: (path: string, descriptor: SlidesDescriptor) =>
    api.glassSlidesRedo({ path, expected_revision: descriptor.revision }),
  /** Every stored assertion evaluated against `descriptor`'s revision; refuses when the file is no longer it. */
  checkAssertions: (path: string, descriptor: SlidesDescriptor) =>
    api.glassSlidesCheckAssertions({ path, expected_revision: descriptor.revision }),
  /**
   * Slide `slideIndex`'s measured text lines laid out by the pinned Chromium and compared with the preview's widths.
   * The first request starts the one-time browser download; until it lands the report is `stale`.
   */
  checkLayout: (path: string, descriptor: SlidesDescriptor, slideIndex: number) =>
    api.glassSlidesLayoutOracle({ path, expected_revision: descriptor.revision, slide_index: slideIndex }),
  /**
   * Prints the shown revision to the next free `.pdf` beside the deck. Refuses, writing nothing, when an object would
   * not print as the deck has it unless `allowGaps`, when Chromium is not ready, or when a slide would lay out
   * differently from the preview or its layout check cannot run.
   */
  exportPdf: (path: string, descriptor: SlidesDescriptor, allowGaps: boolean) =>
    api.glassSlidesExportPdf({ path, expected_revision: descriptor.revision, allow_gaps: allowGaps }),
};

/** Why `open` rejected: the host's typed refusal, or `failed` carrying a
 *  transport failure's text. */
export function openFailure(cause: unknown): SlidesOpenError {
  const refusal = cause as Partial<{ kind: unknown; message: unknown }> | null;
  if (refusal?.kind === 'missing') return { kind: 'missing' };
  if (refusal?.kind === 'failed' && typeof refusal.message === 'string') return { kind: 'failed', message: refusal.message };
  return { kind: 'failed', message: String(cause) };
}

export function slideShapeText(shape: Pick<SlideShape, 'paragraphs'>): string {
  return shape.paragraphs.map((paragraph) => paragraph.runs.map((run) => run.text).join('')).join('\n');
}

/** A text shape's one size, and where its runs got it ('mixed' when some set it and some inherit it). */
export interface SlideShapeFontSize { size: number; source: SlideTextSizeSource | 'mixed' }

/**
 * Null means mixed sizes or no text runs. The core resolves each run's size
 * through the run, paragraph, shape, layout, master and presentation styles
 * and reports where it came from; `default` means nothing in the deck sets a
 * size and PowerPoint's 18 pt applies.
 */
export function slideShapeFontSize(shape: SlidesDescriptor['slides'][number]['shapes'][number]): SlideShapeFontSize | null {
  const runs = shape.paragraphs.flatMap((paragraph) => paragraph.runs);
  if (!runs.length || new Set(runs.map((run) => run.size)).size !== 1) return null;
  const sources = new Set(runs.map((run) => run.size_source));
  return { size: runs[0].size, source: sources.size === 1 ? runs[0].size_source : 'mixed' };
}

const INHERITED_FROM: Record<Exclude<SlideTextSizeSource, 'run'>, string> = {
  paragraph: 'this paragraph\u2019s style', shape: 'this shape\u2019s text style', layout: 'the slide layout',
  master: 'the slide master', presentation: 'the presentation defaults', default: 'PowerPoint\u2019s default',
};

/** Where an inherited size comes from, or null when every run sets its own. */
export function inheritedFontSizeLabel(fontSize: SlideShapeFontSize | null): string | null {
  if (!fontSize || fontSize.source === 'run') return null;
  return fontSize.source === 'mixed' ? 'Some runs inherit this size' : `Inherited from ${INHERITED_FROM[fontSize.source]}`;
}

/**
 * The part a placeholder's box is inherited from ('the slide master'), or
 * null when the object has a transform of its own or none at all. Setting a
 * position writes the object's own transform, so it stops following that part.
 */
export function geometryInheritedFrom(shape: SlideShape): string | null {
  const source = shape.geometry_source;
  return source === 'layout' || source === 'master' ? INHERITED_FROM[source] : null;
}

function measuredWith(face: SlideMeasuringFace): string {
  if (face.metrics === 'inter_substitute') return `Inter substitute metrics for ${face.source_family}`;
  return face.metrics === 'same' ? face.face : `${face.face} (${face.source_family} widths)`;
}

/**
 * What the preview's text fit says, naming the faces an overflow was measured
 * with, or null when every text shape fits, at its own size or at the
 * smaller one its autofit stores. Unmeasured text is never a fit.
 */
export function textFitNotice(fits: SlideTextFit[]): string | null {
  const overflow = fits.filter((fit) => fit.status === 'overflow');
  const unmeasured = fits.filter((fit) => fit.status === 'unmeasured_glyphs' || fit.status === 'unsupported_layout').length;
  const notes = [];
  if (overflow.length) notes.push(`Text exceeds its frame in this preview, measured in ${[...new Set(overflow.flatMap((fit) => fit.measuring_faces.map(measuredWith)))].join(', ')}.`);
  if (unmeasured) notes.push(`${unmeasured} text ${unmeasured === 1 ? 'object is' : 'objects are'} not measured: the preview fonts lack some characters, or the text is vertical, in columns, or follows a bullet the preview cannot place.`);
  return notes.length ? `${notes.join(' ')} Review in the original application before delivery.` : null;
}

/** How the object is mirrored ('Mirrored horizontally'), or null. Flips are read-only; a move keeps them. */
export function slideShapeMirror(shape: SlideShape): string | null {
  const axes = [shape.flip_h && 'horizontally', shape.flip_v && 'vertically'].filter(Boolean);
  return axes.length ? `Mirrored ${axes.join(' and ')}` : null;
}

/**
 * Why the core would refuse this font size, or null. Built from the
 * descriptor's limits, so it cannot drift from the core's validate_font_size.
 * The decimal check tolerates binary floating-point error: 0.07 * 100 is
 * 7.000000000000001, so Number.isInteger would wrongly reject valid input.
 */
export function fontSizeRefusal(limits: SlidesResourceLimits, size: number): string | null {
  const { min_font_size: min, max_font_size: max, font_size_decimals: decimals } = limits;
  const scaled = size * 10 ** decimals;
  return Number.isFinite(size) && size >= min && size <= max && Math.abs(scaled - Math.round(scaled)) <= 1e-6
    ? null
    : `Use ${min}–${max} points with at most ${decimals} decimal places`;
}

/**
 * What a saved `set_layout` did with placeholders the new layout has no slot
 * for, naming them from `slides` (the saved deck), or null when every
 * placeholder matched. Only the core decides a match; this reads its receipt.
 */
export function layoutRemapSummary(remap: SlidesPlaceholderRemap[], slides: Slide[]): string | null {
  const kept = remap.filter((entry) => !entry.matched);
  if (!kept.length) return null;
  const names = kept.map(({ anchor }) => slides.find((slide) => slide.part === anchor.part)
    ?.shapes.find((shape) => shape.anchor.shape_id === anchor.shape_id)?.name ?? `object ${anchor.shape_id}`);
  return `The new layout has no slot for ${names.join(', ')}. ${kept.length === 1 ? 'It keeps its' : 'They keep their'} position, and ${kept.length === 1 ? 'its' : 'their'} text style now follows the slide master.`;
}

/**
 * Slide objects whose text holds `query`, found in the open descriptor so
 * typing never rereads the deck. It is the core's `SlidesDocument::search`
 * rule: trimmed and case-insensitive, each object's paragraphs, then a
 * table's unmerged cells row by row or another object's read-only retained
 * text, the excerpt the first line holding the query (else the text's
 * start) cut to `max_search_excerpt_chars` characters. The core's results
 * in `search_golden.json` (slides_contract_locks.rs) lock the two.
 */
export function searchSlides(descriptor: Pick<SlidesDescriptor, 'slides' | 'limits'>, query: string): SlidesSearchHit[] {
  const needle = query.trim().toLowerCase();
  if (!needle) return [];
  const { limits } = descriptor;
  const hits: SlidesSearchHit[] = [];
  descriptor.slides.forEach((slide, slideIndex) => slide.shapes.forEach((shape) => {
    const texts: Array<[string, boolean, SlidesSearchSource, SlidesTableCellRef | null]> = [[slideShapeText(shape), shape.editable_text, 'shape_text', null]];
    // A table's hidden merged-cell text is not searched.
    if (shape.table) {
      shape.table.rows.forEach((row, rowIndex) => row.cells.forEach((cell, column) => {
        if (!cell.merged) texts.push([slideShapeText(cell), cell.editable_text, 'table_cell', { row: rowIndex, column }]);
      }));
    } else {
      texts.push([shape.retained_text, false, 'retained_text', null]);
    }
    for (const [text, editable, source, cell] of texts) {
      if (hits.length >= limits.max_search_hits || !text.toLowerCase().includes(needle)) continue;
      const line = text.split('\n').find((part) => part.toLowerCase().includes(needle)) ?? text;
      // Characters as the core counts them (code points), not UTF-16 units.
      hits.push({ slide_index: slideIndex, anchor: shape.anchor, text: Array.from(line).slice(0, limits.max_search_excerpt_chars).join(''), editable, source, cell });
    }
  }));
  return hits;
}
