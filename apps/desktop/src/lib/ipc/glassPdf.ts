import type {
  PdfAccessPermissions,
  PdfCapabilities,
  PdfEditReceipt,
  PdfLimits,
  PdfPageDescriptor,
  PdfTransaction,
} from '@glasswork/glasspdf/types';
import type {
  WireFormFieldInfo,
  WirePdfAccessPermissions,
  WirePdfAnchor,
  WirePdfAnnotationInfo,
  WirePdfCapabilities,
  WirePdfEditReceipt,
  WirePdfLimits,
  WirePdfPageDescriptor,
  WirePdfTransaction,
} from '@glasswork/glasspdf/wire';

// The core's public types, re-exported where the reader has always found
// them. Their wire shapes and mappers live in `@glasswork/glasspdf/wire`.
export type {
  AnnotationOp,
  OverlayOp,
  PdfAccessPermissions,
  PdfAnchor,
  PdfAnnotationInfo,
  PdfAnnotationKind,
  PdfCapabilities,
  PdfEditReceipt,
  PdfFormFieldInfo,
  PdfLimits,
  PdfLink,
  PdfLinkTarget,
  PdfOperation,
  PdfPageContent,
  PdfPageDescriptor,
  PdfResolvedAnchor,
  PdfRevision,
  PdfSearchHit,
  PdfTextSpan,
  PdfTransaction,
  PdfVerificationSummary,
} from '@glasswork/glasspdf/types';

export type PdfFormat = 'pdf';

/** A file's revision: the core's content hash plus the modified time the
 *  host polls for changes. */
export interface PdfFileRevision {
  byteSize: number;
  modifiedMillis: number;
  contentHash: string;
}

/** What GlassWork, not the core, can do with the document. */
export interface PdfHostCapabilities {
  /** A verified edit saves as a new `_vNN` version (or a working version):
   *  exactly when the core's `capabilities.edits` allows the edit mode. */
  versionedSaving: boolean;
}

export interface PdfDescriptor {
  path: string;
  title: string;
  format: PdfFormat;
  capabilities: PdfCapabilities;
  hostCapabilities: PdfHostCapabilities;
  /** `null` when the host cannot read the permissions (an AES-256 R5/R6
   *  handler); every write then refuses. */
  permissions: PdfAccessPermissions | null;
  limits: PdfLimits;
  revision: PdfFileRevision;
  pages: PdfPageDescriptor[];
}

/** Format of the bytes `glass_pdf_render_page` returns. A Rust test
 *  (`page_image_bytes_are_png`) pins the encoder to this. */
export const PDF_PAGE_IMAGE_MEDIA_TYPE = 'image/png';

export type PdfFileStatusKind = 'unchanged' | 'changed' | 'missing';

export interface PdfFileStatus {
  status: PdfFileStatusKind;
  currentRevision: PdfFileRevision | null;
}

export interface GlassPdfOpenResponse extends PdfDescriptor {
  /** Names exactly this revision of the file in the host's handle registry.
   *  Every page, content, search and anchor call carries it instead of a
   *  path; `glass_pdf_close` releases it. */
  pdfId: string;
  preferredExternalApp: string | null;
  /** What undo and redo can reach from exactly this revision. */
  history: PdfEditHistory;
}

/** Why undo reaches no further back than it does (commands/glass_pdf.rs
 *  `PdfHistoryLimit`): older steps were let go to stay within the memory
 *  limit, or no history is kept for a password-protected or large PDF. */
export type PdfHistoryLimit = 'released' | 'password_protected' | 'too_large';

/** A working version's in-memory undo history, as the reader opened it.
 *  History starts with a working version's first edit and does not survive
 *  a restart. */
export interface PdfEditHistory {
  canUndo: boolean;
  canRedo: boolean;
  limit: PdfHistoryLimit | null;
}

/** An undo or redo: the working version, rewritten in place. */
export interface GlassPdfHistoryResponse {
  outputPath: string;
  revision: PdfFileRevision;
}

export type PdfHandleErrorKind =
  | 'unknown_handle'
  | 'changed'
  | 'missing'
  | 'password_required'
  | 'password_incorrect'
  | 'password_released'
  | 'failed';

/** How every handle command rejects (`pdf_handles::PdfHandleError`). Only
 *  `failed` carries a message; the other kinds name a recovery. The three
 *  password kinds ask the reader's user for the document's password:
 *  `glass_pdf_open` answers `password_required` or `password_incorrect`,
 *  and any later call `password_released` once the host no longer holds a
 *  document it opened with one (it keeps no password to reopen it). */
export interface PdfHandleError {
  kind: PdfHandleErrorKind;
  message?: string;
}

export type PdfExternalApp = 'preferred' | 'default';

export type PdfSaveMode = 'new_version' | 'working_version';

export interface GlassPdfApplyEditsResponse {
  /** Null when verification failed — nothing was written. */
  outputPath: string | null;
  savedInPlace: boolean;
  revision: PdfFileRevision | null;
  /** The transaction as applied, actor-stamped. */
  transaction: PdfTransaction & { actor: string };
  receipt: PdfEditReceipt;
  actor: string;
  /** The same transaction and receipt exactly as the command returned them
   *  (snake_case): what a ledger row must hold, because the core's
   *  `PdfTransaction` refuses unknown fields and cannot replay the
   *  camelCase objects above. */
  wire: PdfAppliedWireRecord;
}

export interface PdfAppliedWireRecord {
  transaction: WirePdfTransaction;
  receipt: WirePdfEditReceipt;
}

// ---------------------------------------------------------------------------
// Host IPC wire: snake_case, field for field and in the order the Rust
// structs in commands/glass_pdf.rs and glass_pdf/mod.rs declare them
// (contract lock `pdf_wire_fields_agree_across_the_boundary`).
// ---------------------------------------------------------------------------

export interface WirePdfFileRevision {
  byte_size: number;
  modified_millis: number;
  content_hash: string;
}

export interface WirePdfHostCapabilities {
  versioned_saving: boolean;
}

export interface WirePdfDescriptor {
  path: string;
  title: string;
  format: PdfFormat;
  capabilities: WirePdfCapabilities;
  host_capabilities: WirePdfHostCapabilities;
  permissions: WirePdfAccessPermissions | null;
  limits: WirePdfLimits;
  revision: WirePdfFileRevision;
  pages: WirePdfPageDescriptor[];
}

export interface WirePdfFileStatus {
  status: PdfFileStatusKind;
  current_revision: WirePdfFileRevision | null;
}

export interface WireGlassPdfOpenRequest {
  path: string;
  /** The user's answer to the reader's password prompt, sent only after an
   *  open answered `password_required`. Never stored: not in state, storage
   *  or a URL. */
  password?: string;
}

/** `GlassPdfOpenResponse`: `pdf_id`, the flattened descriptor, then
 *  `preferred_external_app` and `history`. */
export interface WireGlassPdfOpenResponse extends WirePdfDescriptor {
  pdf_id: string;
  preferred_external_app: string | null;
  history: WirePdfEditHistory;
}

export interface WirePdfEditHistory {
  can_undo: boolean;
  can_redo: boolean;
  limit: PdfHistoryLimit | null;
}

export interface WireGlassPdfRenderPageRequest {
  pdf_id: string;
  page_number: number;
  target_width_px: number;
}

export interface WireGlassPdfPageContentRequest {
  pdf_id: string;
  page_number: number;
}

export interface WireGlassPdfSearchRequest {
  pdf_id: string;
  query: string;
  max_results?: number;
}

export interface WireGlassPdfFileStatusRequest {
  path: string;
  expected_revision: WirePdfFileRevision;
}

export interface WireGlassPdfResolveAnchorRequest {
  pdf_id: string;
  anchor: WirePdfAnchor;
}

export interface WireGlassPdfCloseRequest {
  pdf_id: string;
}

export interface WireGlassPdfOpenExternalRequest {
  path: string;
  app: PdfExternalApp;
}

export interface WireGlassPdfOpenExternalResponse {
  app: PdfExternalApp;
}

export interface WireGlassPdfApplyEditsRequest {
  /** From the `glass_pdf_open` response. */
  pdf_id: string;
  transaction: WirePdfTransaction;
  actor?: string;
  /** Defaults to 'new_version'. */
  save?: PdfSaveMode;
}

export interface WireGlassPdfApplyEditsResponse {
  output_path: string | null;
  saved_in_place: boolean;
  revision: WirePdfFileRevision | null;
  transaction: WirePdfTransaction;
  receipt: WirePdfEditReceipt;
  actor: string;
}

export interface WireGlassPdfFormFieldsRequest {
  pdf_id: string;
}

export type WireGlassPdfFormFieldsResponse = WireFormFieldInfo[];

export interface WireGlassPdfAnnotationsRequest {
  pdf_id: string;
}

export type WireGlassPdfAnnotationsResponse = WirePdfAnnotationInfo[];

export interface WireGlassPdfHistoryRequest {
  pdf_id: string;
}

export interface WireGlassPdfHistoryResponse {
  output_path: string;
  revision: WirePdfFileRevision;
}
