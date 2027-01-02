export interface SpreadsheetExportCell {
  value?: string | number | null;
  formula?: string | null;
  numberFormat?: 'number' | 'percent' | string | null;
  comment?: string | null;
  provenanceLabel?: string | null;
}

export interface SpreadsheetExportRow {
  label: string;
  cells: SpreadsheetExportCell[];
}

export interface ArtifactModeExportRequest {
  /** Slides decks save through GlassSlides transactions; the host refuses a
   *  slides export. */
  kind: 'spreadsheet' | 'word';
  title: string;
  format: 'xlsx' | 'docx' | 'pdf' | 'google_sheets' | string;
  exportId?: string | null;
  modelId?: string | null;
  snapshotId?: string | null;
  sourcePath?: string | null;
  /** Active worksheet for single-sheet formats such as CSV. */
  sheetName?: string | null;
  bodyText?: string | null;
  columns?: string[];
  rows?: SpreadsheetExportRow[];
  /**
   * The user's "Export anyway" to a `rebuildConsent` answer. Honoured only
   * with the same exportId: the destination is the one the refusal named.
   */
  confirmRebuild?: boolean;
  /**
   * Save: write to `sourcePath` without asking where, when the model came
   * from that workbook file or wrote it. Otherwise the host asks.
   */
  saveInPlace?: boolean;
}

export interface ArtifactModeExportCancelRequest {
  exportId: string;
}

export interface ArtifactModeExportProgressEvent {
  exportId: string;
  status: 'running' | 'completed' | 'cancelled' | 'failed';
  stage:
    | 'opening'
    | 'exporting'
    | 'committing'
    | 'completed'
    | 'cancelled'
    | 'failed';
  message: string;
  processedItems?: number | null;
  totalItems?: number | null;
  canCancel: boolean;
}

/**
 * What a rebuilt workbook would lose, sent INSTEAD of writing it. Mirrors
 * the Rust `RebuildConsent` (contract_locks.rs reads both sides).
 */
export interface RebuildConsent {
  /** Plain names: "2 charts", "pivot table data", "macros (VBA)". */
  lostFeatures: string[];
  /** The retained package parts behind `lostFeatures`. */
  droppedParts: string[];
  overwritesOriginal: boolean;
  /** Why the workbook has to be rebuilt instead of patched. */
  reason: string;
}

/**
 * `status` is 'exported', 'cancelled' (user dismissed the native save
 * dialog — not an error), 'needs_consent' (nothing written; see
 * `rebuildConsent`), or a passthrough status for google_sheets.
 */
export interface ArtifactModeExportResponse {
  status: string;
  path?: string | null;
  format: string;
  message: string;
  rebuildConsent?: RebuildConsent | null;
}

export interface ArtifactModeImportRequest {
  kind: 'spreadsheet' | 'word' | 'slides';
  path: string;
  modelId?: string | null;
  importId?: string | null;
}

export interface ArtifactModeImportCancelRequest {
  importId: string;
}

export interface ArtifactModeImportProgressEvent {
  importId: string;
  path: string;
  status: 'running' | 'completed' | 'cancelled' | 'failed';
  stage:
    | 'opening'
    | 'workbook-metadata'
    | 'sheet-values'
    | 'materializing'
    | 'calculating'
    | 'projecting'
    | 'completed'
    | 'cancelled'
    | 'failed';
  message: string;
  processedItems?: number | null;
  totalItems?: number | null;
  canCancel: boolean;
}

export interface ArtifactModeCreateRequest {
  kind: 'spreadsheet' | 'word' | 'slides' | 'docx' | 'pdf';
  projectId?: string | null;
  title?: string | null;
}

export interface ImportedSpreadsheetSheet {
  name: string;
  rows: string[][];
  formulas?: Record<string, string>;
  startRow?: number;
  startColumn?: number;
  frozenRows?: number;
  frozenColumns?: number;
}

export interface ImportedSpreadsheetNamedRange {
  name: string;
  rangeRef: string;
  sheetName: string;
  scopeSheetName?: string | null;
  hidden: boolean;
}

export interface ImportedSpreadsheetModel {
  modelId?: string | null;
  snapshotId?: string | null;
  duckdbPath?: string | null;
  sheets: ImportedSpreadsheetSheet[];
  namedRanges?: ImportedSpreadsheetNamedRange[];
  truncated?: boolean;
}

export interface ImportedDocumentModel {
  paragraphs: string[];
  pageCount?: number | null;
}

export interface ImportedSlideModel {
  number: number;
  title: string;
  body: string;
}

export interface ImportedSlidesModel {
  slides: ImportedSlideModel[];
}

export interface ArtifactModeImportResponse {
  kind: 'spreadsheet' | 'word' | 'slides';
  path: string;
  title: string;
  format: string;
  /** Original XLS path when import created and opened an XLSX copy. */
  convertedFrom?: string | null;
  summary: string;
  textPreview: string;
  spreadsheet?: ImportedSpreadsheetModel | null;
  document?: ImportedDocumentModel | null;
  slides?: ImportedSlidesModel | null;
}

export interface ArtifactSourceReference {
  provenanceState: 'exact_source' | 'provider_derived' | 'user_entered' | 'unknown' | string;
  connectorId?: string | null;
  sourceType?: string | null;
  externalId?: string | null;
  sourceVersionHash?: string | null;
  title: string;
  uri?: string | null;
  anchorKind?: string | null;
  page?: number | null;
  table?: string | null;
  row?: string | null;
  column?: string | null;
  xbrlFactId?: string | null;
  excerpt?: string | null;
  retrievedAt?: string | null;
}

export interface ArtifactModeResolveSourceRequest {
  source: ArtifactSourceReference;
}

export interface ArtifactModeResolveSourceResponse {
  provenanceState: string;
  canOpen: boolean;
  label: string;
  uri?: string | null;
  message: string;
  anchorSummary?: string | null;
}

export interface ArtifactModeOpenSourceRequest {
  source: ArtifactSourceReference;
}

export interface ArtifactModeOpenSourceResponse {
  status: string;
  message: string;
  openUri?: string | null;
  viewerPath?: string | null;
}

export interface WorkbenchCloseRequest {
  returnToWorkbench: boolean;
  tabIndex?: number;
  group?: { tabIds: string[]; activeTabId: string };
}

export interface WorkbenchListSessionsRequest {
  projectId?: string | null;
  kind?: 'spreadsheet' | 'word' | 'slides' | string | null;
}

export interface WorkbenchUpsertSessionRequest {
  session: unknown;
  eventType?: string | null;
  actor?: 'user' | 'agent' | 'system' | string | null;
  payload?: Record<string, unknown> | null;
}

export interface WorkbenchDeleteSessionRequest {
  sessionId: string;
}

export interface WorkbenchAppendCommandRequest {
  sessionId: string;
  body: string;
  anchor?: Record<string, unknown> | null;
}

export interface ArtifactVersionRecord {
  id: string;
  projectId?: string | null;
  sessionId?: string | null;
  taskId?: string | null;
  surface: 'workroom' | string;
  artifactType: string;
  versionType: 'draft' | 'checkpoint' | 'final' | 'manual' | 'auto' | string;
  title: string;
  path: string;
  sourcePath?: string | null;
  versionNumber?: number | null;
  fileSize?: number | null;
  contentHash?: string | null;
  previewText?: string | null;
  thumbnailPath?: string | null;
  metadataJson: string;
  createdAt: number;
}

/** `commands::spreadsheet_preview`: the top-left cells of a workbook's
 *  selected sheet, formatted as the Workbench grid shows them. */
export interface WorkbenchSpreadsheetPreview {
  sheetName: string;
  sheetNames: string[];
  truncated: boolean;
  /** One-based sheet row and column of `rows[0][0]`. */
  startRow: number;
  startColumn: number;
  rows: string[][];
}

export interface ArtifactVersionListRequest {
  projectId?: string | null;
  sessionId?: string | null;
  taskId?: string | null;
  path?: string | null;
  limit?: number | null;
}
