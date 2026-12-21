/**
 * The GlassPDF core's wire shapes (snake_case, field for field and in the
 * order the Rust structs declare them) and explicit mappers to and from the
 * public camelCase types in `./types`. GlassWork's contract lock
 * `pdf_wire_fields_agree_across_the_boundary` compares each `Wire*`
 * interface here with its Rust struct verbatim.
 */
import type {
  AnnotationOutcome,
  AnnotationRef,
  AnnotationRemoval,
  AnnotationUpdateOutcome,
  AnnotationVisibility,
  FilledField,
  OverlayCollision,
  OverlayPlacement,
  PageMismatch,
  PdfAccessPermissions,
  PdfAnchor,
  PdfAnnotationInfo,
  PdfAnnotationKind,
  PdfCapabilities,
  PdfEditReceipt,
  PdfFormFieldInfo,
  PdfFormFieldKind,
  PdfLimits,
  PdfLinkTarget,
  PdfOperation,
  PdfOperationOutcome,
  PdfPageContent,
  PdfPageDescriptor,
  PdfResolvedAnchor,
  PdfRevision,
  PdfSearchHit,
  PdfTransaction,
  PdfVerificationStatus,
  PdfXfa,
  RedactArea,
  RedactedKind,
  RedactionCheck,
  WatermarkLayer,
} from './types.js';

type Rect = [number, number, number, number];

export interface WirePdfRevision {
  byte_size: number;
  content_hash: string;
}

export interface WirePdfCapabilities {
  renders_pages: boolean;
  text_selection: boolean;
  search: boolean;
  links: boolean;
  stable_citations: boolean;
  annotations: boolean;
  edits: boolean;
}

export interface WirePdfAccessPermissions {
  encrypted: boolean;
  modify_contents: boolean;
  annotate: boolean;
  fill_forms: boolean;
  assemble: boolean;
  extract: boolean;
  print: boolean;
}

export interface WirePdfLimits {
  min_render_width_px: number;
  max_render_width_px: number;
  max_render_pixels: number;
  max_search_results: number;
  max_transaction_edits: number;
  max_drawn_text_chars: number;
  max_inserted_pages: number;
  max_redact_areas: number;
  max_image_bytes: number;
  max_image_pixels: number;
}

export interface WirePdfPageDescriptor {
  page_number: number;
  label: string;
  width_points: number;
  height_points: number;
  intrinsic_rotation_degrees: number;
}

export interface WirePdfTextSpan {
  text: string;
  bbox: Rect;
}

export type WirePdfLinkTarget =
  | { kind: 'internal_page'; page_number: number }
  | { kind: 'external_url'; uri: string };

export interface WirePdfLink {
  bbox: Rect;
  target: WirePdfLinkTarget;
}

export interface WirePdfAnnotationInfo {
  id: string | null;
  kind: PdfAnnotationKind;
  subtype: string;
  page: number;
  index: number;
  rect: Rect;
  quads: Array<[number, number, number, number, number, number, number, number]>;
  contents: string | null;
  author: string | null;
  created: string | null;
  modified: string | null;
  printed: boolean;
  hidden: boolean;
  has_appearance: boolean;
}

export interface WirePdfPageContent {
  page_number: number;
  text_spans: WirePdfTextSpan[];
  links: WirePdfLink[];
  annotations: WirePdfAnnotationInfo[];
}

export interface WirePdfSearchHit {
  page_number: number;
  excerpt: string;
  bboxes: Rect[];
}

/** The core's `PdfAnchor::Pdf` variant, tagged by `kind`. */
export interface WirePdfAnchor {
  kind: 'pdf';
  page_number: number;
  bbox: Rect | null;
  text: string | null;
}

export interface WirePdfResolvedAnchor {
  page_number: number;
  bboxes: Rect[];
  label: string;
}

export interface WireFormFieldInfo {
  name: string;
  kind: PdfFormFieldKind;
  page: number;
  rect: Rect;
  value: string | null;
  fillable: boolean;
  max_length: number | null;
  options: string[];
  multiselect: boolean;
  index_in_group: number | null;
  nearby_text: string | null;
}

export interface WirePdfTransaction {
  base_revision?: WirePdfRevision | null;
  actor?: string | null;
  edits: PdfOperation[];
}

export interface WirePdfVerificationSummary {
  overlay_texts_missing: string[];
  overlay_texts_not_visible: string[];
  overlay_texts_unverified: string[];
  overlay_collisions: number;
  fields_not_visible: string[];
  fields_unverified: string[];
  fields_not_set: string[];
  annotations_not_visible: string[];
  annotations_unverified: string[];
  annotations_text_clipped: string[];
  annotations_without_appearance: string[];
  annotations_not_removed: string[];
  annotations_not_updated: string[];
  pages_mismatched: string[];
  watermarks_missing: string[];
  stamps_not_visible: string[];
  stamps_unverified: string[];
  text_occluded: string[];
  redaction_leaks: string[];
  redaction_unverified: string[];
  form_warnings: string[];
  status: PdfVerificationStatus;
  passed: boolean;
}

export interface WirePdfPreservationReport {
  byte_identical: boolean;
  byte_identity_reason: string;
  untouched_pages: number[];
  text_changed_pages: number[];
  links_changed_pages: number[];
  annotations_changed_pages: number[];
  image_count_changed_pages: number[];
  geometry_changed_pages: number[];
  form_values_changed: string[];
  page_count_before: number;
  page_count_after: number;
}

// One edit's outcome. `OverlayCollision` and `AnnotationVisibility` have no
// multi-word field, so their public types are their wire shapes too.

export interface WireOverlayPlacement {
  page: number;
  text: string;
  bounds: Rect;
  collisions: OverlayCollision[];
  visible_in_render: boolean | null;
}

export interface WireOverlayReport {
  source_revision: WirePdfRevision;
  output_revision: WirePdfRevision;
  page_count: number;
  operations: number;
  texts_extracted: number;
  texts_missing: string[];
  placements: WireOverlayPlacement[];
  collision_count: number;
  font: string;
  content_removal_performed: boolean;
  visual_verification: string;
}

export interface WirePdfFormTraits {
  xfa: PdfXfa;
  usage_rights_signature: boolean | null;
  sig_flags_append_only: boolean | null;
}

export interface WireFilledField {
  name: string;
  kind: PdfFormFieldKind;
  page: number;
  read_back: string | null;
  group_option: number | null;
  set_as_requested: boolean;
  visible_in_render: boolean | null;
  nearby_text: string | null;
}

export interface WireFillReport {
  source_revision: WirePdfRevision;
  output_revision: WirePdfRevision;
  filled: WireFilledField[];
  form: WirePdfFormTraits;
  warnings: string[];
  note: string;
}

export interface WirePageMismatch {
  output_page: number;
  source_page: number | null;
  expected_size_points: [number, number];
  found_size_points: [number, number];
  expected_rotation_degrees: number;
  found_rotation_degrees: number;
  text_as_expected: boolean;
}

export interface WireRotateReport {
  source_revision: WirePdfRevision;
  output_revision: WirePdfRevision;
  degrees: number;
  pages: number[] | null;
  page_count: number;
  pages_checked: number;
  mismatches: WirePageMismatch[];
}

export interface WirePageOpsReport {
  source_revision: WirePdfRevision;
  output_revision: WirePdfRevision;
  page_count_before: number;
  page_count_after: number;
  page_map: Array<number | null>;
  pages_checked: number;
  mismatches: WirePageMismatch[];
  note: string;
}

export interface WireCropReport {
  source_revision: WirePdfRevision;
  output_revision: WirePdfRevision;
  rect: Rect;
  pages: number[] | null;
  page_count: number;
  pages_checked: number;
  mismatches: WirePageMismatch[];
  text_outside_crop_retained: number;
  content_removal_performed: boolean;
  note: string;
}

export interface WireFlattenedPage {
  page: number;
  annotations_left: number;
  pixels_lost: number | null;
  pixels_gained: number | null;
  as_expected: boolean;
}

export interface WireFlattenReport {
  source_revision: WirePdfRevision;
  output_revision: WirePdfRevision;
  pages: number[] | null;
  fields_flattened: string[];
  annotations_flattened: WirePdfAnnotationInfo[];
  pages_checked: WireFlattenedPage[];
  warnings: string[];
  note: string;
}

export interface WireWatermarkPlacement {
  page: number;
  bounds: Rect;
  text_extracted: boolean;
  visible_in_render: boolean | null;
  occluded_text: string[];
}

export interface WireWatermarkReport {
  source_revision: WirePdfRevision;
  output_revision: WirePdfRevision;
  page_count: number;
  text: string;
  layer: WatermarkLayer;
  placements: WireWatermarkPlacement[];
  font: string;
  text_selectable: boolean;
  content_removal_performed: boolean;
}

export interface WireStampImageReport {
  source_revision: WirePdfRevision;
  output_revision: WirePdfRevision;
  page_count: number;
  page: number;
  asset: string;
  asset_sha256: string;
  asset_bytes: number;
  format: string;
  width_px: number;
  height_px: number;
  placed_bounds: Rect;
  visible_in_render: boolean | null;
  covered_text: string[];
  digital_signature: boolean;
  note: string;
  content_removal_performed: boolean;
}

// `RedactArea` has no multi-word field, so its public type is its wire
// shape too.

export interface WireRedactedObject {
  page: number;
  kind: RedactedKind;
  bounds: Rect;
  text: string | null;
  beyond_areas: boolean;
}

export interface WireRedactionCheck {
  status: PdfVerificationStatus;
  findings: string[];
  not_run: string[];
}

export interface WireRedactionCoverage {
  pages_rendered: number;
  streams_searched: number;
  streams_not_decodable: number;
  texts_searched: number;
  images_checked: number;
  images_shown_elsewhere: number;
  fonts_keeping_removed_glyphs: string[];
}

export interface WireRedactionVerification {
  extraction: WireRedactionCheck;
  raw_bytes: WireRedactionCheck;
  render: WireRedactionCheck;
  coverage: WireRedactionCoverage;
  status: PdfVerificationStatus;
  passed: boolean;
}

export interface WireRedactReport {
  source_revision: WirePdfRevision;
  output_revision: WirePdfRevision;
  page_count: number;
  areas: RedactArea[];
  removed: WireRedactedObject[];
  collateral_text: string[];
  document_level_dropped: string[];
  verification: WireRedactionVerification;
  note: string;
}

export interface WireAnnotationOutcome {
  id: string;
  kind: PdfAnnotationKind;
  subtype: string;
  page: number;
  index: number;
  rect: Rect;
  quads: Array<[number, number, number, number, number, number, number, number]>;
  contents_read_back: string | null;
  author_read_back: string | null;
  has_appearance: boolean;
  visible_in_render: AnnotationVisibility;
  text_fits: boolean | null;
  link_read_back: WirePdfLinkTarget | null;
}

export interface WireAnnotateReport {
  source_revision: WirePdfRevision;
  output_revision: WirePdfRevision;
  annotations: WireAnnotationOutcome[];
  annotations_before: number;
  annotations_after: number;
  note: string;
}

// `AnnotationRef` has no multi-word field, so its public type is its wire
// shape too.

export interface WireAnnotationRemoval {
  target: AnnotationRef;
  removed: WirePdfAnnotationInfo;
  popup: WirePdfAnnotationInfo | null;
  removed_from_listing: boolean;
  visible_change_in_render: boolean | null;
}

export interface WireRemoveAnnotationsReport {
  source_revision: WirePdfRevision;
  output_revision: WirePdfRevision;
  removed: WireAnnotationRemoval[];
  annotations_before: number;
  annotations_after: number;
  note: string;
}

export interface WireAnnotationUpdateOutcome {
  target: AnnotationRef;
  before: WirePdfAnnotationInfo;
  contents_read_back: string | null;
  author_read_back: string | null;
  has_appearance: boolean;
  updated_as_requested: boolean;
}

export interface WireUpdateAnnotationsReport {
  source_revision: WirePdfRevision;
  output_revision: WirePdfRevision;
  updated: WireAnnotationUpdateOutcome[];
  note: string;
}

export type WirePdfOperationOutcome =
  | ({ op: 'overlay' } & WireOverlayReport)
  | ({ op: 'fill_form' } & WireFillReport)
  | ({ op: 'rotate' } & WireRotateReport)
  | ({ op: 'annotate' } & WireAnnotateReport)
  | ({ op: 'remove_annotations' } & WireRemoveAnnotationsReport)
  | ({ op: 'update_annotations' } & WireUpdateAnnotationsReport)
  | ({ op: 'delete_pages' } & WirePageOpsReport)
  | ({ op: 'reorder_pages' } & WirePageOpsReport)
  | ({ op: 'insert_blank_pages' } & WirePageOpsReport)
  | ({ op: 'crop' } & WireCropReport)
  | ({ op: 'flatten' } & WireFlattenReport)
  | ({ op: 'watermark' } & WireWatermarkReport)
  | ({ op: 'stamp_image' } & WireStampImageReport)
  | ({ op: 'redact' } & WireRedactReport);

export interface WirePdfEditReceipt {
  base_revision: WirePdfRevision;
  output_revision: WirePdfRevision;
  base_revision_guarded: boolean;
  steps: WirePdfOperationOutcome[];
  preservation: WirePdfPreservationReport;
  verification: WirePdfVerificationSummary;
}

// ---------------------------------------------------------------------------
// Mappers
// ---------------------------------------------------------------------------

export function fromWireRevision(revision: WirePdfRevision): PdfRevision {
  return { byteSize: revision.byte_size, contentHash: revision.content_hash };
}

export function toWireRevision(revision: PdfRevision): WirePdfRevision {
  return { byte_size: revision.byteSize, content_hash: revision.contentHash };
}

export function fromWireCapabilities(capabilities: WirePdfCapabilities): PdfCapabilities {
  return {
    rendersPages: capabilities.renders_pages,
    textSelection: capabilities.text_selection,
    search: capabilities.search,
    links: capabilities.links,
    stableCitations: capabilities.stable_citations,
    annotations: capabilities.annotations,
    edits: capabilities.edits,
  };
}

export function fromWirePermissions(permissions: WirePdfAccessPermissions): PdfAccessPermissions {
  return {
    encrypted: permissions.encrypted,
    modifyContents: permissions.modify_contents,
    annotate: permissions.annotate,
    fillForms: permissions.fill_forms,
    assemble: permissions.assemble,
    extract: permissions.extract,
    print: permissions.print,
  };
}

export function fromWireLimits(limits: WirePdfLimits): PdfLimits {
  return {
    minRenderWidthPx: limits.min_render_width_px,
    maxRenderWidthPx: limits.max_render_width_px,
    maxRenderPixels: limits.max_render_pixels,
    maxSearchResults: limits.max_search_results,
    maxTransactionEdits: limits.max_transaction_edits,
    maxDrawnTextChars: limits.max_drawn_text_chars,
    maxInsertedPages: limits.max_inserted_pages,
    maxRedactAreas: limits.max_redact_areas,
    maxImageBytes: limits.max_image_bytes,
    maxImagePixels: limits.max_image_pixels,
  };
}

export function fromWirePageDescriptor(page: WirePdfPageDescriptor): PdfPageDescriptor {
  return {
    pageNumber: page.page_number,
    label: page.label,
    widthPoints: page.width_points,
    heightPoints: page.height_points,
    intrinsicRotationDegrees: page.intrinsic_rotation_degrees,
  };
}

export function fromWireLinkTarget(target: WirePdfLinkTarget): PdfLinkTarget {
  return target.kind === 'internal_page'
    ? { kind: 'internal_page', pageNumber: target.page_number }
    : { kind: 'external_url', uri: target.uri };
}

export function fromWireAnnotation(annotation: WirePdfAnnotationInfo): PdfAnnotationInfo {
  return {
    id: annotation.id,
    kind: annotation.kind,
    subtype: annotation.subtype,
    page: annotation.page,
    index: annotation.index,
    rect: annotation.rect,
    quads: annotation.quads,
    contents: annotation.contents,
    author: annotation.author,
    created: annotation.created,
    modified: annotation.modified,
    printed: annotation.printed,
    hidden: annotation.hidden,
    hasAppearance: annotation.has_appearance,
  };
}

export function fromWirePageContent(content: WirePdfPageContent): PdfPageContent {
  return {
    pageNumber: content.page_number,
    textSpans: content.text_spans.map((span) => ({ text: span.text, bbox: span.bbox })),
    links: content.links.map((link) => ({ bbox: link.bbox, target: fromWireLinkTarget(link.target) })),
    annotations: content.annotations.map(fromWireAnnotation),
  };
}

export function fromWireSearchHit(hit: WirePdfSearchHit): PdfSearchHit {
  return { pageNumber: hit.page_number, excerpt: hit.excerpt, bboxes: hit.bboxes };
}

export function fromWireResolvedAnchor(anchor: WirePdfResolvedAnchor): PdfResolvedAnchor {
  return { pageNumber: anchor.page_number, bboxes: anchor.bboxes, label: anchor.label };
}

/** An absent `bbox` or `text` is sent as null, which the core reads as
 *  "not given". */
export function toWireAnchor(anchor: PdfAnchor): WirePdfAnchor {
  return {
    kind: 'pdf',
    page_number: anchor.pageNumber,
    bbox: anchor.bbox ?? null,
    text: anchor.text ?? null,
  };
}

export function fromWireFormField(field: WireFormFieldInfo): PdfFormFieldInfo {
  return {
    name: field.name,
    kind: field.kind,
    page: field.page,
    rect: field.rect,
    value: field.value,
    fillable: field.fillable,
    maxLength: field.max_length,
    options: field.options,
    multiselect: field.multiselect,
    indexInGroup: field.index_in_group,
    nearbyText: field.nearby_text,
  };
}

/** Edits pass through unchanged: they are the core's op vocabulary on both
 *  sides. `actor` is omitted when unset, as the reader sends it. */
export function toWireTransaction(transaction: PdfTransaction): WirePdfTransaction {
  const wire: WirePdfTransaction = {
    base_revision: toWireRevision(transaction.baseRevision),
    edits: transaction.edits,
  };
  if (transaction.actor != null) wire.actor = transaction.actor;
  return wire;
}

/** A transaction the host applied. It always carries its base revision
 *  (the host refuses one without); a missing one is a broken response. */
export function fromWireTransaction(transaction: WirePdfTransaction): PdfTransaction {
  if (!transaction.base_revision) {
    throw new Error('GlassPDF sent an applied transaction without its base_revision');
  }
  const mapped: PdfTransaction = {
    baseRevision: fromWireRevision(transaction.base_revision),
    edits: transaction.edits,
  };
  if (transaction.actor != null) mapped.actor = transaction.actor;
  return mapped;
}

function fromWireOverlayPlacement(placement: WireOverlayPlacement): OverlayPlacement {
  return {
    page: placement.page,
    text: placement.text,
    bounds: placement.bounds,
    collisions: placement.collisions,
    visibleInRender: placement.visible_in_render,
  };
}

function fromWireFilledField(field: WireFilledField): FilledField {
  return {
    name: field.name,
    kind: field.kind,
    page: field.page,
    readBack: field.read_back,
    groupOption: field.group_option,
    setAsRequested: field.set_as_requested,
    visibleInRender: field.visible_in_render,
    nearbyText: field.nearby_text,
  };
}

function fromWireAnnotationOutcome(annotation: WireAnnotationOutcome): AnnotationOutcome {
  return {
    id: annotation.id,
    kind: annotation.kind,
    subtype: annotation.subtype,
    page: annotation.page,
    index: annotation.index,
    rect: annotation.rect,
    quads: annotation.quads,
    contentsReadBack: annotation.contents_read_back,
    authorReadBack: annotation.author_read_back,
    hasAppearance: annotation.has_appearance,
    visibleInRender: annotation.visible_in_render,
    textFits: annotation.text_fits,
    linkReadBack: annotation.link_read_back ? fromWireLinkTarget(annotation.link_read_back) : null,
  };
}

function fromWireRemoval(removal: WireAnnotationRemoval): AnnotationRemoval {
  return {
    target: removal.target,
    removed: fromWireAnnotation(removal.removed),
    popup: removal.popup ? fromWireAnnotation(removal.popup) : null,
    removedFromListing: removal.removed_from_listing,
    visibleChangeInRender: removal.visible_change_in_render,
  };
}

function fromWireUpdateOutcome(outcome: WireAnnotationUpdateOutcome): AnnotationUpdateOutcome {
  return {
    target: outcome.target,
    before: fromWireAnnotation(outcome.before),
    contentsReadBack: outcome.contents_read_back,
    authorReadBack: outcome.author_read_back,
    hasAppearance: outcome.has_appearance,
    updatedAsRequested: outcome.updated_as_requested,
  };
}

function fromWireMismatch(mismatch: WirePageMismatch): PageMismatch {
  return {
    outputPage: mismatch.output_page,
    sourcePage: mismatch.source_page,
    expectedSizePoints: mismatch.expected_size_points,
    foundSizePoints: mismatch.found_size_points,
    expectedRotationDegrees: mismatch.expected_rotation_degrees,
    foundRotationDegrees: mismatch.found_rotation_degrees,
    textAsExpected: mismatch.text_as_expected,
  };
}

/** One edit's outcome, by the op that produced it. */
export function fromWireOutcome(outcome: WirePdfOperationOutcome): PdfOperationOutcome {
  const sourceRevision = fromWireRevision(outcome.source_revision);
  const outputRevision = fromWireRevision(outcome.output_revision);
  switch (outcome.op) {
    case 'overlay':
      return {
        op: 'overlay',
        sourceRevision,
        outputRevision,
        pageCount: outcome.page_count,
        operations: outcome.operations,
        textsExtracted: outcome.texts_extracted,
        textsMissing: outcome.texts_missing,
        placements: outcome.placements.map(fromWireOverlayPlacement),
        collisionCount: outcome.collision_count,
        font: outcome.font,
        contentRemovalPerformed: outcome.content_removal_performed,
        visualVerification: outcome.visual_verification,
      };
    case 'fill_form':
      return {
        op: 'fill_form',
        sourceRevision,
        outputRevision,
        filled: outcome.filled.map(fromWireFilledField),
        form: {
          xfa: outcome.form.xfa,
          usageRightsSignature: outcome.form.usage_rights_signature,
          sigFlagsAppendOnly: outcome.form.sig_flags_append_only,
        },
        warnings: outcome.warnings,
        note: outcome.note,
      };
    case 'rotate':
      return {
        op: 'rotate',
        sourceRevision,
        outputRevision,
        degrees: outcome.degrees,
        pages: outcome.pages,
        pageCount: outcome.page_count,
        pagesChecked: outcome.pages_checked,
        mismatches: outcome.mismatches.map(fromWireMismatch),
      };
    case 'annotate':
      return {
        op: 'annotate',
        sourceRevision,
        outputRevision,
        annotations: outcome.annotations.map(fromWireAnnotationOutcome),
        annotationsBefore: outcome.annotations_before,
        annotationsAfter: outcome.annotations_after,
        note: outcome.note,
      };
    case 'remove_annotations':
      return {
        op: 'remove_annotations',
        sourceRevision,
        outputRevision,
        removed: outcome.removed.map(fromWireRemoval),
        annotationsBefore: outcome.annotations_before,
        annotationsAfter: outcome.annotations_after,
        note: outcome.note,
      };
    case 'update_annotations':
      return {
        op: 'update_annotations',
        sourceRevision,
        outputRevision,
        updated: outcome.updated.map(fromWireUpdateOutcome),
        note: outcome.note,
      };
    case 'delete_pages':
    case 'reorder_pages':
    case 'insert_blank_pages':
      return {
        op: outcome.op,
        sourceRevision,
        outputRevision,
        pageCountBefore: outcome.page_count_before,
        pageCountAfter: outcome.page_count_after,
        pageMap: outcome.page_map,
        pagesChecked: outcome.pages_checked,
        mismatches: outcome.mismatches.map(fromWireMismatch),
        note: outcome.note,
      };
    case 'crop':
      return {
        op: 'crop',
        sourceRevision,
        outputRevision,
        rect: outcome.rect,
        pages: outcome.pages,
        pageCount: outcome.page_count,
        pagesChecked: outcome.pages_checked,
        mismatches: outcome.mismatches.map(fromWireMismatch),
        textOutsideCropRetained: outcome.text_outside_crop_retained,
        contentRemovalPerformed: outcome.content_removal_performed,
        note: outcome.note,
      };
    case 'flatten':
      return {
        op: 'flatten',
        sourceRevision,
        outputRevision,
        pages: outcome.pages,
        fieldsFlattened: outcome.fields_flattened,
        annotationsFlattened: outcome.annotations_flattened.map(fromWireAnnotation),
        pagesChecked: outcome.pages_checked.map((page) => ({
          page: page.page,
          annotationsLeft: page.annotations_left,
          pixelsLost: page.pixels_lost,
          pixelsGained: page.pixels_gained,
          asExpected: page.as_expected,
        })),
        warnings: outcome.warnings,
        note: outcome.note,
      };
    case 'watermark':
      return {
        op: 'watermark',
        sourceRevision,
        outputRevision,
        pageCount: outcome.page_count,
        text: outcome.text,
        layer: outcome.layer,
        placements: outcome.placements.map((placement) => ({
          page: placement.page,
          bounds: placement.bounds,
          textExtracted: placement.text_extracted,
          visibleInRender: placement.visible_in_render,
          occludedText: placement.occluded_text,
        })),
        font: outcome.font,
        textSelectable: outcome.text_selectable,
        contentRemovalPerformed: outcome.content_removal_performed,
      };
    case 'stamp_image':
      return {
        op: 'stamp_image',
        sourceRevision,
        outputRevision,
        pageCount: outcome.page_count,
        page: outcome.page,
        asset: outcome.asset,
        assetSha256: outcome.asset_sha256,
        assetBytes: outcome.asset_bytes,
        format: outcome.format,
        widthPx: outcome.width_px,
        heightPx: outcome.height_px,
        placedBounds: outcome.placed_bounds,
        visibleInRender: outcome.visible_in_render,
        coveredText: outcome.covered_text,
        digitalSignature: outcome.digital_signature,
        note: outcome.note,
        contentRemovalPerformed: outcome.content_removal_performed,
      };
    case 'redact': {
      const check = (wire: WireRedactionCheck): RedactionCheck => ({
        status: wire.status,
        findings: wire.findings,
        notRun: wire.not_run,
      });
      const { verification } = outcome;
      return {
        op: 'redact',
        sourceRevision,
        outputRevision,
        pageCount: outcome.page_count,
        areas: outcome.areas,
        removed: outcome.removed.map((object) => ({
          page: object.page,
          kind: object.kind,
          bounds: object.bounds,
          text: object.text,
          beyondAreas: object.beyond_areas,
        })),
        collateralText: outcome.collateral_text,
        documentLevelDropped: outcome.document_level_dropped,
        verification: {
          extraction: check(verification.extraction),
          rawBytes: check(verification.raw_bytes),
          render: check(verification.render),
          coverage: {
            pagesRendered: verification.coverage.pages_rendered,
            streamsSearched: verification.coverage.streams_searched,
            streamsNotDecodable: verification.coverage.streams_not_decodable,
            textsSearched: verification.coverage.texts_searched,
            imagesChecked: verification.coverage.images_checked,
            imagesShownElsewhere: verification.coverage.images_shown_elsewhere,
            fontsKeepingRemovedGlyphs: verification.coverage.fonts_keeping_removed_glyphs,
          },
          status: verification.status,
          passed: verification.passed,
        },
        note: outcome.note,
      };
    }
    default: {
      // Unreachable while the op union matches the core (tests/types.test.mjs).
      const unhandled: never = outcome;
      throw new Error(`GlassPDF sent an outcome for an unknown op: ${JSON.stringify(unhandled)}`);
    }
  }
}

export function fromWireReceipt(receipt: WirePdfEditReceipt): PdfEditReceipt {
  const { preservation, verification } = receipt;
  return {
    baseRevision: fromWireRevision(receipt.base_revision),
    outputRevision: fromWireRevision(receipt.output_revision),
    baseRevisionGuarded: receipt.base_revision_guarded,
    steps: receipt.steps.map(fromWireOutcome),
    preservation: {
      byteIdentical: preservation.byte_identical,
      byteIdentityReason: preservation.byte_identity_reason,
      untouchedPages: preservation.untouched_pages,
      textChangedPages: preservation.text_changed_pages,
      linksChangedPages: preservation.links_changed_pages,
      annotationsChangedPages: preservation.annotations_changed_pages,
      imageCountChangedPages: preservation.image_count_changed_pages,
      geometryChangedPages: preservation.geometry_changed_pages,
      formValuesChanged: preservation.form_values_changed,
      pageCountBefore: preservation.page_count_before,
      pageCountAfter: preservation.page_count_after,
    },
    verification: {
      overlayTextsMissing: verification.overlay_texts_missing,
      overlayTextsNotVisible: verification.overlay_texts_not_visible,
      overlayTextsUnverified: verification.overlay_texts_unverified,
      overlayCollisions: verification.overlay_collisions,
      fieldsNotVisible: verification.fields_not_visible,
      fieldsUnverified: verification.fields_unverified,
      fieldsNotSet: verification.fields_not_set,
      annotationsNotVisible: verification.annotations_not_visible,
      annotationsUnverified: verification.annotations_unverified,
      annotationsTextClipped: verification.annotations_text_clipped,
      annotationsWithoutAppearance: verification.annotations_without_appearance,
      annotationsNotRemoved: verification.annotations_not_removed,
      annotationsNotUpdated: verification.annotations_not_updated,
      pagesMismatched: verification.pages_mismatched,
      watermarksMissing: verification.watermarks_missing,
      stampsNotVisible: verification.stamps_not_visible,
      stampsUnverified: verification.stamps_unverified,
      textOccluded: verification.text_occluded,
      redactionLeaks: verification.redaction_leaks,
      redactionUnverified: verification.redaction_unverified,
      formWarnings: verification.form_warnings,
      status: verification.status,
      passed: verification.passed,
    },
  };
}
