/** Both fields come from one consistent read; never combine different reads. */
export interface SpreadsheetRevision { snapshotId: string; ledgerSeq: number }

export interface SpreadsheetGridFetchRangeRequest {
  modelId: string;
  sheetIndex: number;
  rowStart: number;
  rowEnd: number;
  colStart: number;
  colEnd: number;
}

/** Border style vocabulary shared by ops (`border.style`) and wire state (`bd.*.s`). */
export type SpreadsheetBorderStyle = 'thin' | 'medium' | 'thick' | 'double';

export type SpreadsheetHorizontalAlign = 'left' | 'center' | 'right';

export type SpreadsheetVerticalAlign = 'top' | 'middle' | 'bottom';

/**
 * Excel-compatible number-format code. GlassSheet stores this string
 * verbatim across cells, chart axes, labels, import, and export; presentation
 * adapters interpret it without changing the underlying typed value.
 */
export type SpreadsheetNumberFormatCode = string;

export type SpreadsheetNumberFormatDirective =
  | 'general'
  | { code: SpreadsheetNumberFormatCode };

/** One explicit border edge: `s` style, `c` "#RRGGBB". */
export interface SpreadsheetCellBorderEdge {
  s: SpreadsheetBorderStyle;
  c: string;
}

/**
 * Per-edge border state (`t`/`b`/`l`/`r` = top/bottom/left/right). An
 * absent edge carries no explicit border — the sheet hairline renders.
 */
export interface SpreadsheetCellBorders {
  t?: SpreadsheetCellBorderEdge;
  b?: SpreadsheetCellBorderEdge;
  l?: SpreadsheetCellBorderEdge;
  r?: SpreadsheetCellBorderEdge;
}

/** Cell alignment state; each axis is present only when explicitly set. */
export interface SpreadsheetCellAlign {
  h?: SpreadsheetHorizontalAlign;
  v?: SpreadsheetVerticalAlign;
}

/**
 * Cell display styles set through `set_cell_styles` ops (Track D):
 * `fc` font color ("#RRGGBB"), `b` bold, `i` italic, `u` underline,
 * `bg` fill color ("#RRGGBB"),
 * `bd` per-edge borders, `al` alignment.
 * Projection/export state only — never engine state. Each field is present
 * only when set; an absent `st` means the cell carries no styles.
 */
export interface SpreadsheetCellStyle {
  fc?: string;
  b?: boolean;
  i?: boolean;
  u?: boolean;
  bg?: string;
  bd?: SpreadsheetCellBorders;
  al?: SpreadsheetCellAlign;
}

export interface SpreadsheetGridCell {
  r: number;
  c: number;
  v: string;
  f?: string;
  /** Number-format code (e.g. "0%"). `v` is already engine-formatted. */
  nf?: SpreadsheetNumberFormatCode;
  /**
   * Value type discriminant: "n" number, "b" bool, "e" error, "s" text.
   * Derived from the stored typed value, so quote-prefixed text that
   * displays like a number ("'10%") is still "s". Omitted when the type
   * is unknown (legacy formula rows without a typed value).
   */
  t?: 'n' | 'b' | 'e' | 's';
  /** Cell styles; present only when at least one style is set. */
  st?: SpreadsheetCellStyle;
  /** Exact source attached to this cell through an attach_source ledger op. */
  src?: SpreadsheetGridCellSource;
  /**
   * User-input form of the STORED value ("5.3" when the display rounds to
   * "5"). The formula bar and edit drafts read this; `v` stays the
   * rendered display.
   */
  raw?: string;
}

export interface SpreadsheetGridCellSource {
  id: string;
  title: string;
  retrievedAt: string;
  uri?: string;
  sourceType?: string;
  anchor?: unknown;
  excerpt?: string;
}

export type SpreadsheetGridEdgeDirection = 'up' | 'down' | 'left' | 'right';

export interface SpreadsheetGridDataEdgeRequest {
  modelId: string;
  sheetIndex: number;
  row: number;
  col: number;
  direction: SpreadsheetGridEdgeDirection;
}

export interface SpreadsheetGridEdgeTarget {
  row: number;
  col: number;
  /**
   * False when no occupied cell exists in the direction; the grid should
   * jump to its own virtual edge (down/right) or the returned line start
   * (up/left).
   */
  foundData: boolean;
}

/** One custom column width: `c` 1-based column, `w` engine pixels. */
export interface SpreadsheetGridColWidth {
  c: number;
  w: number;
}

/** One custom row height: `r` 1-based row, `h` engine pixels. */
export interface SpreadsheetGridRowHeight {
  r: number;
  h: number;
}

/** Rows and columns one sheet keeps in view while it scrolls. */
export interface SpreadsheetSheetFreezePanes {
  sheetName: string;
  rows: number;
  columns: number;
}

export interface SpreadsheetGridRange {
  ledgerSeq?: number;
  snapshotId?: string | null;
  modelId: string;
  sheetIndex: number;
  sheetName: string;
  /** Canonical live workbook structure, returned on every viewport fetch. */
  sheetNames: string[];
  sheetTabColors: Array<{ sheetName: string; color: string | null }>;
  sheetFreezePanes: SpreadsheetSheetFreezePanes[];
  totalRows: number;
  totalCols: number;
  rowStart: number;
  rowEnd: number;
  colStart: number;
  colEnd: number;
  cells: SpreadsheetGridCell[];
  /**
   * The sheet's COMPLETE custom-width list (not windowed) — each response
   * fully replaces the cached widths for the sheet. Columns without an
   * entry render at the grid default.
   */
  colWidths: SpreadsheetGridColWidth[];
  /**
   * The sheet's COMPLETE custom-height list, same contract as `colWidths`:
   * each response fully replaces the cached heights for the sheet. Rows
   * without an entry render at the grid default.
   */
  rowHeights: SpreadsheetGridRowHeight[];
}

/**
 * One cell edit inside a `set_cells` operation. Field names are snake_case:
 * operations serialize with the Rust ledger field names verbatim.
 * `formula` wins when both are set; both omitted clears the cell.
 */
export interface SpreadsheetCellEdit {
  cell_ref: string;
  value?: string | number | boolean | null;
  formula?: string | null;
  /**
   * Number format to apply after the value/formula lands (Rust
   * SpreadsheetNumberFormat, externally tagged): 'general' resets to the
   * default rendering, { code } applies a format code. Omitted leaves the
   * engine-assigned format alone. Inverse ledger ops always record one so
   * undo restores formats.
   */
  number_format?: SpreadsheetNumberFormatDirective | null;
}

/**
 * One entry of a `set_cell_styles` operation. Field names are snake_case
 * (Rust ledger names verbatim). Each entry sets ONLY the fields present;
 * a present-but-null field CLEARS that aspect to the default. Pre-images
 * capture prior style fields, so undo restores styles exactly.
 */
export interface SpreadsheetCellStyleEdit {
  cell: string;
  font_color?: string | null;
  bold?: boolean | null;
  italic?: boolean | null;
  underline?: boolean | null;
  fill_color?: string | null;
  /**
   * Border directive, three-state like the fields above: absent leaves
   * borders alone, null clears every edge, a value applies `style`/`color`
   * to the named edges — `style` is REQUIRED unless `edges` is `none` (the
   * backend's validate_border_directive rejects a missing style); only
   * `color` defaults (#000000). `all`/`outline` cover the whole cell,
   * `none` clears like null. Multiple border entries for the same cell in
   * one batch merge EDGE-WISE (an outline over a range is built from
   * per-edge entries; corner cells carry two).
   */
  border?: {
    edges: 'all' | 'outline' | 'top' | 'bottom' | 'left' | 'right' | 'none';
    style?: SpreadsheetBorderStyle;
    color?: string;
  } | null;
  /**
   * Alignment directive: absent = unchanged, null = clear both axes. On a
   * present object each axis is itself three-state (absent = unchanged,
   * null = clear that axis, value = set).
   */
  align?: {
    h?: SpreadsheetHorizontalAlign | null;
    v?: SpreadsheetVerticalAlign | null;
  } | null;
}

/**
 * Tagged spreadsheet model operation — the op-ledger vocabulary. Engine
 * operations (cell edits, structural edits, sheet management) recalculate
 * live; annotation operations (comment/assumption/source) only touch
 * metadata tables.
 */
export type SpreadsheetOperation =
  | {
      type: 'set_cell';
      sheet: string;
      cell: string;
      value?: string | number | boolean | null;
      formula?: string | null;
    }
  | { type: 'set_cells'; sheet_name: string; cells: SpreadsheetCellEdit[] }
  /** Cell styles (Track D): projection+export state only, no engine recalc. */
  | { type: 'set_cell_styles'; sheet_name: string; styles: SpreadsheetCellStyleEdit[] }
  | { type: 'fill_down'; sheet_name: string; source_ref: string; target_end_row: number }
  | { type: 'insert_rows'; sheet_name: string; row: number; count: number }
  | { type: 'delete_rows'; sheet_name: string; row: number; count: number }
  | { type: 'insert_cols'; sheet_name: string; col: number; count: number }
  | { type: 'delete_cols'; sheet_name: string; col: number; count: number }
  /** Column width in engine pixels; the engine default width resets it. */
  | { type: 'set_column_width'; sheet_name: string; col: number; width: number }
  /** Row height in engine pixels; the engine default height resets it. */
  | { type: 'set_row_height'; sheet_name: string; row: number; height: number }
  | { type: 'add_sheet'; name: string; index?: number | null }
  | { type: 'rename_sheet'; old: string; new: string }
  | { type: 'delete_sheet'; name: string }
  /** Move `name` to the final 0-based workbook position `index`. */
  | { type: 'move_sheet'; name: string; index: number }
  /** Duplicate `source` into a new sheet at the final 0-based position. */
  | { type: 'copy_sheet'; source: string; name: string; index: number }
  /** Workbook tab color; null clears it. */
  | { type: 'set_sheet_tab_color'; name: string; color: string | null }
  /** Rows and columns kept in view while scrolling; zero for both unfreezes. */
  | { type: 'set_freeze_panes'; sheet_name: string; rows: number; columns: number }
  /**
   * Chart ops (Track E). `width`/`height` are px (backend defaults 480x300);
   * `chart_id` on add_chart is accepted ONLY for inverse/replay so undo
   * restores the same id. update_chart's `spec` is a WHOLE-spec replacement
   * (no deep merge).
   */
  | {
      type: 'add_chart';
      sheet_name: string;
      anchor_cell: string;
      width?: number;
      height?: number;
      spec: SpreadsheetChartSpec;
      chart_id?: string;
    }
  | {
      type: 'update_chart';
      chart_id: string;
      sheet_name?: string;
      anchor_cell?: string;
      width?: number;
      height?: number;
      spec?: SpreadsheetChartSpec;
    }
  | { type: 'delete_chart'; chart_id: string }
  | { type: 'add_comment'; sheet: string; cell: string; body: string; author?: string | null }
  | {
      type: 'add_assumption';
      label: string;
      value?: unknown;
      rationale?: string | null;
      source_id?: string | null;
    }
  | {
      type: 'add_assertion';
      label: string;
      formula: string;
      tolerance?: number | null;
      sheet_name?: string | null;
      severity?: string | null;
      assertion_id?: string | null;
    }
  | {
      type: 'remove_assertion';
      assertion_id: string;
    }
  | {
      type: 'attach_source';
      sheet: string;
      cell: string;
      title: string;
      uri?: string | null;
      source_type?: string | null;
      anchor?: unknown;
      excerpt?: string | null;
    }
  | {
      type: 'remove_source';
      sheet: string;
      cell: string;
    }
  /** Backend-generated inverse of attach_source; never authored by the UI. */
  | {
      type: 'detach_source';
      sheet: string;
      cell: string;
      source_id: string;
      previous_source_id?: string | null;
    };

export interface SpreadsheetChangeBatch {
  sequence: number;
  actor: string;
  createdAt: string;
  operations: SpreadsheetOperation[];
  /** Indexed by authored operation, then by its cell order. Omitted for unknown history. */
  previousCellValues?: Record<number, Array<string | number | boolean | null>>;
  active: boolean;
  canRevert: boolean;
}

export interface SpreadsheetRevertBatchRequest {
  modelId: string;
  sequence: number;
}

export interface SpreadsheetApplyOperationsRequest {
  expectedLedgerSeq: number;
  expectedSnapshotId: string;
  modelId: string;
  actor: string;
  operations: SpreadsheetOperation[];
}

export interface SpreadsheetApplyResponse {
  snapshotId?: string | null;
  sequence: number;
  changedCells: number;
  /** Canonical post-apply sheet order, returned even if event delivery lags. */
  sheetNames: string[];
  /** Full post-apply sheet-tab color state. */
  sheetTabColors: Array<{ sheetName: string; color: string | null }>;
  /** Full post-apply frozen panes, one entry per sheet. */
  sheetFreezePanes: SpreadsheetSheetFreezePanes[];
}

export interface SpreadsheetTransferSheetRequest {
  expectedSourceLedgerSeq: number;
  expectedTargetLedgerSeq: number;
  expectedSourceSnapshotId: string;
  expectedTargetSnapshotId: string;
  sourceModelId: string;
  targetModelId: string;
  sourceSheetName: string;
  /** 0-based insertion position; null appends. */
  targetIndex: number | null;
  moveSource: boolean;
  actor: string;
}

export interface SpreadsheetTransferSheetResponse {
  targetSheetName: string;
  target: SpreadsheetApplyResponse;
  source: SpreadsheetApplyResponse | null;
}

export interface SpreadsheetAddSheetResponse {
  sheetName: string;
  apply: SpreadsheetApplyResponse;
}

export interface SpreadsheetSaveStateRequest {
  modelId: string;
  /** The file the document is saved to, when it has one. */
  path?: string | null;
}

export interface SpreadsheetSaveState {
  /** The workbook holds edits that its file does not. */
  unsaved: boolean;
}

export interface SpreadsheetTransferTarget {
  modelId: string;
  sessionId: string;
  title: string;
  sourcePath: string | null;
  sheetNames: string[];
}

export interface SpreadsheetUndoStateResponse {
  undo: boolean;
  redo: boolean;
  /** True when the durable model ledger contains edits after import. */
  persistedEdits: boolean;
}

// Workmate code panel (Track M v0).

export interface SpreadsheetSqlRunRequest {
  modelId: string;
  sql: string;
}

/** Read-only DuckDB query result; the panel command caps rows at 500. */
export interface SpreadsheetSqlRunResult {
  ledgerSeq?: number | null;
  snapshotId?: string | null;
  modelId: string;
  columns: string[];
  rows: unknown[][];
  rowCount: number;
  truncated: boolean;
  /** DuckDB connection/query/materialization time inside the Rust worker. */
  executionMs?: number;
}

export interface SpreadsheetScriptRunRequest {
  modelId: string;
  /** Sheet the panel is looking at; the model's first sheet when omitted. */
  sheetName?: string | null;
  code: string;
}

export interface SpreadsheetScriptRunResponse {
  /** Script stdout with the edit sentinel stripped. */
  stdout: string;
  /** Python traceback or apply failure, verbatim for the output box. */
  error?: string | null;
  editCount: number;
  applied: boolean;
  sequence?: number | null;
  changedCells: number;
}

export interface SpreadsheetUpdatedCell {
  r: number;
  c: number;
  /** Display value; empty string means the cell was cleared/removed. */
  v: string;
  f?: string;
  /** Number format after the batch, when non-General. */
  nf?: SpreadsheetNumberFormatCode;
  /** Value type ("n"/"b"/"e"/"s"), same contract as SpreadsheetGridCell.t. */
  t?: 'n' | 'b' | 'e' | 's';
  /** Cell styles, same contract as SpreadsheetGridCell.st (only when set). */
  st?: SpreadsheetCellStyle;
  /** User-input form of the stored value, same contract as SpreadsheetGridCell.raw. */
  raw?: string;
}

export interface SpreadsheetUpdatedSheet {
  sheetName: string;
  cells: SpreadsheetUpdatedCell[];
}

/**
 * Payload of the `spreadsheet_model:cells_updated` Tauri event, emitted once
 * after every apply/undo/redo batch. When `refetch` is true the batch changed
 * more than 2000 cells, `sheets` is empty, and the grid should refetch its
 * visible window via `spreadsheet_grid_fetch_range`.
 */
export interface SpreadsheetCellsUpdatedEvent {
  /** Host restore transition; ordinary delayed refetch events cannot rewind the gate. */
  revisionReset?: boolean;
  snapshotId?: string | null;
  modelId: string;
  actor: string;
  sequence: number;
  refetch: boolean;
  sheets: SpreadsheetUpdatedSheet[];
  /**
   * Canonical sheet order after the batch — the authoritative signal for
   * sheet add/rename/delete/reorder.
   */
  sheetNames: string[];
  /** Current tab colors keyed by sheet name; omitted by older app builds. */
  sheetTabColors?: Array<{ sheetName: string; color: string | null }>;
  /** Current frozen panes, one entry per sheet; omitted by older app builds. */
  sheetFreezePanes?: SpreadsheetSheetFreezePanes[];
  /**
   * Column-width delta of the batch (engine pixels; null = back to the
   * default). A bounded list that rides along even on refetch batches.
   * Optional: events from before the width milestone omit it.
   */
  columnWidths?: SpreadsheetUpdatedColumnWidth[];
  /**
   * Row-height delta of the batch, same contract as `columnWidths`.
   * Optional: events from before the height milestone omit it.
   */
  rowHeights?: SpreadsheetUpdatedRowHeight[];
  /**
   * The FULL post-batch chart list (all sheets), present whenever the batch
   * contained a chart op or a structural op remapped a chart range/anchor.
   * Absent = charts unchanged; consumers keep their current list.
   */
  charts?: SpreadsheetChartState[];
  /**
   * Declared assertions this batch broke or could not evaluate ("fail" /
   * "stale"); passing assertions stay queryable in the diagnostics
   * projection instead of riding every event. Omitted when every touched
   * assertion passed, and by older app builds.
   */
  assertions?: SpreadsheetAssertionResult[];
}

/** One failed or stale declared invariant in a batch outcome. */
export interface SpreadsheetAssertionResult {
  assertionId: string;
  label: string;
  status: 'fail' | 'stale';
  severity: string;
  sheetName?: string;
  message: string;
  expected?: unknown;
  actual?: unknown;
  /** Top-left of the assertion's first precedent range, for click-through. */
  cellRef?: string;
}

export interface SpreadsheetUpdatedColumnWidth {
  sheetName: string;
  /** 1-based column index. */
  col: number;
  width: number | null;
}

// Charts (Track E). Spec fields are snake_case: chart specs serialize with
// the Rust ledger field names verbatim, like SpreadsheetOperation.

export type SpreadsheetChartKind =
  | 'column'
  | 'column_stacked'
  | 'column_percent_stacked'
  | 'bar'
  | 'bar_stacked'
  | 'line'
  | 'area'
  | 'area_stacked'
  | 'scatter'
  | 'combo'
  | 'waterfall'
  | 'pie'
  | 'doughnut';

export interface SpreadsheetChartSeries {
  /** Legend label: a literal string or a sheet-qualified A1 ref ("Model!$B$5"). */
  name?: string;
  /** Sheet-qualified A1 range holding the series values ("Model!$B$5:$M$5"). */
  values: string;
  /** Combo charts: plot against the right-hand y2 axis. */
  secondary_axis?: boolean;
  /** Combo charts: render this series as a line over the bars. */
  line_on_combo?: boolean;
  /** "#RRGGBB"; wins over the palette for this series. */
  color?: string;
  /**
   * Per-point colors for THIS series, aligned by point index; null entries
   * keep the default (series color / palette). The fix for per-bar colors
   * on a single-series chart.
   */
  point_colors?: Array<string | null>;
  data_labels?: {
    show: boolean;
    num_format?: SpreadsheetNumberFormatCode;
    /** Zero-based point indexes when only selected values carry labels. */
    points?: number[];
  };
  /** Waterfall: how this series' values enter the running total. */
  waterfall_role?: 'base' | 'delta' | 'total';
}

export interface SpreadsheetChartAxis {
  label?: string;
  /** Spreadsheet number-format code (e.g. "$#,##0"); rendered best-effort. */
  num_format?: SpreadsheetNumberFormatCode;
  min?: number;
  max?: number;
  date_axis?: boolean;
  /** Authored Excel tick interval for date axes. */
  major_unit?: number;
  major_time_unit?: 'days' | 'months' | 'years';
  font_color?: string;
  font_bold?: boolean;
}

export type SpreadsheetSparklineKind = 'line' | 'column' | 'win_loss';

/**
 * Options that only apply when a chart is placed inside a cell. Keeping
 * these beside the shared chart spec gives UI, agent, SDK, renderer, and
 * XLSX export one durable sparkline contract.
 */
export interface SpreadsheetSparklineOptions {
  kind?: SpreadsheetSparklineKind;
  markers?: boolean;
  high_point?: boolean;
  low_point?: boolean;
  first_point?: boolean;
  last_point?: boolean;
  negative_points?: boolean;
  axis?: boolean;
}

export interface SpreadsheetChartSpec {
  kind: SpreadsheetChartKind;
  /** Floating worksheet object, or an Excel-style miniature chart in one cell. */
  placement?: 'floating' | 'cell';
  /** Cell-only behavior. Omitted preserves the original line sparkline. */
  sparkline?: SpreadsheetSparklineOptions;
  title?: string;
  /** Sheet-qualified A1 range holding the category labels. */
  categories?: string;
  series: SpreadsheetChartSeries[];
  x_axis?: SpreadsheetChartAxis;
  y_axis?: SpreadsheetChartAxis;
  y2_axis?: SpreadsheetChartAxis;
  legend?: 'none' | 'bottom' | 'right' | 'top';
  style?: {
    palette?: string[];
    gridlines?: boolean;
    title_color?: string;
    title_align?: 'start' | 'center' | 'end';
    /** Whether line and combo-line series show point markers. */
    line_markers?: boolean;
  };
}

/** One chart's state, camelCase like the rest of the cells_updated payload. */
export interface SpreadsheetChartState {
  id: string;
  sheetName: string;
  /** Top-left grid anchor, e.g. "H2". */
  anchorCell: string;
  widthPx: number;
  heightPx: number;
  spec: SpreadsheetChartSpec;
  createdAt: string;
  updatedAt: string;
}

export interface SpreadsheetUpdatedRowHeight {
  sheetName: string;
  /** 1-based row index. */
  row: number;
  height: number | null;
}

export interface SpreadsheetModelQueryRequest {
  modelId: string;
  sql: string;
  maxRows?: number | null;
}

export interface SpreadsheetModelQueryResponse {
  modelId: string;
  columns: string[];
  rows: unknown[][];
  rowCount: number;
  truncated: boolean;
}

/** One declared check with its current verdict, as storage reports it. */
export interface SpreadsheetCheckRowWire {
  assertionId: string;
  label: string;
  formula: string;
  status: 'pass' | 'fail' | 'stale';
  message: string;
  tolerance?: number | null;
  sheetName?: string | null;
  cellRef?: string | null;
}
