import type { DocxAlternateBranch, DocxFormat, DocxPartKind, DocxChangeKind, DocxListLabel, DocxListKind, DocxLinkKind, DocxRevisionKey, DocxTransaction, DocxEditReceipt, DocxDescriptor, DocxRevision, DocxHighlight, DocxVerticalAlign, DocxAlignment, DocxNoteKind, DocxHeaderFooterKind, DocxHeaderFooterVariant, DocxOrientation, DocxLimitation, DocxLimitationCode, DocxImagePlacement, DocxImagePlacementKind, DocxImageGeometryStatus, DocxRowPosition, DocxColumnPosition, DocxVerticalMerge, DocxReplacements, DocxSection, DocxSectionStart, DocxBreakKind, DocxFieldSpec } from '@glasswork/glassdocx/types';
export type * from '@glasswork/glassdocx/types';

export interface DocxFileRevision extends DocxRevision {
  modifiedMillis: number;
}

export type DocxFileStatusKind = 'unchanged' | 'changed' | 'missing';

export interface DocxFileStatus {
  status: DocxFileStatusKind;
  currentRevision?: DocxFileRevision | null;
}

export interface DocxReaderCompatibility {
  renderer: string;
  pagination: 'source_declared_breaks';
  fidelityWarnings: string[];
}

export interface GlassDocxOpenResponse extends DocxDescriptor {
  path: string;
  /** The host always sends both, so the reader never reads a missing list as an empty one. */
  limitations: DocxLimitation[];
  limitationsComplete: boolean;
  /** Where the pictures sit, for Change picture; `null` when the core could not read them. */
  imagePlacements: DocxImagePlacement[] | null;
  /** Each section's header and footer slots, for the Header and Footer
   *  popovers; `null` when the core could not read them. */
  sections: DocxSection[] | null;
  /** Undo and redo for this file in this app session: true only for a
   *  working version this app forked, while its saves are kept. */
  history: DocxReaderHistory;
  revision: DocxFileRevision;
  readerCompatibility: DocxReaderCompatibility;
  preferredExternalApp?: string | null;
}

export interface DocxReaderHistory {
  canUndo: boolean;
  canRedo: boolean;
  /** The id of the save the file holds, when it is a working version
   *  holding its current save: what an undo's `before` names for pages
   *  drawn from it. `null` for any other file (the document the user
   *  opened, another program's save the host has not adopted). */
  save: number | null;
}

/** `DocxReaderHistory` as the host spells it. */
export interface WireDocxReaderHistory {
  can_undo: boolean;
  can_redo: boolean;
  save: number | null;
}

export interface GlassDocxOpenRequest {
  path: string;
}

export interface GlassDocxReadSourceRequest {
  path: string;
  expected_revision: WireDocxFileRevision;
}

export interface GlassDocxSourceResponse {
  source_base64: string;
  revision: WireDocxFileRevision;
}

export interface GlassDocxSearchRequest {
  path: string;
  query: string;
  max_results?: number;
}

export interface GlassDocxResolveAnchorRequest {
  path: string;
  anchor: WireDocxAnchor;
}

export interface GlassDocxFileStatusRequest {
  path: string;
  expected_revision: WireDocxFileRevision;
}

export interface GlassDocxOpenExternalRequest {
  path: string;
  app: 'preferred' | 'default';
}

export interface GlassDocxOpenExternalResponse {
  app: string;
}
export interface WireDocxChangeIdentity { revision: WireDocxRevision; part: string; members: DocxRevisionKey[] }
export interface WireDocxTrackedChange {
  identity: WireDocxChangeIdentity;
  author: string | null;
  authors: string[];
  date: string | null;
  paragraph_ordinal: number | null;
  paragraph_ordinals: number[];
  description: string;
}

export interface DocxApplyResult {
  /** `null` when verification failed and nothing was written. */
  outputPath: string | null;
  /** True when `outputPath` is the working version saved over itself,
   *  false when it is a newly forked `_vNN`. */
  savedInPlace: boolean;
  revision: DocxFileRevision | null;
  /** The transaction as applied (author and date stamped by the host). */
  transaction: DocxTransaction;
  receipt: DocxEditReceipt;
  /** The same transaction and receipt exactly as the command returned them
   *  (snake_case). This is what a ledger row must hold: the core's
   *  `DocxTransaction` denies unknown fields, so the camelCase objects
   *  above cannot be fed back to it for replay. */
  wire: DocxAppliedWireRecord;
}

export interface DocxAppliedWireRecord {
  transaction: WireDocxTransaction;
  receipt: WireDocxEditReceipt;
}

export interface WireDocxRevision {
  byte_size: number;
  content_hash: string;
}

export interface WireDocxTextPoint {
  anchor: WireDocxAnchor;
  offset: number;
}

/** `DocxFieldSpec` on the wire: every field is one word but a page
 *  number's `page_count`. */
export type WireDocxFieldSpec =
  | Exclude<DocxFieldSpec, { kind: 'page_number' }>
  | { kind: 'page_number'; page_count?: boolean };

export type WireDocxOperation =
  | { op: 'resolve_change'; identity: WireDocxChangeIdentity; action: 'accept' | 'reject' }
  | { op: 'replace_text_range'; anchor: WireDocxAnchor; start: number; end: number; expected_text: string; text: string }
  | { op: 'replace_all_text'; find: string; replace: string; match_case: boolean; whole_word: boolean; scope: WireDocxAnchor | null; max_replacements: number | null }
  | { op: 'add_comment_text_range'; anchor: WireDocxAnchor; start: number; end: number; expected_text: string; text: string }
  | { op: 'replace_text_span'; start: WireDocxTextPoint; end: WireDocxTextPoint; expected_text: string; text: string }
  | { op: 'insert_text'; anchor: WireDocxAnchor; offset: number; text: string; after_objects?: number }
  | { op: 'insert_formatted_text'; anchor: WireDocxAnchor; offset: number; runs: WireDocxTextRun[]; after_objects?: number }
  | { op: 'split_paragraph'; anchor: WireDocxAnchor; offset: number }
  | { op: 'join_paragraph'; anchor: WireDocxAnchor }
  | { op: 'insert_break'; anchor: WireDocxAnchor; offset: number; kind: DocxBreakKind }
  | { op: 'format_text_range'; anchor: WireDocxAnchor; start: number; end: number; expected_text: string; format: WireDocxRunFormat }
  | { op: 'format_paragraph'; anchor: WireDocxAnchor; format: WireDocxParagraphFormat }
  | { op: 'insert_image'; after: WireDocxAnchor | null; before?: WireDocxAnchor | null; image: { bytes: number[]; format: 'png' | 'jpeg'; width_twips: number; height_twips: number; alt_text: string } }
  | { op: 'replace_image'; anchor: WireDocxAnchor; image: { bytes: number[]; format: 'png' | 'jpeg'; width_twips: number; height_twips: number; alt_text: string }; placement_index?: number | null }
  | { op: 'set_image_properties'; anchor: WireDocxAnchor; placement_index: number; size_twips?: WireDocxImageSizeTwips | null; alt_text?: string | null; offset_twips?: { horizontal_twips: number; vertical_twips: number } | null }
  | { op: 'insert_hyperlink'; anchor: WireDocxAnchor; start: number; end: number; expected_text: string; url: string }
  | { op: 'insert_note'; kind: DocxNoteKind; anchor: WireDocxAnchor; offset: number; text: string }
  | { op: 'insert_field'; anchor: WireDocxAnchor; offset: number; field: WireDocxFieldSpec }
  | { op: 'set_header_footer'; kind: DocxHeaderFooterKind; text: string; page_number: boolean; alignment: DocxAlignment | null; variant?: DocxHeaderFooterVariant; section?: number | null; lines?: string[]; page_count?: boolean }
  | { op: 'set_header_footer_image'; kind: DocxHeaderFooterKind; variant?: DocxHeaderFooterVariant; section?: number | null; image: { bytes: number[]; format: 'png' | 'jpeg'; width_twips: number; height_twips: number; alt_text: string } }
  | { op: 'set_header_footer_options'; section?: number | null; different_first_page?: boolean | null; different_odd_even?: boolean | null }
  | { op: 'set_page_setup'; setup: WireDocxPageSetup; section?: number | null }
  | { op: 'reply_comment'; parent_id: string; text: string }
  | { op: 'set_comment_resolved'; comment_id: string; resolved: boolean }
  | { op: 'set_paragraph_text'; anchor: WireDocxAnchor; text: string }
  | { op: 'insert_paragraph'; after: WireDocxAnchor | null; text: string; style?: string | null }
  | { op: 'delete_paragraph'; anchor: WireDocxAnchor }
  | { op: 'insert_table'; after: WireDocxAnchor | null; table: { rows: string[][]; header_rows: number; column_widths_twips: number[] | null } }
  | { op: 'edit_table'; anchor: WireDocxAnchor; action: WireDocxTableAction }
  | { op: 'add_comment'; anchor: WireDocxAnchor; text: string }
  | { op: 'delete_comment'; comment_id: string }
  | { op: 'accept_changes'; scope: WireDocxAnchor | null; by_author: string | null }
  | { op: 'reject_changes'; scope: WireDocxAnchor | null; by_author: string | null };

export type WireDocxTableAction =
  | { kind: 'insert_rows'; position: DocxRowPosition; count: number }
  | { kind: 'delete_rows'; count: number }
  | { kind: 'delete_table' }
  | { kind: 'set_header_rows'; count: number }
  | { kind: 'set_column_widths'; widths_twips: number[] }
  | { kind: 'insert_column'; position: DocxColumnPosition }
  | { kind: 'delete_column' }
  | { kind: 'merge_cells'; rows: number; columns: number }
  | { kind: 'split_cell' };

export interface WireDocxTransaction {
  base_revision: WireDocxRevision | null;
  track_changes: boolean;
  author: string | null;
  date?: string | null;
  edits: WireDocxOperation[];
}

export interface WireDocxOperationOutcome {
  op: string;
  part: string;
  anchor: WireDocxAnchor | null;
  tracked: boolean;
  warnings: string[];
  verified: boolean;
  detail: string;
  changes?: Record<string, unknown> | null;
  replacements?: DocxReplacements | null;
}

export interface WireDocxPreservationReport {
  parts_patched: string[];
  parts_added: string[];
  parts_removed: string[];
  parts_copied: number;
  untouched_parts_byte_identical: boolean;
  mismatched_parts: string[];
}

export interface WireDocxVerification {
  reopened: boolean;
  structure: Record<string, number | boolean>;
  checks_run: number;
  checks_failed: string[];
  passed: boolean;
}

export interface WireDocxEditReceipt {
  base_revision: WireDocxRevision;
  output_revision: WireDocxRevision;
  base_revision_guarded: boolean;
  steps: WireDocxOperationOutcome[];
  preservation: WireDocxPreservationReport;
  verification: WireDocxVerification;
}

export interface WireDocxPageSetup {
  orientation?: DocxOrientation;
  size?: { width_twips: number; height_twips: number };
  margins?: { top_twips: number; right_twips: number; bottom_twips: number; left_twips: number };
}

/** The reader names an image FILE; the host reads it. */
export interface GlassDocxInsertImageRequest {
  path: string;
  base_revision: WireDocxRevision;
  after: WireDocxAnchor | null;
  /** In place of `after`: the picture goes above this paragraph. */
  before: WireDocxAnchor | null;
  image_path: string;
  alt_text: string;
  /** As asked: tracked, the picture's paragraph and run are insertions. */
  track_changes: boolean;
  save?: DocxSaveMode;
}

/** Change the picture in `anchor`'s paragraph for an image FILE; the host
 *  sizes it from that picture as the file on disk holds it now. */
export interface GlassDocxReplaceImageRequest {
  path: string;
  base_revision: WireDocxRevision;
  anchor: WireDocxAnchor;
  /** The picture's `image_placements` index at `base_revision`; the host
   *  refuses one that names no picture in `anchor`'s paragraph on disk. */
  placement_index: number;
  image_path: string;
  alt_text: string;
  /** As asked: tracked, the old picture's run is deleted and the new one
   *  inserted; the core refuses a run holding more than the picture. */
  track_changes: boolean;
  save?: DocxSaveMode;
}

/** A logo FILE at the top of one header or footer slot; the host reads it
 *  and scales it to a header's height. The slot's text stays. */
export interface GlassDocxSetHeaderFooterImageRequest {
  path: string;
  base_revision: WireDocxRevision;
  kind: DocxHeaderFooterKind;
  variant: DocxHeaderFooterVariant;
  /** Zero-based at `base_revision`; `null` is the first section. */
  section: number | null;
  image_path: string;
  alt_text: string;
  /** As asked: the core saves it untracked and its receipt says so. */
  track_changes: boolean;
  save?: DocxSaveMode;
}

/** `working_version`: the first edit forks the next `_vNN`; later edits to
 *  that fork are saved into it. The host decides which — it only overwrites
 *  a file it forked itself. */
export type DocxSaveMode = 'new_version' | 'working_version';

/** Write the working version's bytes before its latest save back. The file
 *  must still be `expected_revision`. `before` (a save's id,
 *  `DocxReaderHistory.save`) goes back to the save before THAT one,
 *  skipping every save after it. An id, not a hash: a later save can
 *  repeat the drawn save's bytes exactly. */
export interface GlassDocxUndoRequest {
  path: string;
  expected_revision: WireDocxFileRevision;
  before?: number | null;
}

export interface GlassDocxRedoRequest {
  path: string;
  expected_revision: WireDocxFileRevision;
}

export interface GlassDocxHistoryResponse {
  output_path: string;
  revision: WireDocxFileRevision;
  from_revision: WireDocxRevision;
  to_revision: WireDocxRevision;
  history: WireDocxReaderHistory;
}

/** An undo or redo written into the working version: an earlier save's
 *  bytes, exactly. The wire revisions are what the ledger row records. */
export interface DocxHistoryResult {
  outputPath: string;
  revision: DocxFileRevision;
  history: DocxReaderHistory;
  wire: { from_revision: WireDocxRevision; to_revision: WireDocxRevision };
}

export interface GlassDocxApplyRequest {
  path: string;
  transaction: WireDocxTransaction;
  save?: DocxSaveMode;
}

export interface GlassDocxApplyResponse {
  output_path: string | null;
  saved_in_place: boolean;
  revision: WireDocxFileRevision | null;
  transaction: WireDocxTransaction;
  receipt: WireDocxEditReceipt;
}

export interface WireDocxChange {
  kind: DocxChangeKind;
  author: string | null;
  date: string | null;
}

/** `DocxRunFormat` as the core spells it: the value fields are snake_case. */
export interface WireDocxRunFormat {
  bold?: boolean;
  italic?: boolean;
  underline?: boolean;
  strike?: boolean;
  font_family?: string;
  font_size_half_points?: number;
  color?: string;
  highlight?: DocxHighlight;
  vertical_align?: DocxVerticalAlign;
}

/** `DocxTextRun` as the core spells it. */
export interface WireDocxTextRun {
  text: string;
  format: WireDocxRunFormat;
}

/** `DocxIndent`, `DocxSpacing` and `DocxLineSpacing` as the core spells them. */
export interface WireDocxIndent {
  left_twips?: number;
  right_twips?: number;
  first_line_twips?: number;
}

export type WireDocxLineSpacing =
  | { kind: 'multiple'; lines_x100: number }
  | { kind: 'exact'; twips: number }
  | { kind: 'at_least'; twips: number };

export interface WireDocxSpacing {
  before_twips?: number;
  after_twips?: number;
  line?: WireDocxLineSpacing;
}

/** `DocxParagraphFormat` as the core spells it. */
export interface WireDocxParagraphFormat {
  style?: string;
  alignment?: DocxAlignment;
  list?: DocxListKind;
  list_level?: number;
  indent?: WireDocxIndent;
  spacing?: WireDocxSpacing;
  keep_with_next?: boolean;
  keep_lines?: boolean;
  page_break_before?: boolean;
}

/** `DocxParagraphLayout`: the core leaves out every value the paragraph
 *  does not set, and the whole layout when it sets none. */
export interface WireDocxParagraphLayout {
  indent?: WireDocxIndent;
  spacing?: WireDocxSpacing;
  keep_with_next?: boolean;
  keep_lines?: boolean;
  page_break_before?: boolean;
}

export interface WireDocxRun {
  index: number;
  text: string;
  bold: boolean;
  italic: boolean;
  underline: boolean;
  strike: boolean;
  font_family?: string | null;
  font_size_half_points?: number | null;
  color?: string | null;
  highlight?: DocxHighlight | null;
  vertical_align?: DocxVerticalAlign | null;
  change: WireDocxChange | null;
  hyperlink?: string | null;
}

export interface WireDocxAnchor {
  kind: 'docx';
  text_version?: number | null;
  revision?: string | null;
  part: string;
  paragraph_id?: string | null;
  run_start?: number | null;
  run_end?: number | null;
  bookmark?: string | null;
  text?: string | null;
}

export interface WireDocxFileRevision {
  byte_size: number;
  modified_millis: number;
  content_hash: string;
}

export interface WireDocxOpenResponse {
  path: string;
  title?: string | null;
  format: DocxFormat;
  capabilities: Record<string, boolean>;
  limits: Record<string, number>;
  structure: Record<string, number | boolean>;
  paragraphs: Array<{
    anchor: WireDocxAnchor;
    ordinal: number;
    part_kind: DocxPartKind;
    text: string;
    style_id?: string | null;
    numbering_id?: string | null;
    numbering_level?: number | null;
    list_label?: DocxListLabel | null;
    alignment?: DocxAlignment | null;
    layout?: WireDocxParagraphLayout | null;
    runs: WireDocxRun[];
    mark_change: WireDocxChange | null;
    bookmarks: string[];
    comment_ids: string[];
    explicit_page_breaks: number;
    in_table: boolean;
    table_ordinal?: number | null;
    parent_paragraph_id?: string | null;
    alternate?: { branch: DocxAlternateBranch; twin_ordinal: number | null } | null;
  }>;
  tables: Array<{
    ordinal: number;
    part: string;
    row_count: number;
    cell_count: number;
    paragraph_ordinals: number[];
    rows: Array<{
      ordinal: number;
      cells: Array<{
        ordinal: number;
        text: string;
        paragraph_ordinals: number[];
        column_span: number;
        vertical_merge?: DocxVerticalMerge | null;
      }>;
    }>;
    header_rows: number;
    column_widths_twips: number[];
  }>;
  images: Array<{
    part: string;
    content_type: string;
    byte_size: number;
    content_hash: string;
  }>;
  links: Array<{
    anchor: WireDocxAnchor;
    run_index: number;
    target: string;
    kind: DocxLinkKind;
  }>;
  comments: Array<{
    id: string; author?: string | null; date?: string | null; text: string;
    parent_id?: string | null; paragraph_id?: string | null; durable_id?: string | null;
    date_utc?: string | null; done?: boolean; paragraphs?: WireDocxOpenResponse['paragraphs'];
  }>;
  comment_thread_warning?: string | null;
  tracked_changes?: WireDocxTrackedChange[];
  review_warnings?: string[];
  paragraph_styles?: { id: string; name: string; quick: boolean }[];
  fonts?: string[];
  limitations: { code: DocxLimitationCode; detail: string }[];
  limitations_complete: boolean;
  image_placements: WireDocxImagePlacement[] | null;
  sections: WireDocxSection[] | null;
  history: WireDocxReaderHistory;
  revision: WireDocxFileRevision;
  reader_compatibility: {
    renderer: string;
    pagination: 'source_declared_breaks';
    fidelity_warnings: string[];
  };
  preferred_external_app?: string | null;
}

export interface WireDocxImagePlacement {
  placement_index: number;
  anchor: WireDocxAnchor;
  paragraph_image_only: boolean;
  paragraph_ordinal: number;
  part_kind: DocxPartKind;
  in_table: boolean;
  parent_paragraph_id: string | null;
  kind: DocxImagePlacementKind;
  relationship_id: string | null;
  media: WireDocxOpenResponse['images'][number] | null;
  external_target: string | null;
  alt_text: string | null;
  geometry: {
    width_emu: string | null;
    height_emu: string | null;
    status: DocxImageGeometryStatus;
    edit_size_twips: WireDocxImageSizeTwips | null;
    rounded_to_whole_twips: boolean;
    fits_insert_image_size_limits: boolean;
  };
  position: { horizontal: WireDocxImageAxisPosition; vertical: WireDocxImageAxisPosition } | null;
  warnings: string[];
}

export interface WireDocxHeaderFooterRef {
  variant: DocxHeaderFooterVariant;
  shown: boolean;
  part: string | null;
  inherited_from: number | null;
  replaceable: boolean;
  text: string;
}

export interface WireDocxSection {
  ordinal: number;
  first_paragraph_ordinal: number | null;
  last_paragraph_ordinal: number | null;
  start: DocxSectionStart;
  page: WireDocxPageSetup;
  title_page: boolean;
  headers: WireDocxHeaderFooterRef[];
  footers: WireDocxHeaderFooterRef[];
}

export interface WireDocxImageSizeTwips {
  width_twips: number;
  height_twips: number;
}

export interface WireDocxImageAxisPosition {
  relative_from: string | null;
  offset_twips: number | null;
  align: string | null;
}

export interface WireDocxSearchHit {
  anchor: WireDocxAnchor;
  excerpt: string;
  paragraph_ordinal: number;
}

export interface WireDocxResolvedAnchor {
  anchor: WireDocxAnchor;
  paragraph: WireDocxOpenResponse['paragraphs'][number];
  label: string;
}
