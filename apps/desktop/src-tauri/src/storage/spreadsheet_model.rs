use super::db;
use crate::sheet_core::a1::{
    column_label_one_based, excel_cell_ref, parse_a1_range, parse_cell_ref,
};
use crate::sheet_core::array_ranges::{ArrayRange, DisjointArrayRanges};
use crate::sheet_core::format_ranges::{
    NumberFormatRanges, SheetRangeBuilder, NUMBER_FORMAT_RANGES_KEY,
};
use crate::sheet_core::operation::{SpreadsheetOperationContext, SpreadsheetOperationPhase};
use crate::sheet_core::ops::{
    apply_border_align_directives, borders_from_json, borders_to_json, canonical_hex_color,
    split_sheet_qualified_ref, SheetVisibility, SpreadsheetCellStyle, SpreadsheetChangeBatch,
    SpreadsheetChartSpec, SpreadsheetChartState, SpreadsheetImportWarning,
    SpreadsheetModelOperation, SpreadsheetModelRestoreResult,
};
#[cfg(test)]
use crate::sheet_core::ops::{
    normalize_hex_color, SpreadsheetBorderEdge, SpreadsheetBorders, SpreadsheetChartKind,
    SpreadsheetChartSeries, SpreadsheetModelOperationResult,
};
use base64::Engine;
use chrono::Utc;
use duckdb::types::ValueRef;
use duckdb::{params as duck_params, Connection as DuckConnection, OptionalExt as DuckOptionalExt};
use once_cell::sync::Lazy;
use parking_lot::{Mutex, MutexGuard};
use regex::Regex;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

type StorageResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetExportRow {
    pub label: String,
    #[serde(default)]
    pub cells: Vec<SpreadsheetExportCell>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetExportCell {
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub formula: Option<String>,
    #[serde(default)]
    pub number_format: Option<String>,
    #[serde(default)]
    pub comment: Option<String>,
    #[serde(default)]
    pub provenance_label: Option<String>,
}

const DUCKDB_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS sheets (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        sheet_index INTEGER NOT NULL,
        name TEXT NOT NULL,
        start_row INTEGER NOT NULL,
        start_column INTEGER NOT NULL,
        row_count INTEGER NOT NULL,
        column_count INTEGER NOT NULL,
        -- Nullable on purpose: DuckDB's ADD COLUMN cannot retrofit NOT NULL
        -- onto a populated table, so a NOT NULL here would give fresh files
        -- a different column shape from migrated ones. Readers map absent
        -- to Visible either way (SheetVisibility::from_storage_token).
        visibility TEXT DEFAULT 'visible'
    )",
    "CREATE TABLE IF NOT EXISTS cells (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        sheet_id TEXT NOT NULL,
        sheet_name TEXT NOT NULL,
        row_index INTEGER NOT NULL,
        column_index INTEGER NOT NULL,
        cell_ref TEXT NOT NULL,
        display_value TEXT,
        value_json TEXT,
        value_type TEXT,
        formula TEXT,
        number_format TEXT,
        source_id TEXT,
        assumption_id TEXT,
        updated_at TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS formulas (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        sheet_id TEXT NOT NULL,
        cell_ref TEXT NOT NULL,
        formula TEXT NOT NULL,
        normalized_formula TEXT NOT NULL,
        updated_at TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS cell_values (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        sheet_id TEXT NOT NULL,
        cell_ref TEXT NOT NULL,
        value_json TEXT,
        calculated_value_json TEXT,
        updated_at TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS formats (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        sheet_id TEXT NOT NULL,
        cell_ref TEXT NOT NULL,
        format_json TEXT NOT NULL DEFAULT '{}',
        updated_at TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS comments (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        sheet_id TEXT NOT NULL,
        cell_ref TEXT NOT NULL,
        author TEXT NOT NULL,
        body TEXT NOT NULL,
        created_at TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS sources (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        title TEXT NOT NULL,
        uri TEXT,
        source_type TEXT,
        anchor_json TEXT NOT NULL DEFAULT '{}',
        excerpt TEXT,
        retrieved_at TEXT,
        created_at TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS assumptions (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        label TEXT NOT NULL,
        value_json TEXT,
        source_id TEXT,
        rationale TEXT,
        created_at TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS dependencies (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        sheet_id TEXT NOT NULL,
        cell_ref TEXT NOT NULL,
        depends_on_sheet_id TEXT NOT NULL,
        depends_on_cell_ref TEXT NOT NULL,
        depends_on_cell_end TEXT NOT NULL DEFAULT '',
        depends_on_first_row BIGINT NOT NULL DEFAULT 0,
        depends_on_last_row BIGINT NOT NULL DEFAULT 0,
        depends_on_first_col BIGINT NOT NULL DEFAULT 0,
        depends_on_last_col BIGINT NOT NULL DEFAULT 0,
        dependency_kind TEXT NOT NULL,
        updated_at TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS diagnostics (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        sheet_id TEXT,
        cell_ref TEXT,
        diagnostic_kind TEXT NOT NULL,
        severity TEXT NOT NULL,
        message TEXT NOT NULL,
        created_at TEXT NOT NULL
    )",
    // The cells array formulas fill. A filled cell is stored in `cells` like
    // a constant, so only this table says it is the engine's to write: loaded
    // back as an input it would block the formula that owns it.
    "CREATE TABLE IF NOT EXISTS spill_cells (
        model_id TEXT NOT NULL,
        sheet_id TEXT NOT NULL,
        cell_ref TEXT NOT NULL
    )",
    // The cell of the formula filling each spill cell. NULL in a record
    // written before the column existed: such a cell is still the engine's
    // to write, and an export writes its formula as it always did.
    "ALTER TABLE spill_cells ADD COLUMN IF NOT EXISTS anchor_ref TEXT",
    "CREATE TABLE IF NOT EXISTS named_ranges (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        sheet_id TEXT NOT NULL,
        name TEXT NOT NULL,
        range_ref TEXT NOT NULL,
        created_at TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS exports (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        snapshot_id TEXT,
        format TEXT NOT NULL,
        path TEXT,
        manifest_json TEXT NOT NULL DEFAULT '{}',
        content_hash TEXT,
        created_at TEXT NOT NULL
    )",
    // Explicit ledger/projection boundary. The event ledger is authoritative
    // and advances before DuckDB by design; this watermark advances inside
    // the same DuckDB transaction as the projected change. A mismatch is
    // therefore a precise recovery signal, including for style-only edits
    // that do not alter the sheet catalogue.
    "CREATE TABLE IF NOT EXISTS spreadsheet_projection_state (
        model_id TEXT PRIMARY KEY,
        ledger_sequence BIGINT NOT NULL,
        updated_at TEXT NOT NULL
    )",
    // Additive migrations for model files created before a column existed.
    // Applied on every open (open_duckdb) and re-materialization; DuckDB's
    // ADD COLUMN IF NOT EXISTS makes them idempotent, except for a BOOLEAN
    // with a DEFAULT (see DUCKDB_COLUMNS_ADDED_WHEN_MISSING).
    "ALTER TABLE cells ADD COLUMN IF NOT EXISTS number_format TEXT",
    "ALTER TABLE cells ADD COLUMN IF NOT EXISTS value_type TEXT",
    "ALTER TABLE sheets ADD COLUMN IF NOT EXISTS frozen_rows BIGINT DEFAULT 0",
    "ALTER TABLE sheets ADD COLUMN IF NOT EXISTS frozen_columns BIGINT DEFAULT 0",
    "ALTER TABLE sheets ADD COLUMN IF NOT EXISTS tab_color TEXT",
    "ALTER TABLE sheets ADD COLUMN IF NOT EXISTS visibility TEXT DEFAULT 'visible'",
    "ALTER TABLE named_ranges ADD COLUMN IF NOT EXISTS scope_sheet_id TEXT",
    // named_ranges.hidden is NOT here: see DUCKDB_COLUMNS_ADDED_WHEN_MISSING.
    "ALTER TABLE dependencies ADD COLUMN IF NOT EXISTS depends_on_cell_end TEXT",
    "ALTER TABLE dependencies ADD COLUMN IF NOT EXISTS depends_on_first_row BIGINT",
    "ALTER TABLE dependencies ADD COLUMN IF NOT EXISTS depends_on_last_row BIGINT",
    "ALTER TABLE dependencies ADD COLUMN IF NOT EXISTS depends_on_first_col BIGINT",
    "ALTER TABLE dependencies ADD COLUMN IF NOT EXISTS depends_on_last_col BIGINT",
    // Write-back conflict detection: SHA-256 of every exported file's
    // bytes, so an on-disk file matching a prior export of this model is a
    // safe self-overwrite while a foreign edit is refused.
    "ALTER TABLE exports ADD COLUMN IF NOT EXISTS content_hash TEXT",
    // The ledger position the written file holds: edits after it are not in
    // the file yet.
    "ALTER TABLE exports ADD COLUMN IF NOT EXISTS ledger_sequence BIGINT",
    // Style-model continuation: per-column widths in engine pixels. Model
    // files created before this table existed pick it up on the next open
    // (CREATE TABLE IF NOT EXISTS is the additive migration).
    "CREATE TABLE IF NOT EXISTS column_widths (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        sheet_id TEXT NOT NULL,
        col INTEGER NOT NULL,
        width DOUBLE NOT NULL,
        updated_at TEXT NOT NULL
    )",
    // Style-model continuation: per-row heights in engine pixels, the row
    // axis of column_widths. Same additive-migration idiom: model files
    // created before this table existed pick it up on the next open.
    "CREATE TABLE IF NOT EXISTS row_heights (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        sheet_id TEXT NOT NULL,
        row INTEGER NOT NULL,
        height DOUBLE NOT NULL,
        updated_at TEXT NOT NULL
    )",
    // Charts IR: one row per chart, spec stored as canonical JSON. Model
    // files created before this table existed pick it up on the next open
    // (CREATE TABLE IF NOT EXISTS is the additive migration).
    "CREATE TABLE IF NOT EXISTS charts (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        sheet_id TEXT NOT NULL,
        sheet_name TEXT NOT NULL,
        anchor_cell TEXT NOT NULL,
        width_px DOUBLE NOT NULL,
        height_px DOUBLE NOT NULL,
        spec_json TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
    )",
    // Per-cell display styles (font color, bold, fill). A side table, not
    // columns on `cells`, because styles are annotation state like
    // comments: a style can sit on an EMPTY cell (no `cells` row exists),
    // and the engine post-state upserts rewrite `cells` rows wholesale.
    // NULL column = that aspect is unset. `id` is deterministic
    // (style_{model}_{sheet}_{cell}) so ledger replay reproduces rows
    // exactly. Same additive-migration idiom as the tables above.
    "CREATE TABLE IF NOT EXISTS cell_styles (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        sheet_id TEXT NOT NULL,
        cell_ref TEXT NOT NULL,
        row_index BIGINT,
        column_index BIGINT,
        font_color TEXT,
        bold BOOLEAN,
        italic BOOLEAN,
        underline BOOLEAN,
        fill_color TEXT,
        border_json TEXT,
        align_h TEXT,
        align_v TEXT,
        updated_at TEXT NOT NULL
    )",
    // Track D slice 2: per-cell borders and alignment. border_json holds the
    // canonical per-edge state {"top":{"style":"thin","color":"#000000"},...};
    // align_h is left|center|right, align_v is top|middle|bottom. ADD COLUMN
    // IF NOT EXISTS is the additive migration for model files whose
    // cell_styles table predates the columns (same idiom as
    // cells.number_format above).
    "ALTER TABLE cell_styles ADD COLUMN IF NOT EXISTS border_json TEXT",
    "ALTER TABLE cell_styles ADD COLUMN IF NOT EXISTS align_h TEXT",
    "ALTER TABLE cell_styles ADD COLUMN IF NOT EXISTS align_v TEXT",
    "ALTER TABLE cell_styles ADD COLUMN IF NOT EXISTS row_index BIGINT",
    "ALTER TABLE cell_styles ADD COLUMN IF NOT EXISTS column_index BIGINT",
    "ALTER TABLE cell_styles ADD COLUMN IF NOT EXISTS italic BOOLEAN",
    "ALTER TABLE cell_styles ADD COLUMN IF NOT EXISTS underline BOOLEAN",
    // Durable assertion definitions (§12 slice 3): invariants re-evaluated
    // after every later batch by any actor. Pass/fail state lives in
    // `diagnostics` (diagnostic_kind assertion_pass/assertion_failed/
    // assertion_stale, one current row per assertion); precedent rectangles
    // live in `dependencies` with dependency_kind='assertion' and
    // cell_ref=assertion id. CREATE TABLE IF NOT EXISTS is the additive
    // migration, same idiom as charts/cell_styles above.
    "CREATE TABLE IF NOT EXISTS assertions (
        id TEXT PRIMARY KEY,
        model_id TEXT NOT NULL,
        label TEXT NOT NULL,
        formula TEXT NOT NULL,
        tolerance DOUBLE,
        sheet_id TEXT,
        severity TEXT NOT NULL,
        created_at TEXT NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_assertions_model ON assertions(model_id)",
    // DuckDB scans no index over more than one column (`TryScanIndex` in its
    // table_scan.cpp), so these served no read while every write maintained
    // them. Model files written by older builds hold them until this drops
    // them. Do not add a compound index here for a read.
    "DROP INDEX IF EXISTS idx_cells_model_sheet",
    "DROP INDEX IF EXISTS idx_cells_model_ref",
    "DROP INDEX IF EXISTS idx_dependencies_model_cell",
    "DROP INDEX IF EXISTS idx_dependencies_precedent",
    "DROP INDEX IF EXISTS idx_diagnostics_model",
    "DROP INDEX IF EXISTS idx_cell_styles_model_window",
];

/// Additive columns applied only when `information_schema` lacks them, as
/// (table, column, definition). DuckDB 1.5.4 (the bundled build) re-applies a
/// BOOLEAN column's DEFAULT to every existing row when `ADD COLUMN IF NOT
/// EXISTS` names a column that already exists, so the idempotent form in
/// DUCKDB_SCHEMA would clear every hidden name on each open. A BOOLEAN with a
/// DEFAULT belongs here, never in DUCKDB_SCHEMA.
const DUCKDB_COLUMNS_ADDED_WHEN_MISSING: &[(&str, &str, &str)] =
    &[("named_ranges", "hidden", "BOOLEAN DEFAULT FALSE")];

/// Bring a projection connection to the current schema. Every statement is
/// idempotent and preserves stored values, so it runs on every open.
pub(crate) fn apply_duckdb_schema(conn: &DuckConnection) -> duckdb::Result<()> {
    for sql in DUCKDB_SCHEMA {
        conn.execute_batch(sql)?;
    }
    for (table, column, definition) in DUCKDB_COLUMNS_ADDED_WHEN_MISSING {
        let present: i64 = conn.query_row(
            "SELECT COUNT(*) FROM information_schema.columns
             WHERE table_schema = 'main' AND table_name = ?1 AND column_name = ?2",
            duck_params![table, column],
            |row| row.get(0),
        )?;
        if present == 0 {
            conn.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} {definition}"
            ))?;
        }
    }
    Ok(())
}

const WORKBOOK_FEATURES_METADATA_KEY: &str = "glasswork.workbookFeatures.v1";
const SHEET_VISIBILITY_METADATA_KEY: &str = "glasswork.sheetVisibility.v1";
const IMPORT_WARNINGS_METADATA_KEY: &str = "glasswork.importWarnings.v1";
// Historical wire key; now retains source types for both constants and formula caches.
pub(crate) const FORMULA_CACHE_VALUES_METADATA_KEY: &str = "glasswork.formulaCacheValues.v1";
/// Scalar kinds accompanying legacy import values, which represent errors as JSON strings.
pub(crate) const CELL_VALUE_TYPES_METADATA_KEY: &str = "glasswork.cellValueTypes.v1";
/// Ceiling on retained import warnings. The import event is replayed on
/// every cold open and restore, so one pathological workbook (hundreds of
/// unmodeled chart parts) must not be able to grow it without limit.
const IMPORT_WARNINGS_MAX: usize = 100;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetWorkbookFeatures {
    #[serde(default)]
    pub freeze_panes: BTreeMap<String, SpreadsheetFreezePanes>,
    #[serde(default)]
    pub named_ranges: Vec<SpreadsheetNamedRangeInput>,
    /// Native XLSX charts that Workbench can represent in its chart IR.
    /// Stored with the other imported workbook features so import-event
    /// replay recreates them instead of treating them as ephemeral UI.
    #[serde(default)]
    pub charts: Vec<SpreadsheetImportedChart>,
    /// Imported column widths, sheet name -> (1-based column, engine
    /// pixels). Whole pixels: visually lossless and keeps the struct's
    /// derives simple. Windows round 3 finding #2 — the import dropped
    /// the workbook's widths and every column rendered at the default.
    #[serde(default)]
    pub column_widths: BTreeMap<String, Vec<(u32, u32)>>,
    /// The range each imported multi-cell array formula fills, sheet name ->
    /// `C1:C2`. The file caches a value in every cell of the range; all but
    /// the first belong to the formula (see the `spill_cells` table).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub array_formula_ranges: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetFreezePanes {
    #[serde(default)]
    pub frozen_rows: usize,
    #[serde(default)]
    pub frozen_columns: usize,
}

/// Exact retained package wiring for an editable native chart. Optional
/// for older imports; export can recover it from the retained source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetImportedChartOrigin {
    pub chart_part: String,
    pub drawing_part: String,
    pub relationship_id: String,
}

/// Model chart id of the `index`th (zero-based) chart the importer
/// modeled. Identity is positional over the importer's enumeration, so
/// export checks each recorded origin before patching by position.
pub(crate) fn imported_chart_id(model_id: &str, index: usize) -> String {
    format!("{}{}", imported_chart_id_prefix(model_id), index + 1)
}

/// Whether a chart id names a chart imported into this model.
pub(crate) fn is_imported_chart_id(model_id: &str, chart_id: &str) -> bool {
    chart_id.starts_with(&imported_chart_id_prefix(model_id))
}

fn imported_chart_id_prefix(model_id: &str) -> String {
    format!("chart_imported_{model_id}_")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetImportedChart {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<SpreadsheetImportedChartOrigin>,
    pub sheet_name: String,
    pub anchor_cell: String,
    #[serde(default = "default_chart_width")]
    pub width_px: f64,
    #[serde(default = "default_chart_height")]
    pub height_px: f64,
    pub spec: SpreadsheetChartSpec,
}

fn default_chart_width() -> f64 {
    CHART_DEFAULT_WIDTH_PX
}

fn default_chart_height() -> f64 {
    CHART_DEFAULT_HEIGHT_PX
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetNamedRangeInput {
    pub name: String,
    pub range_ref: String,
    #[serde(default)]
    pub scope_sheet_name: Option<String>,
    #[serde(default)]
    pub target_sheet_name: Option<String>,
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetNamedRange {
    pub name: String,
    pub range_ref: String,
    pub sheet_name: String,
    pub scope_sheet_name: Option<String>,
    pub hidden: bool,
}

pub fn store_workbook_features(
    metadata: &mut BTreeMap<String, String>,
    features: &SpreadsheetWorkbookFeatures,
) -> StorageResult<()> {
    if features.freeze_panes.is_empty()
        && features.named_ranges.is_empty()
        && features.charts.is_empty()
        && features.column_widths.is_empty()
        && features.array_formula_ranges.is_empty()
    {
        metadata.remove(WORKBOOK_FEATURES_METADATA_KEY);
    } else {
        metadata.insert(
            WORKBOOK_FEATURES_METADATA_KEY.to_string(),
            serde_json::to_string(features)?,
        );
    }
    Ok(())
}

fn workbook_features_from_metadata(
    metadata: &BTreeMap<String, String>,
) -> SpreadsheetWorkbookFeatures {
    metadata
        .get(WORKBOOK_FEATURES_METADATA_KEY)
        .and_then(|value| serde_json::from_str(value).ok())
        .unwrap_or_default()
}

const SOURCE_CELLS_METADATA_KEY: &str = "glasswork.sourceCells.v1";

/// A cell and the source it cites, as an export's manifest lists them
/// under `cellSources`: the sheet by name, the source by the id the
/// exporting model gave it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SourceCell {
    sheet: String,
    cell: String,
    source_id: String,
}

/// Retain which cells cite which sources, read from the manifest of the
/// GlassWork export being imported, alongside the other import metadata.
/// The sources themselves travel as `sources`; without this the reopened
/// model holds each source and no cell that cites it. A manifest written
/// before the list existed stores nothing.
pub fn store_source_cells(
    metadata: &mut BTreeMap<String, String>,
    manifest: &Value,
) -> StorageResult<()> {
    let cells = manifest
        .get("cellSources")
        .cloned()
        .and_then(|cells| serde_json::from_value::<Vec<SourceCell>>(cells).ok())
        .unwrap_or_default();
    if !cells.is_empty() {
        metadata.insert(
            SOURCE_CELLS_METADATA_KEY.to_string(),
            serde_json::to_string(&cells)?,
        );
    }
    Ok(())
}

/// Point each imported cell at the source it cited when the workbook was
/// saved (see `store_source_cells`). Sources get new ids on import, so the
/// saved id is mapped through the same pairing that inserted them. A cell
/// or sheet the import does not hold is skipped. Called once the model's
/// cells and sources are both in place.
fn link_imported_source_cells(
    conn: &DuckConnection,
    model_id: &str,
    input: &SpreadsheetModelCreateInput,
) -> StorageResult<()> {
    let Some(cells) = input
        .imported_metadata
        .get(SOURCE_CELLS_METADATA_KEY)
        .and_then(|cells| serde_json::from_str::<Vec<SourceCell>>(cells).ok())
    else {
        return Ok(());
    };
    let imported_ids: HashMap<&str, String> = input
        .sources
        .iter()
        .zip(source_model_ids(model_id, &input.sources))
        .filter_map(|(source, id)| Some((source.source_id.as_deref()?, id)))
        .collect();
    for cell in &cells {
        let Some(source_id) = imported_ids.get(cell.source_id.as_str()) else {
            continue;
        };
        conn.execute(
            "UPDATE cells SET source_id = ?1
             WHERE model_id = ?2 AND cell_ref = ?3
               AND sheet_id = (SELECT id FROM sheets WHERE model_id = ?2 AND name = ?4)",
            duck_params![source_id, model_id, cell.cell, cell.sheet],
        )?;
    }
    Ok(())
}

/// Retain per-sheet visibility discovered at import, alongside the
/// workbook-features metadata. Only non-visible sheets are recorded: a
/// workbook with nothing hidden stores nothing, and every sheet defaults
/// to `Visible` when the key is absent.
pub fn store_sheet_visibility(
    metadata: &mut BTreeMap<String, String>,
    visibility: &BTreeMap<String, SheetVisibility>,
) -> StorageResult<()> {
    let hidden: BTreeMap<&str, &str> = visibility
        .iter()
        .filter(|(_, state)| **state != SheetVisibility::Visible)
        .map(|(name, state)| (name.as_str(), state.as_str()))
        .collect();
    if hidden.is_empty() {
        metadata.remove(SHEET_VISIBILITY_METADATA_KEY);
    } else {
        metadata.insert(
            SHEET_VISIBILITY_METADATA_KEY.to_string(),
            serde_json::to_string(&hidden)?,
        );
    }
    Ok(())
}

fn sheet_visibility_from_metadata(
    metadata: &BTreeMap<String, String>,
) -> BTreeMap<String, SheetVisibility> {
    metadata
        .get(SHEET_VISIBILITY_METADATA_KEY)
        .and_then(|value| serde_json::from_str::<BTreeMap<String, String>>(value).ok())
        .map(|stored| {
            stored
                .into_iter()
                .map(|(name, state)| (name, SheetVisibility::from_storage_token(&state)))
                .collect()
        })
        .unwrap_or_default()
}

/// Retain typed import fidelity warnings alongside the other import
/// metadata. An empty warning list stores nothing; the key's absence
/// means the import reported no fidelity loss.
pub fn store_import_warnings(
    metadata: &mut BTreeMap<String, String>,
    warnings: &[SpreadsheetImportWarning],
) -> StorageResult<()> {
    if warnings.is_empty() {
        metadata.remove(IMPORT_WARNINGS_METADATA_KEY);
        return Ok(());
    }
    // Bounded, and the truncation is NAMED. A silently shortened list that
    // reads as complete would be exactly the lie these typed warnings
    // exist to prevent.
    let mut retained: Vec<SpreadsheetImportWarning> =
        warnings.iter().take(IMPORT_WARNINGS_MAX).cloned().collect();
    if let Some(omitted) = warnings
        .len()
        .checked_sub(IMPORT_WARNINGS_MAX)
        .filter(|count| *count > 0)
    {
        retained.push(SpreadsheetImportWarning::AdditionalWarningsOmitted { omitted });
    }
    metadata.insert(
        IMPORT_WARNINGS_METADATA_KEY.to_string(),
        serde_json::to_string(&retained)?,
    );
    Ok(())
}

#[cfg(test)]
pub(crate) fn import_warnings_from_metadata(
    metadata: &BTreeMap<String, String>,
) -> Vec<SpreadsheetImportWarning> {
    metadata
        .get(IMPORT_WARNINGS_METADATA_KEY)
        .and_then(|value| serde_json::from_str(value).ok())
        .unwrap_or_default()
}

/// Default chart frame in pixels when `add_chart` omits a size.
pub const CHART_DEFAULT_WIDTH_PX: f64 = 480.0;
pub const CHART_DEFAULT_HEIGHT_PX: f64 = 300.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetModelSheetInput {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    #[serde(default)]
    pub formulas: BTreeMap<String, String>,
    #[serde(default)]
    pub number_formats: BTreeMap<String, String>,
    #[serde(default)]
    pub start_row: Option<usize>,
    #[serde(default)]
    pub start_column: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetModelSourceInput {
    pub source_id: Option<String>,
    pub title: String,
    pub uri: Option<String>,
    pub source_type: Option<String>,
    pub anchor: Option<Value>,
    pub excerpt: Option<String>,
    pub retrieved_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SpreadsheetModelCreateInput {
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub title: String,
    pub source_path: Option<String>,
    pub format: String,
    pub sheets: Vec<SpreadsheetModelSheetInput>,
    pub sources: Vec<SpreadsheetModelSourceInput>,
    pub imported_metadata: BTreeMap<String, String>,
}

/// Workbook metadata for the bounded import path. Cell population arrives
/// through a private sink, so callers never construct a workbook-sized
/// `Vec<Vec<String>>` merely to hand it to storage.
#[derive(Debug, Clone)]
pub struct SpreadsheetModelStreamInput {
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub title: String,
    pub source_path: Option<String>,
    pub format: String,
    pub sheets: Vec<SpreadsheetModelStreamSheet>,
    pub sources: Vec<SpreadsheetModelSourceInput>,
    pub imported_metadata: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct SpreadsheetModelStreamSheet {
    pub name: String,
    pub start_row: usize,
    pub start_column: usize,
}

/// One occupied cell accepted by the private import sink. Format parsers may
/// reuse their read buffer immediately after this call returns.
#[derive(Debug, Clone)]
pub struct SpreadsheetModelStreamCell {
    pub sheet_index: usize,
    pub row: usize,
    pub column: usize,
    pub display_value: Option<String>,
    pub value_json: Option<Value>,
    /// Authoritative scalar kind: n, b, s, or e; absent for legacy unknown values.
    pub value_type: Option<String>,
    pub formula: Option<String>,
    pub number_format: Option<String>,
    pub style: Option<SpreadsheetCellStyle>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetModelCreated {
    pub model_id: String,
    pub snapshot_id: String,
    pub duckdb_path: String,
    pub sheet_count: usize,
    pub cell_count: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct SpreadsheetModelMaterializeProgress {
    pub sheet_index: usize,
    pub sheet_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetModelProjection {
    pub model_id: String,
    pub snapshot_id: Option<String>,
    pub duckdb_path: String,
    pub sheets: Vec<SpreadsheetModelProjectedSheet>,
    #[serde(default)]
    pub named_ranges: Vec<SpreadsheetNamedRange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetModelProjectedSheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    pub formulas: BTreeMap<String, String>,
    #[serde(default)]
    pub number_formats: BTreeMap<String, String>,
    pub start_row: Option<usize>,
    pub start_column: Option<usize>,
    #[serde(default)]
    pub frozen_rows: usize,
    #[serde(default)]
    pub frozen_columns: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_color: Option<String>,
}

/// Store-neutral export stream. Rebuild exporters consume one sheet header
/// followed by its occupied/style-only cells, so they never need a second
/// workbook-sized `Vec<Vec<String>>` projection.
#[derive(Debug, Clone)]
// Boxing `Cell` would allocate once per exported cell and defeat the bounded
// streaming path. The event is short-lived and has only one consumer.
#[allow(clippy::large_enum_variant)]
pub(crate) enum SpreadsheetModelExportEvent {
    Sheet(SpreadsheetModelExportSheet),
    Cell(SpreadsheetModelExportCell),
    /// One cell's comments as (author, body), in (created_at, rowid)
    /// order; writers merge them with [`merge_note_comments`].
    Note {
        cell_ref: String,
        comments: Vec<(String, String)>,
    },
}

/// One row per text a model note carries, as (sheet_id, cell_ref, author,
/// body, created_at, ord, cites_source): every `add_comment`, and every
/// `attach_source` citation bound to a cell as GlassWork's "Source:" text.
/// Both XLSX writers (the rebuild and the in-place export) read notes
/// through this one query, ordered by cell_ref, created_at, ord within a
/// sheet, so a citation the rebuild writes the in-place export writes too.
pub(crate) const MODEL_NOTE_ROWS_SQL: &str = "
    SELECT sheet_id, cell_ref, author, body, created_at, rowid AS ord, FALSE AS cites_source
    FROM comments WHERE model_id = ?1
    UNION ALL
    SELECT c.sheet_id, c.cell_ref, 'GlassWork',
           'Source: ' || s.title ||
           CASE WHEN COALESCE(s.uri, '') = '' THEN '' ELSE chr(10) || s.uri END ||
           CASE WHEN COALESCE(s.excerpt, '') = '' THEN '' ELSE chr(10) || s.excerpt END,
           s.created_at, s.rowid, TRUE
    FROM cells c JOIN sources s ON s.id = c.source_id AND s.model_id = c.model_id
    WHERE c.model_id = ?1";

/// One cell's comments, as (author, body) in (created_at, rowid) order,
/// merged into the single note an Excel cell holds: one comment keeps its
/// author, several become a "GlassWork" note naming each author. Both XLSX
/// writers (the rebuild and the in-place export) call this one rule, so a
/// model's notes read the same whichever writer runs.
pub(crate) fn merge_note_comments(mut comments: Vec<(String, String)>) -> (String, String) {
    if comments.len() == 1 {
        return comments.remove(0);
    }
    let body = comments
        .iter()
        .map(|(author, body)| format!("{author}:\n{body}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    ("GlassWork".to_string(), body)
}

#[derive(Debug, Clone)]
pub(crate) struct SpreadsheetModelExportSheet {
    pub name: String,
    pub frozen_rows: usize,
    pub frozen_columns: usize,
    pub tab_color: Option<String>,
    pub column_widths: Vec<(u32, f64)>,
    pub row_heights: Vec<(u32, f64)>,
    pub visibility: SheetVisibility,
}

#[derive(Debug, Clone)]
pub(crate) struct SpreadsheetModelExportCell {
    /// Zero-based coordinates used by XLSX writers.
    pub row: u32,
    pub column: u16,
    pub display_value: String,
    pub value_json: Option<Value>,
    /// Authoritative scalar kind: n, b, s, or e; absent for legacy unknown values.
    pub value_type: Option<String>,
    pub formula: Option<String>,
    pub number_format: Option<String>,
    pub style: Option<SpreadsheetCellStyle>,
    /// The range the cell's formula fills, `C1:C3`, when it fills more
    /// than its own cell.
    pub array_range: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetModelQueryResult {
    pub model_id: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    /// Rows RETURNED (post-cap), never the total matched — see
    /// `total_matched` for that.
    pub row_count: usize,
    pub truncated: bool,
    /// Total rows the query matches, independent of the row cap: equal to
    /// `row_count` when nothing was cut, a fresh COUNT(*) of the same
    /// query when it was. `None` only when that count itself failed — the
    /// model can then not tell "500 of 501" from "500 of 5 million", which
    /// is exactly the blindness this field exists to remove.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_matched: Option<u64>,
    /// Envelope conformance (C3): every returned row present iff true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub complete: Option<bool>,
    /// Which model version this result was computed against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger_seq: Option<i64>,
}

#[derive(Debug, Clone)]
pub(crate) struct SpreadsheetModelRecord {
    pub(crate) model_id: String,
    pub(crate) active_snapshot_id: Option<String>,
    pub(crate) duckdb_path: String,
    /// The file path the model is bound to: what was imported, or (for
    /// created models) where exports should land.
    pub(crate) source_path: Option<String>,
    /// SHA-256 of the source file's bytes at import. `None` for created
    /// models bound to a not-yet-existing target: the signal export's
    /// rebuild-consent gate uses to tell "there was an original file whose
    /// fidelity a rebuild would flatten" from "GlassWork made this file".
    pub(crate) source_hash: Option<String>,
    /// True when any sheet hit the import row cap: the model is a
    /// deliberate partial view of the source file, and export refuses to
    /// write it back over the complete source.
    pub(crate) truncated: bool,
}

/// An existing active model an open call can reuse instead of forking a
/// duplicate: same canonicalized source path, identical file bytes.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetModelReuse {
    pub model_id: String,
    /// Operation batches ledgered since the original import — surfaced in
    /// the tool message so the agent knows the model has moved past the
    /// file's raw contents.
    pub applied_batches: usize,
}

/// The newest active Workbench spreadsheet model in the same exported-file
/// family as a requested path. A Workbench session may advance from
/// `Plan.xlsx` to `Plan_v01.xlsx` and keep editing the same logical workbook;
/// reads of either name must therefore resolve to the session's live model.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveSpreadsheetModel {
    pub model_id: String,
    pub source_path: String,
    pub applied_batches: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpreadsheetModelImportEventPayload {
    title: String,
    source_path: Option<String>,
    format: String,
    sheets: Vec<SpreadsheetModelSheetInput>,
    sources: Vec<SpreadsheetModelSourceInput>,
    imported_metadata: BTreeMap<String, String>,
    sheet_count: usize,
    cell_count: usize,
    source_count: usize,
    /// Importer capability marker. Revision 1 expands XLSX shared-formula
    /// followers; older payloads deserialize as 0 and are eligible for the
    /// conservative hydration repair.
    #[serde(default)]
    formula_import_revision: u32,
    /// Revision 1 resolves imported OOXML styles into per-cell Excel format
    /// codes. Older models can conservatively recover untouched cells from
    /// their retained source package during hydration.
    #[serde(default)]
    number_format_import_revision: u32,
    /// Revision 1 projects supported native OOXML charts into Workbench's
    /// chart IR. Older models can recover the original chart parts from
    /// their retained package when reopened.
    #[serde(default)]
    chart_import_revision: u32,
    /// New bounded imports replay from an immutable DuckDB baseline instead
    /// of embedding every source cell in SQLite JSON. Legacy imports keep
    /// using `sheets`, so ledger history remains append-only compatible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    baseline_duckdb_path: Option<String>,
}

const FORMULA_IMPORT_REVISION: u32 = 1;
const NUMBER_FORMAT_IMPORT_REVISION: u32 = 1;
const CHART_IMPORT_REVISION: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpreadsheetModelOperationMaterialization {
    #[serde(default)]
    comment_id: Option<String>,
    #[serde(default)]
    assumption_id: Option<String>,
    #[serde(default)]
    pub(crate) source_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) chart_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) assertion_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpreadsheetModelOperationEventPayload {
    operation: SpreadsheetModelOperation,
    #[serde(default)]
    materialization: SpreadsheetModelOperationMaterialization,
}

pub(crate) const OPERATIONS_APPLIED_EVENT_TYPE: &str = "spreadsheet_model.operations_applied";

/// Derived-state correction recorded when session hydration finds the
/// stored projection diverging from what the engine computes from it
/// (e.g. imported formula cells whose displays are the FILE'S cached
/// values, never evaluated locally). Not an operations batch: it carries
/// no operations, no inverse, and never enters undo — but it IS ledgered
/// so replaying all events still reproduces the projection exactly.
/// Unlike batch events it gets NO snapshot row (see
/// `append_reconcile_event`).
pub(crate) const RECONCILED_EVENT_TYPE: &str = "spreadsheet_model.reconciled";

/// Ledger payload for `RECONCILED_EVENT_TYPE`: just the projection delta.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpreadsheetReconcileEventPayload {
    pub post: SpreadsheetBatchPostState,
    /// The ids of the sheets where an upsert changed more than a cell's
    /// display text: its value, type, formula or number format. An import
    /// stores the file's raw number text as each display, so the first
    /// recalculation upserts nearly every formatted number while changing
    /// no value; a sheet absent from this list holds the values it was
    /// imported with. `None` in events written before this was recorded,
    /// which then vouch for no sheet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_changed_sheets: Option<Vec<String>>,
}

/// Ledger payload for an engine-executed batch. `inverse_operations` are the
/// pre-images (the exact batch that undoes this one); `post` is the resulting
/// projection delta, which makes ledger replay deterministic without an
/// engine: replaying re-applies the recorded post-state instead of
/// re-deriving reference rewrites.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpreadsheetBatchEventPayload {
    pub operations: Vec<SpreadsheetModelOperation>,
    /// Parallel to `operations`; only annotation operations use ids.
    #[serde(default)]
    pub materializations: Vec<SpreadsheetModelOperationMaterialization>,
    #[serde(default)]
    pub inverse_operations: Vec<SpreadsheetModelOperation>,
    /// Mixed batches can contribute zero or multiple inverses per operation.
    /// The flat inverse list stores these groups in reverse operation order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inverse_group_sizes: Vec<usize>,
    #[serde(default)]
    pub undo_of_sequence: Option<i64>,
    #[serde(default)]
    pub redo_of_sequence: Option<i64>,
    pub post: SpreadsheetBatchPostState,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpreadsheetBatchPostState {
    /// Full post-batch sheet list, in order. Replay reconciles the sheets
    /// table to this list (renames, adds, deletes).
    pub sheets: Vec<SpreadsheetPostSheet>,
    pub upserts: Vec<SpreadsheetPostCell>,
    pub removed: Vec<SpreadsheetPostCellRef>,
    /// Column-width delta of the batch (custom widths only). Append-only
    /// compatibility: events written before this field existed deserialize
    /// as empty and replay with no width changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub column_widths: Vec<SpreadsheetPostColumnWidth>,
    /// Row-height delta of the batch (custom heights only). Same
    /// append-only compatibility as `column_widths`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub row_heights: Vec<SpreadsheetPostRowHeight>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<SpreadsheetPostDependency>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<SpreadsheetPostDiagnostic>,
    /// Id-addressed diagnostics deletes (an assertion removed or undone, a
    /// resolved audit finding). Append-only compatibility: events written
    /// before this field existed deserialize as empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_diagnostics: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rebuild_derived_projection: bool,
    /// The workbook's defined names, when the batch changed them (sheet
    /// renames, deletes and copies; row and column inserts and deletes).
    /// Append-only compatibility: events written before this field existed
    /// deserialize as `None` and replay with no name changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defined_names: Option<SpreadsheetPostDefinedNames>,
    /// Every cell an array formula fills, when the batch changed that set.
    /// Append-only compatibility: events written before this field existed
    /// deserialize as `None` and replay with the set unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spill_cells: Option<Vec<SpreadsheetPostSpillCell>>,
}

/// Every defined name on both sides of a batch, as the engine held them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpreadsheetPostDefinedNames {
    /// Undoing the batch restores these: an inverse row insert cannot
    /// rebuild a reference the delete turned into `#REF!`.
    pub before: Vec<SpreadsheetPostDefinedName>,
    /// The `named_ranges` projection becomes this list.
    pub after: Vec<SpreadsheetPostDefinedName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpreadsheetPostDefinedName {
    pub name: String,
    /// The sheet a sheet-scoped name belongs to, by its name on the same
    /// side of the batch; `None` for a workbook name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_sheet: Option<String>,
    /// The definition as `<definedName>` writes it (`Data!$A$1:$A$2`).
    pub formula: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpreadsheetPostColumnWidth {
    pub sheet_id: String,
    pub sheet_name: String,
    /// 1-based column index.
    pub col: i64,
    /// Engine pixels; `None` means the column reverted to the default
    /// width and its projection row is removed.
    #[serde(default)]
    pub width: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpreadsheetPostRowHeight {
    pub sheet_id: String,
    pub sheet_name: String,
    /// 1-based row index.
    pub row: i64,
    /// Engine pixels; `None` means the row reverted to the default height
    /// and its projection row is removed.
    #[serde(default)]
    pub height: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpreadsheetPostSheet {
    pub id: String,
    pub name: String,
    /// 1-based, matching the sheets table.
    pub sheet_index: i64,
    pub start_row: i64,
    pub start_column: i64,
    pub row_count: i64,
    pub column_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpreadsheetPostCell {
    pub sheet_id: String,
    pub sheet_name: String,
    pub cell_ref: String,
    pub row: i64,
    pub column: i64,
    pub display_value: String,
    #[serde(default)]
    pub value_json: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_type: Option<String>,
    #[serde(default)]
    pub formula: Option<String>,
    /// Number-format code the engine holds for the cell (e.g. `"0%"`).
    /// Append-only compatibility: events written before this field existed
    /// deserialize as `None` and replay with no format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number_format: Option<String>,
    #[serde(default)]
    pub calculated_value_json: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpreadsheetPostCellRef {
    pub sheet_id: String,
    pub cell_ref: String,
}

/// A cell an array formula fills, and the cell holding that formula.
/// `anchor_ref` is absent in events written before it was recorded.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpreadsheetPostSpillCell {
    pub sheet_id: String,
    pub cell_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_ref: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpreadsheetPostDependency {
    pub sheet_id: String,
    pub cell_ref: String,
    pub depends_on_sheet_id: String,
    pub depends_on_cell_ref: String,
    pub depends_on_cell_end: String,
    pub first_row: i64,
    pub last_row: i64,
    pub first_col: i64,
    pub last_col: i64,
    pub dependency_kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpreadsheetPostDiagnostic {
    pub sheet_id: String,
    pub cell_ref: String,
    pub message: String,
    /// Row id override. `None` (every event written before assertions
    /// existed) falls back to the derived diag_{model}_formula_{sheet}_{cell}
    /// id, so old events replay byte-identically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// diagnostic_kind override; `None` means 'formula_error'.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// severity override; `None` means 'error'.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
}

#[derive(Debug, Clone)]
struct SpreadsheetModelEventRow {
    sequence: i64,
    event_type: String,
    payload: Value,
    snapshot_id: Option<String>,
    created_at: String,
}

pub fn create_model(
    duckdb_root: &Path,
    input: SpreadsheetModelCreateInput,
) -> StorageResult<SpreadsheetModelCreated> {
    create_model_with_styles(duckdb_root, input, &BTreeMap::new())
}

/// Import-only constructor that persists the renderable style projection in
/// the same DuckDB transaction as cells/formulas/values. Keeping this as a
/// narrow entry point avoids leaking file-format details into ordinary model
/// creation while removing the second style transaction from XLSX import.
pub fn create_model_with_styles(
    duckdb_root: &Path,
    input: SpreadsheetModelCreateInput,
    styles: &BTreeMap<String, BTreeMap<String, SpreadsheetCellStyle>>,
) -> StorageResult<SpreadsheetModelCreated> {
    create_model_with_styles_internal(duckdb_root, input, styles, None)
}

pub fn create_model_with_styles_and_progress(
    duckdb_root: &Path,
    input: SpreadsheetModelCreateInput,
    styles: &BTreeMap<String, BTreeMap<String, SpreadsheetCellStyle>>,
    on_progress: &mut dyn FnMut(SpreadsheetModelMaterializeProgress) -> Result<(), String>,
) -> StorageResult<SpreadsheetModelCreated> {
    create_model_with_styles_internal(duckdb_root, input, styles, Some(on_progress))
}

/// Bounded import constructor used by file-format adapters. Workbook cells
/// pass through one private sink into DuckDB; neither this function nor the
/// caller retains a second workbook-sized cell graph. The immutable baseline
/// replaces the old cell-heavy import event as replay truth.
pub(crate) fn create_model_streaming<F>(
    duckdb_root: &Path,
    input: SpreadsheetModelStreamInput,
    context: &SpreadsheetOperationContext,
    produce: F,
) -> StorageResult<SpreadsheetModelCreated>
where
    F: FnOnce(&mut dyn FnMut(SpreadsheetModelStreamCell) -> StorageResult<()>) -> StorageResult<()>,
{
    fs::create_dir_all(duckdb_root)?;
    context.report(
        SpreadsheetOperationPhase::Importing,
        Some(0),
        None,
        "Preparing the workbook store",
    )?;
    let model_id = format!("sheet_model_{}", Uuid::new_v4().simple());
    let snapshot_id = format!("{model_id}_snapshot_1");
    let duckdb_path = duckdb_root.join(format!("{model_id}.duckdb"));
    let baseline_path = duckdb_root.join(format!("{model_id}.import-baseline.duckdb"));
    let now = Utc::now().to_rfc3339();
    let compatibility_input = SpreadsheetModelCreateInput {
        project_id: input.project_id,
        session_id: input.session_id,
        title: input.title,
        source_path: input.source_path,
        format: input.format,
        sheets: input
            .sheets
            .into_iter()
            .map(|sheet| SpreadsheetModelSheetInput {
                name: sheet.name,
                rows: Vec::new(),
                formulas: BTreeMap::new(),
                number_formats: BTreeMap::new(),
                start_row: Some(sheet.start_row.max(1)),
                start_column: Some(sheet.start_column.max(1)),
            })
            .collect(),
        sources: input.sources,
        imported_metadata: input.imported_metadata,
    };

    let result = (|| -> StorageResult<SpreadsheetModelCreated> {
        // Initialise the same normalized schema and workbook metadata as the
        // compatibility constructor, with no cell population.
        materialize_duckdb_model(
            &duckdb_path,
            &model_id,
            &compatibility_input,
            &now,
            &BTreeMap::new(),
            None,
        )?;
        let features = workbook_features_from_metadata(&compatibility_input.imported_metadata);
        let cell_count = append_streamed_import_cells(
            &duckdb_path,
            &model_id,
            &now,
            context,
            &features.array_formula_ranges,
            produce,
        )?;
        context.report(
            SpreadsheetOperationPhase::Committing,
            Some(cell_count as u64),
            Some(cell_count as u64),
            "Committing the imported workbook",
        )?;

        // CHECKPOINT closes the transaction/WAL view before the immutable
        // replay baseline is copied. The connection is evicted so Windows
        // never observes a live handle while copying or restoring it.
        {
            let connection = open_duckdb(&duckdb_path.to_string_lossy())?;
            let connection = connection.lock();
            // The cells arrived after the sources: link them now, so the
            // baseline a replay restores holds the links too.
            link_imported_source_cells(&connection, &model_id, &compatibility_input)?;
            connection.execute_batch("CHECKPOINT")?;
        }
        forget_duckdb_connection(&duckdb_path);
        fs::copy(&duckdb_path, &baseline_path)?;

        register_materialized_model(
            duckdb_root,
            model_id.clone(),
            snapshot_id,
            duckdb_path.clone(),
            now,
            compatibility_input,
            cell_count,
            Some(baseline_path.to_string_lossy().into_owned()),
        )
    })();

    if result.is_err() {
        forget_duckdb_connection(&duckdb_path);
        let _ = fs::remove_file(&duckdb_path);
        let _ = fs::remove_file(&baseline_path);
    }
    result
}

fn create_model_with_styles_internal(
    duckdb_root: &Path,
    input: SpreadsheetModelCreateInput,
    styles: &BTreeMap<String, BTreeMap<String, SpreadsheetCellStyle>>,
    on_progress: Option<&mut dyn FnMut(SpreadsheetModelMaterializeProgress) -> Result<(), String>>,
) -> StorageResult<SpreadsheetModelCreated> {
    std::fs::create_dir_all(duckdb_root)?;
    let model_id = format!("sheet_model_{}", Uuid::new_v4().simple());
    let snapshot_id = format!("{model_id}_snapshot_1");
    let duckdb_path = duckdb_root.join(format!("{model_id}.duckdb"));
    let now = Utc::now().to_rfc3339();

    let cell_count = match materialize_duckdb_model(
        &duckdb_path,
        &model_id,
        &input,
        &now,
        styles,
        on_progress,
    ) {
        Ok(cell_count) => cell_count,
        Err(error) => {
            DUCKDB_CONNECTIONS
                .lock()
                .retain(|(path, _)| path != &duckdb_path.to_string_lossy());
            let _ = fs::remove_file(&duckdb_path);
            return Err(error);
        }
    };
    register_materialized_model(
        duckdb_root,
        model_id,
        snapshot_id,
        duckdb_path,
        now,
        input,
        cell_count,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn register_materialized_model(
    duckdb_root: &Path,
    model_id: String,
    snapshot_id: String,
    duckdb_path: PathBuf,
    now: String,
    input: SpreadsheetModelCreateInput,
    cell_count: usize,
    baseline_duckdb_path: Option<String>,
) -> StorageResult<SpreadsheetModelCreated> {
    let source_package_path = retain_source_package(duckdb_root, &model_id, &input);
    // Import-affinity fingerprint: the same bytes `retain_source_package`
    // copies (hashed for every source format, so CSV imports dedup too).
    // None when the source file is absent — e.g. a created model bound to
    // a not-yet-existing target path.
    let source_hash = input
        .source_path
        .as_deref()
        .and_then(|source| source_file_hash(Path::new(source)));
    let SpreadsheetModelCreateInput {
        project_id,
        session_id,
        title,
        source_path,
        format,
        sheets,
        sources,
        imported_metadata,
    } = input;
    let title = clean_title(&title);
    let sheet_count = sheets.len();
    let source_count = sources.len();
    let import_payload = SpreadsheetModelImportEventPayload {
        title: title.clone(),
        source_path,
        format,
        sheets,
        sources,
        imported_metadata,
        sheet_count,
        cell_count,
        source_count,
        formula_import_revision: FORMULA_IMPORT_REVISION,
        number_format_import_revision: NUMBER_FORMAT_IMPORT_REVISION,
        chart_import_revision: CHART_IMPORT_REVISION,
        baseline_duckdb_path,
    };

    let source_ids = source_model_ids(&model_id, &import_payload.sources);
    let registration = db::with_db(|conn| {
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO spreadsheet_models (
                id, project_id, session_id, title, source_path, format, duckdb_path,
                active_snapshot_id, created_at, updated_at, archived_at, source_package_path,
                source_hash
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, NULL, ?10, ?11)",
            params![
                model_id,
                project_id,
                session_id,
                title,
                import_payload.source_path.as_deref(),
                import_payload.format.as_str(),
                duckdb_path.to_string_lossy(),
                snapshot_id,
                now,
                source_package_path,
                source_hash,
            ],
        )?;
        tx.execute(
            "INSERT INTO spreadsheet_snapshots (
                id, model_id, sequence, label, duckdb_path, summary, created_at
             ) VALUES (?1, ?2, 1, 'Imported', ?3, ?4, ?5)",
            params![
                snapshot_id,
                model_id,
                duckdb_path.to_string_lossy(),
                format!(
                    "Imported {} sheet(s) and {} populated cell(s).",
                    sheet_count, cell_count
                ),
                now,
            ],
        )?;
        tx.execute(
            "INSERT INTO spreadsheet_model_events (
                id, model_id, session_id, sequence, event_type, actor, payload_json, snapshot_id, created_at
             ) VALUES (?1, ?2, NULL, 1, 'spreadsheet_model.imported', 'system', ?3, ?4, ?5)",
            params![
                format!("{model_id}_event_1"),
                model_id,
                serde_json::to_string(&import_payload)?,
                snapshot_id,
                now,
            ],
        )?;
        for (source, source_id) in import_payload.sources.iter().zip(&source_ids) {
            tx.execute(
                "INSERT INTO spreadsheet_sources (
                    id, model_id, title, uri, source_type, anchor_json, excerpt, retrieved_at, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    source_id,
                    model_id,
                    clean_title(&source.title),
                    source.uri.as_deref(),
                    source.source_type.as_deref(),
                    source_anchor_json(source)?,
                    source.excerpt.as_deref(),
                    source.retrieved_at.as_deref(),
                    now,
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    });
    if let Err(error) = registration {
        forget_duckdb_connection(&duckdb_path);
        let _ = fs::remove_file(&duckdb_path);
        if let Some(path) = import_payload.baseline_duckdb_path.as_deref() {
            let _ = fs::remove_file(path);
        }
        if let Some(path) = source_package_path.as_deref() {
            let _ = fs::remove_file(path);
        }
        return Err(error);
    }

    Ok(SpreadsheetModelCreated {
        model_id,
        snapshot_id,
        duckdb_path: duckdb_path.to_string_lossy().into_owned(),
        sheet_count,
        cell_count,
    })
}

fn append_import_cell_styles(
    conn: &DuckConnection,
    model_id: &str,
    sheet_ids: &HashMap<String, String>,
    styles: &BTreeMap<String, BTreeMap<String, SpreadsheetCellStyle>>,
    now: &str,
) -> StorageResult<usize> {
    let mut count = 0usize;
    {
        let mut appender = conn.appender_with_columns(
            "cell_styles",
            &[
                "id",
                "model_id",
                "sheet_id",
                "cell_ref",
                "row_index",
                "column_index",
                "font_color",
                "bold",
                "italic",
                "underline",
                "fill_color",
                "border_json",
                "align_h",
                "align_v",
                "updated_at",
            ],
        )?;
        for (sheet_name, cells) in styles {
            let Some(sheet_id) = sheet_ids.get(sheet_name) else {
                continue;
            };
            for (cell_ref, style) in cells {
                if style.is_unstyled() || parse_cell_ref(cell_ref).is_none() {
                    continue;
                }
                let border_json = style
                    .borders
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?;
                appender.append_row(duck_params![
                    format!("style_{model_id}_{sheet_id}_{cell_ref}"),
                    model_id,
                    sheet_id.as_str(),
                    cell_ref.as_str(),
                    parse_cell_ref(cell_ref).map(|(_, row)| row as i64),
                    parse_cell_ref(cell_ref).map(|(col, _)| col as i64),
                    style.font_color.as_deref(),
                    style.bold,
                    style.italic,
                    style.underline,
                    style.fill_color.as_deref(),
                    border_json.as_deref(),
                    style.align_h.as_deref(),
                    style.align_v.as_deref(),
                    now,
                ])?;
                count += 1;
            }
        }
        appender.flush()?;
    }
    Ok(count)
}

/// Copy the imported workbook package beside the model's DuckDB file so
/// export can patch it in place (zip surgery) instead of rewriting the
/// workbook from the model. Only zip-based formats we can patch are
/// retained; a copy failure degrades to the rebuilt-workbook export path
/// and never fails the import.
fn retain_source_package(
    duckdb_root: &Path,
    model_id: &str,
    input: &SpreadsheetModelCreateInput,
) -> Option<String> {
    let source = input.source_path.as_deref()?.trim();
    let extension = Path::new(source)
        .extension()?
        .to_str()?
        .to_ascii_lowercase();
    if extension != "xlsx" && extension != "xlsm" {
        return None;
    }
    let destination = duckdb_root.join(format!("{model_id}.source_package.{extension}"));
    match fs::copy(source, &destination) {
        Ok(_) => Some(destination.to_string_lossy().into_owned()),
        Err(error) => {
            tracing::warn!(
                "Could not retain source package for {model_id} from {source}: {error}; \
                 exports will rebuild the workbook instead of patching it"
            );
            None
        }
    }
}

/// SHA-256 of a source file's bytes, hex-encoded. `None` when the file
/// cannot be read (absent, permissions) — a missing fingerprint just means
/// no import-affinity match, never a failed import.
pub(crate) fn source_file_hash(path: &Path) -> Option<String> {
    use std::io::{ErrorKind, Read};

    let mut file = fs::File::open(path).ok()?;
    let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => digest.update(&buffer[..count]),
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    Some(
        digest
            .finish()
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

/// An active model's bound source/target and applied ledger batches.
/// Includes imports: an existing source file does not contain pending edits.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelBinding {
    pub title: String,
    pub source_path: String,
    pub applied_batches: usize,
}

/// Read-only binding metadata. The caller owns whether this model has
/// unexported edits; path existence is not evidence of export freshness.
pub fn model_binding(model_id: &str) -> StorageResult<Option<ModelBinding>> {
    let model_id = clean_required(model_id, "modelId")?;
    db::with_db(|conn| {
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT title, source_path FROM spreadsheet_models
                 WHERE id = ?1 AND archived_at IS NULL
                   AND source_path IS NOT NULL",
                params![model_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((title, source_path)) = row else {
            return Ok(None);
        };
        let applied_batches = model_applied_batch_count(conn, &model_id)?;
        Ok(Some(ModelBinding {
            title,
            source_path,
            applied_batches,
        }))
    })
}

/// The active model CREATED against this target path (`source_hash` is
/// None because no file was ever imported). Its file appears on disk only at
/// export, so a caller that re-opens the bound path before then has nothing
/// to import — this lookup hands back the model it already built.
pub fn find_bound_created_model(source_path: &str) -> StorageResult<Option<SpreadsheetModelReuse>> {
    let source_path = clean_required(source_path, "sourcePath")?;
    db::with_db(|conn| {
        let model_id: Option<String> = conn
            .query_row(
                "SELECT id FROM spreadsheet_models
                 WHERE archived_at IS NULL AND source_hash IS NULL
                   AND source_path = ?1
                 ORDER BY updated_at DESC LIMIT 1",
                params![source_path],
                |row| row.get(0),
            )
            .optional()?;
        let Some(model_id) = model_id else {
            return Ok(None);
        };
        let applied_batches = model_applied_batch_count(conn, &model_id)?;
        Ok(Some(SpreadsheetModelReuse {
            model_id,
            applied_batches,
        }))
    })
}

/// Import affinity lookup: the most recently updated active model imported
/// from the same source path whose recorded `source_hash` matches the
/// file's current bytes. A hash mismatch (file changed since import) or a
/// model with no recorded hash returns `None` — the caller imports fresh.
/// Truncated models are never reused: reusing one would make it impossible
/// to re-import the unchanged file with a larger row cap.
pub fn find_reusable_model(
    source_path: &str,
    source_hash: &str,
) -> StorageResult<Option<SpreadsheetModelReuse>> {
    let source_path = clean_required(source_path, "sourcePath")?;
    let source_hash = clean_required(source_hash, "sourceHash")?;
    db::with_db(|conn| {
        let model_id: Option<String> = conn
            .query_row(
                "SELECT id FROM spreadsheet_models
                 WHERE archived_at IS NULL AND truncated = 0
                   AND source_path = ?1 AND source_hash = ?2
                 ORDER BY updated_at DESC LIMIT 1",
                params![source_path, source_hash],
                |row| row.get(0),
            )
            .optional()?;
        let Some(model_id) = model_id else {
            return Ok(None);
        };
        let applied_batches = model_applied_batch_count(conn, &model_id)?;
        Ok(Some(SpreadsheetModelReuse {
            model_id,
            applied_batches,
        }))
    })
}

/// Resolve an old or current exported filename to the authoritative live
/// Workbench session for that spreadsheet family. A model with durable edits
/// wins over a newer untouched duplicate left by an interrupted reopen; among
/// equally edited candidates the newest session wins. Only models explicitly
/// linked to an active Workbench session qualify.
pub fn find_live_workbench_model_for_version_family(
    source_path: &str,
) -> StorageResult<Option<LiveSpreadsheetModel>> {
    let source_path = clean_required(source_path, "sourcePath")?;
    let Some(requested_family) = spreadsheet_version_family_key(&source_path) else {
        return Ok(None);
    };
    db::with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT m.id, m.source_path, c.source_path
             FROM spreadsheet_models m
             JOIN workbench_sessions c ON c.id = m.session_id
             WHERE m.archived_at IS NULL AND c.archived_at IS NULL
               AND c.kind = 'spreadsheet'
             ORDER BY c.updated_at DESC, m.updated_at DESC, m.created_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        let mut preferred = None;
        for row in rows {
            let (model_id, model_source_path, session_source_path) = row?;
            let matches_family = session_source_path
                .as_deref()
                .and_then(spreadsheet_version_family_key)
                .as_ref()
                == Some(&requested_family)
                || model_source_path
                    .as_deref()
                    .and_then(spreadsheet_version_family_key)
                    .as_ref()
                    == Some(&requested_family);
            if !matches_family {
                continue;
            }
            let source_path = session_source_path
                .filter(|path| !path.trim().is_empty())
                .or(model_source_path)
                .unwrap_or_else(|| source_path.clone());
            let applied_batches = model_applied_batch_count(conn, &model_id)?;
            let candidate = LiveSpreadsheetModel {
                applied_batches,
                model_id,
                source_path,
            };
            preferred = Some(prefer_live_workbench_candidate(preferred, candidate));
        }
        Ok(preferred)
    })
}

/// Candidates arrive newest-first. Preserve that ordering except when the
/// current choice is untouched and a later candidate contains durable work.
fn prefer_live_workbench_candidate(
    current: Option<LiveSpreadsheetModel>,
    candidate: LiveSpreadsheetModel,
) -> LiveSpreadsheetModel {
    match current {
        None => candidate,
        Some(current) if current.applied_batches == 0 && candidate.applied_batches > 0 => candidate,
        Some(current) => current,
    }
}

/// Ledger batches applied since import. 0 means untouched: the projection
/// is still the import truth, so the retained source package is a
/// byte-perfect export (`export.rs` unedited-save idempotence).
pub fn model_applied_batches(model_id: &str) -> StorageResult<usize> {
    let model_id = clean_required(model_id, "modelId")?;
    db::with_db(|conn| model_applied_batch_count(conn, &model_id))
}

fn model_applied_batch_count(conn: &rusqlite::Connection, model_id: &str) -> StorageResult<usize> {
    // Engine batch events plus the legacy single-operation events both
    // count as "batches applied since import".
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM spreadsheet_model_events
         WHERE model_id = ?1
           AND event_type IN (?2, 'spreadsheet_model.operation_applied')",
        params![model_id, OPERATIONS_APPLIED_EVENT_TYPE],
        |row| row.get(0),
    )?)
}

use crate::storage::artifact_versions::version_family_key as spreadsheet_version_family_key;

/// Record that at least one sheet hit the import row cap. Kept out of
/// `create_model`'s input so the 20+ existing construction sites (tests,
/// script/export fixtures) stay untouched; the flag is model metadata, not
/// ledger state, so replay determinism is unaffected.
pub fn mark_model_truncated(model_id: &str) -> StorageResult<()> {
    let model_id = clean_required(model_id, "modelId")?;
    db::with_db(|conn| {
        conn.execute(
            "UPDATE spreadsheet_models SET truncated = 1 WHERE id = ?1",
            params![model_id],
        )?;
        Ok(())
    })
}

/// Record a written export in the model's DuckDB `exports` table.
/// `content_hash` (SHA-256 of the produced file's bytes) is what conflict
/// detection reads back: an on-disk file matching a recorded hash is a
/// safe self-overwrite. Note the exports table is a materialized
/// projection — a ledger replay (`restore_model_from_events`) clears it,
/// after which overwriting a prior export is refused (fails safe) until
/// the user picks a new path or re-imports.
pub(crate) fn record_model_export(
    model_id: &str,
    snapshot_id: Option<&str>,
    format: &str,
    path: &str,
    content_hash: &str,
    ledger_sequence: Option<i64>,
) -> StorageResult<()> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    conn.execute(
        "INSERT INTO exports (
            id, model_id, snapshot_id, format, path, manifest_json, content_hash, created_at,
            ledger_sequence
         ) VALUES (?1, ?2, ?3, ?4, ?5, '{}', ?6, ?7, ?8)",
        duck_params![
            format!("export_{}", Uuid::new_v4().simple()),
            record.model_id.as_str(),
            snapshot_id,
            format,
            path,
            content_hash,
            Utc::now().to_rfc3339(),
            ledger_sequence,
        ],
    )?;
    Ok(())
}

/// Whether the model holds edits that the file at `path` does not. The file
/// is the one the model was opened from or one it wrote; without a path the
/// question is whether any workbook holds the edits.
/// A values-only export cannot preserve the workbook, even at the source path.
/// Reconcile events are not edits: they only recalculate what the workbook already says.
pub fn model_has_unsaved_changes(model_id: &str, path: Option<&str>) -> StorageResult<bool> {
    let record = get_model_record(model_id)?;
    let latest_edit = db::with_db(|conn| {
        Ok(conn
            .query_row(
                "SELECT sequence, created_at FROM spreadsheet_model_events
                 WHERE model_id = ?1 AND event_type = ?2
                 ORDER BY sequence DESC LIMIT 1",
                params![record.model_id, OPERATIONS_APPLIED_EVENT_TYPE],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?)
    })?;
    let Some((edit_sequence, edited_at)) = latest_edit else {
        return Ok(false);
    };
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.read_lock();
    let mut stmt = conn.prepare(
        "SELECT path, ledger_sequence, created_at FROM exports
         WHERE model_id = ?1 AND format = 'xlsx'",
    )?;
    let mut rows = stmt.query(duck_params![record.model_id.as_str()])?;
    while let Some(row) = rows.next()? {
        let Some(written) = row.get::<_, Option<String>>(0)? else {
            continue;
        };
        let holds_edits = match row.get::<_, Option<i64>>(1)? {
            Some(sequence) => sequence >= edit_sequence,
            // Written before the position was recorded: go by the clock.
            None => row.get::<_, String>(2)? >= edited_at,
        };
        if holds_edits && path.is_none_or(|path| paths_refer_to_same_file(&written, path)) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Content hashes of every export this model previously wrote to `path`.
pub(crate) fn model_export_content_hashes(
    model_id: &str,
    path: &str,
) -> StorageResult<Vec<String>> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    let mut stmt = conn.prepare(
        "SELECT content_hash FROM exports
         WHERE model_id = ?1 AND path = ?2 AND content_hash IS NOT NULL",
    )?;
    let mut rows = stmt.query(duck_params![record.model_id.as_str(), path])?;
    let mut hashes = Vec::new();
    while let Some(row) = rows.next()? {
        hashes.push(row.get::<_, String>(0)?);
    }
    Ok(hashes)
}

/// Path of the retained original package for zip-surgery export: `Some`
/// only when the model was imported from an .xlsx/.xlsm and the retained
/// copy still exists on disk.
pub fn model_source_package(model_id: &str) -> StorageResult<Option<String>> {
    Ok(model_recorded_source_package(model_id)?.filter(|package| Path::new(package).is_file()))
}

/// The retained package path recorded at import, whether or not the file
/// still exists. Export tells "never retained" from "retained but gone";
/// every other caller wants [`model_source_package`].
pub fn model_recorded_source_package(model_id: &str) -> StorageResult<Option<String>> {
    let model_id = clean_required(model_id, "modelId")?;
    db::with_db(|conn| {
        Ok(conn
            .query_row(
                "SELECT source_package_path FROM spreadsheet_models
                 WHERE id = ?1 AND archived_at IS NULL",
                params![model_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    })
}

/// Title of an active (non-archived) model, for deriving export filenames.
pub fn model_title(model_id: &str) -> StorageResult<String> {
    let model_id = clean_required(model_id, "modelId")?;
    db::with_db(|conn| {
        let title: Option<String> = conn
            .query_row(
                "SELECT title FROM spreadsheet_models
                 WHERE id = ?1 AND archived_at IS NULL",
                params![model_id],
                |row| row.get(0),
            )
            .optional()?;
        title.ok_or_else(|| format!("Spreadsheet model not found: {model_id}").into())
    })
}

/// Canonical current worksheet order for lightweight UI catalogues.
pub fn model_sheet_names(model_id: &str) -> StorageResult<Vec<String>> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    sheet_names_in_order(&conn, &record.model_id)
}

pub fn link_model_to_session(
    model_id: &str,
    session_id: &str,
    project_id: Option<&str>,
) -> StorageResult<()> {
    let model_id = clean_required(model_id, "modelId")?;
    let session_id = clean_required(session_id, "sessionId")?;
    let now = Utc::now().to_rfc3339();
    db::with_db(|conn| {
        conn.execute(
            "UPDATE spreadsheet_models
             SET session_id = ?1,
                 project_id = COALESCE((SELECT id FROM projects WHERE id = ?2), project_id),
                 updated_at = ?3
             WHERE id = ?4",
            params![session_id, project_id, now, model_id],
        )?;
        Ok(())
    })
}

/// True only when `path` is the model's bound source or a path recorded by
/// that model's export ledger. Used by Workroom -> Workbench handoff to bind
/// an existing live model without allowing artifact metadata to associate
/// an unrelated file and model.
pub fn model_has_artifact_path(model_id: &str, path: &str) -> StorageResult<bool> {
    let record = get_model_record(model_id)?;
    let matches = |candidate: &str| paths_refer_to_same_file(candidate, path);
    if record.source_path.as_deref().is_some_and(matches) {
        return Ok(true);
    }
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    let mut stmt =
        conn.prepare("SELECT path FROM exports WHERE model_id = ?1 ORDER BY created_at DESC")?;
    let mut rows = stmt.query(duck_params![record.model_id.as_str()])?;
    while let Some(row) = rows.next()? {
        let exported_path: String = row.get(0)?;
        if matches(&exported_path) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Title of a live (unarchived) spreadsheet model whose source file is
/// `path`, if one exists.
///
/// IronCalc plus the op ledger is the only authority that may change a
/// workbook GlassWork has open: edits made behind its back are invisible to
/// undo, provenance, and recalculation, and the next export would silently
/// overwrite them. Callers that can write arbitrary files (the Python tool)
/// use this to refuse such a write instead of relying on prompt discipline.
pub fn live_model_title_for_path(path: &str) -> StorageResult<Option<String>> {
    let path = path.trim();
    if path.is_empty() {
        return Ok(None);
    }
    db::with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT COALESCE(m.title, ''), m.source_path
             FROM spreadsheet_models m
             WHERE m.archived_at IS NULL AND m.source_path IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (title, source_path) = row?;
            if paths_refer_to_same_file(&source_path, path) {
                return Ok(Some(if title.trim().is_empty() {
                    source_path
                } else {
                    title
                }));
            }
        }
        Ok(None)
    })
}

fn paths_refer_to_same_file(left: &str, right: &str) -> bool {
    let left = Path::new(left);
    let right = Path::new(right);
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

/// Every sheet's display values in memory. `max_rows` caps the rows of each
/// sheet; `None` projects them all.
pub fn project_model(
    model_id: &str,
    max_rows: Option<usize>,
) -> StorageResult<SpreadsheetModelProjection> {
    let workbook_owner = super::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    let mut sheets_stmt = conn.prepare(
        "SELECT id, name, start_row, start_column, frozen_rows, frozen_columns, tab_color
         FROM sheets
         WHERE model_id = ?1
         ORDER BY sheet_index",
    )?;
    let mut sheet_rows = sheets_stmt.query(duck_params![record.model_id.as_str()])?;
    let mut sheets = Vec::new();
    while let Some(row) = sheet_rows.next()? {
        let sheet_id: String = row.get(0)?;
        let name: String = row.get(1)?;
        let start_row: i64 = row.get(2)?;
        let start_column: i64 = row.get(3)?;
        let frozen_rows: i64 = row.get(4)?;
        let frozen_columns: i64 = row.get(5)?;
        let tab_color: Option<String> = row.get(6)?;
        sheets.push(project_sheet(
            &conn,
            ProjectSheetRequest {
                model_id: &record.model_id,
                sheet_id: &sheet_id,
                name,
                start_row: start_row.max(1) as usize,
                start_column: start_column.max(1) as usize,
                frozen_rows: frozen_rows.max(0) as usize,
                frozen_columns: frozen_columns.max(0) as usize,
                tab_color,
                max_rows,
            },
        )?);
    }

    let named_ranges = list_named_ranges_from_conn(&conn, &record.model_id)?;

    Ok(SpreadsheetModelProjection {
        model_id: record.model_id,
        snapshot_id: record.active_snapshot_id,
        duckdb_path: record.duckdb_path,
        sheets,
        named_ranges,
    })
}

/// Stream the complete model in sheet/cell order for rebuilt exports.
/// The callback owns serialization; storage owns DuckDB layout and legacy
/// coordinate repair. Memory is bounded by one row plus the small dimension
/// vectors of the current sheet.
pub(crate) fn stream_model_for_export(
    model_id: &str,
    mut emit: impl FnMut(SpreadsheetModelExportEvent) -> StorageResult<()>,
) -> StorageResult<()> {
    let record = get_model_record(model_id)?;
    // The legacy rows API supplied display strings, not typed formula
    // results. Streaming imports retain native scalar types in their
    // immutable baseline; engine edits retain calculated_value_json.
    // Read only this existing provenance field, not the cell-heavy payload.
    let typed_import = db::with_db(|conn| {
        Ok(conn.query_row(
            "SELECT json_extract(payload_json, '$.baselineDuckdbPath') IS NOT NULL
                 OR json_extract(payload_json, ?2) IS NOT NULL
             FROM spreadsheet_model_events
             WHERE model_id = ?1 AND event_type = 'spreadsheet_model.imported'
             ORDER BY sequence LIMIT 1",
            params![
                record.model_id,
                format!("$.importedMetadata.\"{FORMULA_CACHE_VALUES_METADATA_KEY}\"")
            ],
            |row| row.get::<_, bool>(0),
        )?)
    })?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.read_lock();
    let mut sheets_stmt = conn.prepare(
        "SELECT id, name, frozen_rows, frozen_columns, tab_color, visibility
         FROM sheets WHERE model_id = ?1 ORDER BY sheet_index",
    )?;
    let mut array_ranges = model_array_ranges(&conn, &record.model_id)?;
    let mut sheet_rows = sheets_stmt.query(duck_params![record.model_id.as_str()])?;
    while let Some(sheet_row) = sheet_rows.next()? {
        let sheet_id: String = sheet_row.get(0)?;
        let sheet_name: String = sheet_row.get(1)?;
        // Migration-added column: read defensively; an absent value means
        // visible, matching the import-side contract.
        let visibility: Option<String> = sheet_row.get(5)?;
        let mut column_widths_stmt = conn.prepare(
            "SELECT col, width FROM column_widths
             WHERE model_id = ?1 AND sheet_id = ?2 ORDER BY col",
        )?;
        let column_widths = column_widths_stmt
            .query_map(
                duck_params![record.model_id.as_str(), sheet_id.as_str()],
                |row| Ok((row.get::<_, i64>(0)?.max(1) as u32, row.get(1)?)),
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let mut row_heights_stmt = conn.prepare(
            "SELECT row, height FROM row_heights
             WHERE model_id = ?1 AND sheet_id = ?2 ORDER BY row",
        )?;
        let row_heights = row_heights_stmt
            .query_map(
                duck_params![record.model_id.as_str(), sheet_id.as_str()],
                |row| Ok((row.get::<_, i64>(0)?.max(1) as u32, row.get(1)?)),
            )?
            .collect::<Result<Vec<_>, _>>()?;
        emit(SpreadsheetModelExportEvent::Sheet(
            SpreadsheetModelExportSheet {
                name: sheet_name,
                frozen_rows: sheet_row.get::<_, i64>(2)?.max(0) as usize,
                frozen_columns: sheet_row.get::<_, i64>(3)?.max(0) as usize,
                tab_color: sheet_row.get(4)?,
                column_widths,
                row_heights,
                // Unknown stored tokens fail open to Visible, matching the
                // import-side contract.
                visibility: visibility
                    .as_deref()
                    .map(SheetVisibility::from_storage_token)
                    .unwrap_or_default(),
            },
        ))?;

        // First arm carries every occupied cell and any matching style.
        // Second arm adds style-only cells. UNION ALL keeps one row per
        // address without materializing an intermediate Rust map.
        let mut cells_stmt = conn.prepare(
            "SELECT c.row_index, c.column_index, c.cell_ref,
                    COALESCE(c.display_value, ''),
                    CASE WHEN c.formula IS NULL THEN c.value_json
                         ELSE COALESCE(cv.calculated_value_json, c.value_json) END,
                    c.formula, c.number_format,
                    st.cell_ref, st.font_color, st.bold, st.italic, st.underline,
                    st.fill_color, st.border_json, st.align_h, st.align_v,
                    cv.calculated_value_json IS NOT NULL, c.value_type
             FROM cells c
             LEFT JOIN cell_values cv
               ON cv.model_id = c.model_id AND cv.sheet_id = c.sheet_id
              AND cv.cell_ref = c.cell_ref
             LEFT JOIN cell_styles st
               ON st.model_id = c.model_id AND st.sheet_id = c.sheet_id
              AND st.cell_ref = c.cell_ref
             WHERE c.model_id = ?1 AND c.sheet_id = ?2
             UNION ALL
             SELECT st.row_index, st.column_index, st.cell_ref,
                    '', NULL, NULL, NULL,
                    st.cell_ref, st.font_color, st.bold, st.italic, st.underline,
                    st.fill_color, st.border_json, st.align_h, st.align_v, FALSE, NULL
             FROM cell_styles st
             LEFT JOIN cells c
               ON c.model_id = st.model_id AND c.sheet_id = st.sheet_id
              AND c.cell_ref = st.cell_ref
             WHERE st.model_id = ?1 AND st.sheet_id = ?2 AND c.cell_ref IS NULL
             ORDER BY 1, 2",
        )?;
        let mut cells =
            cells_stmt.query(duck_params![record.model_id.as_str(), sheet_id.as_str()])?;
        while let Some(row) = cells.next()? {
            let cell_ref: String = row.get(2)?;
            let parsed = parse_cell_ref(&cell_ref);
            let row_index = row
                .get::<_, Option<i64>>(0)?
                .or_else(|| parsed.map(|(_, row)| row as i64))
                .unwrap_or(1)
                .max(1);
            let column_index = row
                .get::<_, Option<i64>>(1)?
                .or_else(|| parsed.map(|(column, _)| column as i64))
                .unwrap_or(1)
                .max(1);
            let export_row = u32::try_from(row_index.saturating_sub(1))
                .map_err(|_| format!("Cell {cell_ref} exceeds the XLSX row coordinate limit"))?;
            let export_column = u16::try_from(column_index.saturating_sub(1))
                .map_err(|_| format!("Cell {cell_ref} exceeds the XLSX column coordinate limit"))?;
            let style = if row.get::<_, Option<String>>(7)?.is_some() {
                Some(SpreadsheetCellStyle {
                    font_color: row.get(8)?,
                    bold: row.get(9)?,
                    italic: row.get(10)?,
                    underline: row.get(11)?,
                    fill_color: row.get(12)?,
                    borders: borders_from_json(row.get(13)?),
                    align_h: row.get(14)?,
                    align_v: row.get(15)?,
                })
            } else {
                None
            };
            let formula: Option<String> = row.get(5)?;
            let mut value_json = row
                .get::<_, Option<String>>(4)?
                .map(|raw| serde_json::from_str(&raw))
                .transpose()?;
            if !typed_import
                && formula.is_some()
                && !row.get::<_, bool>(16)?
                && matches!(value_json, Some(Value::String(_)))
            {
                // Preserve historical display inference only for untouched
                // legacy caches. Native and calculated text stays text,
                // even when it resembles a number or boolean.
                value_json = None;
            }
            let array_range = array_ranges.remove(&(sheet_id.clone(), cell_ref));
            emit(SpreadsheetModelExportEvent::Cell(
                SpreadsheetModelExportCell {
                    row: export_row,
                    column: export_column,
                    display_value: row.get(3)?,
                    value_json,
                    value_type: row.get(17)?,
                    formula,
                    number_format: row.get(6)?,
                    style,
                    array_range,
                },
            ))?;
        }
        // Comments can belong to otherwise empty cells. Group only one
        // address at a time: Excel Notes hold one body per address, while
        // the model can retain several attributed comment records.
        let mut comments_stmt = conn.prepare(&format!(
            "SELECT cell_ref, author, body FROM ({MODEL_NOTE_ROWS_SQL}) WHERE sheet_id = ?2
             ORDER BY cell_ref, created_at, ord"
        ))?;
        let mut rows = comments_stmt.query(duck_params![record.model_id.as_str(), sheet_id])?;
        let mut note_ref: Option<String> = None;
        let mut comments = Vec::new();
        while let Some(row) = rows.next()? {
            let cell_ref: String = row.get(0)?;
            if note_ref
                .as_ref()
                .is_some_and(|previous| previous != &cell_ref)
            {
                emit(SpreadsheetModelExportEvent::Note {
                    cell_ref: note_ref.take().unwrap(),
                    comments: std::mem::take(&mut comments),
                })?;
            }
            note_ref = Some(cell_ref);
            comments.push((row.get(1)?, row.get(2)?));
        }
        if let Some(cell_ref) = note_ref {
            emit(SpreadsheetModelExportEvent::Note { cell_ref, comments })?;
        }
    }
    Ok(())
}

/// Stream one sheet's display values row by row, the first sheet when
/// `sheet_name` is `None`. Blank rows and cells inside the sheet's extent are
/// emitted as empty text, so memory is bounded by one row. Returns the sheet's
/// name and the number of rows its extent holds.
pub(crate) fn stream_sheet_rows(
    model_id: &str,
    sheet_name: Option<&str>,
    mut emit: impl FnMut(&[String]) -> StorageResult<()>,
) -> StorageResult<(String, usize)> {
    let workbook_owner = super::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.read_lock();
    let mut sheets_stmt = conn.prepare(
        "SELECT id, name, start_row, start_column FROM sheets
         WHERE model_id = ?1 ORDER BY sheet_index",
    )?;
    let mut sheets = sheets_stmt
        .query_map(duck_params![record.model_id.as_str()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?.max(1),
                row.get::<_, i64>(3)?.max(1),
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter();
    let (sheet_id, name, start_row, start_column) = match sheet_name {
        Some(wanted) => sheets
            .find(|(_, name, _, _)| name == wanted)
            .ok_or_else(|| format!("Sheet '{wanted}' was not found in the spreadsheet model."))?,
        None => sheets
            .next()
            .ok_or("Spreadsheet model has no sheets to export.")?,
    };
    // An edit can land above or left of where the imported data started.
    let (first_row, last_row, first_column, last_column) = conn.query_row(
        "SELECT MIN(row_index), MAX(row_index), MIN(column_index), MAX(column_index)
         FROM cells WHERE model_id = ?1 AND sheet_id = ?2",
        duck_params![record.model_id.as_str(), sheet_id.as_str()],
        |row| {
            Ok((
                row.get::<_, Option<i64>>(0)?
                    .map_or(start_row, |first| first.clamp(1, start_row)),
                row.get::<_, Option<i64>>(1)?
                    .map_or(start_row, |last| last.max(start_row)),
                row.get::<_, Option<i64>>(2)?
                    .map_or(start_column, |first| first.clamp(1, start_column)),
                row.get::<_, Option<i64>>(3)?
                    .map_or(start_column, |last| last.max(start_column)),
            ))
        },
    )?;

    let mut cells_stmt = conn.prepare(
        "SELECT row_index, column_index, COALESCE(display_value, '')
         FROM cells
         WHERE model_id = ?1 AND sheet_id = ?2
         ORDER BY row_index, column_index",
    )?;
    let mut cells = cells_stmt.query(duck_params![record.model_id.as_str(), sheet_id.as_str()])?;
    let mut values = vec![String::new(); (last_column - first_column + 1) as usize];
    let mut current_row = first_row;
    while let Some(cell) = cells.next()? {
        let row_index = cell.get::<_, i64>(0)?.max(1);
        let column_index = cell.get::<_, i64>(1)?.max(1);
        while current_row < row_index {
            emit(&values)?;
            values.iter_mut().for_each(String::clear);
            current_row += 1;
        }
        values[(column_index - first_column) as usize] = cell.get(2)?;
    }
    while current_row <= last_row {
        emit(&values)?;
        values.iter_mut().for_each(String::clear);
        current_row += 1;
    }
    Ok((name, (last_row - first_row + 1) as usize))
}

/// Count populated/materialized cells without projecting their contents.
/// Large-workbook admission uses this cheap query to keep the calculation
/// engine cold while the packed grid and SQL projection remain available.
pub fn model_populated_cell_count(model_id: &str) -> StorageResult<usize> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM cells WHERE model_id = ?1",
        duck_params![record.model_id.as_str()],
        |row| row.get(0),
    )?;
    Ok(count.max(0) as usize)
}

/// Whether any formula cell's result kind is unknown: a display-only cache
/// whose kind neither the source nor the engine stated, so "#DIV/0!" could
/// be an error or text.
pub(crate) fn model_has_untyped_formula_results(model_id: &str) -> StorageResult<bool> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM cells
             WHERE model_id = ?1 AND formula IS NOT NULL AND value_type IS NULL)",
        duck_params![record.model_id.as_str()],
        |row| row.get(0),
    )?)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveCell {
    pub sheet_name: String,
    pub cell_ref: String,
    pub display_value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_type: Option<String>,
    pub formula: Option<String>,
    pub number_format: Option<String>,
    pub calculated_value_json: Option<Value>,
    pub source_id: Option<String>,
    pub assumption_id: Option<String>,
}

pub fn read_live_cells(
    model_id: &str,
    refs: &[(Option<String>, String)],
) -> StorageResult<Vec<LiveCell>> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.read_lock();
    let mut cells = Vec::new();
    for (sheet_name, cell_ref) in refs {
        let Some((column, row_index)) = parse_cell_ref(cell_ref) else {
            continue;
        };
        let canonical_ref = format!("{}{}", column_label_one_based(column), row_index);
        // The cells table is sparse: a valid blank has no row. Resolve its
        // sheet and imported extent separately from its value, and never pick
        // an arbitrary sheet for an ambiguous unqualified reference.
        let mut sheets = conn.prepare(
            "SELECT name, start_row, start_column, row_count, column_count
             FROM sheets WHERE model_id=?1 AND (?2 IS NULL OR name=?2)
             ORDER BY sheet_index LIMIT 2",
        )?;
        let sheet_matches = sheets
            .query_map(
                duck_params![record.model_id.as_str(), sheet_name.as_deref()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let [(resolved_sheet, start_row, start_column, row_count, column_count)] =
            sheet_matches.as_slice()
        else {
            continue;
        };
        let sql = "SELECT c.sheet_name, c.cell_ref, c.display_value, c.formula,
                          c.number_format, cv.calculated_value_json, c.source_id,
                          c.assumption_id, c.value_type
                   FROM cells c
                   LEFT JOIN cell_values cv
                     ON cv.model_id=c.model_id AND cv.sheet_id=c.sheet_id
                    AND cv.cell_ref=c.cell_ref
                   WHERE c.model_id=?1 AND UPPER(c.cell_ref)=UPPER(?2)
                     AND (?3 IS NULL OR c.sheet_name=?3)
                   ORDER BY c.sheet_name LIMIT 1";
        let mut stmt = conn.prepare(sql)?;
        let mut rows = stmt.query(duck_params![
            record.model_id.as_str(),
            canonical_ref.as_str(),
            resolved_sheet.as_str()
        ])?;
        if let Some(row) = rows.next()? {
            let calculated: Option<String> = row.get(5)?;
            cells.push(LiveCell {
                sheet_name: row.get(0)?,
                cell_ref: row.get(1)?,
                display_value: row.get(2)?,
                value_type: row.get(8)?,
                formula: row.get(3)?,
                number_format: row.get(4)?,
                calculated_value_json: calculated
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?,
                source_id: row.get(6)?,
                assumption_id: row.get(7)?,
            });
        } else if (row_index as i64) >= *start_row
            && (row_index as i64) < start_row.saturating_add(*row_count)
            && (column as i64) >= *start_column
            && (column as i64) < start_column.saturating_add(*column_count)
        {
            cells.push(LiveCell {
                sheet_name: resolved_sheet.clone(),
                cell_ref: canonical_ref,
                display_value: Some(String::new()),
                value_type: None,
                formula: None,
                number_format: None,
                calculated_value_json: None,
                source_id: None,
                assumption_id: None,
            });
        }
    }
    Ok(cells)
}

pub fn resolve_named_range(
    model_id: &str,
    name: &str,
) -> StorageResult<Option<SpreadsheetNamedRange>> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.read_lock();
    Ok(list_named_ranges_from_conn(&conn, &record.model_id)?
        .into_iter()
        .find(|range| range.name.eq_ignore_ascii_case(name)))
}

/// Every defined name of a model whose sheets still exist.
pub(crate) fn model_named_ranges(model_id: &str) -> StorageResult<Vec<SpreadsheetNamedRange>> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.read_lock();
    list_named_ranges_from_conn(&conn, &record.model_id)
}

fn list_named_ranges_from_conn(
    conn: &DuckConnection,
    model_id: &str,
) -> StorageResult<Vec<SpreadsheetNamedRange>> {
    let mut stmt = conn.prepare(
        "SELECT n.name, n.range_ref, target.name, scope.name, n.hidden
         FROM named_ranges n
         JOIN sheets target ON target.id = n.sheet_id
         LEFT JOIN sheets scope ON scope.id = n.scope_sheet_id
         WHERE n.model_id = ?1 AND (n.scope_sheet_id IS NULL OR scope.id IS NOT NULL)
         ORDER BY n.name, COALESCE(scope.sheet_index, 0)",
    )?;
    let rows = stmt.query_map(duck_params![model_id], |row| {
        Ok(SpreadsheetNamedRange {
            name: row.get(0)?,
            range_ref: row.get(1)?,
            sheet_name: row.get(2)?,
            scope_sheet_name: row.get(3)?,
            hidden: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// Run `body` against a model's projection connection.
///
/// Domain code that needs a real query should take this rather than opening
/// the database itself: fourteen modules currently call `open_duckdb`
/// directly and hand-write SQL against a schema this module owns.
pub fn with_model_connection<T>(
    model_id: &str,
    body: impl FnOnce(&DuckConnection) -> Result<T, Box<dyn std::error::Error + Send + Sync>>,
) -> StorageResult<T> {
    let workbook_owner = super::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let guard = conn.lock();
    body(&guard)
}

pub fn query_model(
    model_id: &str,
    sql: &str,
    max_rows: usize,
) -> StorageResult<SpreadsheetModelQueryResult> {
    let workbook_owner = super::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    let record = get_model_record(model_id)?;
    let cleaned = read_only_sql(sql)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    // Raw analytical reads must not queue behind the viewport/apply
    // connection. A grid fetch or projection transaction can legitimately
    // hold that connection for tens of milliseconds; DuckDB supports
    // sibling connections to the same database instance, so SQL gets its
    // own read connection. Do not cache arbitrary Code-panel statements:
    // ledger replay can replace projection state while this connection
    // remains alive, and DuckDB's cached prepared statements are not safe
    // across that schema/data reconstruction boundary.
    let conn = conn.read_lock();
    in_read_only_transaction(&conn, || run_model_query(&conn, &record, cleaned, max_rows))
}

/// Runs `body` in a transaction DuckDB itself refuses to write in, and always
/// closes it. The parser check in `require_query_expression` is the first
/// lock; this one does not depend on how the statement is spelled.
fn in_read_only_transaction<T>(
    conn: &DuckConnection,
    body: impl FnOnce() -> StorageResult<T>,
) -> StorageResult<T> {
    conn.execute_batch("BEGIN TRANSACTION READ ONLY")?;
    let result = body();
    // Nothing was written, so there is nothing to commit. An open transaction
    // would block every later query, so failing to close it is an error too.
    let closed = conn.execute_batch("ROLLBACK");
    let value = result?;
    closed?;
    Ok(value)
}

/// Accepts only what DuckDB's own grammar allows inside `FROM (...)`: a
/// SELECT, WITH ... SELECT, VALUES, SHOW, DESCRIBE or SUMMARIZE. Every write,
/// ATTACH, INSTALL, COPY, SET and PRAGMA is a syntax error there, however it
/// is spaced or prefixed. Preparing binds the statement without running it.
fn require_query_expression(conn: &DuckConnection, sql: &str) -> StorageResult<()> {
    conn.prepare(&format!("SELECT * FROM (\n{sql}\n) glasswork_query"))
        .map(drop)
        .map_err(|error| {
            format!("Spreadsheet model queries must be one read-only query: {error}").into()
        })
}

fn run_model_query(
    conn: &DuckConnection,
    record: &SpreadsheetModelRecord,
    cleaned: &str,
    max_rows: usize,
) -> StorageResult<SpreadsheetModelQueryResult> {
    require_query_expression(conn, cleaned)?;
    let mut stmt = conn.prepare(cleaned)?;
    let mut rows = stmt.query([])?;
    let statement = rows.as_ref().ok_or("Query did not return a statement")?;
    let columns = statement.column_names();
    let column_count = statement.column_count();
    let mut result_rows = Vec::new();
    let limit = max_rows.clamp(1, 5000);
    let mut truncated = false;
    while let Some(row) = rows.next()? {
        if result_rows.len() >= limit {
            truncated = true;
            break;
        }
        let mut values = Vec::with_capacity(column_count);
        for idx in 0..column_count {
            values.push(duck_value_to_json(row.get_ref(idx)?));
        }
        result_rows.push(values);
    }
    drop(rows);
    drop(stmt);

    // Total matched, independent of the cap. Only re-scanned when rows were
    // actually cut; a failed count degrades to None, never fails the query.
    let total_matched = if truncated {
        conn.prepare(&format!(
            "SELECT COUNT(*) FROM (\n{cleaned}\n) glasswork_total_count"
        ))
        .and_then(|mut count_stmt| count_stmt.query_row([], |row| row.get::<_, i64>(0)))
        .ok()
        .map(|total| total.max(0) as u64)
    } else {
        Some(result_rows.len() as u64)
    };

    let ledger_seq = served_ledger_sequence(conn, &record.model_id).ok();
    Ok(SpreadsheetModelQueryResult {
        complete: Some(!truncated),
        snapshot_id: record.active_snapshot_id.clone(),
        ledger_seq,
        model_id: record.model_id.clone(),
        columns,
        row_count: result_rows.len(),
        rows: result_rows,
        truncated,
        total_matched,
    })
}

pub fn spreadsheet_model_query_template_names() -> &'static [&'static str] {
    &[
        "formula_audit",
        "formula_search",
        "source_coverage",
        "hardcode_audit",
        "dependency_trace",
        "assumption_book",
        "diagnostics",
        "scenario_outputs",
        "cell_range",
        "row_lookup",
    ]
}

pub fn query_model_template(
    model_id: &str,
    template: &str,
    parameters: &Value,
    max_rows: usize,
) -> StorageResult<SpreadsheetModelQueryResult> {
    let sql = spreadsheet_model_template_sql(template, parameters)?;
    query_model(model_id, &sql, max_rows)
}

fn spreadsheet_model_template_sql(template: &str, parameters: &Value) -> StorageResult<String> {
    // Reject ignored filters: a successful audit must cover the requested scope.
    let allowed: &[&str] = match template {
        "formula_audit" | "diagnostics" => &["sheet"],
        "hardcode_audit" => &["sheet", "minColumn"],
        "source_coverage" => &["sheet", "missingOnly"],
        "dependency_trace" => &["cell", "sheet"],
        "cell_range" => &["sheet", "range", "styles"],
        "formula_search" => &["sheet", "formula"],
        "row_lookup" => &["sheet", "keyColumn", "keyValue", "valueColumn"],
        "assumption_book" | "scenario_outputs" => &[],
        _ => {
            return Err(format!(
                "Unknown spreadsheet model query template '{template}'. Available templates: {}",
                spreadsheet_model_query_template_names().join(", ")
            )
            .into())
        }
    };
    if !parameters.is_null() && !parameters.is_object() {
        return Err(
            "Template params must be a JSON object; omit params when no filters are needed.".into(),
        );
    }
    if let Some(params) = parameters.as_object() {
        for (key, value) in params {
            if !allowed.contains(&key.as_str()) {
                return Err(format!("Unsupported parameter '{key}' for {template}. Supported parameters: {}. Remove it or use a read-only SQL query with an explicit WHERE filter; no query ran.", if allowed.is_empty() { "none".into() } else { allowed.join(", ") }).into());
            }
            let valid = match key.as_str() {
                "styles" | "missingOnly" => value.is_boolean(),
                "minColumn" => value.as_u64().is_some_and(|n| n > 0),
                _ => value.as_str().is_some_and(|s| !s.trim().is_empty()),
            };
            if !valid {
                return Err(format!("Invalid template parameter '{key}': use a non-empty string, a boolean for styles/missingOnly, or a positive integer for minColumn; no query ran.").into());
            }
        }
    }
    let sheet_filter = template_optional_string(parameters, "sheet")
        .map(|sheet| format!(" AND c.sheet_name = {}", sql_string_literal(&sheet)))
        .unwrap_or_default();
    match template {
        "formula_audit" => Ok(format!(
            "SELECT c.sheet_name, c.cell_ref, c.display_value, c.formula,
                    cv.calculated_value_json,
                    COALESCE(dep.dependency_count, 0) AS dependency_count,
                    COALESCE(diag.diagnostic_count, 0) AS diagnostic_count
             FROM cells c
             LEFT JOIN cell_values cv
               ON cv.model_id = c.model_id AND cv.sheet_id = c.sheet_id AND cv.cell_ref = c.cell_ref
             LEFT JOIN (
               SELECT model_id, sheet_id, cell_ref, COUNT(*) AS dependency_count
               FROM dependencies
               GROUP BY model_id, sheet_id, cell_ref
             ) dep
               ON dep.model_id = c.model_id AND dep.sheet_id = c.sheet_id AND dep.cell_ref = c.cell_ref
             LEFT JOIN (
               -- Engine errors only. The diagnostics table is shared with
               -- assertion_* and check_* rows, and counting those would make
               -- a healthy formula that merely sits near an audit finding
               -- read as erroring.
               SELECT model_id, sheet_id, cell_ref, COUNT(*) AS diagnostic_count
               FROM diagnostics
               WHERE diagnostic_kind = 'formula_error'
               GROUP BY model_id, sheet_id, cell_ref
             ) diag
               ON diag.model_id = c.model_id AND diag.sheet_id = c.sheet_id AND diag.cell_ref = c.cell_ref
             WHERE c.formula IS NOT NULL AND TRIM(c.formula) <> ''{sheet_filter}
             ORDER BY c.sheet_name, c.row_index, c.column_index"
        )),
        "source_coverage" => {
            let missing_only = template_bool(parameters, "missingOnly", true);
            let coverage_filter = if missing_only {
                " AND c.source_id IS NULL AND c.assumption_id IS NULL"
            } else {
                ""
            };
            Ok(format!(
                "SELECT c.sheet_name, c.cell_ref, c.display_value, c.formula,
                        c.source_id, c.assumption_id,
                        CASE
                          WHEN c.source_id IS NOT NULL THEN 'source'
                          WHEN c.assumption_id IS NOT NULL THEN 'assumption'
                          WHEN c.formula IS NOT NULL AND TRIM(c.formula) <> '' THEN 'formula'
                          ELSE 'missing'
                        END AS coverage_state
                 FROM cells c
                 WHERE (COALESCE(c.display_value, '') <> '' OR COALESCE(c.formula, '') <> ''){coverage_filter}{sheet_filter}
                 ORDER BY c.sheet_name, c.row_index, c.column_index"
            ))
        }
        "hardcode_audit" => {
            let min_column = template_usize(parameters, "minColumn", 2).max(1);
            Ok(format!(
                "SELECT c.sheet_name, c.cell_ref, c.display_value, c.row_index, c.column_index
                 FROM cells c
                 WHERE c.column_index >= {min_column}
                   AND COALESCE(c.display_value, '') <> ''
                   AND (c.formula IS NULL OR TRIM(c.formula) = ''){sheet_filter}
                 ORDER BY c.sheet_name, c.row_index, c.column_index"
            ))
        }
        "dependency_trace" => {
            let cell = template_string(parameters, "cell")?.to_ascii_uppercase();
            let (query_col, query_row) = parse_cell_ref(&cell).ok_or_else(|| {
                format!(
                    "Template parameter 'cell' must be an A1 cell such as B12; got '{cell}'."
                )
            })?;
            let cell_literal = sql_string_literal(&cell);
            let sheet_clause = template_optional_string(parameters, "sheet")
                .map(|sheet| {
                    let sheet_literal = sql_string_literal(&sheet);
                    format!(
                        " AND (d.sheet_id = {sheet_literal}
                              OR d.depends_on_sheet_id = {sheet_literal}
                              OR d.sheet_id IN (SELECT id FROM sheets WHERE name = {sheet_literal})
                              OR d.depends_on_sheet_id IN (SELECT id FROM sheets WHERE name = {sheet_literal}))"
                    )
                })
                .unwrap_or_default();
            // Sheets by name: a model cannot use an internal sheet id
            // without another query.
            let sheet_joins = "LEFT JOIN sheets s ON s.model_id = d.model_id AND s.id = d.sheet_id
                 LEFT JOIN sheets ls ON ls.model_id = d.model_id AND ls.id = d.depends_on_sheet_id";
            Ok(format!(
                "SELECT 'upstream' AS direction, COALESCE(s.name, d.sheet_id) AS sheet_name,
                        d.cell_ref,
                        COALESCE(ls.name, d.depends_on_sheet_id) AS linked_sheet_name,
                        d.depends_on_cell_ref AS linked_cell_ref,
                        d.depends_on_cell_end AS linked_cell_end,
                        d.dependency_kind
                 FROM dependencies d
                 {sheet_joins}
                 WHERE UPPER(d.cell_ref) = {cell_literal}{sheet_clause}
                 UNION ALL
                 SELECT 'downstream' AS direction,
                        COALESCE(ls.name, d.depends_on_sheet_id) AS sheet_name,
                        d.depends_on_cell_ref AS cell_ref,
                        COALESCE(s.name, d.sheet_id) AS linked_sheet_name,
                        d.cell_ref AS linked_cell_ref,
                        d.cell_ref AS linked_cell_end,
                        d.dependency_kind
                 FROM dependencies d
                 {sheet_joins}
                 WHERE {query_row} BETWEEN d.depends_on_first_row AND d.depends_on_last_row
                   AND {query_col} BETWEEN d.depends_on_first_col AND d.depends_on_last_col
                   {sheet_clause}
                 ORDER BY direction, sheet_name, cell_ref"
            ))
        }
        "assumption_book" => Ok(
            "SELECT a.id, a.label, a.value_json, a.rationale, a.source_id,
                    s.title AS source_title, s.uri AS source_uri, a.created_at
             FROM assumptions a
             LEFT JOIN sources s ON s.model_id = a.model_id AND s.id = a.source_id
             ORDER BY a.created_at, a.label"
                .to_string(),
        ),
        "diagnostics" => {
            let filter = template_optional_string(parameters, "sheet")
                .map(|sheet| format!(" WHERE s.name = {}", sql_string_literal(&sheet)))
                .unwrap_or_default();
            Ok(format!(
                "SELECT d.diagnostic_kind, d.severity, COALESCE(s.name, d.sheet_id, '') AS sheet_name,
                        COALESCE(d.cell_ref, '') AS cell_ref, d.message, d.created_at
                 FROM diagnostics d
                 LEFT JOIN sheets s ON s.id = d.sheet_id AND s.model_id = d.model_id
                 {filter}
                 ORDER BY d.created_at, d.severity, s.name, d.cell_ref"
            ))
        }
        "scenario_outputs" => Ok(
            "SELECT e.id, e.snapshot_id, e.format, e.path, e.manifest_json, e.created_at
             FROM exports e
             ORDER BY e.created_at DESC"
                .to_string(),
        ),
        "cell_range" => {
            let sheet = template_string(parameters, "sheet")?;
            let range = template_string(parameters, "range")?;
            // No trailing period: the query tool appends ". " and the schema.
            let ((start_col, start_row), (end_col, end_row)) = parse_a1_range(&range)
                .ok_or_else(|| {
                    format!(
                        "Template parameter 'range' takes one contiguous A1 cell or range such as A1:C20; got '{range}'. For scattered cells use sql: SELECT sheet_name, cell_ref, display_value, value_type, formula FROM cells WHERE sheet_name={} AND cell_ref IN ('A5','G2','C4')",
                        sql_string_literal(&sheet)
                    )
                })?;
            let sheet = sql_string_literal(&sheet);
            let min_col = start_col.min(end_col);
            let max_col = start_col.max(end_col);
            let min_row = start_row.min(end_row);
            let max_row = start_row.max(end_row);
            // Style columns (two joins, nine columns) only on request: most
            // reads want values, and a row per cell already costs tokens.
            let (style_columns, style_joins) = if template_bool(parameters, "styles", false) {
                (
                    ", f.format_json, s.font_color, s.bold, s.italic, s.underline, \
                     s.fill_color, s.border_json, s.align_h, s.align_v",
                    "LEFT JOIN formats f \
                       ON f.model_id = c.model_id AND f.sheet_id = c.sheet_id AND f.cell_ref = c.cell_ref \
                     LEFT JOIN cell_styles s \
                       ON s.model_id = c.model_id AND s.sheet_id = c.sheet_id AND s.cell_ref = c.cell_ref",
                )
            } else {
                ("", "")
            };
            Ok(format!(
                "SELECT c.sheet_name, c.cell_ref, c.display_value, c.value_type, c.formula, \
                        c.number_format{style_columns} \
                 FROM cells c {style_joins} \
                 WHERE c.sheet_name = {sheet} \
                   AND c.row_index BETWEEN {min_row} AND {max_row} \
                   AND c.column_index BETWEEN {min_col} AND {max_col} \
                 ORDER BY c.row_index, c.column_index"
            ))
        }
        "formula_search" => {
            let formula = template_string(parameters, "formula")?;
            let formula = sql_string_literal(formula.trim_start_matches('='));
            let sheet_clause = template_optional_string(parameters, "sheet")
                .map(|sheet| {
                    format!(" AND c.sheet_name = {}", sql_string_literal(&sheet))
                })
                .unwrap_or_default();
            Ok(format!(
                "SELECT c.sheet_name, c.cell_ref, c.formula, c.display_value \
                 FROM cells c \
                 WHERE c.formula IS NOT NULL \
                   AND UPPER(c.formula) LIKE '%' || UPPER({formula}) || '%' \
                   {sheet_clause} \
                 ORDER BY c.sheet_name, c.row_index, c.column_index"
            ))
        }
        "row_lookup" => {
            let sheet = sql_string_literal(&template_string(parameters, "sheet")?);
            let key_value = sql_string_literal(&template_string(parameters, "keyValue")?);
            let key_column = template_column_index(parameters, "keyColumn")?;
            let value_column = template_column_index(parameters, "valueColumn")?;
            Ok(format!(
                "SELECT value.sheet_name, value.cell_ref, \
                        key.cell_ref AS matched_cell_ref, \
                        key.display_value AS matched_value, \
                        value.display_value, value.formula, \
                        calculated.calculated_value_json \
                 FROM cells key \
                 JOIN cells value \
                   ON value.model_id = key.model_id \
                  AND value.sheet_id = key.sheet_id \
                  AND value.row_index = key.row_index \
                 LEFT JOIN cell_values calculated \
                   ON calculated.model_id = value.model_id \
                  AND calculated.sheet_id = value.sheet_id \
                  AND calculated.cell_ref = value.cell_ref \
                 WHERE key.sheet_name = {sheet} \
                   AND key.column_index = {key_column} \
                   AND LOWER(TRIM(key.display_value)) = LOWER(TRIM({key_value})) \
                   AND value.column_index = {value_column} \
                 ORDER BY value.row_index"
            ))
        }
        other => Err(format!(
            "Unknown spreadsheet model query template '{other}'. Available templates: {}",
            spreadsheet_model_query_template_names().join(", ")
        )
        .into()),
    }
}

fn template_bool(parameters: &Value, key: &str, default: bool) -> bool {
    parameters
        .get(key)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

fn template_usize(parameters: &Value, key: &str, default: usize) -> usize {
    parameters
        .get(key)
        .and_then(Value::as_u64)
        .map(|value| value as usize)
        .unwrap_or(default)
}

fn template_string(parameters: &Value, key: &str) -> StorageResult<String> {
    template_optional_string(parameters, key)
        .ok_or_else(|| format!("Template parameter '{key}' is required.").into())
}

fn template_column_index(parameters: &Value, key: &str) -> StorageResult<usize> {
    let column = template_string(parameters, key)?
        .trim_start_matches('$')
        .to_ascii_uppercase();
    parse_cell_ref(&format!("{column}1"))
        .map(|(index, _)| index)
        .ok_or_else(|| {
            format!(
                "Template parameter '{key}' must be a column label such as A or BC; got '{column}'."
            )
            .into()
        })
}

fn template_optional_string(parameters: &Value, key: &str) -> Option<String> {
    parameters
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

fn sql_string_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Replay-only legacy writer. Production edits go through the engine batch
/// path (`spreadsheet::apply_operations`); this remains only so tests can
/// produce `spreadsheet_model.operation_applied` ledger events in the
/// pre-batch shape that `restore_model_from_events` must keep replaying.
#[cfg(test)]
fn apply_operation(
    model_id: &str,
    actor: &str,
    operation: SpreadsheetModelOperation,
) -> StorageResult<SpreadsheetModelOperationResult> {
    let record = get_model_record(model_id)?;
    let now = Utc::now().to_rfc3339();
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    let materialization = materialization_for_operation(&record.model_id, &operation);
    let affected_cells = apply_duckdb_operation(
        &conn,
        &record.model_id,
        &operation,
        &now,
        Some(&materialization),
        &[],
    )?;
    let payload = SpreadsheetModelOperationEventPayload {
        operation,
        materialization,
    };
    let (snapshot_id, sequence) = append_snapshot_and_event(
        &record.model_id,
        None,
        actor,
        "spreadsheet_model.operation_applied",
        &payload,
        &now,
    )?;
    set_projection_sequence(&conn, &record.model_id, sequence, &now)?;
    Ok(SpreadsheetModelOperationResult {
        model_id: record.model_id,
        event_id: format!("{}_{}", snapshot_id, "event"),
        snapshot_id,
        affected_cells,
    })
}

// Rebuilds are rare and replace a model's complete DuckDB projection. Keep
// that lifecycle serialized: two concurrent warm/export requests must never
// replay into or replace the same file at once. A global lock is deliberately
// simpler than a permanent per-model lock registry for this cold path.
static PROJECTION_RESTORE_LOCK: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));

pub fn restore_model_from_events(
    model_id: &str,
    target_snapshot_id: Option<&str>,
) -> StorageResult<SpreadsheetModelRestoreResult> {
    let workbook_owner = super::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    let _restore = PROJECTION_RESTORE_LOCK.lock();
    restore_model_from_events_locked(model_id, target_snapshot_id)
}

fn restore_model_from_events_locked(
    model_id: &str,
    target_snapshot_id: Option<&str>,
) -> StorageResult<SpreadsheetModelRestoreResult> {
    let record = get_model_record(model_id)?;
    let events = load_model_events(&record.model_id)?;
    if events.is_empty() {
        return Err(format!("Spreadsheet model {} has no event ledger.", record.model_id).into());
    }
    let target_sequence = match target_snapshot_id {
        Some(snapshot_id) => Some(
            events
                .iter()
                .find(|event| event.snapshot_id.as_deref() == Some(snapshot_id))
                .ok_or_else(|| {
                    format!(
                        "Snapshot {snapshot_id} was not found in model {}.",
                        record.model_id
                    )
                })?
                .sequence,
        ),
        None => None,
    };

    // A database DuckDB has invalidated is unsafe to mutate again: even a
    // later transaction commit may terminate the process inside DuckDB's C++
    // boundary. Replay exclusively into a fresh sibling and replace the old
    // projection only after the replay and checkpoint both succeed.
    let target_path = Path::new(&record.duckdb_path);
    let replay_path = projection_rebuild_path(target_path);
    remove_duckdb_file_set(&replay_path);

    let replay_result =
        replay_model_events_to_path(&record, &events, target_sequence, replay_path.as_path());
    forget_duckdb_connection(&replay_path);
    let (replayed_event_count, restored_cell_count, restored_snapshot_id) = match replay_result {
        Ok(result) => result,
        Err(error) => {
            remove_duckdb_file_set(&replay_path);
            return Err(error);
        }
    };

    forget_duckdb_connection(target_path);
    if let Err(error) = crate::utils::commit_sibling_temp_file(&replay_path, target_path) {
        remove_duckdb_file_set(&replay_path);
        return Err(format!(
            "Could not replace spreadsheet projection for {}: {error}",
            record.model_id
        )
        .into());
    }

    let updated_at = Utc::now().to_rfc3339();
    db::with_db(|conn| {
        conn.execute(
            "UPDATE spreadsheet_models SET active_snapshot_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![restored_snapshot_id.as_deref(), updated_at, record.model_id],
        )?;
        Ok(())
    })?;

    Ok(SpreadsheetModelRestoreResult {
        model_id: record.model_id,
        snapshot_id: restored_snapshot_id,
        replayed_event_count,
        restored_cell_count,
    })
}

fn replay_model_events_to_path(
    record: &SpreadsheetModelRecord,
    events: &[SpreadsheetModelEventRow],
    target_sequence: Option<i64>,
    replay_path: &Path,
) -> StorageResult<(usize, usize, Option<String>)> {
    let mut replayed_event_count = 0usize;
    let mut restored_cell_count = 0usize;
    let mut restored_snapshot_id = None;
    let mut restored_sequence = None;
    let mut imported = false;

    for event in events
        .iter()
        .filter(|event| target_sequence.is_none_or(|sequence| event.sequence <= sequence))
    {
        match event.event_type.as_str() {
            "spreadsheet_model.imported" => {
                let payload = parse_import_event_payload(&record.model_id, &event.payload)?;
                if let Some(baseline) = payload.baseline_duckdb_path.as_deref() {
                    let baseline = Path::new(baseline);
                    if !baseline.is_file() {
                        return Err(format!(
                            "Model {} is missing its immutable import baseline at {}.",
                            record.model_id,
                            baseline.display()
                        )
                        .into());
                    }
                    fs::copy(baseline, replay_path)?;
                    restored_cell_count = payload.cell_count;
                } else {
                    let input = SpreadsheetModelCreateInput {
                        project_id: None,
                        session_id: None,
                        title: payload.title,
                        source_path: payload.source_path,
                        format: payload.format,
                        sheets: payload.sheets,
                        sources: payload.sources,
                        imported_metadata: payload.imported_metadata,
                    };
                    restored_cell_count = materialize_duckdb_model(
                        replay_path,
                        &record.model_id,
                        &input,
                        &event.created_at,
                        &BTreeMap::new(),
                        None,
                    )?;
                }
                imported = true;
            }
            "spreadsheet_model.operation_applied" => {
                if !imported {
                    return Err(format!(
                        "Model {} cannot replay operations before a replayable import event.",
                        record.model_id
                    )
                    .into());
                }
                let (operation, materialization) = parse_operation_event_payload(&event.payload)?;
                let conn = open_duckdb(&replay_path.to_string_lossy())?;
                let conn = conn.lock();
                apply_duckdb_operation(
                    &conn,
                    &record.model_id,
                    &operation,
                    &event.created_at,
                    Some(&materialization),
                    &[],
                )?;
            }
            // Legacy event from the retired Python calculator (slice A0: one
            // calculation authority). IronCalc is now the only engine and
            // maintains calculated values on the live apply path, so replaying
            // these historical events is a no-op.
            "spreadsheet_model.calculated" => {}
            OPERATIONS_APPLIED_EVENT_TYPE => {
                if !imported {
                    return Err(format!(
                        "Model {} cannot replay operations before a replayable import event.",
                        record.model_id
                    )
                    .into());
                }
                let payload: SpreadsheetBatchEventPayload =
                    serde_json::from_value(event.payload.clone())?;
                let conn = open_duckdb(&replay_path.to_string_lossy())?;
                let conn = conn.lock();
                apply_batch_event_to_duckdb(
                    &conn,
                    &record.model_id,
                    &payload,
                    &event.created_at,
                    event.sequence,
                )?;
            }
            RECONCILED_EVENT_TYPE => {
                if !imported {
                    return Err(format!(
                        "Model {} cannot replay operations before a replayable import event.",
                        record.model_id
                    )
                    .into());
                }
                let payload: SpreadsheetReconcileEventPayload =
                    serde_json::from_value(event.payload.clone())?;
                let conn = open_duckdb(&replay_path.to_string_lossy())?;
                let conn = conn.lock();
                apply_post_state_in_tx(
                    &conn,
                    &record.model_id,
                    &payload.post,
                    &event.created_at,
                    event.sequence,
                )?;
            }
            _ => {}
        }
        replayed_event_count += 1;
        restored_sequence = Some(event.sequence);
        if event.snapshot_id.is_some() {
            restored_snapshot_id = event.snapshot_id.clone();
        }
    }

    if !imported {
        return Err(format!(
            "Model {} does not have a replayable import event. Re-import the workbook to enable snapshot replay.",
            record.model_id
        )
        .into());
    }

    let updated_at = Utc::now().to_rfc3339();
    if let Some(sequence) = restored_sequence {
        let conn = open_duckdb(&replay_path.to_string_lossy())?;
        let conn = conn.lock();
        let tx = conn.unchecked_transaction()?;
        set_projection_sequence(&tx, &record.model_id, sequence, &updated_at)?;
        tx.commit()?;
        conn.execute_batch("CHECKPOINT")?;
    }
    Ok((
        replayed_event_count,
        restored_cell_count,
        restored_snapshot_id,
    ))
}

fn projection_rebuild_path(target: &Path) -> PathBuf {
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("spreadsheet.duckdb");
    target.with_file_name(format!(
        ".{file_name}.rebuild-{}.tmp",
        Uuid::new_v4().simple()
    ))
}

fn remove_duckdb_file_set(path: &Path) {
    forget_duckdb_connection(path);
    let _ = fs::remove_file(path);
    let wal_path = PathBuf::from(format!("{}.wal", path.to_string_lossy()));
    let _ = fs::remove_file(wal_path);
}

/// Repair the event-first commit window by comparing the authoritative ledger
/// with the sequence watermark committed inside DuckDB's projection
/// transaction. This covers every kind of edit, including style-only batches
/// whose cells and sheet catalogue do not change.
///
/// An explicitly restored older snapshot is a legitimate projection target.
/// Reconcile events after the newest active snapshot are also legitimate, so
/// the target is the latest ledger sequence unless `active_snapshot_id`
/// deliberately points behind the newest snapshot-bearing event.
pub(crate) fn repair_projection_from_ledger(model_id: &str) -> StorageResult<bool> {
    let _restore = PROJECTION_RESTORE_LOCK.lock();
    let record = get_model_record(model_id)?;
    let (latest_sequence, newest_snapshot_id, active_snapshot_sequence) = db::with_db(|conn| {
        let latest_sequence = conn.query_row(
            "SELECT COALESCE(MAX(sequence), 0) FROM spreadsheet_model_events WHERE model_id = ?1",
            params![model_id],
            |row| row.get::<_, i64>(0),
        )?;
        let newest_snapshot_id = conn
            .query_row(
                "SELECT snapshot_id FROM spreadsheet_model_events
                 WHERE model_id = ?1 AND snapshot_id IS NOT NULL
                 ORDER BY sequence DESC LIMIT 1",
                params![model_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        let active_snapshot_sequence = match record.active_snapshot_id.as_deref() {
            Some(snapshot_id) => conn
                .query_row(
                    "SELECT sequence FROM spreadsheet_model_events
                     WHERE model_id = ?1 AND snapshot_id = ?2 LIMIT 1",
                    params![model_id, snapshot_id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?,
            None => None,
        };
        Ok((
            latest_sequence,
            newest_snapshot_id,
            active_snapshot_sequence,
        ))
    })?;
    if latest_sequence == 0 {
        return Ok(false);
    }

    let restored_snapshot = (record.active_snapshot_id != newest_snapshot_id)
        .then(|| record.active_snapshot_id.clone())
        .flatten();
    let expected_sequence = restored_snapshot
        .as_ref()
        .and(active_snapshot_sequence)
        .unwrap_or(latest_sequence);
    let projected_sequence = (|| -> StorageResult<Option<i64>> {
        let conn = open_duckdb(&record.duckdb_path)?;
        let conn = conn.lock();
        conn.query_row(
            "SELECT ledger_sequence FROM spreadsheet_projection_state WHERE model_id = ?1",
            duck_params![record.model_id.as_str()],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(Into::into)
    })();
    if matches!(projected_sequence, Ok(Some(sequence)) if sequence == expected_sequence) {
        return Ok(false);
    }

    if let Err(error) = &projected_sequence {
        tracing::warn!(
            target: "spreadsheet",
            "projection watermark read for {model_id} failed ({error}); reopening from the ledger"
        );
    } else {
        tracing::warn!(
            target: "spreadsheet",
            "repairing model {model_id}: ledger expects sequence {expected_sequence}, projection has {:?}",
            projected_sequence.ok().flatten()
        );
    }
    forget_duckdb_connection(Path::new(&record.duckdb_path));
    restore_model_from_events_locked(model_id, restored_snapshot.as_deref())?;
    Ok(true)
}

pub fn build_export_manifest(model_id: &str, snapshot_id: Option<&str>) -> StorageResult<Value> {
    let record = get_model_record(model_id)?;
    let snapshot_id = snapshot_id
        .map(ToOwned::to_owned)
        .or(record.active_snapshot_id.clone())
        .unwrap_or_default();
    Ok(json!({
        "schema": "glasswork.spreadsheet.model.provenance",
        "version": 1,
        "modelId": record.model_id,
        "snapshotId": snapshot_id,
        // No local path: exports are shared and attached to issues, and the
        // model's storage path names the user's account.
        "exportedAt": Utc::now().to_rfc3339(),
        "sheets": query_rows_as_objects(
            model_id,
            "SELECT id, name, row_count, column_count, start_row, start_column FROM sheets ORDER BY sheet_index",
            5000,
        )?,
        "sources": query_rows_as_objects(
            model_id,
            "SELECT id, title, uri, source_type, anchor_json, excerpt, retrieved_at, created_at FROM sources ORDER BY created_at",
            5000,
        )?,
        "assumptions": query_rows_as_objects(
            model_id,
            "SELECT id, label, value_json, source_id, rationale, created_at FROM assumptions ORDER BY created_at",
            5000,
        )?,
        // Ranges, not one entry per cell: see `format_ranges`. Exports made
        // before this wrote a per-cell `numberFormats` map, which
        // `artifact_verify` still reads.
        NUMBER_FORMAT_RANGES_KEY: model_number_format_ranges(model_id)?,
        // Which cell cites which source: `sources` alone would reopen as
        // records no cell points at (see `store_source_cells`).
        "cellSources": query_rows_as_objects(
            model_id,
            "SELECT s.name AS sheet, c.cell_ref AS cell, c.source_id AS \"sourceId\"
             FROM cells c JOIN sheets s ON s.id = c.sheet_id AND s.model_id = c.model_id
             WHERE c.source_id IS NOT NULL
             ORDER BY s.sheet_index, c.row_index, c.column_index",
            1_000_000,
        )?,
        "diagnostics": query_rows_as_objects(
            model_id,
            "SELECT id, diagnostic_kind, severity, COALESCE(sheet_id, '') AS sheet_id, COALESCE(cell_ref, '') AS cell_ref, message, created_at FROM diagnostics ORDER BY created_at",
            5000,
        )?,
    }))
}

/// Every authored number format of the model, as ranges per sheet.
pub(crate) fn model_number_format_ranges(model_id: &str) -> StorageResult<NumberFormatRanges> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.read_lock();
    // Column by column, rows ascending: the order `SheetRangeBuilder` joins.
    let mut stmt = conn.prepare(
        "SELECT s.name, c.cell_ref, c.number_format
         FROM cells c
         JOIN sheets s ON s.id = c.sheet_id AND s.model_id = c.model_id
         WHERE c.model_id = ?1
           AND c.number_format IS NOT NULL
           AND TRIM(c.number_format) <> ''
         ORDER BY s.sheet_index, c.column_index, c.row_index",
    )?;
    let mut rows = stmt.query(duck_params![record.model_id.as_str()])?;
    let mut ranges = NumberFormatRanges::new();
    let mut current: Option<(String, SheetRangeBuilder)> = None;
    while let Some(row) = rows.next()? {
        let sheet: String = row.get(0)?;
        let cell_ref: String = row.get(1)?;
        let format: String = row.get(2)?;
        let (column, row_number) = parse_cell_ref(&cell_ref)
            .ok_or_else(|| format!("Cell '{cell_ref}' on sheet '{sheet}' is not an A1 address"))?;
        if current.as_ref().is_none_or(|(name, _)| *name != sheet) {
            if let Some((name, builder)) = current.take() {
                ranges.insert(name, builder.finish());
            }
            current = Some((sheet, SheetRangeBuilder::default()));
        }
        if let Some((_, builder)) = current.as_mut() {
            builder.push(column, row_number, &format);
        }
    }
    if let Some((name, builder)) = current {
        ranges.insert(name, builder.finish());
    }
    Ok(ranges)
}

fn query_rows_as_objects(model_id: &str, sql: &str, max_rows: usize) -> StorageResult<Vec<Value>> {
    let result = query_model(model_id, sql, max_rows)?;
    Ok(result
        .rows
        .into_iter()
        .map(|row| {
            let mut object = Map::new();
            for (column, value) in result.columns.iter().zip(row) {
                object.insert(column.clone(), value);
            }
            Value::Object(object)
        })
        .collect())
}

const SPREADSHEET_IMPORT_CELL_CHUNK_SIZE: usize = 8_192;

struct ImportCell {
    sheet_id_index: usize,
    row_index: i64,
    column_index: i64,
    cell_ref: String,
    display_value: Option<String>,
    value_json: Option<String>,
    value_type: Option<String>,
    formula: Option<String>,
    number_format: Option<String>,
}

fn append_import_cell_chunk(
    conn: &DuckConnection,
    model_id: &str,
    now: &str,
    sheet_ids: &[(String, String)],
    cells: &[ImportCell],
) -> StorageResult<()> {
    if cells.is_empty() {
        return Ok(());
    }
    // Column lists are explicit because migrated model files can order
    // columns differently (ALTER TABLE appends); unlisted columns default
    // to NULL.
    {
        let mut appender = conn.appender_with_columns(
            "cells",
            &[
                "id",
                "model_id",
                "sheet_id",
                "sheet_name",
                "row_index",
                "column_index",
                "cell_ref",
                "display_value",
                "value_json",
                "value_type",
                "formula",
                "number_format",
                "updated_at",
            ],
        )?;
        for cell in cells {
            let (sheet_id, sheet_name) = &sheet_ids[cell.sheet_id_index];
            appender.append_row(duck_params![
                projected_cell_id(model_id, sheet_id, &cell.cell_ref),
                model_id,
                sheet_id.as_str(),
                sheet_name.as_str(),
                cell.row_index,
                cell.column_index,
                cell.cell_ref.as_str(),
                cell.display_value.as_deref(),
                cell.value_json.as_deref(),
                cell.value_type.as_deref(),
                cell.formula.as_deref(),
                cell.number_format.as_deref(),
                now,
            ])?;
        }
        appender.flush()?;
    }
    {
        let mut appender = conn.appender_with_columns(
            "cell_values",
            &[
                "id",
                "model_id",
                "sheet_id",
                "cell_ref",
                "value_json",
                "updated_at",
            ],
        )?;
        for cell in cells {
            let (sheet_id, _) = &sheet_ids[cell.sheet_id_index];
            appender.append_row(duck_params![
                format!("value_{model_id}_{sheet_id}_{}", cell.cell_ref),
                model_id,
                sheet_id.as_str(),
                cell.cell_ref.as_str(),
                cell.value_json.as_deref(),
                now,
            ])?;
        }
        appender.flush()?;
    }
    {
        let mut appender = conn.appender_with_columns(
            "formulas",
            &[
                "id",
                "model_id",
                "sheet_id",
                "cell_ref",
                "formula",
                "normalized_formula",
                "updated_at",
            ],
        )?;
        for cell in cells {
            let Some(formula) = cell
                .formula
                .as_deref()
                .filter(|value| !value.trim().is_empty())
            else {
                continue;
            };
            let (sheet_id, _) = &sheet_ids[cell.sheet_id_index];
            appender.append_row(duck_params![
                format!("formula_{model_id}_{sheet_id}_{}", cell.cell_ref),
                model_id,
                sheet_id.as_str(),
                cell.cell_ref.as_str(),
                formula,
                normalize_formula(formula),
                now,
            ])?;
        }
        appender.flush()?;
    }
    Ok(())
}

fn append_streamed_import_cells<F>(
    path: &Path,
    model_id: &str,
    now: &str,
    context: &SpreadsheetOperationContext,
    array_ranges_by_sheet: &BTreeMap<String, Vec<String>>,
    produce: F,
) -> StorageResult<usize>
where
    F: FnOnce(&mut dyn FnMut(SpreadsheetModelStreamCell) -> StorageResult<()>) -> StorageResult<()>,
{
    let connection = open_duckdb(&path.to_string_lossy())?;
    let connection = connection.lock();
    let transaction = connection.unchecked_transaction()?;
    let mut statement = transaction.prepare(
        "SELECT id, name, start_row, start_column
         FROM sheets WHERE model_id = ?1 ORDER BY sheet_index",
    )?;
    let mut rows = statement.query(duck_params![model_id])?;
    let mut sheets = Vec::new();
    while let Some(row) = rows.next()? {
        sheets.push((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?.max(1),
            row.get::<_, i64>(3)?.max(1),
        ));
    }
    drop(rows);
    drop(statement);

    let mut materializer = StreamImportMaterializer {
        connection: &transaction,
        model_id,
        now,
        context,
        sheets,
        cells: Vec::with_capacity(SPREADSHEET_IMPORT_CELL_CHUNK_SIZE),
        styles: Vec::new(),
        extents: Vec::new(),
        occupied_cells: 0,
        formula_cells: 0,
    };
    materializer.extents.resize(materializer.sheets.len(), None);
    produce(&mut |cell| materializer.push(cell))?;
    let occupied_cells = materializer.finish()?;
    // The cells arrived after the schema pass, so the array ranges are
    // matched against them here, in the transaction that wrote them.
    context.report(
        SpreadsheetOperationPhase::Importing,
        None,
        None,
        "Matching array formulas to their cells",
    )?;
    record_imported_spill_cells(&transaction, model_id, array_ranges_by_sheet, &mut || {
        Ok(context.checkpoint()?)
    })?;
    transaction.commit()?;
    Ok(occupied_cells)
}

type StreamExtent = Option<(i64, i64, i64, i64)>;

struct StreamImportMaterializer<'a> {
    connection: &'a DuckConnection,
    model_id: &'a str,
    now: &'a str,
    context: &'a SpreadsheetOperationContext,
    sheets: Vec<(String, String, i64, i64)>,
    cells: Vec<ImportCell>,
    styles: Vec<(usize, String, SpreadsheetCellStyle)>,
    extents: Vec<StreamExtent>,
    occupied_cells: usize,
    formula_cells: usize,
}

impl StreamImportMaterializer<'_> {
    fn push(&mut self, cell: SpreadsheetModelStreamCell) -> StorageResult<()> {
        if cell.sheet_index >= self.sheets.len() {
            return Err(format!(
                "Streaming import referenced missing sheet index {}.",
                cell.sheet_index
            )
            .into());
        }
        if cell.row == 0 || cell.column == 0 {
            return Err("Streaming import cell coordinates are 1-based.".into());
        }
        let has_style = cell
            .style
            .as_ref()
            .is_some_and(|style| !style.is_unstyled());
        if cell.display_value.as_deref().is_none_or(str::is_empty)
            && cell.value_json.is_none()
            && cell.formula.as_deref().is_none_or(str::is_empty)
            && cell.number_format.is_none()
            && !has_style
        {
            return Ok(());
        }
        self.occupied_cells = self.occupied_cells.saturating_add(1);
        if cell
            .formula
            .as_deref()
            .is_some_and(|formula| !formula.is_empty())
        {
            self.formula_cells = self.formula_cells.saturating_add(1);
        }
        self.context
            .check_occupied_cells(self.occupied_cells as u64)?;
        self.context
            .check_formula_cells(self.formula_cells as u64)?;

        let row = i64::try_from(cell.row)?;
        let column = i64::try_from(cell.column)?;
        let cell_ref = format!("{}{row}", column_label_one_based(cell.column));
        let extent = &mut self.extents[cell.sheet_index];
        *extent = Some(match *extent {
            Some((min_row, max_row, min_col, max_col)) => (
                min_row.min(row),
                max_row.max(row),
                min_col.min(column),
                max_col.max(column),
            ),
            None => (row, row, column, column),
        });
        if let Some(style) = cell.style.filter(|style| !style.is_unstyled()) {
            self.styles
                .push((cell.sheet_index, cell_ref.clone(), style));
        }
        self.cells.push(ImportCell {
            sheet_id_index: cell.sheet_index,
            row_index: row,
            column_index: column,
            cell_ref,
            display_value: cell.display_value,
            value_json: cell
                .value_json
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            value_type: cell.value_type,
            formula: cell.formula,
            number_format: cell.number_format,
        });
        if self.cells.len() >= SPREADSHEET_IMPORT_CELL_CHUNK_SIZE {
            self.flush()?;
        } else if self.occupied_cells.is_multiple_of(1_024) {
            self.context.checkpoint()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> StorageResult<()> {
        if self.cells.is_empty() {
            return Ok(());
        }
        let sheet_ids = self
            .sheets
            .iter()
            .map(|(id, name, _, _)| (id.clone(), name.clone()))
            .collect::<Vec<_>>();
        append_import_cell_chunk(
            self.connection,
            self.model_id,
            self.now,
            &sheet_ids,
            &self.cells,
        )?;
        append_cell_style_rows(
            self.connection,
            self.model_id,
            self.now,
            &sheet_ids,
            &self.styles,
        )?;
        self.cells.clear();
        self.styles.clear();
        self.context.report(
            SpreadsheetOperationPhase::Importing,
            Some(self.occupied_cells as u64),
            None,
            format!("Imported {} occupied cells", self.occupied_cells),
        )?;
        Ok(())
    }

    fn finish(mut self) -> StorageResult<usize> {
        self.flush()?;
        for (index, extent) in self.extents.iter().enumerate() {
            let Some((min_row, max_row, min_col, max_col)) = extent else {
                continue;
            };
            let (sheet_id, _, declared_row, declared_col) = &self.sheets[index];
            let start_row = (*declared_row).min(*min_row);
            let start_col = (*declared_col).min(*min_col);
            self.connection.execute(
                "UPDATE sheets SET start_row = ?1, start_column = ?2,
                    row_count = ?3, column_count = ?4
                 WHERE model_id = ?5 AND id = ?6",
                duck_params![
                    start_row,
                    start_col,
                    max_row - start_row + 1,
                    max_col - start_col + 1,
                    self.model_id,
                    sheet_id.as_str(),
                ],
            )?;
        }
        Ok(self.occupied_cells)
    }
}

fn append_cell_style_rows(
    connection: &DuckConnection,
    model_id: &str,
    now: &str,
    sheets: &[(String, String)],
    styles: &[(usize, String, SpreadsheetCellStyle)],
) -> StorageResult<()> {
    if styles.is_empty() {
        return Ok(());
    }
    let mut appender = connection.appender_with_columns(
        "cell_styles",
        &[
            "id",
            "model_id",
            "sheet_id",
            "cell_ref",
            "row_index",
            "column_index",
            "font_color",
            "bold",
            "italic",
            "underline",
            "fill_color",
            "border_json",
            "align_h",
            "align_v",
            "updated_at",
        ],
    )?;
    for (sheet_index, cell_ref, style) in styles {
        let Some((sheet_id, _)) = sheets.get(*sheet_index) else {
            continue;
        };
        let Some((column, row)) = parse_cell_ref(cell_ref) else {
            continue;
        };
        let border_json = style
            .borders
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        appender.append_row(duck_params![
            format!("style_{model_id}_{sheet_id}_{cell_ref}"),
            model_id,
            sheet_id.as_str(),
            cell_ref.as_str(),
            row as i64,
            column as i64,
            style.font_color.as_deref(),
            style.bold,
            style.italic,
            style.underline,
            style.fill_color.as_deref(),
            border_json.as_deref(),
            style.align_h.as_deref(),
            style.align_v.as_deref(),
            now,
        ])?;
    }
    appender.flush()?;
    Ok(())
}

fn cell_ref_is_in_value_grid(
    sheet: &SpreadsheetModelSheetInput,
    start_row: usize,
    start_column: usize,
    cell_ref: &str,
) -> bool {
    let Some((column, row)) = parse_cell_ref(cell_ref) else {
        return false;
    };
    let Some(row_offset) = row.checked_sub(start_row) else {
        return false;
    };
    let Some(column_offset) = column.checked_sub(start_column) else {
        return false;
    };
    sheet
        .rows
        .get(row_offset)
        .is_some_and(|values| column_offset < values.len())
}

fn materialize_duckdb_model(
    path: &Path,
    model_id: &str,
    input: &SpreadsheetModelCreateInput,
    now: &str,
    imported_styles: &BTreeMap<String, BTreeMap<String, SpreadsheetCellStyle>>,
    mut on_progress: Option<
        &mut dyn FnMut(SpreadsheetModelMaterializeProgress) -> Result<(), String>,
    >,
) -> StorageResult<usize> {
    let conn = open_duckdb(&path.to_string_lossy())?;
    let conn = conn.lock();
    // One transaction plus appender streaming for the whole
    // materialization: per-statement autocommit made big imports
    // minutes-slow and ballooned the WAL.
    let conn = conn.unchecked_transaction()?;
    for table in [
        "sheets",
        "cells",
        "formulas",
        "cell_values",
        "formats",
        "comments",
        "sources",
        "assumptions",
        "dependencies",
        "diagnostics",
        "named_ranges",
        "spill_cells",
        "exports",
        "spreadsheet_projection_state",
        "column_widths",
        "row_heights",
        "charts",
        "cell_styles",
        // Assertion definitions replay from AddAssertion events like charts
        // from AddChart; leaving them here would make a snapshot restore to
        // a pre-assertion point keep ghost definitions the ledger prefix
        // never declared.
        "assertions",
    ] {
        conn.execute(
            &format!("DELETE FROM {table} WHERE model_id = ?1"),
            duck_params![model_id],
        )?;
    }

    let mut sheet_ids: Vec<(String, String)> = Vec::new(); // (sheet_id, name)
    let sheet_visibility = sheet_visibility_from_metadata(&input.imported_metadata);
    for (sheet_index, sheet) in input.sheets.iter().enumerate() {
        let sheet_id = format!("{model_id}_sheet_{}", sheet_index + 1);
        let start_row = sheet.start_row.unwrap_or(1).max(1);
        let start_column = sheet.start_column.unwrap_or(1).max(1);
        let row_count = sheet.rows.len();
        let column_count = sheet.rows.iter().map(Vec::len).max().unwrap_or(0);
        // Visibility arrives via the import metadata carrier (the sheet
        // input structs predate it and are constructed at ~60 sites, all of
        // which mean "visible"). Keyed by the raw sheet name, matching what
        // the importer stored; `clean_title` only trims.
        let visibility = sheet_visibility
            .get(&sheet.name)
            .copied()
            .unwrap_or_default();
        conn.execute(
            "INSERT INTO sheets (
                id, model_id, sheet_index, name, start_row, start_column, row_count, column_count,
                visibility
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            duck_params![
                sheet_id.as_str(),
                model_id,
                (sheet_index + 1) as i64,
                clean_title(&sheet.name),
                start_row as i64,
                start_column as i64,
                row_count as i64,
                column_count as i64,
                visibility.as_str(),
            ],
        )?;
        sheet_ids.push((sheet_id, sheet.name.clone()));
    }

    // Materialize bounded chunks rather than building a second, workbook-
    // sized cell graph beside the parser's sheet data. Each chunk is walked
    // once per normalized table and then released before the next is built.
    let mut chunk = Vec::with_capacity(SPREADSHEET_IMPORT_CELL_CHUNK_SIZE);
    let mut populated_cells = 0usize;
    let formula_cache_values: Option<BTreeMap<String, BTreeMap<String, Value>>> = input
        .imported_metadata
        .get(FORMULA_CACHE_VALUES_METADATA_KEY)
        .map(|json| serde_json::from_str(json))
        .transpose()?;
    let cell_value_types: BTreeMap<String, BTreeMap<String, String>> = input
        .imported_metadata
        .get(CELL_VALUE_TYPES_METADATA_KEY)
        .map(|json| serde_json::from_str(json))
        .transpose()?
        .unwrap_or_default();
    let sheet_count = input.sheets.len();
    for (sheet_index, sheet) in input.sheets.iter().enumerate() {
        report_materialize_progress(&mut on_progress, sheet_index, sheet_count)?;
        let start_row = sheet.start_row.unwrap_or(1).max(1);
        let start_column = sheet.start_column.unwrap_or(1).max(1);
        for (row_offset, row) in sheet.rows.iter().enumerate() {
            let row_index = start_row + row_offset;
            for (column_offset, value) in row.iter().enumerate() {
                let column_index = start_column + column_offset;
                let cell_ref = format!("{}{}", column_label_one_based(column_index), row_index);
                let formula = sheet.formulas.get(&cell_ref).cloned();
                let number_format = sheet.number_formats.get(&cell_ref).cloned();
                let captured_value = formula_cache_values
                    .as_ref()
                    .and_then(|sheets| sheets.get(&sheet.name))
                    .and_then(|values| values.get(&cell_ref));
                if value.is_empty()
                    && captured_value.is_none()
                    && formula.is_none()
                    && number_format.is_none()
                {
                    continue;
                }
                let value_json = captured_value.cloned().or_else(|| {
                    // Capturing one source cache does not prove the types
                    // of every legacy formula display. Leave unmatched
                    // caches unknown so export retains display inference;
                    // actual typed text (including "00123" and "") stays
                    // explicit. Display-only constants use conservative
                    // decimal inference; legacy formula displays stay unknown.
                    (formula.is_none() || formula_cache_values.is_none()).then(|| {
                        if formula.is_none() {
                            crate::storage::spreadsheet_grid::value_from_legacy_display(value)
                        } else {
                            Value::String(value.clone())
                        }
                    })
                });
                chunk.push(ImportCell {
                    sheet_id_index: sheet_index,
                    row_index: row_index as i64,
                    column_index: column_index as i64,
                    value_type: cell_value_types
                        .get(&sheet.name)
                        .and_then(|types| types.get(&cell_ref))
                        .cloned()
                        .or_else(|| {
                            // Old formula caches do not distinguish errors from text.
                            if formula.is_none() {
                                value_json.as_ref().map(|value| {
                                    crate::storage::spreadsheet_grid::value_type_of_json(value)
                                        .to_string()
                                })
                            } else {
                                None
                            }
                        }),
                    cell_ref,
                    display_value: Some(value.clone()),
                    value_json: value_json.as_ref().map(serde_json::to_string).transpose()?,
                    formula,
                    number_format,
                });
                if chunk.len() == SPREADSHEET_IMPORT_CELL_CHUNK_SIZE {
                    append_import_cell_chunk(&conn, model_id, now, &sheet_ids, &chunk)?;
                    populated_cells += chunk.len();
                    chunk.clear();
                    report_materialize_progress(&mut on_progress, sheet_index, sheet_count)?;
                }
            }
        }

        // Formula-only cells outside the value grid.
        for (cell_ref, formula) in &sheet.formulas {
            if cell_ref_is_in_value_grid(sheet, start_row, start_column, cell_ref) {
                continue;
            }
            let (column_index, row_index) =
                parse_cell_ref(cell_ref).unwrap_or((start_column, start_row));
            chunk.push(ImportCell {
                sheet_id_index: sheet_index,
                row_index: row_index as i64,
                column_index: column_index as i64,
                cell_ref: cell_ref.clone(),
                display_value: None,
                value_json: formula_cache_values
                    .as_ref()
                    .and_then(|sheets| sheets.get(&sheet.name))
                    .and_then(|values| values.get(cell_ref))
                    .map(serde_json::to_string)
                    .transpose()?,
                value_type: cell_value_types
                    .get(&sheet.name)
                    .and_then(|types| types.get(cell_ref))
                    .cloned(),
                formula: Some(formula.clone()),
                number_format: sheet.number_formats.get(cell_ref).cloned(),
            });
            if chunk.len() == SPREADSHEET_IMPORT_CELL_CHUNK_SIZE {
                append_import_cell_chunk(&conn, model_id, now, &sheet_ids, &chunk)?;
                populated_cells += chunk.len();
                chunk.clear();
                report_materialize_progress(&mut on_progress, sheet_index, sheet_count)?;
            }
        }

        // A workbook may style an otherwise empty cell. Retain that format
        // so later typing, undo, and export see the same source workbook.
        for (cell_ref, number_format) in &sheet.number_formats {
            if cell_ref_is_in_value_grid(sheet, start_row, start_column, cell_ref)
                || sheet.formulas.contains_key(cell_ref)
            {
                continue;
            }
            let (column_index, row_index) =
                parse_cell_ref(cell_ref).unwrap_or((start_column, start_row));
            chunk.push(ImportCell {
                sheet_id_index: sheet_index,
                row_index: row_index as i64,
                column_index: column_index as i64,
                cell_ref: cell_ref.clone(),
                display_value: None,
                value_json: None,
                value_type: None,
                formula: None,
                number_format: Some(number_format.clone()),
            });
            if chunk.len() == SPREADSHEET_IMPORT_CELL_CHUNK_SIZE {
                append_import_cell_chunk(&conn, model_id, now, &sheet_ids, &chunk)?;
                populated_cells += chunk.len();
                chunk.clear();
                report_materialize_progress(&mut on_progress, sheet_index, sheet_count)?;
            }
        }
    }
    append_import_cell_chunk(&conn, model_id, now, &sheet_ids, &chunk)?;
    populated_cells += chunk.len();
    let imported_style_sheet_ids = sheet_ids
        .iter()
        .map(|(id, name)| (name.clone(), id.clone()))
        .collect::<HashMap<_, _>>();
    append_import_cell_styles(
        &conn,
        model_id,
        &imported_style_sheet_ids,
        imported_styles,
        now,
    )?;
    for (source, source_id) in input
        .sources
        .iter()
        .zip(source_model_ids(model_id, &input.sources))
    {
        conn.execute(
            "INSERT INTO sources (
                id, model_id, title, uri, source_type, anchor_json, excerpt, retrieved_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            duck_params![
                source_id,
                model_id,
                clean_title(&source.title),
                source.uri.as_deref(),
                source.source_type.as_deref(),
                source_anchor_json(source)?,
                source.excerpt.as_deref(),
                source.retrieved_at.as_deref(),
                now,
            ],
        )?;
    }
    link_imported_source_cells(&conn, model_id, input)?;
    let workbook_features = workbook_features_from_metadata(&input.imported_metadata);
    let sheet_id_by_name = sheet_ids
        .iter()
        .map(|(id, name)| (name.as_str(), id.as_str()))
        .collect::<HashMap<_, _>>();
    record_imported_spill_cells(
        &conn,
        model_id,
        &workbook_features.array_formula_ranges,
        &mut || report_materialize_progress(&mut on_progress, sheet_count, sheet_count),
    )?;
    for (sheet_name, panes) in workbook_features.freeze_panes {
        if let Some(sheet_id) = sheet_id_by_name.get(sheet_name.as_str()) {
            conn.execute(
                "UPDATE sheets SET frozen_rows = ?1, frozen_columns = ?2
                 WHERE model_id = ?3 AND id = ?4",
                duck_params![
                    panes.frozen_rows as i64,
                    panes.frozen_columns as i64,
                    model_id,
                    *sheet_id,
                ],
            )?;
        }
    }
    {
        // This model's rows were cleared at the transaction's start. Stream
        // unique widths instead of planning an UPSERT for every expanded
        // column. Overlapping source declarations keep their last value,
        // matching the former INSERT OR REPLACE behavior.
        let mut appender = conn.appender_with_columns(
            "column_widths",
            &["id", "model_id", "sheet_id", "col", "width", "updated_at"],
        )?;
        for (sheet_name, widths) in &workbook_features.column_widths {
            let Some(sheet_id) = sheet_id_by_name.get(sheet_name.as_str()) else {
                continue;
            };
            let final_widths: BTreeMap<_, _> = widths.iter().copied().collect();
            for (col, px) in final_widths {
                // Same id as later resize operations; no duplicate row.
                appender.append_row(duck_params![
                    format!("{}_{}_colwidth_{}", model_id, sheet_id, col),
                    model_id,
                    *sheet_id,
                    col as i64,
                    f64::from(px),
                    now,
                ])?;
            }
        }
        appender.flush()?;
    }
    for (index, named_range) in workbook_features.named_ranges.iter().enumerate() {
        let scope_sheet_id = named_range
            .scope_sheet_name
            .as_deref()
            .and_then(|name| sheet_id_by_name.get(name).copied());
        let target_sheet_id = named_range
            .target_sheet_name
            .as_deref()
            .and_then(|name| sheet_id_by_name.get(name).copied())
            .or(scope_sheet_id)
            .or_else(|| sheet_ids.first().map(|(id, _)| id.as_str()));
        let Some(target_sheet_id) = target_sheet_id else {
            continue;
        };
        conn.execute(
            "INSERT INTO named_ranges (
                id, model_id, sheet_id, name, range_ref, created_at, scope_sheet_id, hidden
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            duck_params![
                format!("named_range_{model_id}_{}", index + 1),
                model_id,
                target_sheet_id,
                named_range.name.as_str(),
                named_range.range_ref.as_str(),
                now,
                scope_sheet_id,
                named_range.hidden,
            ],
        )?;
    }
    for (index, chart) in workbook_features.charts.iter().enumerate() {
        let Some(sheet_id) = sheet_id_by_name.get(chart.sheet_name.as_str()) else {
            continue;
        };
        let Some((col, row)) = parse_cell_ref(&chart.anchor_cell) else {
            continue;
        };
        let anchor_cell = format!("{}{row}", column_label_one_based(col));
        conn.execute(
            "INSERT INTO charts (
                id, model_id, sheet_id, sheet_name, anchor_cell, width_px, height_px,
                spec_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
            duck_params![
                imported_chart_id(model_id, index),
                model_id,
                *sheet_id,
                chart.sheet_name.as_str(),
                anchor_cell,
                chart.width_px.max(1.0),
                chart.height_px.max(1.0),
                serde_json::to_string(&chart.spec)?,
                now,
            ],
        )?;
    }
    set_projection_sequence(&conn, model_id, 1, now)?;
    conn.commit()?;
    Ok(populated_cells)
}

fn report_materialize_progress(
    on_progress: &mut Option<
        &mut dyn FnMut(SpreadsheetModelMaterializeProgress) -> Result<(), String>,
    >,
    sheet_index: usize,
    sheet_count: usize,
) -> StorageResult<()> {
    if let Some(on_progress) = on_progress.as_deref_mut() {
        on_progress(SpreadsheetModelMaterializeProgress {
            sheet_index,
            sheet_count,
        })
        .map_err(std::io::Error::other)?;
    }
    Ok(())
}

fn source_model_ids(model_id: &str, sources: &[SpreadsheetModelSourceInput]) -> Vec<String> {
    let candidates = sources
        .iter()
        .enumerate()
        .map(|(index, source)| {
            let raw = source.source_id.as_deref().unwrap_or_default();
            let sanitized = raw
                .chars()
                .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
                .take(80)
                .collect::<String>();
            if sanitized.is_empty() {
                (format!("source_{}", index + 1), 2_u8)
            } else {
                // An already-valid legacy suffix owns its candidate ahead of
                // an ID changed by sanitization or a generated fallback.
                let priority = u8::from(raw != sanitized);
                (sanitized, priority)
            }
        })
        .collect::<Vec<_>>();

    let mut owners = HashMap::<String, (usize, u8)>::new();
    for (index, (candidate, priority)) in candidates.iter().enumerate() {
        let owner = owners
            .entry(candidate.clone())
            .or_insert((index, *priority));
        if *priority < owner.1 {
            *owner = (index, *priority);
        }
    }
    // Reserve every original candidate before assigning collision suffixes.
    // This keeps `ab_2` and an explicit `source_2` from being stolen by an
    // earlier `ab` or missing-ID collision.
    let reserved = candidates
        .iter()
        .map(|(candidate, _)| candidate.clone())
        .collect::<HashSet<_>>();
    let mut assigned = HashSet::new();
    candidates
        .into_iter()
        .enumerate()
        .map(|(index, (candidate, _))| {
            let suffix = if owners.get(&candidate).is_some_and(|owner| owner.0 == index) {
                candidate
            } else {
                let mut discriminator = 2;
                loop {
                    let disambiguated = format!("{candidate}_{discriminator}");
                    if !reserved.contains(&disambiguated) && !assigned.contains(&disambiguated) {
                        break disambiguated;
                    }
                    discriminator += 1;
                }
            };
            assigned.insert(suffix.clone());
            format!("{model_id}_{suffix}")
        })
        .collect()
}

fn source_anchor_json(source: &SpreadsheetModelSourceInput) -> StorageResult<String> {
    let mut anchor = source.anchor.clone().unwrap_or_else(|| json!({}));
    if let Some(original_source_id) = source.source_id.as_deref() {
        match &mut anchor {
            Value::Object(object) => {
                object.insert(
                    "originalSourceId".to_string(),
                    Value::String(original_source_id.to_string()),
                );
            }
            other => {
                anchor = json!({
                    "originalSourceId": original_source_id,
                    "anchor": other,
                });
            }
        }
    }
    Ok(serde_json::to_string(&anchor)?)
}

struct CellUpsert<'a> {
    model_id: &'a str,
    sheet_id: &'a str,
    sheet_name: &'a str,
    row_index: usize,
    column_index: usize,
    cell_ref: &'a str,
    display_value: Option<&'a str>,
    formula: Option<&'a str>,
    now: &'a str,
}

fn insert_cell(conn: &DuckConnection, upsert: CellUpsert<'_>) -> StorageResult<()> {
    let id = projected_cell_id(upsert.model_id, upsert.sheet_id, upsert.cell_ref);
    let value_json = upsert
        .display_value
        .map(|value| serde_json::to_string(&Value::String(value.to_string())))
        .transpose()?;
    // prepare_cached: this runs once per populated cell during import
    // materialization; re-parsing the statements per cell dominated import.
    conn.prepare_cached(
        "INSERT OR REPLACE INTO cells (
            id, model_id, sheet_id, sheet_name, row_index, column_index, cell_ref,
            display_value, value_json, formula, source_id, assumption_id, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, NULL, ?11)",
    )?
    .execute(duck_params![
        id.as_str(),
        upsert.model_id,
        upsert.sheet_id,
        upsert.sheet_name,
        upsert.row_index as i64,
        upsert.column_index as i64,
        upsert.cell_ref,
        upsert.display_value,
        value_json,
        upsert.formula,
        upsert.now,
    ])?;
    conn.prepare_cached(
        "INSERT OR REPLACE INTO cell_values (
            id, model_id, sheet_id, cell_ref, value_json, calculated_value_json, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6)",
    )?
    .execute(duck_params![
        format!("value_{id}"),
        upsert.model_id,
        upsert.sheet_id,
        upsert.cell_ref,
        value_json,
        upsert.now,
    ])?;
    if let Some(formula) = upsert.formula.filter(|value| !value.trim().is_empty()) {
        conn.prepare_cached(
            "INSERT OR REPLACE INTO formulas (
                id, model_id, sheet_id, cell_ref, formula, normalized_formula, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(duck_params![
            format!("formula_{id}"),
            upsert.model_id,
            upsert.sheet_id,
            upsert.cell_ref,
            formula,
            normalize_formula(formula),
            upsert.now,
        ])?;
    } else {
        conn.prepare_cached(
            "DELETE FROM formulas WHERE model_id = ?1 AND sheet_id = ?2 AND cell_ref = ?3",
        )?
        .execute(duck_params![
            upsert.model_id,
            upsert.sheet_id,
            upsert.cell_ref
        ])?;
    }
    Ok(())
}

struct ProjectSheetRequest<'a> {
    model_id: &'a str,
    sheet_id: &'a str,
    name: String,
    start_row: usize,
    start_column: usize,
    frozen_rows: usize,
    frozen_columns: usize,
    tab_color: Option<String>,
    max_rows: Option<usize>,
}

fn project_sheet(
    conn: &DuckConnection,
    request: ProjectSheetRequest<'_>,
) -> StorageResult<SpreadsheetModelProjectedSheet> {
    let mut stmt = conn.prepare(
        "SELECT row_index, column_index, cell_ref, COALESCE(display_value, ''), formula,
                number_format
         FROM cells
         WHERE model_id = ?1 AND sheet_id = ?2
         ORDER BY row_index, column_index",
    )?;
    let mut rows = stmt.query(duck_params![request.model_id, request.sheet_id])?;
    let mut cells = Vec::new();
    let mut max_row = request.start_row;
    let mut max_col = request.start_column;
    let mut formulas = BTreeMap::new();
    let mut number_formats = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let row_index: i64 = row.get(0)?;
        let column_index: i64 = row.get(1)?;
        let cell_ref: String = row.get(2)?;
        let value: String = row.get(3)?;
        let formula: Option<String> = row.get(4)?;
        let number_format: Option<String> = row.get(5)?;
        let row_index = row_index.max(1) as usize;
        let column_index = column_index.max(1) as usize;
        max_row = max_row.max(row_index);
        max_col = max_col.max(column_index);
        if let Some(formula) = formula.filter(|item| !item.trim().is_empty()) {
            formulas.insert(cell_ref.clone(), formula);
        }
        if let Some(number_format) = number_format.filter(|item| !item.trim().is_empty()) {
            number_formats.insert(cell_ref.clone(), number_format);
        }
        cells.push((row_index, column_index, value));
    }

    let visible_max_row = match request.max_rows {
        Some(limit) => max_row.min(request.start_row + limit.saturating_sub(1)),
        None => max_row,
    };
    let row_count = visible_max_row.saturating_sub(request.start_row) + 1;
    let column_count = max_col.saturating_sub(request.start_column) + 1;
    let mut projected = vec![vec![String::new(); column_count]; row_count];
    for (row_index, column_index, value) in cells {
        if row_index < request.start_row
            || row_index > visible_max_row
            || column_index < request.start_column
        {
            continue;
        }
        let r = row_index - request.start_row;
        let c = column_index - request.start_column;
        if let Some(row) = projected.get_mut(r) {
            if let Some(cell) = row.get_mut(c) {
                *cell = value;
            }
        }
    }

    Ok(SpreadsheetModelProjectedSheet {
        name: request.name,
        rows: projected,
        formulas,
        number_formats,
        start_row: Some(request.start_row),
        start_column: Some(request.start_column),
        frozen_rows: request.frozen_rows,
        frozen_columns: request.frozen_columns,
        tab_color: request.tab_color,
    })
}

pub(crate) fn materialization_for_operation(
    model_id: &str,
    operation: &SpreadsheetModelOperation,
) -> SpreadsheetModelOperationMaterialization {
    match operation {
        SpreadsheetModelOperation::AddComment { .. } => SpreadsheetModelOperationMaterialization {
            comment_id: Some(format!("comment_{}_{}", model_id, Uuid::new_v4().simple())),
            ..Default::default()
        },
        SpreadsheetModelOperation::AddAssumption { .. } => {
            SpreadsheetModelOperationMaterialization {
                assumption_id: Some(format!(
                    "assumption_{}_{}",
                    model_id,
                    Uuid::new_v4().simple()
                )),
                ..Default::default()
            }
        }
        SpreadsheetModelOperation::AttachSource { .. } => {
            SpreadsheetModelOperationMaterialization {
                source_id: Some(format!("source_{}_{}", model_id, Uuid::new_v4().simple())),
                ..Default::default()
            }
        }
        // An op-provided chart_id (inverse/replay/redo batches) is honored
        // so undo restores the same id; fresh adds mint one.
        SpreadsheetModelOperation::AddChart { chart_id, .. } => {
            SpreadsheetModelOperationMaterialization {
                chart_id: Some(
                    chart_id.clone().unwrap_or_else(|| {
                        format!("chart_{}_{}", model_id, Uuid::new_v4().simple())
                    }),
                ),
                ..Default::default()
            }
        }
        // Same idiom as AddChart: an op-provided assertion_id (inverse/
        // replay/redo batches) is honored so undo restores the same id.
        SpreadsheetModelOperation::AddAssertion { assertion_id, .. } => {
            SpreadsheetModelOperationMaterialization {
                assertion_id: Some(assertion_id.clone().unwrap_or_else(|| {
                    format!("assertion_{}_{}", model_id, Uuid::new_v4().simple())
                })),
                ..Default::default()
            }
        }
        _ => Default::default(),
    }
}

fn remove_unreferenced_source(
    conn: &DuckConnection,
    model_id: &str,
    source_id: &str,
) -> StorageResult<()> {
    // A copied sheet or assumption can share the same provenance record.
    conn.execute(
        "DELETE FROM sources WHERE model_id = ?1 AND id = ?2
         AND NOT EXISTS (SELECT 1 FROM cells c WHERE c.model_id = sources.model_id AND c.source_id = sources.id)
         AND NOT EXISTS (SELECT 1 FROM assumptions a WHERE a.model_id = sources.model_id AND a.source_id = sources.id)",
        duck_params![model_id, source_id],
    )?;
    Ok(())
}

/// Applies one annotation operation to the DuckDB projection. Runs AFTER
/// the ledger append, so it must never fail on a batch's own contents: the
/// event would replay — and fail — forever. Sheet references resolve
/// through the same two-era fallback as the shift functions (the batch
/// post-state write already applied the batch's renames, so an op recorded
/// against a pre-rename name only resolves via `names_before`); a sheet or
/// chart that no longer resolves in either era was deleted in this batch
/// and the operation is a recorded no-op. Single-operation callers (the
/// legacy replay path) pass an empty `names_before`.
fn apply_duckdb_operation(
    conn: &DuckConnection,
    model_id: &str,
    operation: &SpreadsheetModelOperation,
    now: &str,
    materialization: Option<&SpreadsheetModelOperationMaterialization>,
    names_before: &[(String, String)],
) -> StorageResult<Vec<String>> {
    match operation {
        SpreadsheetModelOperation::SetCell {
            sheet,
            cell,
            value,
            formula,
        } => {
            let (sheet_id, sheet_name) = resolve_sheet(conn, model_id, sheet)?;
            let display = value.as_ref().map(value_to_display_string);
            let (column_index, row_index) =
                parse_cell_ref(cell).ok_or_else(|| format!("Invalid A1 cell reference: {cell}"))?;
            let cell = cell.to_ascii_uppercase();
            insert_cell(
                conn,
                CellUpsert {
                    model_id,
                    sheet_id: &sheet_id,
                    sheet_name: &sheet_name,
                    row_index,
                    column_index,
                    cell_ref: &cell,
                    display_value: display.as_deref(),
                    formula: formula.as_deref(),
                    now,
                },
            )?;
            Ok(vec![format!("{sheet}!{}", cell.to_ascii_uppercase())])
        }
        SpreadsheetModelOperation::SetCellStyles { sheet_name, styles } => {
            let Some((sheet_id, resolved_name)) =
                resolve_shifted_sheet(conn, model_id, names_before, sheet_name)?
            else {
                return Ok(Vec::new());
            };
            let mut affected = Vec::with_capacity(styles.len());
            for edit in styles {
                let (col, row) = parse_cell_ref(&edit.cell)
                    .ok_or_else(|| format!("Invalid A1 cell reference: {}", edit.cell))?;
                let cell = format!("{}{row}", column_label_one_based(col));
                let id = format!("style_{model_id}_{sheet_id}_{cell}");
                let current = {
                    let mut stmt = conn.prepare_cached(
                        "SELECT font_color, bold, italic, underline, fill_color, border_json, align_h, align_v
                         FROM cell_styles WHERE id = ?1",
                    )?;
                    let mut rows = stmt.query(duck_params![id.as_str()])?;
                    match rows.next()? {
                        Some(row) => Some(SpreadsheetCellStyle {
                            font_color: row.get(0)?,
                            bold: row.get(1)?,
                            italic: row.get(2)?,
                            underline: row.get(3)?,
                            fill_color: row.get(4)?,
                            borders: borders_from_json(row.get(5)?),
                            align_h: row.get(6)?,
                            align_v: row.get(7)?,
                        }),
                        None => None,
                    }
                };
                let mut style = current.unwrap_or_default();
                // Colors normalize leniently here (the strict gate runs
                // before the ledger append): replay must never fail on a
                // legacy event's contents.
                if let Some(directive) = &edit.font_color {
                    style.font_color = directive.as_deref().map(canonical_hex_color);
                }
                if let Some(directive) = &edit.bold {
                    style.bold = *directive;
                }
                if let Some(directive) = &edit.italic {
                    style.italic = *directive;
                }
                if let Some(directive) = &edit.underline {
                    style.underline = *directive;
                }
                if let Some(directive) = &edit.fill_color {
                    style.fill_color = directive.as_deref().map(canonical_hex_color);
                }
                apply_border_align_directives(&mut style, edit);
                if style.is_unstyled() {
                    conn.prepare_cached("DELETE FROM cell_styles WHERE id = ?1")?
                        .execute(duck_params![id.as_str()])?;
                } else {
                    write_cell_style(
                        conn, model_id, &sheet_id, &cell, row as i64, col as i64, &style, now,
                    )?;
                }
                affected.push(format!("{resolved_name}!{cell}"));
            }
            Ok(affected)
        }
        SpreadsheetModelOperation::SetSheetTabColor { name, color } => {
            let Some((sheet_id, resolved_name)) =
                resolve_shifted_sheet(conn, model_id, names_before, name)?
            else {
                return Ok(Vec::new());
            };
            let normalized = color.as_deref().map(canonical_hex_color);
            conn.execute(
                "UPDATE sheets SET tab_color = ?1 WHERE model_id = ?2 AND id = ?3",
                duck_params![normalized.as_deref(), model_id, sheet_id],
            )?;
            Ok(vec![resolved_name])
        }
        SpreadsheetModelOperation::SetFreezePanes {
            sheet_name,
            rows,
            columns,
        } => {
            let Some((sheet_id, resolved_name)) =
                resolve_shifted_sheet(conn, model_id, names_before, sheet_name)?
            else {
                return Ok(Vec::new());
            };
            conn.execute(
                "UPDATE sheets SET frozen_rows = ?1, frozen_columns = ?2
                 WHERE model_id = ?3 AND id = ?4",
                duck_params![*rows as i64, *columns as i64, model_id, sheet_id],
            )?;
            Ok(vec![resolved_name])
        }
        SpreadsheetModelOperation::AddComment {
            sheet,
            cell,
            body,
            author,
        } => {
            let Some((sheet_id, _)) = resolve_shifted_sheet(conn, model_id, names_before, sheet)?
            else {
                return Ok(Vec::new());
            };
            // Stored canonical (`$g$7` -> `G7`). A ledger written before
            // `add_comment` checked its cell replays as it always did.
            let cell =
                excel_cell_ref(cell).map_or_else(|| cell.to_ascii_uppercase(), |(_, _, cell)| cell);
            conn.execute(
                "INSERT INTO comments (
                    id, model_id, sheet_id, cell_ref, author, body, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                duck_params![
                    materialization
                        .and_then(|item| item.comment_id.as_deref())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| format!(
                            "comment_{}_{}",
                            model_id,
                            Uuid::new_v4().simple()
                        )),
                    model_id,
                    sheet_id,
                    cell.as_str(),
                    author.as_deref().unwrap_or("agent"),
                    body,
                    now,
                ],
            )?;
            Ok(vec![format!("{sheet}!{cell}")])
        }
        SpreadsheetModelOperation::AddAssumption {
            label,
            value,
            rationale,
            source_id,
        } => {
            let id = format!("assumption_{}_{}", model_id, Uuid::new_v4().simple());
            let id = materialization
                .and_then(|item| item.assumption_id.as_deref())
                .unwrap_or(&id);
            conn.execute(
                "INSERT INTO assumptions (
                    id, model_id, label, value_json, source_id, rationale, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                duck_params![
                    id,
                    model_id,
                    label,
                    value.as_ref().map(serde_json::to_string).transpose()?,
                    source_id,
                    rationale,
                    now,
                ],
            )?;
            Ok(Vec::new())
        }
        SpreadsheetModelOperation::AddAssertion {
            label,
            formula,
            tolerance,
            sheet_name,
            severity,
            assertion_id,
        } => {
            // A sheet deleted earlier in this batch anchors the assertion
            // nowhere (NULL sheet_id); the definition itself survives, so
            // its next evaluation fails loudly instead of vanishing.
            let sheet_id = match sheet_name {
                Some(name) => resolve_shifted_sheet(conn, model_id, names_before, name)?
                    .map(|(sheet_id, _)| sheet_id),
                None => None,
            };
            let generated = format!("assertion_{}_{}", model_id, Uuid::new_v4().simple());
            let id = materialization
                .and_then(|item| item.assertion_id.as_deref())
                .or(assertion_id.as_deref())
                .unwrap_or(&generated);
            // OR REPLACE: this runs after the ledger append and must never
            // fail on a batch's own contents (the duplicate-id gate runs
            // before the append, in annotation_inverse).
            conn.execute(
                "INSERT OR REPLACE INTO assertions (
                    id, model_id, label, formula, tolerance, sheet_id, severity, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                duck_params![
                    id,
                    model_id,
                    label,
                    formula,
                    tolerance,
                    sheet_id.as_deref(),
                    // Normalized once at the write so later re-evaluations
                    // report the same severity string as the declaring batch.
                    severity
                        .as_deref()
                        .map(str::to_ascii_lowercase)
                        .unwrap_or_else(|| "error".to_string()),
                    now,
                ],
            )?;
            Ok(Vec::new())
        }
        SpreadsheetModelOperation::RemoveAssertion { assertion_id } => {
            // Definition state only: the assertion row and its precedent
            // rectangles. The diagnostics result row is deleted through the
            // recorded post-state (`removed_diagnostics`), keeping every
            // diagnostics write/delete on the single post-state path.
            conn.execute(
                "DELETE FROM assertions WHERE model_id = ?1 AND id = ?2",
                duck_params![model_id, assertion_id],
            )?;
            conn.execute(
                "DELETE FROM dependencies
                 WHERE model_id = ?1 AND dependency_kind = 'assertion' AND cell_ref = ?2",
                duck_params![model_id, assertion_id],
            )?;
            Ok(Vec::new())
        }
        SpreadsheetModelOperation::AttachSource {
            sheet,
            cell,
            title,
            uri,
            source_type,
            anchor,
            excerpt,
        } => {
            let Some((sheet_id, _)) = resolve_shifted_sheet(conn, model_id, names_before, sheet)?
            else {
                return Ok(Vec::new());
            };
            let cell = cell.to_ascii_uppercase();
            let generated_source_id = format!("source_{}_{}", model_id, Uuid::new_v4().simple());
            let source_id = materialization
                .and_then(|item| item.source_id.as_deref())
                .unwrap_or(&generated_source_id);
            conn.execute(
                "INSERT INTO sources (
                    id, model_id, title, uri, source_type, anchor_json, excerpt, retrieved_at, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                duck_params![
                    source_id,
                    model_id,
                    title,
                    uri,
                    source_type,
                    serde_json::to_string(anchor.as_ref().unwrap_or(&json!({})))?,
                    excerpt,
                    now,
                ],
            )?;
            conn.execute(
                "UPDATE cells SET source_id = ?1, updated_at = ?2
                 WHERE model_id = ?3 AND sheet_id = ?4 AND cell_ref = ?5",
                duck_params![source_id, now, model_id, sheet_id, cell.as_str()],
            )?;
            Ok(vec![format!("{sheet}!{cell}")])
        }
        SpreadsheetModelOperation::RemoveSource { sheet, cell } => {
            let Some((sheet_id, _)) = resolve_shifted_sheet(conn, model_id, names_before, sheet)?
            else {
                return Ok(Vec::new());
            };
            let cell = cell.to_ascii_uppercase();
            let mut statement = conn.prepare(
                "SELECT source_id FROM cells
                 WHERE model_id = ?1 AND sheet_id = ?2 AND cell_ref = ?3",
            )?;
            let mut rows = statement.query(duck_params![model_id, sheet_id, cell.as_str()])?;
            let source_id = match rows.next()? {
                Some(row) => row.get::<_, Option<String>>(0)?,
                None => None,
            }
            // Engine post-state can remove a cleared cell before this
            // annotation runs. The batch writer retains its prior binding
            // so cleanup and replay still remove the actual source row.
            .or_else(|| materialization.and_then(|item| item.source_id.clone()))
            .ok_or_else(|| format!("No source is attached to {sheet}!{cell}."))?;
            conn.execute(
                "UPDATE cells SET source_id = NULL, updated_at = ?1
                 WHERE model_id = ?2 AND sheet_id = ?3 AND cell_ref = ?4",
                duck_params![now, model_id, sheet_id, cell.as_str()],
            )?;
            remove_unreferenced_source(conn, model_id, &source_id)?;
            Ok(vec![format!("{sheet}!{cell}")])
        }
        SpreadsheetModelOperation::DetachSource {
            sheet,
            cell,
            source_id,
            previous_source_id,
        } => {
            let Some((sheet_id, _)) = resolve_shifted_sheet(conn, model_id, names_before, sheet)?
            else {
                return Ok(Vec::new());
            };
            let cell = cell.to_ascii_uppercase();
            conn.execute(
                "UPDATE cells SET source_id = ?1, updated_at = ?2
                 WHERE model_id = ?3 AND sheet_id = ?4 AND cell_ref = ?5 AND source_id = ?6",
                duck_params![
                    previous_source_id,
                    now,
                    model_id,
                    sheet_id,
                    cell.as_str(),
                    source_id
                ],
            )?;
            remove_unreferenced_source(conn, model_id, source_id)?;
            Ok(vec![format!("{sheet}!{cell}")])
        }
        SpreadsheetModelOperation::AddChart {
            sheet_name,
            anchor_cell,
            width,
            height,
            spec,
            chart_id,
        } => {
            let Some((sheet_id, resolved_name)) =
                resolve_shifted_sheet(conn, model_id, names_before, sheet_name)?
            else {
                return Ok(Vec::new());
            };
            let (col, row) = parse_cell_ref(anchor_cell)
                .ok_or_else(|| format!("Invalid A1 anchor cell: {anchor_cell}"))?;
            // Canonical anchor: "$H$2" and "h2" both store as "H2" — the
            // frontend anchor parser and the exporters expect the bare
            // uppercase form, and the parser here skips '$' anyway.
            let anchor = format!("{}{row}", column_label_one_based(col));
            let id = materialization
                .and_then(|item| item.chart_id.as_deref())
                .map(ToOwned::to_owned)
                .or_else(|| chart_id.clone())
                .unwrap_or_else(|| format!("chart_{}_{}", model_id, Uuid::new_v4().simple()));
            conn.execute(
                "INSERT INTO charts (
                    id, model_id, sheet_id, sheet_name, anchor_cell, width_px, height_px,
                    spec_json, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
                duck_params![
                    id.as_str(),
                    model_id,
                    sheet_id,
                    resolved_name,
                    anchor.as_str(),
                    width.unwrap_or(CHART_DEFAULT_WIDTH_PX),
                    height.unwrap_or(CHART_DEFAULT_HEIGHT_PX),
                    serde_json::to_string(spec)?,
                    now,
                ],
            )?;
            Ok(vec![format!("{resolved_name}!{anchor}")])
        }
        SpreadsheetModelOperation::UpdateChart {
            chart_id,
            sheet_name,
            anchor_cell,
            width,
            height,
            spec,
        } => {
            // A chart whose sheet was deleted earlier in this batch dropped
            // with it ("Chart not found" is the pre-append gate's job).
            let Some(current) = chart_row(conn, model_id, chart_id)? else {
                return Ok(Vec::new());
            };
            let (sheet_id, resolved_name) = match sheet_name {
                Some(sheet) => match resolve_shifted_sheet(conn, model_id, names_before, sheet)? {
                    Some(resolved) => resolved,
                    None => return Ok(Vec::new()),
                },
                None => (current.sheet_id, current.state.sheet_name),
            };
            let anchor = match anchor_cell {
                Some(anchor) => {
                    let (col, row) = parse_cell_ref(anchor)
                        .ok_or_else(|| format!("Invalid A1 anchor cell: {anchor}"))?;
                    // Canonical form, as in AddChart above.
                    format!("{}{row}", column_label_one_based(col))
                }
                None => current.state.anchor_cell,
            };
            let spec_json = match spec {
                Some(spec) => serde_json::to_string(spec)?,
                None => serde_json::to_string(&current.state.spec)?,
            };
            conn.execute(
                "UPDATE charts SET sheet_id = ?1, sheet_name = ?2, anchor_cell = ?3,
                        width_px = ?4, height_px = ?5, spec_json = ?6, updated_at = ?7
                 WHERE model_id = ?8 AND id = ?9",
                duck_params![
                    sheet_id,
                    resolved_name,
                    anchor.as_str(),
                    width.unwrap_or(current.state.width_px),
                    height.unwrap_or(current.state.height_px),
                    spec_json,
                    now,
                    model_id,
                    chart_id,
                ],
            )?;
            Ok(vec![format!("{resolved_name}!{anchor}")])
        }
        SpreadsheetModelOperation::DeleteChart { chart_id } => {
            // 0 rows removed = the chart's sheet was deleted earlier in
            // this batch and took the chart with it; deleting is already
            // done. The strict existence gate runs before the append.
            conn.execute(
                "DELETE FROM charts WHERE model_id = ?1 AND id = ?2",
                duck_params![model_id, chart_id],
            )?;
            Ok(Vec::new())
        }
        other => Err(format!(
            "Operation {} must be applied through the engine batch path \
             (spreadsheet::apply_operations); it has no direct DuckDB form.",
            serde_json::to_value(other)?
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        )
        .into()),
    }
}

/// Insert a new style row or update only its non-key attributes.
///
/// DuckDB implements `INSERT OR REPLACE` as delete + insert, which rewrites
/// the row's primary-key entry. While `cell_styles` also had an index over
/// its coordinates (model files from older builds, until `open_duckdb` drops
/// it), a failed index delete could fatally invalidate the database. Style
/// edits never move identity or coordinates; structural movers use
/// `shift_cell_styles` instead, so the common write updates in place.
#[allow(clippy::too_many_arguments)]
fn write_cell_style(
    conn: &DuckConnection,
    model_id: &str,
    sheet_id: &str,
    cell_ref: &str,
    row: i64,
    column: i64,
    style: &SpreadsheetCellStyle,
    now: &str,
) -> StorageResult<()> {
    let border_json = borders_to_json(&style.borders);
    let updated = conn
        .prepare_cached(
            "UPDATE cell_styles
             SET font_color = ?1, bold = ?2, italic = ?3, underline = ?4,
                 fill_color = ?5, border_json = ?6, align_h = ?7,
                 align_v = ?8, updated_at = ?9
             WHERE id = ?10",
        )?
        .execute(duck_params![
            style.font_color.as_deref(),
            style.bold,
            style.italic,
            style.underline,
            style.fill_color.as_deref(),
            border_json.as_deref(),
            style.align_h.as_deref(),
            style.align_v.as_deref(),
            now,
            format!("style_{model_id}_{sheet_id}_{cell_ref}"),
        ])?;
    if updated == 0 {
        conn.prepare_cached(
            "INSERT INTO cell_styles (
                id, model_id, sheet_id, cell_ref, row_index, column_index,
                font_color, bold, italic, underline, fill_color, border_json,
                align_h, align_v, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        )?
        .execute(duck_params![
            format!("style_{model_id}_{sheet_id}_{cell_ref}"),
            model_id,
            sheet_id,
            cell_ref,
            row,
            column,
            style.font_color.as_deref(),
            style.bold,
            style.italic,
            style.underline,
            style.fill_color.as_deref(),
            border_json.as_deref(),
            style.align_h.as_deref(),
            style.align_v.as_deref(),
            now,
        ])?;
    }
    Ok(())
}

/// Where one projection write spent its wall time. Evidence for the latency
/// harness (`spreadsheet/performance.rs`): it rides
/// `SpreadsheetApplyMetrics` and never reaches an IPC payload.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectionWriteStages {
    /// The whole write, from BEGIN through COMMIT.
    pub total: Duration,
    /// Of `total`: every statement of the post-state write (sheets, removed
    /// and upserted cells, dependencies, diagnostics, widths, heights).
    pub statements: Duration,
    /// Of `statements`: upserting the batch's cells.
    pub cell_upsert: Duration,
    /// Of `statements`: rewriting dependency and diagnostic rows.
    pub derived: Duration,
    /// Of `total`: the COMMIT.
    pub commit: Duration,
}

/// Applies a recorded post-batch projection delta. This is the single write
/// path for engine batches: the live apply path records the delta it derived
/// from the engine, and ledger replay re-applies the identical delta, so the
/// two cannot drift. `stages` receives `cell_upsert` and `derived`.
fn apply_batch_post_state(
    conn: &DuckConnection,
    model_id: &str,
    post: &SpreadsheetBatchPostState,
    now: &str,
    stages: &mut ProjectionWriteStages,
) -> StorageResult<()> {
    // Read the tiny sheet table once. `INSERT OR REPLACE` is deliberately
    // forbidden here: in DuckDB a replace of a sheet metadata row can cost
    // seconds when the workbook owns hundreds of thousands of cells, even
    // when every value is unchanged. Ordinary cell edits carry complete
    // sheet post-state for replay, but should write only an actual metadata
    // delta.
    let sheets_before: HashMap<String, (i64, String, i64, i64, i64, i64)> = {
        let mut stmt = conn.prepare(
            "SELECT id, sheet_index, name, start_row, start_column, row_count, column_count
             FROM sheets WHERE model_id = ?1",
        )?;
        let mut rows = stmt.query(duck_params![model_id])?;
        let mut sheets = HashMap::new();
        while let Some(row) = rows.next()? {
            sheets.insert(
                row.get(0)?,
                (
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ),
            );
        }
        sheets
    };
    // Names before the sheet write, so renames can be detected and the
    // sheet-qualified references inside chart specs rewritten below.
    let names_before = sheets_before
        .iter()
        .map(|(id, (_, name, ..))| (id.clone(), name.clone()))
        .collect::<Vec<_>>();
    for sheet in &post.sheets {
        let next = (
            sheet.sheet_index,
            sheet.name.as_str(),
            sheet.start_row,
            sheet.start_column,
            sheet.row_count,
            sheet.column_count,
        );
        match sheets_before.get(&sheet.id) {
            Some((sheet_index, name, start_row, start_column, row_count, column_count)) => {
                let current = (
                    *sheet_index,
                    name.as_str(),
                    *start_row,
                    *start_column,
                    *row_count,
                    *column_count,
                );
                if current != next {
                    conn.execute(
                        "UPDATE sheets SET sheet_index = ?1, name = ?2, start_row = ?3,
                                start_column = ?4, row_count = ?5, column_count = ?6
                         WHERE model_id = ?7 AND id = ?8",
                        duck_params![
                            sheet.sheet_index,
                            sheet.name.as_str(),
                            sheet.start_row,
                            sheet.start_column,
                            sheet.row_count,
                            sheet.column_count,
                            model_id,
                            sheet.id.as_str(),
                        ],
                    )?;
                }
                if name != &sheet.name {
                    conn.execute(
                        "UPDATE cells SET sheet_name = ?1, updated_at = ?2
                         WHERE model_id = ?3 AND sheet_id = ?4 AND sheet_name <> ?1",
                        duck_params![sheet.name.as_str(), now, model_id, sheet.id.as_str()],
                    )?;
                    conn.execute(
                        "UPDATE charts SET sheet_name = ?1, updated_at = ?2
                         WHERE model_id = ?3 AND sheet_id = ?4 AND sheet_name <> ?1",
                        duck_params![sheet.name.as_str(), now, model_id, sheet.id.as_str()],
                    )?;
                }
            }
            None => {
                conn.execute(
                    "INSERT INTO sheets (
                        id, model_id, sheet_index, name, start_row, start_column,
                        row_count, column_count
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    duck_params![
                        sheet.id.as_str(),
                        model_id,
                        sheet.sheet_index,
                        sheet.name.as_str(),
                        sheet.start_row,
                        sheet.start_column,
                        sheet.row_count,
                        sheet.column_count,
                    ],
                )?;
            }
        }
    }

    // Renamed sheets: rewrite sheet-qualified references inside every chart
    // spec (categories, series values, series name refs) and every stored
    // assertion formula. One simultaneous old->new mapping per reference,
    // so a within-batch name swap cannot double-rewrite.
    let renames: Vec<(String, String)> = names_before
        .iter()
        .filter_map(|(id, old_name)| {
            post.sheets
                .iter()
                .find(|sheet| sheet.id == *id && sheet.name != *old_name)
                .map(|sheet| (old_name.clone(), sheet.name.clone()))
        })
        .collect();
    if !renames.is_empty() {
        rename_sheets_in_chart_specs(conn, model_id, &renames, now)?;
        rename_sheets_in_assertion_formulas(conn, model_id, &renames)?;
    }

    // Drop sheets (and their per-sheet rows) that are no longer present.
    // A post with an EMPTY sheet list is a derived-state-only delta
    // (assertion results, Model Check findings): it says nothing about
    // sheets and must reconcile nothing. No legitimate batch can empty a
    // workbook — delete_sheet refuses to remove the last sheet — so an
    // empty list is never "delete everything".
    let existing_ids = if post.sheets.is_empty() {
        Vec::new()
    } else {
        sheets_before.keys().cloned().collect::<Vec<_>>()
    };
    for sheet_id in existing_ids {
        if post.sheets.iter().any(|sheet| sheet.id == sheet_id) {
            continue;
        }
        for table in [
            "cells",
            "cell_values",
            "formulas",
            "formats",
            "comments",
            "cell_styles",
            "column_widths",
            "row_heights",
            "charts",
            // Every diagnostics kind anchored on a deleted sheet is stale by
            // definition (formula_error for dead cells, check_* audit rows,
            // assertion results anchored there — live assertions re-record
            // their row later in this same post-state write). This is a
            // sheet-scoped delete for a DROPPED sheet, which is why it may
            // span kinds; the model-wide deletes above must stay kind-scoped.
            "diagnostics",
        ] {
            conn.execute(
                &format!("DELETE FROM {table} WHERE model_id = ?1 AND sheet_id = ?2"),
                duck_params![model_id, sheet_id.as_str()],
            )?;
        }
        // Apart from the loop: assertion rectangles are definition state.
        conn.execute(
            "DELETE FROM dependencies
             WHERE model_id = ?1 AND sheet_id = ?2 AND dependency_kind <> 'assertion'",
            duck_params![model_id, sheet_id.as_str()],
        )?;
        conn.execute(
            "DELETE FROM sheets WHERE model_id = ?1 AND id = ?2",
            duck_params![model_id, sheet_id.as_str()],
        )?;
    }

    if let Some(names) = &post.defined_names {
        replace_named_ranges(conn, model_id, &names.after, now)?;
    }
    if let Some(cells) = &post.spill_cells {
        replace_spill_cells(conn, model_id, cells)?;
    }

    apply_removed_cells(conn, model_id, &post.removed)?;
    let started = Instant::now();
    apply_upserted_cells(conn, model_id, &post.upserts, now)?;
    stages.cell_upsert = started.elapsed();
    let started = Instant::now();
    apply_derived_projection(conn, model_id, post, now)?;
    stages.derived = started.elapsed();

    for width in &post.column_widths {
        let id = format!("{}_{}_colwidth_{}", model_id, width.sheet_id, width.col);
        match width.width {
            Some(value) => {
                conn.prepare_cached(
                    "INSERT OR REPLACE INTO column_widths (
                        id, model_id, sheet_id, col, width, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?
                .execute(duck_params![
                    id.as_str(),
                    model_id,
                    width.sheet_id.as_str(),
                    width.col,
                    value,
                    now,
                ])?;
            }
            None => {
                conn.prepare_cached("DELETE FROM column_widths WHERE id = ?1")?
                    .execute(duck_params![id.as_str()])?;
            }
        }
    }

    for height in &post.row_heights {
        let id = format!("{}_{}_rowheight_{}", model_id, height.sheet_id, height.row);
        match height.height {
            Some(value) => {
                conn.prepare_cached(
                    "INSERT OR REPLACE INTO row_heights (
                        id, model_id, sheet_id, row, height, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?
                .execute(duck_params![
                    id.as_str(),
                    model_id,
                    height.sheet_id.as_str(),
                    height.row,
                    value,
                    now,
                ])?;
            }
            None => {
                conn.prepare_cached("DELETE FROM row_heights WHERE id = ?1")?
                    .execute(duck_params![id.as_str()])?;
            }
        }
    }
    Ok(())
}

/// Replace the model's derived formula dependencies without going through a
/// batch post-state. Used by the large-model warm path, which knows every
/// formula's precedents from the projection alone and must not wait for a
/// hydration that only happens on the first edit.
///
/// Assertion rows are definition state written by `AddAssertion` and are
/// left alone, exactly as in the batch rebuild arm.
pub(crate) fn replace_dependency_projection(
    conn: &DuckConnection,
    model_id: &str,
    dependencies: &[SpreadsheetPostDependency],
    now: &str,
) -> StorageResult<()> {
    conn.execute(
        "DELETE FROM dependencies
         WHERE model_id = ?1 AND dependency_kind <> 'assertion'",
        duck_params![model_id],
    )?;
    stage_dependencies(conn, model_id, dependencies, now)?;
    write_staged_dependencies(conn)
}

/// Made anew for each batch, not emptied: DuckDB still counts deleted rows when
/// it plans a join, so after the first index build an emptied table reads as
/// 100k rows and a five-row comparison hashes every stored dependency.
const CREATE_STAGE_DEPENDENCIES: &str = "CREATE OR REPLACE TEMP TABLE stage_dependencies (
    id TEXT, model_id TEXT, sheet_id TEXT, cell_ref TEXT,
    depends_on_sheet_id TEXT, depends_on_cell_ref TEXT,
    depends_on_cell_end TEXT, depends_on_first_row BIGINT,
    depends_on_last_row BIGINT, depends_on_first_col BIGINT,
    depends_on_last_col BIGINT, dependency_kind TEXT, updated_at TEXT
)";

/// Stream dependency rows into one connection-local staging table, replacing
/// what it held, and return how many it now holds. Both initial warm-up and
/// later recalculation use this path; row-at-a-time DuckDB statements turn a
/// 100k-formula proof into minutes of hidden work.
fn stage_dependencies(
    conn: &DuckConnection,
    model_id: &str,
    dependencies: &[SpreadsheetPostDependency],
    now: &str,
) -> StorageResult<usize> {
    conn.execute_batch(CREATE_STAGE_DEPENDENCIES)?;
    // A formula referencing the same range twice derives the same id;
    // identical rows collapse before the keyed set insert.
    let mut seen = HashSet::with_capacity(dependencies.len());
    {
        let mut appender = conn.appender_to_catalog_and_db("stage_dependencies", "temp", "main")?;
        for dependency in dependencies {
            let id = format!(
                "dep_{model_id}_{}_{}_{}_{}_{}",
                dependency.sheet_id,
                dependency.cell_ref,
                dependency.depends_on_sheet_id,
                dependency.depends_on_cell_ref,
                dependency.depends_on_cell_end
            );
            if !seen.insert(id.clone()) {
                continue;
            }
            appender.append_row(duck_params![
                id.as_str(),
                model_id,
                dependency.sheet_id.as_str(),
                dependency.cell_ref.as_str(),
                dependency.depends_on_sheet_id.as_str(),
                dependency.depends_on_cell_ref.as_str(),
                dependency.depends_on_cell_end.as_str(),
                dependency.first_row,
                dependency.last_row,
                dependency.first_col,
                dependency.last_col,
                dependency.dependency_kind.as_str(),
                now,
            ])?;
        }
        appender.flush()?;
    }
    Ok(seen.len())
}

/// The stored row `d` is the staged row `s`. The id spells out both ends of
/// the edge; rows from before the rectangle columns hold nulls there, which
/// equal nothing, so those are written again.
const SAME_DEPENDENCY: &str = "d.id = s.id AND d.dependency_kind = s.dependency_kind
     AND d.depends_on_first_row = s.depends_on_first_row
     AND d.depends_on_last_row = s.depends_on_last_row
     AND d.depends_on_first_col = s.depends_on_first_col
     AND d.depends_on_last_col = s.depends_on_last_col";

/// Store every staged dependency row the table does not already hold.
fn write_staged_dependencies(conn: &DuckConnection) -> StorageResult<()> {
    conn.execute(
        &format!(
            "INSERT OR REPLACE INTO dependencies (
                id, model_id, sheet_id, cell_ref, depends_on_sheet_id,
                depends_on_cell_ref, depends_on_cell_end, depends_on_first_row,
                depends_on_last_row, depends_on_first_col, depends_on_last_col,
                dependency_kind, updated_at
             )
             SELECT id, model_id, sheet_id, cell_ref, depends_on_sheet_id,
                    depends_on_cell_ref, depends_on_cell_end, depends_on_first_row,
                    depends_on_last_row, depends_on_first_col, depends_on_last_col,
                    dependency_kind, updated_at
             FROM stage_dependencies
             WHERE id NOT IN (
                 SELECT s.id FROM stage_dependencies s
                 JOIN dependencies d
                   ON d.cell_ref = s.cell_ref AND d.sheet_id = s.sheet_id AND {SAME_DEPENDENCY})"
        ),
        [],
    )?;
    Ok(())
}

/// Make the stored dependency rows of the cells in `stage_cell_keys` the
/// recorded ones. The rows themselves are compared, not the formula text:
/// adding or deleting a sheet changes what the same text depends on. An edit
/// that only changes values ends at the first read, whose two counts each read
/// few columns: one join for both costs an ordinary edit twice as much.
fn update_dependency_projection(
    conn: &DuckConnection,
    model_id: &str,
    dependencies: &[SpreadsheetPostDependency],
    now: &str,
) -> StorageResult<()> {
    let staged = stage_dependencies(conn, model_id, dependencies, now)?;
    let (stored, unchanged): (i64, i64) = conn.query_row(
        &format!(
            "SELECT (SELECT COUNT(*) FROM dependencies d
                     JOIN stage_cell_keys changed
                       ON d.sheet_id = changed.sheet_id AND d.cell_ref = changed.cell_ref
                     WHERE d.model_id = ?1),
                    (SELECT COUNT(*) FROM stage_dependencies s
                     JOIN dependencies d ON {SAME_DEPENDENCY})"
        ),
        duck_params![model_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if unchanged < stored {
        conn.execute(
            "DELETE FROM dependencies USING stage_cell_keys changed
             WHERE dependencies.model_id = ?1
               AND dependencies.sheet_id = changed.sheet_id
               AND dependencies.cell_ref = changed.cell_ref
               AND dependencies.id NOT IN (SELECT id FROM stage_dependencies)",
            duck_params![model_id],
        )?;
    }
    if unchanged < staged as i64 {
        write_staged_dependencies(conn)?;
    }
    Ok(())
}

/// The primary key every writer gives a row of `cells`.
pub(crate) fn projected_cell_id(model_id: &str, sheet_id: &str, cell_ref: &str) -> String {
    format!("{model_id}_{sheet_id}_{cell_ref}")
}

/// Whether every stored cell carries `projected_cell_id`. This build writes
/// no other id, but files outlive builds, and a lookup by a key the file does
/// not use would read a filled cell as empty.
pub(crate) fn cell_ids_are_canonical(conn: &DuckConnection, model_id: &str) -> StorageResult<bool> {
    Ok(conn.query_row(
        "SELECT NOT EXISTS (
             SELECT 1 FROM cells
             WHERE model_id = ?1
               AND id <> model_id || '_' || sheet_id || '_' || cell_ref)",
        duck_params![model_id],
        |row| row.get(0),
    )?)
}

/// Replace the connection-local coordinate set consumed by scoped deletes and
/// batched cell reads. An empty set clears old staging.
pub(crate) fn stage_cell_keys<'a>(
    conn: &DuckConnection,
    keys: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> StorageResult<()> {
    conn.execute("DELETE FROM stage_cell_keys", [])?;
    let mut appender = conn.appender_to_catalog_and_db("stage_cell_keys", "temp", "main")?;
    for (sheet, cell) in keys {
        appender.append_row(duck_params![sheet, cell])?;
    }
    appender.flush()?;
    Ok(())
}

fn apply_derived_projection(
    conn: &DuckConnection,
    model_id: &str,
    post: &SpreadsheetBatchPostState,
    now: &str,
) -> StorageResult<()> {
    #[cfg(test)]
    let profile = std::env::var_os("GLASSWORK_PROFILE_DERIVED").map(|_| std::time::Instant::now());
    if post.rebuild_derived_projection {
        // Assertion precedent rectangles are definition state written by
        // the AddAssertion op, not derived formula state — an assertion's
        // formula is fixed text, so its rectangles never move. This keeps
        // them: deleting them would blind every later batch's intersection check.
        replace_dependency_projection(conn, model_id, &post.dependencies, now)?;
        // INVARIANT: this delete must stay kind-scoped to 'formula_error'.
        // The diagnostics table is multi-purpose — assertion_* rows (one
        // current row per declared assertion) and check_* audit rows live
        // here too, and a broadened "clear all diagnostics" would silently
        // wipe that state on every structural batch.
        conn.execute(
            "DELETE FROM diagnostics
             WHERE model_id = ?1 AND diagnostic_kind = 'formula_error'",
            duck_params![model_id],
        )?;
    } else {
        let mut keys = post
            .upserts
            .iter()
            .map(|cell| (cell.sheet_id.as_str(), cell.cell_ref.as_str()))
            .chain(
                post.removed
                    .iter()
                    .map(|cell| (cell.sheet_id.as_str(), cell.cell_ref.as_str())),
            )
            .collect::<Vec<_>>();
        keys.sort_unstable();
        keys.dedup();
        if !keys.is_empty() || !post.dependencies.is_empty() {
            // The same coordinate set invalidates both derived tables.
            // Stream it once: per-cell execute calls dominate structural
            // edits even when both tables are empty (40k calls for 20k cells).
            stage_cell_keys(conn, keys)?;
            update_dependency_projection(conn, model_id, &post.dependencies, now)?;
            // Kind-scoped as before: assertion_* and check_* rows belong
            // to their own owners and must survive ordinary cell edits.
            conn.execute(
                "DELETE FROM diagnostics USING stage_cell_keys changed
                 WHERE diagnostics.model_id = ?1
                   AND diagnostics.sheet_id = changed.sheet_id
                   AND diagnostics.cell_ref = changed.cell_ref
                   AND diagnostics.diagnostic_kind = 'formula_error'",
                duck_params![model_id],
            )?;
        }
    }

    #[cfg(test)]
    if let Some(start) = profile {
        eprintln!(
            "[derived cleanup] cells={} rebuild={} elapsed={:?}",
            post.upserts.len() + post.removed.len(),
            post.rebuild_derived_projection,
            start.elapsed()
        );
    }

    if !post.diagnostics.is_empty() {
        conn.execute("DELETE FROM stage_diagnostics", [])?;
        {
            let mut appender =
                conn.appender_to_catalog_and_db("stage_diagnostics", "temp", "main")?;
            // Last entry per id wins, mirroring the sequential insert this
            // staging replaces.
            let mut row_for: HashMap<String, usize> =
                HashMap::with_capacity(post.diagnostics.len());
            let mut rows: Vec<(String, &SpreadsheetPostDiagnostic)> = Vec::new();
            for diagnostic in &post.diagnostics {
                // Events written before diagnostics carried an
                // id/kind/severity deserialize all-None and must keep
                // writing byte-identical rows.
                let derived_id = format!(
                    "diag_{model_id}_formula_{}_{}",
                    diagnostic.sheet_id, diagnostic.cell_ref
                );
                let id = diagnostic.id.clone().unwrap_or(derived_id);
                match row_for.get(&id) {
                    Some(&position) => rows[position].1 = diagnostic,
                    None => {
                        row_for.insert(id.clone(), rows.len());
                        rows.push((id, diagnostic));
                    }
                }
            }
            for (id, diagnostic) in rows {
                appender.append_row(duck_params![
                    id.as_str(),
                    model_id,
                    diagnostic.sheet_id.as_str(),
                    diagnostic.cell_ref.as_str(),
                    diagnostic.kind.as_deref().unwrap_or("formula_error"),
                    diagnostic.severity.as_deref().unwrap_or("error"),
                    diagnostic.message.as_str(),
                    now,
                ])?;
            }
            appender.flush()?;
        }
        conn.execute(
            "INSERT OR REPLACE INTO diagnostics (
                id, model_id, sheet_id, cell_ref, diagnostic_kind, severity,
                message, created_at
             )
             SELECT id, model_id, sheet_id, cell_ref, diagnostic_kind, severity,
                    message, created_at
             FROM stage_diagnostics",
            [],
        )?;
    }
    if !post.removed_diagnostics.is_empty() {
        let mut delete_by_id =
            conn.prepare_cached("DELETE FROM diagnostics WHERE model_id = ?1 AND id = ?2")?;
        for id in &post.removed_diagnostics {
            delete_by_id.execute(duck_params![model_id, id.as_str()])?;
        }
    }
    Ok(())
}

pub(crate) fn derived_projection_counts(
    conn: &DuckConnection,
    model_id: &str,
) -> StorageResult<(usize, usize)> {
    let dependencies = conn.query_row(
        // Assertion rectangles are definition state, not derived formula
        // state; counting them would make every hydration reconcile see a
        // phantom divergence on assertion-bearing models.
        "SELECT COUNT(*) FROM dependencies
         WHERE model_id = ?1 AND dependency_kind <> 'assertion'",
        duck_params![model_id],
        |row| row.get::<_, i64>(0),
    )?;
    let diagnostics = conn.query_row(
        "SELECT COUNT(*) FROM diagnostics
         WHERE model_id = ?1 AND diagnostic_kind = 'formula_error'",
        duck_params![model_id],
        |row| row.get::<_, i64>(0),
    )?;
    Ok((dependencies.max(0) as usize, diagnostics.max(0) as usize))
}

/// (col, width px) of every custom-width column on a sheet, ascending.
/// Shared by session hydration, the windowed grid fetch, and the surgery
/// exporter so all three read the same committed width state.
pub(crate) fn column_widths_for_sheet(
    conn: &DuckConnection,
    model_id: &str,
    sheet_id: &str,
) -> StorageResult<Vec<(i64, f64)>> {
    let mut stmt = conn.prepare(
        "SELECT col, width FROM column_widths
         WHERE model_id = ?1 AND sheet_id = ?2 ORDER BY col",
    )?;
    let mut rows = stmt.query(duck_params![model_id, sheet_id])?;
    let mut widths = Vec::new();
    while let Some(row) = rows.next()? {
        widths.push((row.get::<_, i64>(0)?, row.get::<_, f64>(1)?));
    }
    Ok(widths)
}

/// (cell_ref, style) of every styled cell on a sheet, ascending by ref.
/// Shared by the windowed grid fetch, the batch pre-image capture, the
/// structural shift, and the surgery exporter so all four read the same
/// committed style state.
pub(crate) fn cell_styles_for_sheet(
    conn: &DuckConnection,
    model_id: &str,
    sheet_id: &str,
) -> StorageResult<Vec<(String, SpreadsheetCellStyle)>> {
    let mut stmt = conn.prepare(
        "SELECT cell_ref, font_color, bold, italic, underline, fill_color, border_json, align_h, align_v
         FROM cell_styles
         WHERE model_id = ?1 AND sheet_id = ?2 ORDER BY cell_ref",
    )?;
    let mut rows = stmt.query(duck_params![model_id, sheet_id])?;
    let mut styles = Vec::new();
    while let Some(row) = rows.next()? {
        styles.push((
            row.get::<_, String>(0)?,
            SpreadsheetCellStyle {
                font_color: row.get(1)?,
                bold: row.get(2)?,
                italic: row.get(3)?,
                underline: row.get(4)?,
                fill_color: row.get(5)?,
                borders: borders_from_json(row.get(6)?),
                align_h: row.get(7)?,
                align_v: row.get(8)?,
            },
        ));
    }
    Ok(styles)
}

/// Styled cells inside one 1-based viewport window. New rows store their
/// coordinates; legacy rows whose coordinate columns are NULL are included
/// then filtered in Rust so old models remain correct without a rebuild.
pub(crate) fn cell_styles_for_range(
    conn: &DuckConnection,
    model_id: &str,
    sheet_id: &str,
    row_start: i64,
    row_end: i64,
    col_start: i64,
    col_end: i64,
) -> StorageResult<Vec<(String, SpreadsheetCellStyle)>> {
    let mut stmt = conn.prepare(
        "SELECT cell_ref, font_color, bold, italic, underline, fill_color, border_json, align_h, align_v
         FROM cell_styles
         WHERE model_id = ?1 AND sheet_id = ?2
           AND ((row_index BETWEEN ?3 AND ?4 AND column_index BETWEEN ?5 AND ?6)
                OR row_index IS NULL OR column_index IS NULL)
         ORDER BY row_index, column_index",
    )?;
    let mut rows = stmt.query(duck_params![
        model_id, sheet_id, row_start, row_end, col_start, col_end
    ])?;
    let mut styles = Vec::new();
    while let Some(row) = rows.next()? {
        let cell_ref: String = row.get(0)?;
        let Some((col, cell_row)) = parse_cell_ref(&cell_ref) else {
            continue;
        };
        if cell_row as i64 >= row_start
            && cell_row as i64 <= row_end
            && col as i64 >= col_start
            && col as i64 <= col_end
        {
            styles.push((
                cell_ref,
                SpreadsheetCellStyle {
                    font_color: row.get(1)?,
                    bold: row.get(2)?,
                    italic: row.get(3)?,
                    underline: row.get(4)?,
                    fill_color: row.get(5)?,
                    borders: borders_from_json(row.get(6)?),
                    align_h: row.get(7)?,
                    align_v: row.get(8)?,
                },
            ));
        }
    }
    Ok(styles)
}

/// Maximum styled coordinate. Only legacy NULL-coordinate rows require a
/// tiny fallback parse; imported/current rows store their
/// coordinates in SQL columns.
pub(crate) fn cell_style_extents(
    conn: &DuckConnection,
    model_id: &str,
    sheet_id: &str,
) -> StorageResult<(i64, i64)> {
    let (mut max_row, mut max_col): (i64, i64) = conn.query_row(
        "SELECT COALESCE(MAX(row_index), 0), COALESCE(MAX(column_index), 0)
         FROM cell_styles WHERE model_id = ?1 AND sheet_id = ?2",
        duck_params![model_id, sheet_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let mut stmt = conn.prepare(
        "SELECT cell_ref FROM cell_styles
         WHERE model_id = ?1 AND sheet_id = ?2
           AND (row_index IS NULL OR column_index IS NULL)",
    )?;
    let mut rows = stmt.query(duck_params![model_id, sheet_id])?;
    while let Some(row) = rows.next()? {
        if let Some((col, cell_row)) = parse_cell_ref(&row.get::<_, String>(0)?) {
            max_row = max_row.max(cell_row as i64);
            max_col = max_col.max(col as i64);
        }
    }
    Ok((max_row, max_col))
}

/// Every styled cell of the model, keyed (sheet_id, cell_ref). Structural
/// edits use this to diff style remaps; direct style batches use targeted
/// ref lookups so their cost stays proportional to the selection.
pub(crate) fn cell_styles_for_model(
    conn: &DuckConnection,
    model_id: &str,
) -> StorageResult<std::collections::HashMap<(String, String), SpreadsheetCellStyle>> {
    let mut stmt = conn.prepare(
        "SELECT sheet_id, cell_ref, font_color, bold, italic, underline, fill_color, border_json, align_h, align_v
         FROM cell_styles
         WHERE model_id = ?1",
    )?;
    let mut rows = stmt.query(duck_params![model_id])?;
    let mut styles = std::collections::HashMap::new();
    while let Some(row) = rows.next()? {
        styles.insert(
            (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
            SpreadsheetCellStyle {
                font_color: row.get(2)?,
                bold: row.get(3)?,
                italic: row.get(4)?,
                underline: row.get(5)?,
                fill_color: row.get(6)?,
                borders: borders_from_json(row.get(7)?),
                align_h: row.get(8)?,
                align_v: row.get(9)?,
            },
        );
    }
    Ok(styles)
}

/// (sheet name -> styled cells) for a whole model. Test-only: production
/// style reads go through `cell_styles_for_sheet`, which is scoped to the
/// sheet the caller is rendering. Nothing in the product needs every sheet's
/// styles at once.
#[cfg(test)]
fn model_cell_styles(
    model_id: &str,
) -> StorageResult<BTreeMap<String, Vec<(String, SpreadsheetCellStyle)>>> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    let mut stmt = conn.prepare(
        "SELECT s.name, c.cell_ref, c.font_color, c.bold, c.italic, c.underline,
                c.fill_color, c.border_json, c.align_h, c.align_v
         FROM cell_styles c
         JOIN sheets s ON s.id = c.sheet_id AND s.model_id = c.model_id
         WHERE c.model_id = ?1
         ORDER BY s.name, c.cell_ref",
    )?;
    let mut rows = stmt.query(duck_params![record.model_id.as_str()])?;
    let mut styles: BTreeMap<String, Vec<(String, SpreadsheetCellStyle)>> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        styles.entry(row.get::<_, String>(0)?).or_default().push((
            row.get::<_, String>(1)?,
            SpreadsheetCellStyle {
                font_color: row.get(2)?,
                bold: row.get(3)?,
                italic: row.get(4)?,
                underline: row.get(5)?,
                fill_color: row.get(6)?,
                borders: borders_from_json(row.get(7)?),
                align_h: row.get(8)?,
                align_v: row.get(9)?,
            },
        ));
    }
    Ok(styles)
}

/// (row, height px) of every custom-height row on a sheet, ascending.
/// Shared by session hydration and the windowed grid fetch so both read
/// the same committed height state.
pub(crate) fn row_heights_for_sheet(
    conn: &DuckConnection,
    model_id: &str,
    sheet_id: &str,
) -> StorageResult<Vec<(i64, f64)>> {
    let mut stmt = conn.prepare(
        "SELECT row, height FROM row_heights
         WHERE model_id = ?1 AND sheet_id = ?2 ORDER BY row",
    )?;
    let mut rows = stmt.query(duck_params![model_id, sheet_id])?;
    let mut heights = Vec::new();
    while let Some(row) = rows.next()? {
        heights.push((row.get::<_, i64>(0)?, row.get::<_, f64>(1)?));
    }
    Ok(heights)
}

/// Delete removed cells from every per-cell table, set-based: the refs
/// stream into the `stage_removed` temp table through the appender, then
/// one DELETE per table joins against it. Row-by-row DELETEs cost ~3ms per
/// driver `execute`, which made structural deletes scale with cell count.
fn apply_removed_cells(
    conn: &DuckConnection,
    model_id: &str,
    removed: &[SpreadsheetPostCellRef],
) -> StorageResult<()> {
    if removed.is_empty() {
        return Ok(());
    }
    conn.execute("DELETE FROM stage_removed", [])?;
    {
        let mut appender = conn.appender_to_catalog_and_db("stage_removed", "temp", "main")?;
        for cell in removed {
            appender.append_row(duck_params![cell.sheet_id.as_str(), cell.cell_ref.as_str()])?;
        }
        appender.flush()?;
    }
    for table in ["cells", "cell_values", "formulas"] {
        conn.execute(
            &format!(
                "DELETE FROM {table} WHERE model_id = ?1 AND EXISTS (
                    SELECT 1 FROM stage_removed r
                    WHERE r.sheet_id = {table}.sheet_id AND r.cell_ref = {table}.cell_ref)"
            ),
            duck_params![model_id],
        )?;
    }
    Ok(())
}

/// Above this many formulas one join costs less than a key lookup each.
const FORMULA_KEY_LOOKUP_LIMIT: usize = 16;

/// Upsert changed cells into cells/cell_values/formulas, set-based: rows
/// stream into the `stage_cells` temp table through the appender, then a
/// fixed handful of set statements lands them regardless of batch size.
///
/// Engine upserts change value/formula/display only. Provenance columns
/// (source_id, assumption_id) are preserved on existing rows — the UPDATE
/// does not touch them and only brand-new rows insert NULLs — because they
/// change through their own operations (e.g. AttachSource), never as a
/// side effect of an edit.
fn apply_upserted_cells(
    conn: &DuckConnection,
    model_id: &str,
    upserts: &[SpreadsheetPostCell],
    now: &str,
) -> StorageResult<()> {
    if upserts.is_empty() {
        return Ok(());
    }
    conn.execute("DELETE FROM stage_cells", [])?;
    {
        let mut appender = conn.appender_to_catalog_and_db("stage_cells", "temp", "main")?;
        for cell in upserts {
            let id = projected_cell_id(model_id, &cell.sheet_id, &cell.cell_ref);
            let value_json = cell
                .value_json
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            let calculated_value_json = cell
                .calculated_value_json
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            let formula = cell
                .formula
                .as_deref()
                .filter(|value| !value.trim().is_empty());
            appender.append_row(duck_params![
                id.as_str(),
                model_id,
                cell.sheet_id.as_str(),
                cell.sheet_name.as_str(),
                cell.row,
                cell.column,
                cell.cell_ref.as_str(),
                cell.display_value.as_str(),
                value_json,
                formula,
                cell.number_format.as_deref(),
                calculated_value_json,
                formula.map(normalize_formula),
                cell.value_type.as_deref(),
            ])?;
        }
        appender.flush()?;
    }
    // `id` is derived from (model_id, sheet_id, cell_ref). Therefore an
    // existing id cannot legitimately move to another coordinate: moves
    // arrive as remove(old id) + insert(new id), while a rename updates
    // sheet_name in `apply_batch_post_state` before reaching this helper.
    // Do not redundantly UPDATE the coordinate columns here. While indexes
    // covered them (dropped in DUCKDB_SCHEMA), DuckDB could try to
    // delete/reinsert an unchanged index entry while the same transaction
    // also deleted a sheet and fail the commit with "Failed to delete all
    // rows from index" — after the event was already durably appended.
    let updated = conn.execute(
        "UPDATE cells SET display_value = s.display_value,
                value_json = s.value_json, value_type = s.value_type, formula = s.formula,
                number_format = s.number_format, updated_at = ?1
         FROM stage_cells s WHERE cells.id = s.id",
        duck_params![now],
    )?;
    // Each staged row can match at most one primary key. When every row
    // matched, the anti-join would scan the workbook to insert nothing.
    if updated < upserts.len() {
        conn.execute(
            "INSERT INTO cells (
                id, model_id, sheet_id, sheet_name, row_index, column_index, cell_ref,
                display_value, value_json, formula, number_format, source_id, assumption_id,
                updated_at, value_type
             )
             SELECT s.id, s.model_id, s.sheet_id, s.sheet_name, s.row_index, s.column_index,
                    s.cell_ref, s.display_value, s.value_json, s.formula, s.number_format,
                    NULL, NULL, ?1, s.value_type
             FROM stage_cells s
             WHERE NOT EXISTS (SELECT 1 FROM cells c WHERE c.id = s.id)",
            duck_params![now],
        )?;
    }
    conn.execute(
        "INSERT OR REPLACE INTO cell_values (
            id, model_id, sheet_id, cell_ref, value_json, calculated_value_json, updated_at
         )
         SELECT 'value_' || s.id, s.model_id, s.sheet_id, s.cell_ref, s.value_json,
                s.calculated_value_json, ?1
         FROM stage_cells s",
        duck_params![now],
    )?;
    // Keep the coordinate predicate: old projections may have noncanonical
    // formula ids. An explicit join avoids DuckDB's correlated delimiter
    // scan of every formula for an ordinary constant-cell edit.
    conn.execute(
        "DELETE FROM formulas USING stage_cells s
         WHERE s.formula IS NULL AND s.model_id = formulas.model_id
           AND s.sheet_id = formulas.sheet_id AND s.cell_ref = formulas.cell_ref",
        [],
    )?;
    // A recalculated cell usually keeps its formula: drop the staged rows the
    // table already holds and write the rest.
    let formula_ids = upserts
        .iter()
        .filter(|cell| {
            cell.formula
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
        })
        .map(|cell| {
            let id = projected_cell_id(model_id, &cell.sheet_id, &cell.cell_ref);
            format!("formula_{id}")
        })
        .collect::<Vec<_>>();
    if formula_ids.is_empty() {
        return Ok(());
    }
    // A join scans the table; a few literal keys go through its index.
    let few = formula_ids.len() <= FORMULA_KEY_LOOKUP_LIMIT;
    let (lookup, keys) = if few {
        let marks = vec!["?"; formula_ids.len()].join(", ");
        (format!("AND f.id IN ({marks})"), formula_ids.as_slice())
    } else {
        (String::new(), [].as_slice())
    };
    let unchanged = conn.execute(
        &format!(
            "DELETE FROM stage_cells s USING formulas f
             WHERE f.id = 'formula_' || s.id AND f.formula = s.formula
               AND f.normalized_formula = s.normalized_formula {lookup}"
        ),
        duckdb::params_from_iter(keys),
    )?;
    if unchanged < formula_ids.len() {
        conn.execute(
            "INSERT OR REPLACE INTO formulas (
                id, model_id, sheet_id, cell_ref, formula, normalized_formula, updated_at
             )
             SELECT 'formula_' || s.id, s.model_id, s.sheet_id, s.cell_ref, s.formula,
                    s.normalized_formula, ?1
             FROM stage_cells s WHERE s.formula IS NOT NULL",
            duck_params![now],
        )?;
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    // Fails this many of this thread's next projection writes: the fault that
    // leaves an event in the ledger with its projection delta unwritten.
    pub(crate) static FAIL_PROJECTION_WRITES: std::cell::Cell<u32> =
        const { std::cell::Cell::new(0) };
}

/// Writes one recorded engine-batch event to DuckDB: projection delta first,
/// then per operation (in batch order) comment-anchor shifts for structural
/// edits and annotation operations with their recorded materialization ids.
/// This is the single DuckDB write path for engine batches — the live apply
/// path and ledger replay both call it, so the two cannot drift. Returns
/// where the write's time went.
pub(crate) fn apply_batch_event_to_duckdb(
    conn: &DuckConnection,
    model_id: &str,
    payload: &SpreadsheetBatchEventPayload,
    now: &str,
    ledger_sequence: i64,
) -> StorageResult<ProjectionWriteStages> {
    // One transaction per batch: with per-statement autocommit a structural
    // shift of N cells paid ~4N commit cycles (and grew the WAL to match).
    // A failure rolls the whole projection delta back; replay self-heals
    // from the already-appended event.
    #[cfg(test)]
    if FAIL_PROJECTION_WRITES.with(|left| left.replace(left.get().saturating_sub(1))) > 0 {
        return Err("injected projection write failure".into());
    }
    let mut stages = ProjectionWriteStages::default();
    let started = Instant::now();
    let tx = conn.unchecked_transaction()?;
    // Structural AND annotation operations name their sheet as of
    // OPERATION time, but the post-state write below applies the whole
    // batch's renames first — a batch like [set_cell_styles on S, rename
    // S->T] could then no longer resolve "S": the shifts would silently
    // skip their remaps, and an annotation op would fail its projection
    // write AFTER the ledger append, poisoning replay forever. Capture the
    // pre-batch names once so both resolve either era.
    let names_before = sheet_names_by_id(&tx, model_id)?;
    // The post-state deletes blank cells before annotation operations run.
    // Retain the bindings needed by explicit RemoveSource operations first;
    // otherwise [clear cell, remove source] fails after the ledger append and
    // poisons every later replay. Derive this on replay too, so old events
    // recover without rewriting append-only history. Key by stable sheet id
    // because the same batch may rename the sheet in either direction.
    let removed_source_cells: HashSet<_> = payload
        .operations
        .iter()
        .filter_map(|operation| match operation {
            SpreadsheetModelOperation::RemoveSource { cell, .. } => Some(cell.to_ascii_uppercase()),
            _ => None,
        })
        .collect();
    let mut sources_before = HashMap::new();
    for cell in removed_source_cells {
        let mut statement = tx.prepare(
            "SELECT sheet_id, source_id FROM cells
             WHERE model_id = ?1 AND cell_ref = ?2 AND source_id IS NOT NULL",
        )?;
        let mut rows = statement.query(duck_params![model_id, cell.as_str()])?;
        while let Some(row) = rows.next()? {
            sources_before.insert(
                (row.get::<_, String>(0)?, cell.clone()),
                row.get::<_, String>(1)?,
            );
        }
    }
    let statements_started = Instant::now();
    apply_batch_post_state(&tx, model_id, &payload.post, now, &mut stages)?;
    stages.statements = statements_started.elapsed();
    for (index, operation) in payload.operations.iter().enumerate() {
        if operation.is_engine_operation() {
            if let SpreadsheetModelOperation::CopySheet { source, name, .. } = operation {
                copy_sheet_projection_metadata(&tx, model_id, source, name, &names_before, now)?;
            }
            shift_comment_anchors(&tx, model_id, operation, &names_before)?;
            shift_cell_styles(&tx, model_id, operation, &names_before, now)?;
            shift_chart_ranges(&tx, model_id, operation, &names_before, now)?;
        } else {
            let mut materialization = payload
                .materializations
                .get(index)
                .cloned()
                .unwrap_or_default();
            if let SpreadsheetModelOperation::RemoveSource { sheet, cell } = operation {
                if let Some((sheet_id, _)) =
                    resolve_shifted_sheet(&tx, model_id, &names_before, sheet)?
                {
                    materialization.source_id = sources_before
                        .get(&(sheet_id, cell.to_ascii_uppercase()))
                        .cloned();
                }
            }
            apply_duckdb_operation(
                &tx,
                model_id,
                operation,
                now,
                Some(&materialization),
                &names_before,
            )?;
        }
    }
    set_projection_sequence(&tx, model_id, ledger_sequence, now)?;
    let commit_started = Instant::now();
    tx.commit()?;
    stages.commit = commit_started.elapsed();
    stages.total = started.elapsed();
    Ok(stages)
}

/// Make the `named_ranges` projection the engine's defined names after a
/// batch. A row matches by name (case-insensitively, as Excel compares
/// names) and scope sheet, and keeps its id and hidden flag. A new row's
/// id derives from that key, so replay writes the same rows.
fn replace_spill_cells(
    conn: &DuckConnection,
    model_id: &str,
    cells: &[SpreadsheetPostSpillCell],
) -> StorageResult<()> {
    conn.execute(
        "DELETE FROM spill_cells WHERE model_id = ?1",
        duck_params![model_id],
    )?;
    let mut appender = conn.appender_with_columns(
        "spill_cells",
        &["model_id", "sheet_id", "cell_ref", "anchor_ref"],
    )?;
    for cell in cells {
        appender.append_row(duck_params![
            model_id,
            cell.sheet_id.as_str(),
            cell.cell_ref.as_str(),
            cell.anchor_ref.as_deref()
        ])?;
    }
    appender.flush()?;
    Ok(())
}

/// Every cell of the model that an array formula fills.
pub(crate) fn model_spill_cells(
    conn: &DuckConnection,
    model_id: &str,
) -> StorageResult<Vec<SpreadsheetPostSpillCell>> {
    let mut stmt = conn.prepare(
        "SELECT sheet_id, cell_ref, anchor_ref FROM spill_cells WHERE model_id = ?1
         ORDER BY sheet_id, cell_ref",
    )?;
    let mut rows = stmt.query(duck_params![model_id])?;
    let mut cells = Vec::new();
    while let Some(row) = rows.next()? {
        cells.push(SpreadsheetPostSpillCell {
            sheet_id: row.get(0)?,
            cell_ref: row.get(1)?,
            anchor_ref: row.get(2)?,
        });
    }
    Ok(cells)
}

/// The range each array formula of the model fills, `C1:C3`, keyed by
/// (sheet id, the formula's cell): its own cell through the furthest cell
/// recorded as filled by it. A formula filling only its own cell has none.
/// What an export writes as the formula's `ref`.
pub(crate) fn model_array_ranges(
    conn: &DuckConnection,
    model_id: &str,
) -> StorageResult<HashMap<(String, String), String>> {
    let mut furthest: HashMap<(String, String), (usize, usize)> = HashMap::new();
    for cell in model_spill_cells(conn, model_id)? {
        let Some(anchor_ref) = cell.anchor_ref else {
            continue;
        };
        let (Some(anchor), Some((col, row))) =
            (parse_cell_ref(&anchor_ref), parse_cell_ref(&cell.cell_ref))
        else {
            continue;
        };
        let reach = furthest
            .entry((cell.sheet_id, anchor_ref))
            .or_insert(anchor);
        *reach = (reach.0.max(col), reach.1.max(row));
    }
    Ok(furthest
        .into_iter()
        .map(|((sheet_id, anchor_ref), (col, row))| {
            let range = format!("{anchor_ref}:{}{row}", column_label_one_based(col));
            ((sheet_id, anchor_ref), range)
        })
        .collect())
}

/// How many stored cells the array-range pass reads between checkpoints.
const ARRAY_RANGE_CHECKPOINT_CELLS: usize = 4_096;

/// Record which of an imported model's stored cells an array formula
/// fills: the cells inside a declared array range that hold a cached value
/// and no formula of their own. Call it once the model's cells are in, and
/// inside the transaction that wrote them.
///
/// Ownership is by declaration. A value stored inside a range belongs to
/// that range's formula and is recalculated with it. A value outside every
/// range belongs to nobody: if a formula's result would cover it, the
/// engine reports the obstruction on the formula and keeps the value. A
/// cell with a formula of its own is never a spill cell, so a formula
/// written inside another's range obstructs it rather than being lost.
///
/// The ranges are matched, never expanded. One ordered read of the cells
/// between the first and last declared row is swept against the ranges, so
/// the work is `(cells + ranges) * log(ranges)` and the memory is the
/// ranges plus the cells recorded: bounded by what the file stored, which
/// the import's own cell and package limits already bound, whatever area
/// the ranges declare. `checkpoint` runs every
/// [`ARRAY_RANGE_CHECKPOINT_CELLS`] cells; its error abandons the pass.
///
/// The importers only hand over ranges [`DisjointArrayRanges`] accepted.
/// They are checked again here because the pass is only correct for such
/// ranges: any other is an error naming its sheet, and records nothing.
fn record_imported_spill_cells(
    conn: &DuckConnection,
    model_id: &str,
    ranges_by_sheet: &BTreeMap<String, Vec<String>>,
    checkpoint: &mut dyn FnMut() -> StorageResult<()>,
) -> StorageResult<()> {
    let mut spilled = Vec::new();
    for (sheet_name, declared) in ranges_by_sheet {
        let ranges = declared
            .iter()
            .map(|range| ArrayRange::from_a1(range))
            .collect::<Result<Vec<_>, _>>()
            .and_then(DisjointArrayRanges::new)
            .map_err(|error| format!("Worksheet '{sheet_name}': {error}"))?;
        let Some((first_row, last_row)) = ranges.row_span() else {
            continue;
        };
        checkpoint()?;
        let mut cells = conn.prepare(
            "SELECT c.sheet_id, c.cell_ref, c.row_index, c.column_index
             FROM cells c
             JOIN sheets s ON s.model_id = c.model_id AND s.id = c.sheet_id
             WHERE c.model_id = ?1 AND s.name = ?2 AND c.formula IS NULL
               AND c.row_index BETWEEN ?3 AND ?4
             ORDER BY c.row_index",
        )?;
        let mut cells = cells.query(duck_params![
            model_id,
            sheet_name.as_str(),
            i64::from(first_row),
            i64::from(last_row)
        ])?;
        let mut sweep = ranges.sweep();
        let mut read = 0usize;
        while let Some(cell) = cells.next()? {
            read += 1;
            if read.is_multiple_of(ARRAY_RANGE_CHECKPOINT_CELLS) {
                checkpoint()?;
            }
            // A cell stored outside the grid is in no range.
            let (Ok(row), Ok(col)) = (
                u32::try_from(cell.get::<_, i64>(2)?),
                u32::try_from(cell.get::<_, i64>(3)?),
            ) else {
                continue;
            };
            // The formula's own cell is not one of the cells it fills.
            let Some(range) = sweep
                .range_at(row, col)
                .filter(|range| !range.is_anchor(row, col))
            else {
                continue;
            };
            spilled.push(SpreadsheetPostSpillCell {
                sheet_id: cell.get(0)?,
                cell_ref: cell.get(1)?,
                anchor_ref: Some(range.anchor()),
            });
        }
    }
    checkpoint()?;
    replace_spill_cells(conn, model_id, &spilled)
}

fn replace_named_ranges(
    conn: &DuckConnection,
    model_id: &str,
    names: &[SpreadsheetPostDefinedName],
    now: &str,
) -> StorageResult<()> {
    let mut sheet_ids: HashMap<String, String> = HashMap::new();
    let mut first_sheet_id = None;
    {
        let mut stmt =
            conn.prepare("SELECT id, name FROM sheets WHERE model_id = ?1 ORDER BY sheet_index")?;
        let mut rows = stmt.query(duck_params![model_id])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            first_sheet_id.get_or_insert_with(|| id.clone());
            sheet_ids.insert(row.get::<_, String>(1)?.to_lowercase(), id);
        }
    }
    let mut existing: Vec<(String, String, Option<String>)> = Vec::new();
    {
        let mut stmt =
            conn.prepare("SELECT id, name, scope_sheet_id FROM named_ranges WHERE model_id = ?1")?;
        let mut rows = stmt.query(duck_params![model_id])?;
        while let Some(row) = rows.next()? {
            existing.push((
                row.get(0)?,
                row.get::<_, String>(1)?.to_lowercase(),
                row.get(2)?,
            ));
        }
    }
    let mut writes = Vec::new();
    for name in names {
        let scope_sheet_id = match &name.scope_sheet {
            Some(sheet) => match sheet_ids.get(&sheet.to_lowercase()) {
                Some(id) => Some(id.clone()),
                None => continue,
            },
            None => None,
        };
        let target_sheet_id = split_sheet_qualified_ref(&name.formula)
            .and_then(|(sheet, _)| sheet_ids.get(&sheet.to_lowercase()).cloned())
            .or_else(|| scope_sheet_id.clone())
            .or_else(|| first_sheet_id.clone());
        let Some(target_sheet_id) = target_sheet_id else {
            continue;
        };
        let key = name.name.to_lowercase();
        let id = existing
            .iter()
            .find(|(_, existing_name, scope)| *existing_name == key && *scope == scope_sheet_id)
            .map(|(id, ..)| id.clone());
        writes.push((id, name, scope_sheet_id, target_sheet_id));
    }
    for (id, ..) in &existing {
        if !writes.iter().any(|(kept, ..)| kept.as_ref() == Some(id)) {
            conn.execute(
                "DELETE FROM named_ranges WHERE model_id = ?1 AND id = ?2",
                duck_params![model_id, id.as_str()],
            )?;
        }
    }
    for (id, name, scope_sheet_id, target_sheet_id) in writes {
        match id {
            Some(id) => {
                conn.execute(
                    "UPDATE named_ranges SET range_ref = ?1, sheet_id = ?2
                     WHERE model_id = ?3 AND id = ?4
                       AND (range_ref <> ?1 OR sheet_id <> ?2)",
                    duck_params![
                        name.formula.as_str(),
                        target_sheet_id.as_str(),
                        model_id,
                        id.as_str()
                    ],
                )?;
            }
            None => {
                let id = format!(
                    "named_range_{model_id}_{}:{}",
                    scope_sheet_id.as_deref().unwrap_or("workbook"),
                    name.name.to_lowercase()
                );
                conn.execute(
                    "INSERT INTO named_ranges (
                        id, model_id, sheet_id, name, range_ref, created_at, scope_sheet_id, hidden
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, FALSE)",
                    duck_params![
                        id,
                        model_id,
                        target_sheet_id,
                        name.name.as_str(),
                        name.formula.as_str(),
                        now,
                        scope_sheet_id,
                    ],
                )?;
            }
        }
    }
    Ok(())
}

/// Advance the projection watermark without replacing its keyed row.
/// Updating only non-key columns avoids DuckDB's delete-and-reinsert path for
/// indexed rows, the same constraint enforced by `write_cell_style`.
fn set_projection_sequence(
    conn: &DuckConnection,
    model_id: &str,
    ledger_sequence: i64,
    now: &str,
) -> StorageResult<()> {
    let updated = conn.execute(
        "UPDATE spreadsheet_projection_state
         SET ledger_sequence = ?1, updated_at = ?2
         WHERE model_id = ?3",
        duck_params![ledger_sequence, now, model_id],
    )?;
    if updated == 0 {
        conn.execute(
            "INSERT INTO spreadsheet_projection_state (model_id, ledger_sequence, updated_at)
             VALUES (?1, ?2, ?3)",
            duck_params![model_id, ledger_sequence, now],
        )?;
    }
    Ok(())
}

/// Copy the projection-only parts of a worksheet. The calculation engine
/// supplies contents, formulas, dimensions, and freeze state in `post`;
/// styles, provenance, comments, charts, tab color, and frozen panes live in DuckDB side
/// tables and must follow explicitly.
fn copy_sheet_projection_metadata(
    conn: &DuckConnection,
    model_id: &str,
    source_name: &str,
    target_name: &str,
    names_before: &[(String, String)],
    now: &str,
) -> StorageResult<()> {
    let Some((source_id, resolved_source)) =
        resolve_shifted_sheet(conn, model_id, names_before, source_name)?
    else {
        return Ok(());
    };
    let Some((target_id, resolved_target)) =
        resolve_shifted_sheet(conn, model_id, names_before, target_name)?
    else {
        return Ok(());
    };
    conn.execute(
        "UPDATE sheets
         SET tab_color = (SELECT tab_color FROM sheets WHERE model_id = ?1 AND id = ?2),
             frozen_rows = (SELECT frozen_rows FROM sheets WHERE model_id = ?1 AND id = ?2),
             frozen_columns = (SELECT frozen_columns FROM sheets WHERE model_id = ?1 AND id = ?2)
         WHERE model_id = ?1 AND id = ?3",
        duck_params![model_id, source_id.as_str(), target_id.as_str()],
    )?;
    conn.execute(
        "INSERT OR REPLACE INTO cell_styles (
            id, model_id, sheet_id, cell_ref, row_index, column_index,
            font_color, bold, italic, underline, fill_color, border_json, align_h, align_v, updated_at
         )
         SELECT 'style_' || ?1 || '_' || ?3 || '_' || cell_ref,
                model_id, ?3, cell_ref, row_index, column_index,
                font_color, bold, italic, underline, fill_color, border_json, align_h, align_v, ?4
         FROM cell_styles WHERE model_id = ?1 AND sheet_id = ?2",
        duck_params![model_id, source_id.as_str(), target_id.as_str(), now],
    )?;
    conn.execute(
        "UPDATE cells AS target
         SET source_id = source.source_id
         FROM cells AS source
         WHERE target.model_id = ?1 AND target.sheet_id = ?3
           AND source.model_id = ?1 AND source.sheet_id = ?2
           AND source.cell_ref = target.cell_ref",
        duck_params![model_id, source_id.as_str(), target_id.as_str()],
    )?;
    conn.execute(
        "INSERT OR REPLACE INTO comments (
            id, model_id, sheet_id, cell_ref, author, body, created_at
         )
         SELECT 'comment_' || ?3 || '_' || cell_ref || '_' || id,
                model_id, ?3, cell_ref, author, body, ?4
         FROM comments WHERE model_id = ?1 AND sheet_id = ?2",
        duck_params![model_id, source_id.as_str(), target_id.as_str(), now],
    )?;
    conn.execute(
        "INSERT OR REPLACE INTO charts (
            id, model_id, sheet_id, sheet_name, anchor_cell, width_px, height_px,
            spec_json, created_at, updated_at
         )
         SELECT 'chart_' || ?3 || '_' || id, model_id, ?3, ?5, anchor_cell,
                width_px, height_px,
                replace(replace(spec_json, ?6 || '!', ?5 || '!'),
                        '''' || ?6 || '''!', '''' || ?5 || '''!'),
                ?4, ?4
         FROM charts WHERE model_id = ?1 AND sheet_id = ?2",
        duck_params![
            model_id,
            source_id.as_str(),
            target_id.as_str(),
            now,
            resolved_target,
            resolved_source,
        ],
    )?;
    Ok(())
}

/// Sheet names in canonical order, straight from the projection.
pub(crate) fn sheet_names_in_order(
    conn: &DuckConnection,
    model_id: &str,
) -> StorageResult<Vec<String>> {
    let mut stmt =
        conn.prepare("SELECT name FROM sheets WHERE model_id = ?1 ORDER BY sheet_index")?;
    let mut rows = stmt.query(duck_params![model_id])?;
    let mut names = Vec::new();
    while let Some(row) = rows.next()? {
        names.push(row.get(0)?);
    }
    Ok(names)
}

pub(crate) fn sheet_tab_colors_in_order(
    conn: &DuckConnection,
    model_id: &str,
) -> StorageResult<Vec<(String, Option<String>)>> {
    let mut stmt = conn
        .prepare("SELECT name, tab_color FROM sheets WHERE model_id = ?1 ORDER BY sheet_index")?;
    let mut rows = stmt.query(duck_params![model_id])?;
    let mut colors = Vec::new();
    while let Some(row) = rows.next()? {
        colors.push((row.get(0)?, row.get(1)?));
    }
    Ok(colors)
}

/// How many rows and columns one sheet keeps in view while it scrolls;
/// zero for both when it has no frozen panes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetSheetFreezePanes {
    pub sheet_name: String,
    pub rows: u32,
    pub columns: u32,
}

pub(crate) fn sheet_freeze_panes_in_order(
    conn: &DuckConnection,
    model_id: &str,
) -> StorageResult<Vec<SpreadsheetSheetFreezePanes>> {
    let mut stmt = conn.prepare(
        "SELECT name, COALESCE(frozen_rows, 0), COALESCE(frozen_columns, 0)
         FROM sheets WHERE model_id = ?1 ORDER BY sheet_index",
    )?;
    let mut rows = stmt.query(duck_params![model_id])?;
    let mut panes = Vec::new();
    while let Some(row) = rows.next()? {
        panes.push(SpreadsheetSheetFreezePanes {
            sheet_name: row.get(0)?,
            rows: row.get::<_, i64>(1)?.max(0) as u32,
            columns: row.get::<_, i64>(2)?.max(0) as u32,
        });
    }
    Ok(panes)
}

/// (id, name) of every sheet, unordered.
fn sheet_names_by_id(
    conn: &DuckConnection,
    model_id: &str,
) -> StorageResult<Vec<(String, String)>> {
    let mut stmt = conn.prepare("SELECT id, name FROM sheets WHERE model_id = ?1")?;
    let mut rows = stmt.query(duck_params![model_id])?;
    let mut names = Vec::new();
    while let Some(row) = rows.next()? {
        names.push((row.get(0)?, row.get(1)?));
    }
    Ok(names)
}

/// Resolve a structural operation's sheet reference to its (sheet_id,
/// CURRENT name) for the shift functions, which run after the post-state
/// write. The post-state table resolves the common cases (unrenamed
/// sheets, sheets renamed or added EARLIER in the batch); `names_before`
/// covers a sheet renamed LATER in the same batch, whose id is then
/// re-read for its current name. `None` when neither era resolves — the
/// sheet was deleted in this batch and its comments/charts went with it.
fn resolve_shifted_sheet(
    conn: &DuckConnection,
    model_id: &str,
    names_before: &[(String, String)],
    sheet: &str,
) -> StorageResult<Option<(String, String)>> {
    let query_current = |key: &str| -> StorageResult<Option<(String, String)>> {
        let mut stmt = conn.prepare(
            "SELECT id, name FROM sheets WHERE model_id = ?1 AND (name = ?2 OR id = ?2)
             ORDER BY sheet_index LIMIT 1",
        )?;
        let mut rows = stmt.query(duck_params![model_id, key])?;
        match rows.next()? {
            Some(row) => Ok(Some((row.get(0)?, row.get(1)?))),
            None => Ok(None),
        }
    };
    if let Some(resolved) = query_current(sheet)? {
        return Ok(Some(resolved));
    }
    match names_before
        .iter()
        .find(|(id, name)| name == sheet || id == sheet)
    {
        Some((id, _)) => query_current(id),
        None => Ok(None),
    }
}

/// Structural engine edits move cells; comment anchors move with them.
/// Comments inside a deleted band are removed here — the batch inverse
/// carries their pre-images (as `AddComment` operations) so undo restores
/// them. Non-structural operations are a no-op. Sheet resolution goes
/// through `resolve_shifted_sheet` (pre- and post-rename names both work);
/// a sheet deleted in the same batch no longer resolves, and its comments
/// were dropped with it.
fn shift_comment_anchors(
    conn: &DuckConnection,
    model_id: &str,
    operation: &SpreadsheetModelOperation,
    names_before: &[(String, String)],
) -> StorageResult<()> {
    let (sheet, start, count, is_rows, delete) = match operation {
        SpreadsheetModelOperation::InsertRows {
            sheet_name,
            row,
            count,
        } => (sheet_name, *row, *count, true, false),
        SpreadsheetModelOperation::DeleteRows {
            sheet_name,
            row,
            count,
        } => (sheet_name, *row, *count, true, true),
        SpreadsheetModelOperation::InsertCols {
            sheet_name,
            col,
            count,
        } => (sheet_name, *col, *count, false, false),
        SpreadsheetModelOperation::DeleteCols {
            sheet_name,
            col,
            count,
        } => (sheet_name, *col, *count, false, true),
        _ => return Ok(()),
    };
    let Some((sheet_id, _)) = resolve_shifted_sheet(conn, model_id, names_before, sheet)? else {
        return Ok(());
    };
    let comments: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare("SELECT id, cell_ref FROM comments WHERE model_id = ?1 AND sheet_id = ?2")?;
        let mut rows = stmt.query(duck_params![model_id, sheet_id.as_str()])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            items.push((row.get(0)?, row.get(1)?));
        }
        items
    };
    let (start, count) = (start as usize, count as usize);
    for (comment_id, cell_ref) in comments {
        let Some((col, row)) = parse_cell_ref(&cell_ref) else {
            continue;
        };
        let moving = if is_rows { row } else { col };
        let mapped = if delete {
            if moving >= start && moving < start + count {
                conn.execute(
                    "DELETE FROM comments WHERE id = ?1",
                    duck_params![comment_id.as_str()],
                )?;
                continue;
            }
            if moving >= start + count {
                moving - count
            } else {
                moving
            }
        } else if moving >= start {
            moving + count
        } else {
            moving
        };
        if mapped != moving {
            let (new_col, new_row) = if is_rows {
                (col, mapped)
            } else {
                (mapped, row)
            };
            conn.execute(
                "UPDATE comments SET cell_ref = ?1 WHERE id = ?2",
                duck_params![
                    format!("{}{new_row}", column_label_one_based(new_col)),
                    comment_id.as_str(),
                ],
            )?;
        }
    }
    Ok(())
}

/// Structural engine edits move cells; per-cell styles move with them,
/// mirroring `shift_comment_anchors`. Styles inside a deleted band are
/// removed here — the batch inverse carries their pre-images (as
/// `SetCellStyles` operations) so undo restores them. Style row ids embed
/// the cell ref, so movers are deleted first and re-inserted at their
/// mapped positions: an in-place UPDATE could collide with a
/// not-yet-shifted row's primary key.
fn shift_cell_styles(
    conn: &DuckConnection,
    model_id: &str,
    operation: &SpreadsheetModelOperation,
    names_before: &[(String, String)],
    now: &str,
) -> StorageResult<()> {
    #[cfg(test)]
    let profile = std::env::var_os("GLASSWORK_PROFILE_DERIVED").map(|_| std::time::Instant::now());
    let (sheet, start, count, is_rows, delete) = match operation {
        SpreadsheetModelOperation::InsertRows {
            sheet_name,
            row,
            count,
        } => (sheet_name, *row, *count, true, false),
        SpreadsheetModelOperation::DeleteRows {
            sheet_name,
            row,
            count,
        } => (sheet_name, *row, *count, true, true),
        SpreadsheetModelOperation::InsertCols {
            sheet_name,
            col,
            count,
        } => (sheet_name, *col, *count, false, false),
        SpreadsheetModelOperation::DeleteCols {
            sheet_name,
            col,
            count,
        } => (sheet_name, *col, *count, false, true),
        _ => return Ok(()),
    };
    let Some((sheet_id, _)) = resolve_shifted_sheet(conn, model_id, names_before, sheet)? else {
        return Ok(());
    };
    let (start, count) = (start as usize, count as usize);
    let mut dropped: Vec<String> = Vec::new();
    let mut moved: Vec<(String, String, SpreadsheetCellStyle)> = Vec::new(); // (old, new, style)
    for (cell_ref, style) in cell_styles_for_sheet(conn, model_id, &sheet_id)? {
        let Some((col, row)) = parse_cell_ref(&cell_ref) else {
            continue;
        };
        let moving = if is_rows { row } else { col };
        if delete && moving >= start && moving < start + count {
            dropped.push(cell_ref);
            continue;
        }
        let mapped = shift_index(moving, start, count, delete);
        if mapped != moving {
            let (new_col, new_row) = if is_rows {
                (col, mapped)
            } else {
                (mapped, row)
            };
            let new_ref = format!("{}{new_row}", column_label_one_based(new_col));
            moved.push((cell_ref, new_ref, style));
        }
    }
    if !dropped.is_empty() || !moved.is_empty() {
        stage_cell_keys(
            conn,
            dropped
                .iter()
                .chain(moved.iter().map(|(old, _, _)| old))
                .map(|cell_ref| (sheet_id.as_str(), cell_ref.as_str())),
        )?;
        conn.execute(
            "DELETE FROM cell_styles USING stage_cell_keys changed
            WHERE cell_styles.model_id=?1 AND cell_styles.sheet_id=changed.sheet_id
              AND cell_styles.cell_ref=changed.cell_ref",
            duck_params![model_id],
        )?;
        let rows = moved
            .iter()
            .map(|(_, new_ref, style)| (0, new_ref.clone(), style.clone()))
            .collect::<Vec<_>>();
        append_cell_style_rows(
            conn,
            model_id,
            now,
            &[(sheet_id.clone(), sheet.clone())],
            &rows,
        )?;
    }
    #[cfg(test)]
    if let Some(profile) = profile {
        eprintln!(
            "style_shift moved={} dropped={} elapsed={:?}",
            moved.len(),
            dropped.len(),
            profile.elapsed()
        );
    }
    Ok(())
}

/// Structural engine edits move cells; chart anchors and the sheet-qualified
/// A1 ranges inside chart specs move with them. Mirrors
/// `shift_comment_anchors`, with two chart-specific rules:
///
/// - An anchor inside a deleted band clamps to the deletion point (Excel
///   keeps the drawing; only cells vanish), unlike comments, which delete.
/// - Ranges partially covering a deleted band shrink Excel-style; a range
///   deleted whole clamps to the single position at the deletion point
///   instead of Excel's `#REF!` — the spec's range strings must stay
///   parseable for export and the frontend.
///
/// References qualified to OTHER sheets are untouched; unqualified
/// references cannot be attributed to a sheet and pass through verbatim.
fn shift_chart_ranges(
    conn: &DuckConnection,
    model_id: &str,
    operation: &SpreadsheetModelOperation,
    names_before: &[(String, String)],
    now: &str,
) -> StorageResult<()> {
    let (sheet, start, count, is_rows, delete) = match operation {
        SpreadsheetModelOperation::InsertRows {
            sheet_name,
            row,
            count,
        } => (sheet_name, *row, *count, true, false),
        SpreadsheetModelOperation::DeleteRows {
            sheet_name,
            row,
            count,
        } => (sheet_name, *row, *count, true, true),
        SpreadsheetModelOperation::InsertCols {
            sheet_name,
            col,
            count,
        } => (sheet_name, *col, *count, false, false),
        SpreadsheetModelOperation::DeleteCols {
            sheet_name,
            col,
            count,
        } => (sheet_name, *col, *count, false, true),
        _ => return Ok(()),
    };
    // Same two-era resolution as comment shifts; `sheet_name` is the
    // CURRENT name, which is what the (already-renamed) spec references
    // are compared against below.
    let Some((sheet_id, sheet_name)) = resolve_shifted_sheet(conn, model_id, names_before, sheet)?
    else {
        return Ok(());
    };
    let (start, count) = (start as usize, count as usize);
    for chart in charts_for_model(conn, model_id)? {
        let mut changed = false;
        let mut anchor = chart.state.anchor_cell.clone();
        if chart.sheet_id == sheet_id {
            if let Some((col, row)) = parse_cell_ref(&anchor) {
                let moving = if is_rows { row } else { col };
                let mapped = shift_index(moving, start, count, delete);
                if mapped != moving {
                    let (new_col, new_row) = if is_rows {
                        (col, mapped)
                    } else {
                        (mapped, row)
                    };
                    anchor = format!("{}{new_row}", column_label_one_based(new_col));
                    changed = true;
                }
            }
        }
        let mut spec = chart.state.spec.clone();
        spec.for_each_reference_mut(|reference| {
            let Some((ref_sheet, range)) = split_sheet_qualified_ref(reference) else {
                return;
            };
            if !ref_sheet.eq_ignore_ascii_case(&sheet_name) {
                return;
            }
            if let Some(remapped) = shift_a1_range(range, start, count, is_rows, delete) {
                let rewritten = format!("{}!{remapped}", sheet_ref_prefix(&ref_sheet));
                if *reference != rewritten {
                    *reference = rewritten;
                    changed = true;
                }
            }
        });
        if changed {
            conn.execute(
                "UPDATE charts SET anchor_cell = ?1, spec_json = ?2, updated_at = ?3
                 WHERE model_id = ?4 AND id = ?5",
                duck_params![
                    anchor.as_str(),
                    serde_json::to_string(&spec)?,
                    now,
                    model_id,
                    chart.state.id.as_str(),
                ],
            )?;
        }
    }
    Ok(())
}

/// Post-shift position of one 1-based index. Deleted-band members clamp to
/// the deletion point (chart anchor semantics — see `shift_chart_ranges`).
fn shift_index(moving: usize, start: usize, count: usize, delete: bool) -> usize {
    if delete {
        if moving >= start && moving < start + count {
            start
        } else if moving >= start + count {
            moving - count
        } else {
            moving
        }
    } else if moving >= start {
        moving + count
    } else {
        moving
    }
}

/// Remap an A1 range (no sheet prefix) across an insert/delete of
/// rows/cols. Insert inside the range grows it and delete shrinks it
/// (Excel semantics); a range deleted whole clamps to the single position
/// at the deletion point. Returns the canonical absolute form; `None` when
/// the range does not parse (left untouched by the caller).
fn shift_a1_range(
    range: &str,
    start: usize,
    count: usize,
    is_rows: bool,
    delete: bool,
) -> Option<String> {
    let ((start_col, start_row), (end_col, end_row)) = parse_a1_range(range)?;
    let map_low = |index: usize| shift_index(index, start, count, delete);
    let map_high = |index: usize| {
        if delete && index >= start && index < start + count {
            // High endpoint inside the deleted band: shrink to just before
            // the band (may undershoot the low endpoint; clamped below).
            start.saturating_sub(1)
        } else {
            shift_index(index, start, count, delete)
        }
    };
    let (mut new_start, mut new_end, fixed_start, fixed_end) = if is_rows {
        (map_low(start_row), map_high(end_row), start_col, end_col)
    } else {
        (map_low(start_col), map_high(end_col), start_row, end_row)
    };
    if new_end < new_start {
        // The whole band the range covered was deleted: collapse to the
        // deletion point instead of Excel's #REF!.
        new_start = start.max(1);
        new_end = new_start;
    }
    let ((c1, r1), (c2, r2)) = if is_rows {
        ((fixed_start, new_start), (fixed_end, new_end))
    } else {
        ((new_start, fixed_start), (new_end, fixed_end))
    };
    Some(format_a1_range((c1, r1), (c2, r2)))
}

/// Canonical absolute A1 form of a range; single cells collapse.
fn format_a1_range(start: (usize, usize), end: (usize, usize)) -> String {
    let cell = |(col, row): (usize, usize)| format!("${}${row}", column_label_one_based(col));
    if start == end {
        cell(start)
    } else {
        format!("{}:{}", cell(start), cell(end))
    }
}

/// Sheet name as it appears before `!` in a reference: quoted (with `''`
/// escapes) unless Excel reads it bare. A bare name starts with a letter or
/// `_`, holds only ASCII letters, digits, `_` and `.`, and is not something
/// else Excel reads there: `TRUE`/`FALSE`, a cell (`FY2026`, `Q4`) or an
/// R1C1 reference (`R1C1`, `C3`).
fn sheet_ref_prefix(name: &str) -> String {
    let plain = name
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.')
        && !reads_as_something_else(&name.to_ascii_uppercase());
    if plain {
        name.to_string()
    } else {
        format!("'{}'", name.replace('\'', "''"))
    }
}

/// Whether an uppercased bare name is a boolean, an in-grid A1 cell, or an
/// R1C1 reference, any of which Excel reads before a sheet name.
fn reads_as_something_else(upper: &str) -> bool {
    if upper == "TRUE" || upper == "FALSE" {
        return true;
    }
    let letters = upper.chars().take_while(char::is_ascii_alphabetic).count();
    let digits = &upper[letters..];
    if (1..=3).contains(&letters)
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
    {
        let column = upper[..letters].bytes().fold(0u32, |column, byte| {
            column * 26 + u32::from(byte - b'A' + 1)
        });
        let in_grid = column <= 16_384
            && digits
                .parse::<u32>()
                .is_ok_and(|row| (1..=1_048_576).contains(&row));
        if in_grid {
            return true;
        }
    }
    // R1C1: `R`, `R7`, `C`, `C3`, `RC`, `R1C1`, ...
    let r1c1 = |text: &str| {
        let (row, column) = match text.find('C') {
            Some(at) => (&text[..at], Some(&text[at + 1..])),
            None => (text, None),
        };
        let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
        let row_ok = row.is_empty() || (row.starts_with('R') && digits(&row[1..]));
        row_ok && column.is_none_or(digits) && (row.starts_with('R') || column.is_some())
    };
    r1c1(upper)
}

/// Rewrite a chart spec's sheet-qualified references after sheet renames,
/// as ONE simultaneous mapping. True when a reference changed. Surgery
/// renames an imported chart's spec the same way, so both agree on text.
pub(crate) fn rename_chart_spec_references(
    spec: &mut SpreadsheetChartSpec,
    renames: &[(String, String)],
) -> bool {
    let mut changed = false;
    spec.for_each_reference_mut(|reference| {
        let Some((ref_sheet, range)) = split_sheet_qualified_ref(reference) else {
            return;
        };
        let folded = ref_sheet.to_lowercase();
        let Some((_, new_name)) = renames.iter().find(|(old, _)| old.to_lowercase() == folded)
        else {
            return;
        };
        *reference = format!("{}!{range}", sheet_ref_prefix(new_name));
        changed = true;
    });
    changed
}

/// Rewrite sheet-qualified references inside every chart spec after sheet
/// renames, applying all pairs as ONE simultaneous mapping.
fn rename_sheets_in_chart_specs(
    conn: &DuckConnection,
    model_id: &str,
    renames: &[(String, String)],
    now: &str,
) -> StorageResult<()> {
    for chart in charts_for_model(conn, model_id)? {
        let mut spec = chart.state.spec.clone();
        if rename_chart_spec_references(&mut spec, renames) {
            conn.execute(
                "UPDATE charts SET spec_json = ?1, updated_at = ?2
                 WHERE model_id = ?3 AND id = ?4",
                duck_params![
                    serde_json::to_string(&spec)?,
                    now,
                    model_id,
                    chart.state.id.as_str(),
                ],
            )?;
        }
    }
    Ok(())
}

/// Rewrite every sheet qualifier inside formula TEXT after sheet renames,
/// applying all pairs as ONE simultaneous mapping (the
/// `rename_sheets_in_chart_specs` contract, so a within-batch name swap
/// cannot double-rewrite). A qualifier is any sheet name before `!`, so
/// references and sheet-scoped names (`Data!LocalName`) both follow.
/// Names match as Excel matches them, case-insensitively beyond ASCII;
/// quoted names (`'FY 2026'!A1`, with `''` escapes) and both ends of a 3D
/// span (`Jan:Mar!A1`, `'Jan 1:Mar'!A1`) are handled. Left alone: string
/// literals, bracketed text (structured references), and qualifiers of
/// another workbook (`[1]Data!A1`, `'[Book.xlsx]Data'!A1`), whose sheet is
/// never this workbook's. Returns `None` when no qualifier names a renamed
/// sheet.
pub(crate) fn rename_sheets_in_formula(
    formula: &str,
    renames: &[(String, String)],
) -> Option<String> {
    rewrite_sheet_references(formula, renames, &[]).formula
}

/// What [`rewrite_sheet_references`] did to one formula.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SheetReferenceRewrite {
    /// The rewritten text; `None` when nothing changed.
    pub(crate) formula: Option<String>,
    /// The deleted sheet of each reference now written as `#REF!`.
    pub(crate) broken: Vec<String>,
    /// The deleted sheets of references left as written, because they have
    /// no `#REF!` form here: an end of a 3D span (Excel shrinks the span,
    /// which needs the sheet order).
    pub(crate) kept: Vec<String>,
}

/// [`rename_sheets_in_formula`] that also writes each reference to a
/// `deleted` sheet in Excel's form for one: the qualifier becomes `#REF!`
/// before a cell, column or row reference (`#REF!$A$1`, `#REF!A:A`), and
/// the whole reference becomes `#REF!` before a sheet-scoped name, which
/// went with its sheet. `deleted` must not hold a name a sheet still has.
pub(crate) fn rewrite_sheet_references(
    formula: &str,
    renames: &[(String, String)],
    deleted: &[String],
) -> SheetReferenceRewrite {
    let renamed = |name: &str| {
        let folded = name.to_lowercase();
        renames
            .iter()
            .find(|(old, _)| old.to_lowercase() == folded)
            .map(|(_, new)| new.as_str())
    };
    let is_deleted = |name: &str| {
        let folded = name.to_lowercase();
        deleted.iter().any(|sheet| sheet.to_lowercase() == folded)
    };
    // The qualifier for these ends (one name, or a 3D span's two), when one
    // of them was renamed: bare only when every end reads bare.
    let qualifier = |ends: &[&str]| -> Option<String> {
        if ends.iter().all(|end| renamed(end).is_none()) {
            return None;
        }
        let mapped: Vec<&str> = ends.iter().map(|end| renamed(end).unwrap_or(end)).collect();
        let joined = mapped.join(":");
        Some(if mapped.iter().all(|end| sheet_ref_prefix(end) == *end) {
            joined
        } else {
            format!("'{}'", joined.replace('\'', "''"))
        })
    };
    let is_name_char = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '.';
    let chars: Vec<char> = formula.chars().collect();
    let mut out = String::with_capacity(formula.len());
    let mut result = SheetReferenceRewrite::default();
    let mut renamed_any = false;
    // Where the scan resumes after `#REF!` replaced a deleted sheet's
    // qualifier at `after` (the index past its `!`): at the cell reference,
    // or past the sheet-scoped name (or a `#REF!` already there).
    let past_deleted = |after: usize| -> usize {
        let rest = &chars[after..];
        if opens_cell_reference(rest) {
            after
        } else if rest.starts_with(&['#', 'R', 'E', 'F', '!']) {
            after + 5
        } else {
            after + rest.iter().take_while(|ch| is_name_char(**ch)).count()
        }
    };
    // The last bare name copied with a `:` right after it: where it starts
    // in `out`, the colon's index, and the name. It is a 3D span's first end
    // only when a qualifier name starts right after that colon.
    let mut span_start: Option<(usize, usize, String)> = None;
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            // String literal: verbatim, honoring "" escapes.
            '"' => {
                out.push('"');
                i += 1;
                while i < chars.len() {
                    out.push(chars[i]);
                    if chars[i] == '"' {
                        if chars.get(i + 1) == Some(&'"') {
                            out.push('"');
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            // Bracketed text (a structured reference, or an external
            // workbook's index): verbatim, `'` escaping the next character.
            '[' => {
                let mut depth = 0usize;
                while i < chars.len() {
                    out.push(chars[i]);
                    match chars[i] {
                        '\'' if depth > 0 => {
                            if let Some(&escaped) = chars.get(i + 1) {
                                out.push(escaped);
                                i += 1;
                            }
                        }
                        '[' => depth += 1,
                        ']' => {
                            depth -= 1;
                            if depth == 0 {
                                i += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    i += 1;
                }
            }
            // Quoted sheet-name candidate.
            '\'' => {
                let mut name = String::new();
                let mut j = i + 1;
                let mut closed = false;
                while j < chars.len() {
                    if chars[j] == '\'' {
                        if chars.get(j + 1) == Some(&'\'') {
                            name.push('\'');
                            j += 2;
                            continue;
                        }
                        j += 1;
                        closed = true;
                        break;
                    }
                    name.push(chars[j]);
                    j += 1;
                }
                if closed && !name.is_empty() && chars.get(j) == Some(&'!') {
                    let external = name.contains('[') || (i > 0 && chars[i - 1] == ']');
                    let ends: Vec<&str> = name.split(':').collect();
                    let gone: Vec<&str> = if external {
                        Vec::new()
                    } else {
                        ends.iter().copied().filter(|end| is_deleted(end)).collect()
                    };
                    if ends.len() == 1 && !gone.is_empty() {
                        out.push_str("#REF!");
                        result.broken.push(name);
                        i = past_deleted(j + 1);
                        continue;
                    }
                    result.kept.extend(gone.iter().map(|end| end.to_string()));
                    let rewritten = (!external && gone.is_empty() && ends.len() <= 2)
                        .then(|| qualifier(&ends))
                        .flatten();
                    match rewritten {
                        Some(new_qualifier) => {
                            out.push_str(&new_qualifier);
                            renamed_any = true;
                        }
                        None => out.extend(&chars[i..j]),
                    }
                    out.push('!');
                    i = j + 1;
                } else {
                    // Unterminated quote or not a sheet reference.
                    out.extend(&chars[i..j]);
                    i = j;
                }
            }
            // Unquoted candidate: a maximal identifier-like run directly
            // followed by '!' can only be a sheet prefix — '!' has no other
            // role in formula grammar outside string literals.
            ch if is_name_char(ch) => {
                let start = i;
                while i < chars.len() && is_name_char(chars[i]) {
                    i += 1;
                }
                let name: String = chars[start..i].iter().collect();
                let external = start > 0 && chars[start - 1] == ']';
                if chars.get(i) != Some(&'!') || external {
                    // A bare sheet name followed by `:` may open a 3D span.
                    span_start = (chars.get(i) == Some(&':')
                        && !external
                        && sheet_ref_prefix(&name) == name)
                        .then(|| (out.len(), i, name.clone()));
                    out.push_str(&name);
                    continue;
                }
                let span = span_start
                    .take()
                    .filter(|(_, colon, _)| *colon + 1 == start);
                let ends: Vec<&str> = match &span {
                    Some((_, _, first)) => vec![first.as_str(), name.as_str()],
                    None => vec![name.as_str()],
                };
                let gone: Vec<&str> = ends.iter().copied().filter(|end| is_deleted(end)).collect();
                if span.is_none() && !gone.is_empty() {
                    out.push_str("#REF!");
                    result.broken.push(name);
                    i = past_deleted(i + 1);
                    continue;
                }
                result.kept.extend(gone.iter().map(|end| end.to_string()));
                let rewritten = if gone.is_empty() {
                    qualifier(&ends)
                } else {
                    None
                };
                match rewritten {
                    Some(new_qualifier) => {
                        if let Some((at, _, _)) = span {
                            out.truncate(at);
                        }
                        out.push_str(&new_qualifier);
                        renamed_any = true;
                    }
                    None => out.push_str(&name),
                }
                out.push('!');
                i += 1;
                continue;
            }
            // An error literal (`#REF!`, `#DIV/0!`, `#N/A`) or a spill
            // operator: verbatim, so a sheet named `REF` or `0` is not read
            // in one.
            '#' => {
                out.push('#');
                i += 1;
                while i < chars.len() && (is_name_char(chars[i]) || chars[i] == '/') {
                    out.push(chars[i]);
                    i += 1;
                }
                if matches!(chars.get(i), Some('!' | '?')) {
                    out.push(chars[i]);
                    i += 1;
                }
            }
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
    if renamed_any || !result.broken.is_empty() {
        result.formula = Some(out);
    }
    result
}

/// Whether `rest` opens a cell, column or row reference (`A1`, `$B$2`,
/// `C:C`, `$3:$5`) rather than a defined name: what Excel keeps after the
/// `#REF!` that replaces a deleted sheet's qualifier.
fn opens_cell_reference(rest: &[char]) -> bool {
    let mut at = usize::from(rest.first() == Some(&'$'));
    let letters = rest[at..]
        .iter()
        .take_while(|ch| ch.is_ascii_alphabetic())
        .count();
    at += letters;
    if letters > 0 && rest.get(at) == Some(&'$') {
        at += 1;
    }
    let digits = rest[at..]
        .iter()
        .take_while(|ch| ch.is_ascii_digit())
        .count();
    at += digits;
    let next = rest.get(at).copied();
    match (letters, digits) {
        (1..=3, 1..) => next.is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_' || ch == '.')),
        (1..=3, 0) | (0, 1..) => next == Some(':'),
        _ => false,
    }
}

/// Rewrite sheet-qualified references inside every stored assertion
/// formula after sheet renames — the assertion counterpart of
/// `rename_sheets_in_chart_specs`. Assertion formulas are fixed text: left
/// stale, the next re-evaluation fails with #REF! even though the
/// invariant held, and a NEW sheet created under the old name would
/// silently re-target the assertion at unrelated data.
fn rename_sheets_in_assertion_formulas(
    conn: &DuckConnection,
    model_id: &str,
    renames: &[(String, String)],
) -> StorageResult<()> {
    for row in assertions_for_model(conn, model_id)? {
        if let Some(formula) = rename_sheets_in_formula(&row.formula, renames) {
            conn.execute(
                "UPDATE assertions SET formula = ?1 WHERE model_id = ?2 AND id = ?3",
                duck_params![formula.as_str(), model_id, row.id.as_str()],
            )?;
        }
    }
    Ok(())
}

/// (cell_ref, author, body) of every comment on a sheet, in stable id order.
/// Used by the apply path to capture comment pre-images before destructive
/// structural operations.
pub(crate) fn comments_for_sheet(
    conn: &DuckConnection,
    model_id: &str,
    sheet_id: &str,
) -> StorageResult<Vec<(String, String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT cell_ref, author, body FROM comments
         WHERE model_id = ?1 AND sheet_id = ?2 ORDER BY id",
    )?;
    let mut rows = stmt.query(duck_params![model_id, sheet_id])?;
    let mut comments = Vec::new();
    while let Some(row) = rows.next()? {
        comments.push((row.get(0)?, row.get(1)?, row.get(2)?));
    }
    Ok(comments)
}

/// One charts-projection row with its sheet id, for pre-image capture and
/// the wire-shaped state list.
#[derive(Debug, Clone)]
pub(crate) struct SpreadsheetChartRow {
    pub(crate) sheet_id: String,
    pub(crate) state: SpreadsheetChartState,
}

fn chart_row_from_duck_row(row: &duckdb::Row<'_>) -> StorageResult<SpreadsheetChartRow> {
    let spec_json: String = row.get(6)?;
    Ok(SpreadsheetChartRow {
        sheet_id: row.get(1)?,
        state: SpreadsheetChartState {
            id: row.get(0)?,
            sheet_name: row.get(2)?,
            anchor_cell: row.get(3)?,
            width_px: row.get(4)?,
            height_px: row.get(5)?,
            spec: serde_json::from_str(&spec_json)?,
            created_at: row.get(7)?,
            updated_at: row.get(8)?,
        },
    })
}

const CHART_ROW_COLUMNS: &str = "id, sheet_id, sheet_name, anchor_cell, width_px, height_px, \
     spec_json, created_at, updated_at";

/// Every chart of the model, all sheets, in stable (created_at, id) order.
pub(crate) fn charts_for_model(
    conn: &DuckConnection,
    model_id: &str,
) -> StorageResult<Vec<SpreadsheetChartRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {CHART_ROW_COLUMNS} FROM charts WHERE model_id = ?1 ORDER BY created_at, id"
    ))?;
    let mut rows = stmt.query(duck_params![model_id])?;
    let mut charts = Vec::new();
    while let Some(row) = rows.next()? {
        charts.push(chart_row_from_duck_row(row)?);
    }
    Ok(charts)
}

/// One chart by id; `None` when absent.
pub(crate) fn chart_row(
    conn: &DuckConnection,
    model_id: &str,
    chart_id: &str,
) -> StorageResult<Option<SpreadsheetChartRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {CHART_ROW_COLUMNS} FROM charts WHERE model_id = ?1 AND id = ?2"
    ))?;
    let mut rows = stmt.query(duck_params![model_id, chart_id])?;
    match rows.next()? {
        Some(row) => Ok(Some(chart_row_from_duck_row(row)?)),
        None => Ok(None),
    }
}

/// One durable assertion definition, as stored by the AddAssertion op.
#[derive(Debug, Clone)]
pub(crate) struct SpreadsheetAssertionRow {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) formula: String,
    pub(crate) tolerance: Option<f64>,
    pub(crate) sheet_id: Option<String>,
    pub(crate) severity: String,
}

const ASSERTION_ROW_COLUMNS: &str = "id, label, formula, tolerance, sheet_id, severity";

fn assertion_row_from_duck_row(row: &duckdb::Row<'_>) -> StorageResult<SpreadsheetAssertionRow> {
    Ok(SpreadsheetAssertionRow {
        id: row.get(0)?,
        label: row.get(1)?,
        formula: row.get(2)?,
        tolerance: row.get(3)?,
        sheet_id: row.get(4)?,
        severity: row.get(5)?,
    })
}

/// Every assertion of the model in stable (created_at, id) order.
pub(crate) fn assertions_for_model(
    conn: &DuckConnection,
    model_id: &str,
) -> StorageResult<Vec<SpreadsheetAssertionRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {ASSERTION_ROW_COLUMNS} FROM assertions
         WHERE model_id = ?1 ORDER BY created_at, id"
    ))?;
    let mut rows = stmt.query(duck_params![model_id])?;
    let mut assertions = Vec::new();
    while let Some(row) = rows.next()? {
        assertions.push(assertion_row_from_duck_row(row)?);
    }
    Ok(assertions)
}

/// One assertion by id; `None` when absent.
pub(crate) fn assertion_row(
    conn: &DuckConnection,
    model_id: &str,
    assertion_id: &str,
) -> StorageResult<Option<SpreadsheetAssertionRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {ASSERTION_ROW_COLUMNS} FROM assertions WHERE model_id = ?1 AND id = ?2"
    ))?;
    let mut rows = stmt.query(duck_params![model_id, assertion_id])?;
    match rows.next()? {
        Some(row) => Ok(Some(assertion_row_from_duck_row(row)?)),
        None => Ok(None),
    }
}

/// Count of declared assertions, cached per session so a zero-assertion
/// model's apply path issues no assertion reads at all.
pub(crate) fn assertion_count(conn: &DuckConnection, model_id: &str) -> StorageResult<usize> {
    let count = conn.query_row(
        "SELECT COUNT(*) FROM assertions WHERE model_id = ?1",
        duck_params![model_id],
        |row| row.get::<_, i64>(0),
    )?;
    Ok(count.max(0) as usize)
}

/// One recorded assertion precedent rectangle: (assertion id, precedent
/// sheet id, first_row, last_row, first_col, last_col).
pub(crate) type AssertionPrecedentRect = (String, String, i64, i64, i64, i64);

/// Recorded precedent rectangles of every assertion. Written through the
/// batch post-state with dependency_kind='assertion' and cell_ref = the
/// assertion id.
pub(crate) fn assertion_precedent_rects(
    conn: &DuckConnection,
    model_id: &str,
) -> StorageResult<Vec<AssertionPrecedentRect>> {
    let mut stmt = conn.prepare(
        "SELECT cell_ref, depends_on_sheet_id, depends_on_first_row,
                depends_on_last_row, depends_on_first_col, depends_on_last_col
         FROM dependencies
         WHERE model_id = ?1 AND dependency_kind = 'assertion'
         ORDER BY cell_ref, depends_on_sheet_id, depends_on_first_row",
    )?;
    let mut rows = stmt.query(duck_params![model_id])?;
    let mut rects = Vec::new();
    while let Some(row) = rows.next()? {
        rects.push((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
        ));
    }
    Ok(rects)
}

/// Chart state list for the `spreadsheet_charts_list` command.
pub fn list_model_charts(model_id: &str) -> StorageResult<Vec<SpreadsheetChartState>> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    Ok(charts_for_model(&conn, &record.model_id)?
        .into_iter()
        .map(|row| row.state)
        .collect())
}

fn resolve_sheet(
    conn: &DuckConnection,
    model_id: &str,
    sheet: &str,
) -> StorageResult<(String, String)> {
    let mut stmt = conn.prepare(
        "SELECT id, name FROM sheets
         WHERE model_id = ?1 AND (name = ?2 OR id = ?2)
         ORDER BY sheet_index
         LIMIT 1",
    )?;
    let result = stmt
        .query_row(duck_params![model_id, sheet], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| format!("Sheet '{sheet}' was not found in model {model_id}: {error}"))?;
    Ok(result)
}

/// Appends an engine batch event to the ledger. Returns (snapshot_id,
/// sequence). The ledger stays append-only: undo/redo append new events
/// referencing the sequence they revert, they never delete.
pub(crate) fn append_operations_event(
    model_id: &str,
    actor: &str,
    payload: &SpreadsheetBatchEventPayload,
) -> StorageResult<(String, i64)> {
    let now = Utc::now().to_rfc3339();
    append_snapshot_and_event(
        model_id,
        None,
        actor,
        OPERATIONS_APPLIED_EVENT_TYPE,
        payload,
        &now,
    )
}

/// Appends a hydration-reconcile event (see `RECONCILED_EVENT_TYPE`),
/// actor "system". Returns the ledger sequence.
///
/// Deliberately leaner than `append_snapshot_and_event`: ONLY the event —
/// no `spreadsheet_snapshots` row, no `active_snapshot_id` bump, no
/// `updated_at` churn. Volatile functions (TODAY/NOW/RAND) make every
/// hydration diverge, so a model with `=TODAY()` reconciles on EVERY open;
/// snapshot rows would flood the snapshot picker with system entries and
/// churn `updated_at` without a user edit. One small ledger event per open
/// is acceptable; replay handles a reconcile event without a snapshot row
/// (`restore_model_from_events` skips NULL `snapshot_id`s when resolving
/// the restored snapshot).
pub(crate) fn append_reconcile_event(
    model_id: &str,
    payload: &SpreadsheetReconcileEventPayload,
) -> StorageResult<i64> {
    let now = Utc::now().to_rfc3339();
    db::with_db(|conn| {
        let tx = conn.unchecked_transaction()?;
        let sequence = next_event_sequence(&tx, model_id)?;
        tx.execute(
            "INSERT INTO spreadsheet_model_events (
                id, model_id, session_id, sequence, event_type, actor, payload_json, snapshot_id, created_at
             ) VALUES (?1, ?2, NULL, ?3, ?4, 'system', ?5, NULL, ?6)",
            params![
                format!("{model_id}_event_{sequence}"),
                model_id,
                sequence,
                RECONCILED_EVENT_TYPE,
                serde_json::to_string(payload)?,
                now,
            ],
        )?;
        tx.commit()?;
        Ok(sequence)
    })
}

/// Applies a recorded post-state delta as one transaction. Shared by the
/// live hydration-reconcile write and its ledger replay arm, so the two
/// cannot drift.
pub(crate) fn apply_post_state_in_tx(
    conn: &DuckConnection,
    model_id: &str,
    post: &SpreadsheetBatchPostState,
    now: &str,
    ledger_sequence: i64,
) -> StorageResult<()> {
    let tx = conn.unchecked_transaction()?;
    apply_batch_post_state(
        &tx,
        model_id,
        post,
        now,
        &mut ProjectionWriteStages::default(),
    )?;
    set_projection_sequence(&tx, model_id, ledger_sequence, now)?;
    tx.commit()?;
    Ok(())
}

fn append_snapshot_and_event<T: Serialize>(
    model_id: &str,
    session_id: Option<&str>,
    actor: &str,
    event_type: &str,
    payload: &T,
    now: &str,
) -> StorageResult<(String, i64)> {
    db::with_db(|conn| {
        let tx = conn.unchecked_transaction()?;
        let sequence = next_event_sequence(&tx, model_id)?;
        let snapshot_sequence = next_snapshot_sequence(&tx, model_id)?;
        let snapshot_id = format!("{model_id}_snapshot_{snapshot_sequence}");
        tx.execute(
            "INSERT INTO spreadsheet_snapshots (
                id, model_id, sequence, label, duckdb_path, summary, created_at
             )
             SELECT ?1, id, ?2, ?3, duckdb_path, ?4, ?5
             FROM spreadsheet_models
             WHERE id = ?6",
            params![
                snapshot_id,
                snapshot_sequence,
                format!("Snapshot {snapshot_sequence}"),
                event_type,
                now,
                model_id,
            ],
        )?;
        tx.execute(
            "UPDATE spreadsheet_models SET active_snapshot_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![snapshot_id, now, model_id],
        )?;
        tx.execute(
            "INSERT INTO spreadsheet_model_events (
                id, model_id, session_id, sequence, event_type, actor, payload_json, snapshot_id, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                format!("{model_id}_event_{sequence}"),
                model_id,
                session_id,
                sequence,
                event_type,
                actor,
                serde_json::to_string(payload)?,
                snapshot_id,
                now,
            ],
        )?;
        tx.commit()?;
        Ok((snapshot_id, sequence))
    })
}

/// Highest ledger sequence for a model (0 when the ledger is empty). Used
/// to stamp out-of-band refetch events (ledger restores) so the grid's
/// monotonic sequence gate admits them — the ledger never rewinds.
pub(crate) fn latest_event_sequence(model_id: &str) -> StorageResult<i64> {
    db::with_db(|conn| Ok(next_event_sequence(conn, model_id)? - 1))
}

/// The newest authored batch (apply, undo or redo) appended after
/// `sequence`, if any. Reconcile events are not batches: hydration appends
/// one whenever a volatile formula recomputes, so a ledger that merely
/// advanced says nothing about whether a batch landed.
pub(crate) fn latest_batch_sequence_after(
    model_id: &str,
    sequence: i64,
) -> StorageResult<Option<i64>> {
    db::with_db(|conn| {
        Ok(conn.query_row(
            "SELECT MAX(sequence) FROM spreadsheet_model_events
             WHERE model_id = ?1 AND sequence > ?2 AND event_type = ?3",
            params![model_id, sequence, OPERATIONS_APPLIED_EVENT_TYPE],
            |row| row.get(0),
        )?)
    })
}

/// Ledger sequence the DuckDB projection was last brought to. `None` when
/// the model has no watermark row (projection never built, or it predates
/// watermarking). Read on the caller's connection: the watermark lives in
/// the projection database itself.
fn projection_ledger_sequence(conn: &DuckConnection, model_id: &str) -> StorageResult<Option<i64>> {
    conn.query_row(
        "SELECT ledger_sequence FROM spreadsheet_projection_state WHERE model_id = ?1",
        duck_params![model_id],
        |row| row.get::<_, i64>(0),
    )
    .optional()
    .map_err(Into::into)
}

/// Ledger sequence the served state was computed against: the SQLite
/// ledger head, capped by the DuckDB projection watermark. A projection
/// that lags the ledger (interrupted commit, cold open before repair)
/// serves rows from its own watermark, so stamping the ledger head would
/// claim rows the model has already moved past. The min turns the promise
/// written on `model_ledger_identity` — a divergence is "served as an
/// explicit stale signal, never silently" — into a property instead of a
/// comment. A watermark read failure falls back to the ledger head, which
/// is exactly what callers received before this existed.
pub(crate) fn served_ledger_sequence(conn: &DuckConnection, model_id: &str) -> StorageResult<i64> {
    let head = latest_event_sequence(model_id)?;
    let watermark = projection_ledger_sequence(conn, model_id).unwrap_or(None);
    Ok(watermark.map_or(head, |sequence| head.min(sequence)))
}

/// Snapshot/ledger identity for bounded-result envelopes (C3): which
/// version of the model a result was computed against. The sequence is the
/// served state (see `served_ledger_sequence`), not the ledger head, so a
/// projection that lags the ledger reports its own watermark.
///
/// Cursors, stored result handles, and `model_check` all bind to this
/// pair — ONE owner, so two results minted moments apart cannot disagree
/// about what "current" means. A later divergence is surfaced as an
/// explicit stale signal, never silently.
///
/// Read that signal precisely: it means THE SERVED STATE MOVED, not "the
/// ledger moved". A batch whose event is committed but whose projection
/// write has not landed leaves this value unchanged, and that is the
/// intended answer — the rows a consumer would read back are still the
/// rows it was handed. `repair_projection_from_ledger` advances the
/// watermark on cold open, and the sequence moves then. The inverse
/// stamp (ledger head over stale rows) was the actual bug: it claimed a
/// revision the served rows had never reached.
pub fn model_ledger_identity(model_id: &str) -> StorageResult<(Option<String>, i64)> {
    let workbook_owner = super::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.read_lock();
    let sequence = served_ledger_sequence(&conn, &record.model_id)?;
    Ok((record.active_snapshot_id, sequence))
}

/// Deterministic workbook map (bounded-results plan C6): the compact
/// per-sheet inventory an agent should read INSTEAD of dumping cells —
/// extents, cell/formula/error counts, cross-sheet dependency edges,
/// a bounded named-range preview, charts, and dominant number formats.
/// Pure SQL over existing projection tables; one inventory row per sheet.
///
/// On-demand, cached by (snapshot, ledger sequence): recomputed only when
/// the model actually moved. No incremental maintenance until benchmarks
/// prove the tens-of-ms recompute matters (ratified deferral).
pub fn workbook_map(model_id: &str) -> StorageResult<Value> {
    let workbook_owner = super::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    static MAP_CACHE: OnceLock<Mutex<HashMap<String, (String, Value)>>> = OnceLock::new();

    let (snapshot_id, ledger_seq) = model_ledger_identity(model_id)?;
    let identity_key = format!("{}:{ledger_seq}", snapshot_id.as_deref().unwrap_or("-"));
    let cache = MAP_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((cached_identity, cached_map)) =
        cache.lock().expect("map cache poisoned").get(model_id)
    {
        if *cached_identity == identity_key {
            let mut map = cached_map.clone();
            map["cached"] = Value::Bool(true);
            return Ok(map);
        }
    }

    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.read_lock();

    let mut sheets_out: Vec<Value> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT s.id, s.name, s.sheet_index,
                    (SELECT COUNT(*) FROM cells c WHERE c.sheet_id = s.id) AS populated,
                    (SELECT COUNT(*) FROM cells c WHERE c.sheet_id = s.id
                       AND c.formula IS NOT NULL AND TRIM(c.formula) <> '') AS formulas,
                    (SELECT COUNT(*) FROM diagnostics d WHERE d.sheet_id = s.id
                       AND d.diagnostic_kind = 'formula_error') AS errors,
                    (SELECT MIN(row_index) FROM cells c WHERE c.sheet_id = s.id),
                    (SELECT MAX(row_index) FROM cells c WHERE c.sheet_id = s.id),
                    (SELECT MIN(column_index) FROM cells c WHERE c.sheet_id = s.id),
                    (SELECT MAX(column_index) FROM cells c WHERE c.sheet_id = s.id),
                    (SELECT COUNT(*) FROM charts ch WHERE ch.sheet_id = s.id)
             FROM sheets s WHERE s.model_id = ?1 ORDER BY s.sheet_index",
        )?;
        let mut rows = stmt.query(duck_params![model_id])?;
        while let Some(row) = rows.next()? {
            let sheet_id: String = row.get(0)?;
            let mut formats: Vec<Value> = Vec::new();
            {
                let mut format_stmt = conn.prepare(
                    "SELECT number_format, COUNT(*) FROM cells
                     WHERE sheet_id = ?1 AND number_format IS NOT NULL
                     GROUP BY number_format ORDER BY COUNT(*) DESC LIMIT 4",
                )?;
                let mut format_rows = format_stmt.query(duck_params![sheet_id])?;
                while let Some(format_row) = format_rows.next()? {
                    formats.push(serde_json::json!({
                        "format": format_row.get::<_, String>(0)?,
                        "cells": format_row.get::<_, i64>(1)?,
                    }));
                }
            }
            sheets_out.push(serde_json::json!({
                "name": row.get::<_, String>(1)?,
                "index": row.get::<_, i64>(2)?,
                "populatedCells": row.get::<_, i64>(3)?,
                "formulaCells": row.get::<_, i64>(4)?,
                "formulaErrors": row.get::<_, i64>(5)?,
                "occupied": {
                    "firstRow": row.get::<_, Option<i64>>(6)?,
                    "lastRow": row.get::<_, Option<i64>>(7)?,
                    "firstColumn": row.get::<_, Option<i64>>(8)?,
                    "lastColumn": row.get::<_, Option<i64>>(9)?,
                },
                "charts": row.get::<_, i64>(10)?,
                "topNumberFormats": formats,
            }));
        }
    }

    // Cross-sheet dependency edges: which sheets feed which.
    let mut edges: Vec<Value> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT src.name, dst.name, COUNT(*)
             FROM dependencies dep
             JOIN sheets src ON src.id = dep.sheet_id
             JOIN sheets dst ON dst.id = dep.depends_on_sheet_id
             WHERE dep.model_id = ?1 AND dep.sheet_id != dep.depends_on_sheet_id
             GROUP BY src.name, dst.name ORDER BY COUNT(*) DESC LIMIT 60",
        )?;
        let mut rows = stmt.query(duck_params![model_id])?;
        while let Some(row) = rows.next()? {
            edges.push(serde_json::json!({
                "from": row.get::<_, String>(0)?,
                "dependsOn": row.get::<_, String>(1)?,
                "references": row.get::<_, i64>(2)?,
            }));
        }
    }

    let named_ranges = workbook_map_named_ranges(&conn, model_id)?;

    let mut map = serde_json::json!({
        "modelId": model_id,
        "snapshotId": snapshot_id,
        "ledgerSeq": ledger_seq,
        "cached": false,
        "sheets": sheets_out,
        "crossSheetDependencies": edges,
        "guidance": "For a targeted edit, read the affected range and its dependencies. \
                     For a workbook audit, use check and aggregate SQL before sampling ranges. \
                     Match the scope of inspection to the requested task.",
    });
    map.as_object_mut()
        .expect("map object")
        .extend(named_ranges);
    cache
        .lock()
        .expect("map cache poisoned")
        .insert(model_id.to_string(), (identity_key, map.clone()));
    Ok(map)
}

/// Discovery is not a complete definition dump. Bound SQL materialization
/// as well as the serialized result; full definitions remain queryable using
/// the existing read-only query/paging contract, including scope and hidden state.
fn workbook_map_named_ranges(
    conn: &DuckConnection,
    model_id: &str,
) -> StorageResult<serde_json::Map<String, Value>> {
    const PREVIEW_LIMIT: i64 = 32;
    const RANGE_PREVIEW_CHARS: i64 = 512;
    let total: i64 = conn.query_row(
        "SELECT COUNT(*) FROM named_ranges WHERE model_id = ?1",
        duck_params![model_id],
        |row| row.get(0),
    )?;
    let mut stmt = conn.prepare(
        "SELECT n.name, LEFT(n.range_ref, ?2), target.name, scope.name,
                n.hidden, LENGTH(n.range_ref)
         FROM named_ranges n
         LEFT JOIN sheets target ON target.id = n.sheet_id
         LEFT JOIN sheets scope ON scope.id = n.scope_sheet_id
         WHERE n.model_id = ?1
         ORDER BY n.name, COALESCE(n.scope_sheet_id, ''), n.id LIMIT ?3",
    )?;
    let names = stmt
        .query_map(
            duck_params![model_id, RANGE_PREVIEW_CHARS, PREVIEW_LIMIT],
            |row| {
                let chars: i64 = row.get(5)?;
                Ok(serde_json::json!({
                    "name": row.get::<_, String>(0)?,
                    "range": row.get::<_, String>(1)?,
                    "sheet": row.get::<_, Option<String>>(2)?,
                    "scopeSheet": row.get::<_, Option<String>>(3)?,
                    "hidden": row.get::<_, bool>(4)?,
                    "rangeTruncated": chars > RANGE_PREVIEW_CHARS,
                    "rangeCharacters": chars,
                }))
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let returned = names.len() as i64;
    let complete = total == returned && names.iter().all(|n| n["rangeTruncated"] == false);
    Ok(serde_json::json!({
        "namedRanges": names,
        "namedRangeCount": total,
        "namedRangesComplete": complete,
        "namedRangesOmitted": total - returned,
        "namedRangesNextOffset": (total > returned).then_some(returned),
        "namedRangesQuery": "Use inspect type=query (or spreadsheet_model_query) with SQL: \
            SELECT id, name, range_ref, sheet_id, scope_sheet_id, hidden FROM named_ranges \
            ORDER BY name, COALESCE(scope_sheet_id, ''), id LIMIT 32 OFFSET 0. \
            Set OFFSET to namedRangesNextOffset for the next definitions; use OFFSET 0 \
            to retrieve unabridged definitions from this preview. Results retain model \
            revision metadata; restart pagination if that revision changes.",
    })
    .as_object()
    .expect("named-range map")
    .clone())
}

fn next_event_sequence(conn: &rusqlite::Connection, model_id: &str) -> StorageResult<i64> {
    Ok(conn
        .query_row(
            "SELECT MAX(sequence) FROM spreadsheet_model_events WHERE model_id = ?1",
            params![model_id],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten()
        .unwrap_or(0)
        + 1)
}

fn next_snapshot_sequence(conn: &rusqlite::Connection, model_id: &str) -> StorageResult<i64> {
    Ok(conn
        .query_row(
            "SELECT MAX(sequence) FROM spreadsheet_snapshots WHERE model_id = ?1",
            params![model_id],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten()
        .unwrap_or(0)
        + 1)
}

// The inspector shows a bounded preview even when a paste touches thousands of cells.
const INSPECTOR_CELL_PREVIEW_LIMIT: usize = 12;

impl SpreadsheetBatchEventPayload {
    fn previous_cell_values(&self) -> BTreeMap<usize, Vec<Value>> {
        use SpreadsheetModelOperation::{SetCell, SetCells};
        // Older cell-only batches always have exactly one inverse per operation.
        // Old mixed batches did not retain the group boundaries.
        let implicit_groups = self.inverse_group_sizes.is_empty()
            && self.inverse_operations.len() == self.operations.len()
            && self
                .operations
                .iter()
                .all(|op| matches!(op, SetCell { .. } | SetCells { .. }));
        let mut values = BTreeMap::new();
        if !implicit_groups && self.inverse_group_sizes.len() != self.operations.len() {
            return values;
        }
        let mut end = self.inverse_operations.len();
        for (index, operation) in self.operations.iter().enumerate() {
            let count = self.inverse_group_sizes.get(index).copied().unwrap_or(1);
            let Some(start) = end.checked_sub(count) else {
                return BTreeMap::new();
            };
            let group = &self.inverse_operations[start..end];
            end = start;
            if !matches!(operation, SetCell { .. } | SetCells { .. }) {
                continue;
            }
            if let [SetCells { cells, .. }] = group {
                let prior = cells
                    .iter()
                    .take(INSPECTOR_CELL_PREVIEW_LIMIT)
                    .map(|edit| {
                        if let Some(formula) = &edit.formula {
                            return Value::String(formula.clone());
                        }
                        match &edit.value {
                            // Undo escapes literal text to keep it out of the input parser.
                            Some(Value::String(text)) => {
                                Value::String(text.strip_prefix('\'').unwrap_or(text).to_owned())
                            }
                            other => other.clone().unwrap_or(Value::Null),
                        }
                    })
                    .collect();
                values.insert(index, prior);
            }
        }
        if end != 0 {
            return BTreeMap::new();
        }
        values
    }
}

/// Real authored change batches for the Workbench inspector. The resolver
/// follows undo/redo links through their event sequences, so undo-after-redo
/// still maps back to the original card and restart-safe history remains
/// truthful.
pub fn list_change_batches(model_id: &str) -> StorageResult<Vec<SpreadsheetChangeBatch>> {
    const INSPECTOR_BATCH_LIMIT: usize = 100;
    let _ = get_model_record(model_id)?;
    db::with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT sequence, actor, payload_json, created_at
             FROM spreadsheet_model_events
             WHERE model_id = ?1 AND event_type = ?2
             ORDER BY sequence",
        )?;
        let mut rows = stmt.query(params![model_id, OPERATIONS_APPLIED_EVENT_TYPE])?;
        let mut root_by_event: HashMap<i64, i64> = HashMap::new();
        let mut active_by_root: HashMap<i64, bool> = HashMap::new();
        let mut active_event_by_root: HashMap<i64, i64> = HashMap::new();
        let mut batches = Vec::new();
        while let Some(row) = rows.next()? {
            let sequence: i64 = row.get(0)?;
            let actor: String = row.get(1)?;
            let payload_json: String = row.get(2)?;
            let created_at: String = row.get(3)?;
            let payload: SpreadsheetBatchEventPayload = serde_json::from_str(&payload_json)?;
            if let Some(target) = payload.undo_of_sequence {
                let root = root_by_event.get(&target).copied().unwrap_or(target);
                root_by_event.insert(sequence, root);
                active_by_root.insert(root, false);
                active_event_by_root.remove(&root);
                continue;
            }
            if let Some(target) = payload.redo_of_sequence {
                let root = root_by_event.get(&target).copied().unwrap_or(target);
                root_by_event.insert(sequence, root);
                active_by_root.insert(root, true);
                active_event_by_root.insert(root, sequence);
                continue;
            }
            root_by_event.insert(sequence, sequence);
            active_by_root.insert(sequence, true);
            active_event_by_root.insert(sequence, sequence);
            batches.push(SpreadsheetChangeBatch {
                sequence,
                actor,
                created_at,
                previous_cell_values: payload.previous_cell_values(),
                operations: payload.operations,
                active: true,
                can_revert: false,
                revert_sequence: sequence,
            });
        }
        let latest_active = batches
            .iter()
            .rev()
            .find(|batch| {
                active_by_root
                    .get(&batch.sequence)
                    .copied()
                    .unwrap_or(false)
            })
            .map(|batch| batch.sequence);
        for batch in &mut batches {
            batch.active = active_by_root
                .get(&batch.sequence)
                .copied()
                .unwrap_or(false);
            batch.can_revert = batch.active && latest_active == Some(batch.sequence);
            batch.revert_sequence = active_event_by_root
                .get(&batch.sequence)
                .copied()
                .unwrap_or(batch.sequence);
        }
        if batches.len() > INSPECTOR_BATCH_LIMIT {
            batches.drain(..batches.len() - INSPECTOR_BATCH_LIMIT);
        }
        Ok(batches)
    })
}

/// Payload for one original (non undo/redo) batch, used by the explicit
/// review-panel revert command after it verifies stack order.
pub(crate) fn change_batch_payload(
    model_id: &str,
    sequence: i64,
) -> StorageResult<SpreadsheetBatchEventPayload> {
    db::with_db(|conn| {
        let payload_json: String = conn.query_row(
            "SELECT payload_json FROM spreadsheet_model_events
             WHERE model_id = ?1 AND sequence = ?2 AND event_type = ?3",
            params![model_id, sequence, OPERATIONS_APPLIED_EVENT_TYPE],
            |row| row.get(0),
        )?;
        let payload: SpreadsheetBatchEventPayload = serde_json::from_str(&payload_json)?;
        if payload.undo_of_sequence.is_some() {
            return Err(format!(
                "Sequence {sequence} is an undo event and cannot be reverted again."
            )
            .into());
        }
        Ok(payload)
    })
}

fn load_model_events(model_id: &str) -> StorageResult<Vec<SpreadsheetModelEventRow>> {
    db::with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT sequence, event_type, payload_json, snapshot_id, created_at
             FROM spreadsheet_model_events
             WHERE model_id = ?1
             ORDER BY sequence",
        )?;
        let mut rows = stmt.query(params![model_id])?;
        let mut events = Vec::new();
        while let Some(row) = rows.next()? {
            let payload_json: String = row.get(2)?;
            events.push(SpreadsheetModelEventRow {
                sequence: row.get(0)?,
                event_type: row.get(1)?,
                payload: serde_json::from_str(&payload_json)?,
                snapshot_id: row.get(3)?,
                created_at: row.get(4)?,
            });
        }
        Ok(events)
    })
}

/// One replayable engine batch from the ledger, in sequence order. Undo and
/// redo appear as their own batches carrying the operations they actually
/// applied (an undo batch's `operations` are the recorded inverse) plus the
/// sequence link to the batch they reverse or re-apply, so a consumer can
/// either replay every batch in order or cancel reversed pairs outright
/// (the surgery exporter does the latter — replaying an undo as its inverse
/// loses which ORIGINAL band a restored row/column came from).
#[derive(Debug, Clone)]
pub(crate) struct SpreadsheetLedgerBatch {
    /// Ledger sequence of the event this batch came from; undo and redo
    /// batches reference their target through it.
    pub(crate) sequence: i64,
    pub(crate) operations: Vec<SpreadsheetModelOperation>,
    /// Set on an undo batch: the sequence of the batch it reverses.
    pub(crate) undo_of_sequence: Option<i64>,
    /// Set on a redo batch: the sequence of the batch it re-applies.
    pub(crate) redo_of_sequence: Option<i64>,
    /// `(sheet id, name)` after the batch, in canonical order; empty for
    /// legacy events written before post states were recorded.
    pub(crate) post_sheets: Vec<(String, String)>,
}

/// Every engine batch recorded since import, for read-only consumers (the
/// surgery exporter rebuilds row/column mappings from it). Never mutates the
/// ledger or the projection.
pub(crate) fn ledger_operation_batches(
    model_id: &str,
) -> StorageResult<Vec<SpreadsheetLedgerBatch>> {
    let events = load_model_events(model_id)?;
    let mut batches = Vec::new();
    for event in events {
        match event.event_type.as_str() {
            OPERATIONS_APPLIED_EVENT_TYPE => {
                let payload: SpreadsheetBatchEventPayload =
                    serde_json::from_value(event.payload.clone())?;
                batches.push(SpreadsheetLedgerBatch {
                    sequence: event.sequence,
                    operations: payload.operations,
                    undo_of_sequence: payload.undo_of_sequence,
                    redo_of_sequence: payload.redo_of_sequence,
                    post_sheets: payload
                        .post
                        .sheets
                        .into_iter()
                        .map(|sheet| (sheet.id, sheet.name))
                        .collect(),
                });
            }
            // Legacy single-operation events predate recorded post states.
            "spreadsheet_model.operation_applied" => {
                let (operation, _) = parse_operation_event_payload(&event.payload)?;
                batches.push(SpreadsheetLedgerBatch {
                    sequence: event.sequence,
                    operations: vec![operation],
                    undo_of_sequence: None,
                    redo_of_sequence: None,
                    post_sheets: Vec::new(),
                });
            }
            _ => {}
        }
    }
    Ok(batches)
}

/// The sequences of the batches whose effects are live: every batch that is
/// not itself an undo or redo, minus the ones an undo disabled and a later
/// redo did not re-enable. Sequences are monotonic, so one forward pass
/// suffices: an undo of the redo carries the REDO's sequence, which resolves
/// back to the batch it re-applied, and so on for deeper chains.
pub(crate) fn live_batch_sequences(batches: &[SpreadsheetLedgerBatch]) -> HashSet<i64> {
    let mut live: HashSet<i64> = HashSet::new();
    let mut root_of: HashMap<i64, i64> = HashMap::new();
    for batch in batches {
        if let Some(target) = batch.undo_of_sequence {
            let root = root_of.get(&target).copied().unwrap_or(target);
            live.remove(&root);
        } else if let Some(target) = batch.redo_of_sequence {
            let root = root_of.get(&target).copied().unwrap_or(target);
            live.insert(root);
            root_of.insert(batch.sequence, root);
        } else {
            live.insert(batch.sequence);
            root_of.insert(batch.sequence, batch.sequence);
        }
    }
    live
}

/// The name each sheet had when a live batch deleted it, in ledger order:
/// a sheet renamed first, or added since import, by its name at the delete.
/// An operation that names the sheet by id is resolved through the sheets
/// recorded after the batch before it.
pub(crate) fn deleted_sheet_names(batches: &[SpreadsheetLedgerBatch]) -> Vec<String> {
    let live = live_batch_sequences(batches);
    let mut names = Vec::new();
    let mut before: &[(String, String)] = &[];
    for batch in batches {
        if live.contains(&batch.sequence) {
            for operation in &batch.operations {
                if let SpreadsheetModelOperation::DeleteSheet { name } = operation {
                    let current = before
                        .iter()
                        .find(|(id, _)| id == name)
                        .map_or(name, |(_, current)| current);
                    names.push(current.clone());
                }
            }
        }
        if !batch.post_sheets.is_empty() {
            before = &batch.post_sheets;
        }
    }
    names
}

/// The ids of the sheets where any event since import changed a cell's
/// value, a column width or a row height: batches (undone ones included)
/// and the hydration reconcile, which names its own value changes (see
/// `SpreadsheetReconcileEventPayload::value_changed_sheets`). A sheet
/// absent from the set holds the values it was imported with. Only the
/// sheet ids are read out of each payload: a reconcile of a large workbook
/// can list a great many cells.
pub(crate) fn sheets_changed_since_import(model_id: &str) -> StorageResult<HashSet<String>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct OnSheet {
        sheet_id: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Delta {
        #[serde(default)]
        upserts: Vec<OnSheet>,
        #[serde(default)]
        removed: Vec<OnSheet>,
        #[serde(default)]
        column_widths: Vec<OnSheet>,
        #[serde(default)]
        row_heights: Vec<OnSheet>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Payload {
        post: Delta,
        #[serde(default)]
        value_changed_sheets: Option<Vec<String>>,
    }
    db::with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT payload_json FROM spreadsheet_model_events
             WHERE model_id = ?1 AND event_type IN (?2, ?3)
             ORDER BY sequence",
        )?;
        let mut rows = stmt.query(params![
            model_id,
            OPERATIONS_APPLIED_EVENT_TYPE,
            RECONCILED_EVENT_TYPE
        ])?;
        let mut changed = HashSet::new();
        while let Some(row) = rows.next()? {
            let payload_json: String = row.get(0)?;
            let Payload {
                post,
                value_changed_sheets,
            } = serde_json::from_str(&payload_json)?;
            let Delta {
                upserts,
                removed,
                column_widths,
                row_heights,
            } = post;
            // A reconcile that names its value changes speaks for its
            // upserts; the rest are display text only.
            let upserts = match value_changed_sheets {
                Some(sheets) => {
                    changed.extend(sheets);
                    Vec::new()
                }
                None => upserts,
            };
            for on_sheet in upserts
                .into_iter()
                .chain(removed)
                .chain(column_widths)
                .chain(row_heights)
            {
                changed.insert(on_sheet.sheet_id);
            }
        }
        Ok(changed)
    })
}

/// Sheet names the import materialized, in order, from the model's
/// `spreadsheet_model.imported` ledger event. Sheets the import skipped
/// (GlassWork provenance sheets, empty sheets) are absent by construction.
/// `None` when the event is missing or predates replay support — callers
/// must then treat every package sheet as modeled.
pub(crate) fn imported_sheet_names(model_id: &str) -> StorageResult<Option<Vec<String>>> {
    let events = load_model_events(model_id)?;
    let Some(event) = events
        .iter()
        .find(|event| event.event_type == "spreadsheet_model.imported")
    else {
        return Ok(None);
    };
    let Ok(payload) = parse_import_event_payload(model_id, &event.payload) else {
        return Ok(None);
    };
    Ok(Some(
        payload.sheets.into_iter().map(|sheet| sheet.name).collect(),
    ))
}

pub(crate) const DATE_SYSTEM_METADATA_KEY: &str = "glasswork.dateSystem.v1";

/// Checked workbook epoch from the immutable import event; absent on legacy models.
pub(crate) fn model_date_system_flag(model_id: &str) -> StorageResult<Option<String>> {
    let path = format!(r#"$.importedMetadata."{}""#, DATE_SYSTEM_METADATA_KEY);
    db::with_db(|conn| {
        let value = conn.query_row("SELECT json_type(payload_json, ?2), json_extract(payload_json, ?2) FROM spreadsheet_model_events WHERE model_id=?1 AND event_type='spreadsheet_model.imported' ORDER BY sequence LIMIT 1", params![model_id,path], |row| Ok((row.get::<_,Option<String>>(0)?,row.get::<_,Option<String>>(1)?))).optional()?;
        match value {
            None | Some((None, _)) => Ok(None),
            Some((Some(kind), Some(flag))) if kind == "text" => Ok(Some(flag)),
            _ => Err("Malformed workbook date-system metadata".into()),
        }
    })
}

/// Typed import fidelity warnings from the first imported ledger event.
/// An absent key (including legacy imports) means no warnings were recorded;
/// a present but unreadable key must not masquerade as a clean import.
pub(crate) fn model_import_warnings(
    model_id: &str,
) -> StorageResult<Vec<SpreadsheetImportWarning>> {
    let warning_path = format!("$.importedMetadata.\"{IMPORT_WARNINGS_METADATA_KEY}\"");
    let warning = db::with_db(|conn| {
        Ok(conn
            .query_row(
                "SELECT json_type(payload_json, ?2), json_extract(payload_json, ?2)
                 FROM spreadsheet_model_events
                 WHERE model_id = ?1 AND event_type = 'spreadsheet_model.imported'
                 ORDER BY sequence LIMIT 1",
                params![model_id, warning_path],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                    ))
                },
            )
            .optional()?)
    })?;
    match warning {
        None | Some((None, _)) => Ok(Vec::new()),
        Some((Some(kind), Some(raw))) if kind == "text" => Ok(serde_json::from_str(&raw)?),
        Some(_) => Err("Import warning metadata is not a JSON warning list string.".into()),
    }
}

/// Native charts as the importer recorded them, in import order: the
/// recorded half of the positional imported-chart identity. Empty for
/// models imported before chart retention or with an unreadable event.
pub(crate) fn model_imported_charts(
    model_id: &str,
) -> StorageResult<Vec<SpreadsheetImportedChart>> {
    let events = load_model_events(model_id)?;
    let Some(event) = events
        .iter()
        .find(|event| event.event_type == "spreadsheet_model.imported")
    else {
        return Ok(Vec::new());
    };
    let Ok(payload) = parse_import_event_payload(model_id, &event.payload) else {
        return Ok(Vec::new());
    };
    Ok(workbook_features_from_metadata(&payload.imported_metadata).charts)
}

/// Whether this model was materialized before XLSX shared-formula followers
/// were expanded. Unknown/malformed import events fail closed: hydration
/// keeps the stored model unchanged instead of guessing at source authority.
pub(crate) fn needs_shared_formula_import_repair(model_id: &str) -> StorageResult<bool> {
    Ok(import_revisions(model_id)?
        .is_some_and(|revision| revision.formula < FORMULA_IMPORT_REVISION))
}

/// Whether this model predates OOXML number-format import. As with formula
/// repair, malformed or missing import events fail closed.
pub(crate) fn needs_number_format_import_repair(model_id: &str) -> StorageResult<bool> {
    Ok(import_revisions(model_id)?
        .is_some_and(|revision| revision.number_format < NUMBER_FORMAT_IMPORT_REVISION))
}

/// Whether this model predates native XLSX chart projection.
pub(crate) fn needs_chart_import_repair(model_id: &str) -> StorageResult<bool> {
    Ok(import_revisions(model_id)?.is_some_and(|revision| revision.chart < CHART_IMPORT_REVISION))
}

#[derive(Clone, Copy)]
struct SpreadsheetImportRevisions {
    formula: u32,
    number_format: u32,
    chart: u32,
}

/// Import capabilities are three scalar fields on an immutable ledger event.
/// Reading them must never deserialize the event's full replay payload: for a
/// large workbook that payload contains every imported cell and can be tens of
/// megabytes. SQLite's JSON projection extracts the scalars in-place once;
/// subsequent hot-path safety checks use this process-local cache.
static IMPORT_REVISIONS: Lazy<Mutex<HashMap<String, Option<SpreadsheetImportRevisions>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn import_revisions(model_id: &str) -> StorageResult<Option<SpreadsheetImportRevisions>> {
    if let Some(revisions) = IMPORT_REVISIONS.lock().get(model_id).copied() {
        return Ok(revisions);
    }
    let revisions = db::with_db(|conn| {
        conn.query_row(
            "SELECT
                CAST(json_extract(payload_json, '$.formulaImportRevision') AS INTEGER),
                CAST(json_extract(payload_json, '$.numberFormatImportRevision') AS INTEGER),
                CAST(json_extract(payload_json, '$.chartImportRevision') AS INTEGER)
             FROM spreadsheet_model_events
             WHERE model_id = ?1 AND event_type = 'spreadsheet_model.imported'
             ORDER BY sequence
             LIMIT 1",
            params![model_id],
            |row| {
                Ok(SpreadsheetImportRevisions {
                    formula: row.get::<_, Option<u32>>(0)?.unwrap_or_default(),
                    number_format: row.get::<_, Option<u32>>(1)?.unwrap_or_default(),
                    chart: row.get::<_, Option<u32>>(2)?.unwrap_or_default(),
                })
            },
        )
        .optional()
        .map_err(Into::into)
    })?;
    IMPORT_REVISIONS
        .lock()
        .insert(model_id.to_string(), revisions);
    Ok(revisions)
}

/// Project native charts missing from a pre-chart-import model. The repair
/// is idempotent and never resurrects a chart the user deleted after a prior
/// repair. Structural workbook edits disable it because source-package
/// coordinates are no longer authoritative.
pub(crate) fn repair_legacy_imported_charts(
    model_id: &str,
    charts: &[SpreadsheetImportedChart],
) -> StorageResult<usize> {
    if charts.is_empty() || !needs_chart_import_repair(model_id)? {
        return Ok(0);
    }
    let mut deleted_chart_ids = HashSet::new();
    for batch in ledger_operation_batches(model_id)? {
        for operation in batch.operations {
            match operation {
                SpreadsheetModelOperation::DeleteChart { chart_id } => {
                    deleted_chart_ids.insert(chart_id);
                }
                SpreadsheetModelOperation::InsertRows { .. }
                | SpreadsheetModelOperation::DeleteRows { .. }
                | SpreadsheetModelOperation::InsertCols { .. }
                | SpreadsheetModelOperation::DeleteCols { .. }
                | SpreadsheetModelOperation::AddSheet { .. }
                | SpreadsheetModelOperation::RenameSheet { .. }
                | SpreadsheetModelOperation::DeleteSheet { .. } => return Ok(0),
                _ => {}
            }
        }
    }

    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    let sheet_id_by_name = sheet_names_by_id(&conn, &record.model_id)?
        .into_iter()
        .map(|(id, name)| (name, id))
        .collect::<HashMap<_, _>>();
    let existing_ids = charts_for_model(&conn, &record.model_id)?
        .into_iter()
        .map(|chart| chart.state.id)
        .collect::<HashSet<_>>();
    let now = Utc::now().to_rfc3339();
    let mut inserted = 0usize;
    for (index, chart) in charts.iter().enumerate() {
        let chart_id = imported_chart_id(&record.model_id, index);
        if existing_ids.contains(&chart_id) || deleted_chart_ids.contains(&chart_id) {
            continue;
        }
        let Some(sheet_id) = sheet_id_by_name.get(&chart.sheet_name) else {
            continue;
        };
        let Some((col, row)) = parse_cell_ref(&chart.anchor_cell) else {
            continue;
        };
        let anchor_cell = format!("{}{row}", column_label_one_based(col));
        conn.execute(
            "INSERT INTO charts (
                id, model_id, sheet_id, sheet_name, anchor_cell, width_px, height_px,
                spec_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
            duck_params![
                chart_id,
                record.model_id.as_str(),
                sheet_id.as_str(),
                chart.sheet_name.as_str(),
                anchor_cell,
                chart.width_px.max(1.0),
                chart.height_px.max(1.0),
                serde_json::to_string(&chart.spec)?,
                now.as_str(),
            ],
        )?;
        inserted += 1;
    }
    Ok(inserted)
}

fn parse_import_event_payload(
    model_id: &str,
    payload: &Value,
) -> StorageResult<SpreadsheetModelImportEventPayload> {
    if payload.get("sheets").is_none() {
        return Err(format!(
            "Model {model_id} import event predates replay support and does not contain sheet data."
        )
        .into());
    }
    Ok(serde_json::from_value(payload.clone())?)
}

fn parse_operation_event_payload(
    payload: &Value,
) -> StorageResult<(
    SpreadsheetModelOperation,
    SpreadsheetModelOperationMaterialization,
)> {
    if let Ok(event_payload) =
        serde_json::from_value::<SpreadsheetModelOperationEventPayload>(payload.clone())
    {
        return Ok((event_payload.operation, event_payload.materialization));
    }
    let operation = serde_json::from_value::<SpreadsheetModelOperation>(payload.clone())?;
    Ok((operation, Default::default()))
}

pub(crate) fn get_model_record(model_id: &str) -> StorageResult<SpreadsheetModelRecord> {
    let model_id = clean_required(model_id, "modelId")?;
    db::with_db(|conn| {
        let record = conn
            .query_row(
                "SELECT id, active_snapshot_id, duckdb_path, source_path, source_hash, truncated
                 FROM spreadsheet_models
                 WHERE id = ?1 AND archived_at IS NULL",
                params![model_id],
                |row| {
                    Ok(SpreadsheetModelRecord {
                        model_id: row.get(0)?,
                        active_snapshot_id: row.get(1)?,
                        duckdb_path: row.get(2)?,
                        source_path: row.get(3)?,
                        source_hash: row.get(4)?,
                        truncated: row.get::<_, i64>(5)? != 0,
                    })
                },
            )
            .optional()?;
        record.ok_or_else(|| format!("Spreadsheet model not found: {model_id}").into())
    })
}

/// One long-lived DuckDB database instance per model file. Ordinary grid
/// and projection work uses `primary`; ad-hoc SQL uses a sibling connection
/// created with DuckDB's `try_clone`, so a read-only Code-panel query does
/// not sit behind a viewport fetch or edit transaction. Both connections
/// share one underlying DuckDB database instance and its file lock.
pub(crate) struct DuckConnectionPair {
    primary: Mutex<DuckConnection>,
    read_only: Mutex<DuckConnection>,
}

impl DuckConnectionPair {
    fn new(primary: DuckConnection) -> StorageResult<Self> {
        let read_only = primary.try_clone()?;
        Ok(Self {
            primary: Mutex::new(primary),
            read_only: Mutex::new(read_only),
        })
    }

    /// Preserve the existing call-site contract for grid/projection work.
    pub(crate) fn lock(&self) -> MutexGuard<'_, DuckConnection> {
        self.primary.lock()
    }

    pub(crate) fn read_lock(&self) -> MutexGuard<'_, DuckConnection> {
        self.read_only.lock()
    }
}

pub(crate) type SharedDuckConnection = Arc<DuckConnectionPair>;

/// DuckDB takes an exclusive file lock per database instance, so two
/// instances on the same file conflict (a concurrent grid fetch + apply
/// used to fail one of them). One cached instance per path removes the
/// hazard, and the ~20-statement schema runs once per file per process
/// instead of on every touch. Ordered oldest-touch first for LRU eviction;
/// linear lookup is fine at this size.
static DUCKDB_CONNECTIONS: Lazy<Mutex<Vec<(String, SharedDuckConnection)>>> =
    Lazy::new(|| Mutex::new(Vec::new()));

/// Registry cap: every model file ever touched would otherwise hold an
/// open DuckDB instance (and its file descriptors) for the process
/// lifetime — macOS's default soft FD limit is 256. Evicted entries just
/// re-open (and re-run the idempotent schema) on the next touch.
const DUCKDB_CONNECTION_CAP: usize = 16;

/// Drops least-recently-used registry entries beyond `cap`. Only idle
/// connections are dropped (`strong_count == 1` under the registry lock
/// means no in-flight user holds a clone, so the connection closes here
/// and now, and a re-open cannot trip DuckDB's exclusive file lock). If
/// every entry is in use the registry stays over cap — a transient state,
/// never worth breaking a live connection for.
fn evict_idle_duckdb_connections(
    connections: &mut Vec<(String, SharedDuckConnection)>,
    cap: usize,
) {
    while connections.len() > cap {
        let Some(position) = connections
            .iter()
            .position(|(_, connection)| Arc::strong_count(connection) == 1)
        else {
            break;
        };
        connections.remove(position);
    }
}

/// The process-wide connection for a model DuckDB file, opening it and
/// applying the schema on first touch. The schema includes additive column
/// migrations — model files created before a column existed stay loadable
/// without a rebuild (every statement is idempotent). First opens run under
/// the registry lock on purpose: two racing opens on the same file would
/// trip DuckDB's exclusive file lock instead of one waiting for the cache.
pub(crate) fn open_duckdb(path: &str) -> StorageResult<SharedDuckConnection> {
    let mut connections = DUCKDB_CONNECTIONS.lock();
    if let Some(position) = connections.iter().position(|(cached, _)| cached == path) {
        // LRU touch: move to the back so hot models survive eviction.
        let entry = connections.remove(position);
        let connection = entry.1.clone();
        connections.push(entry);
        return Ok(connection);
    }
    let conn = DuckConnection::open(path)?;
    // Confine the connection itself. A projection connection exists to
    // answer questions about ONE workbook; it has no business reading host
    // files, fetching URLs or installing extensions. This is the lock that
    // holds; the function list in read_only_sql only words the refusal. So a
    // connection that cannot be confined must not open.
    conn.execute_batch(
        "SET enable_external_access = false; SET autoinstall_known_extensions = false; \
         SET autoload_known_extensions = false;",
    )?;
    apply_duckdb_schema(&conn)?;
    // The hot write paths (import materialization + batch post-state) keep
    // ~20 distinct prepare_cached statements in rotation; the default LRU
    // capacity of 16 would thrash between them.
    conn.set_prepared_statement_cache_capacity(64);
    // Per-connection staging for set-based projection writes
    // (apply_batch_post_state): each driver `execute` costs ~3ms (it
    // rebuilds an Arrow schema per call), so changed cells stream in
    // through the appender and land via a fixed handful of set statements.
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS stage_cells (
            id TEXT, model_id TEXT, sheet_id TEXT, sheet_name TEXT,
            row_index BIGINT, column_index BIGINT, cell_ref TEXT,
            display_value TEXT, value_json TEXT, formula TEXT,
            number_format TEXT, calculated_value_json TEXT,
            normalized_formula TEXT, value_type TEXT
        );
        CREATE TEMP TABLE IF NOT EXISTS stage_removed (sheet_id TEXT, cell_ref TEXT);
        CREATE TEMP TABLE IF NOT EXISTS stage_cell_keys (sheet_id TEXT, cell_ref TEXT);
        CREATE TEMP TABLE IF NOT EXISTS stage_diagnostics (
            id TEXT, model_id TEXT, sheet_id TEXT, cell_ref TEXT,
            diagnostic_kind TEXT, severity TEXT, message TEXT, created_at TEXT
        );",
    )?;
    let connection = Arc::new(DuckConnectionPair::new(conn)?);
    connections.push((path.to_string(), connection.clone()));
    evict_idle_duckdb_connections(&mut connections, DUCKDB_CONNECTION_CAP);
    Ok(connection)
}

fn forget_duckdb_connection(path: &Path) {
    let expected = path.to_string_lossy();
    DUCKDB_CONNECTIONS
        .lock()
        .retain(|(candidate, _)| candidate != expected.as_ref());
}

/// Permanently remove every spreadsheet model owned by a Workbench session.
/// The imported source path is deliberately preserved: GlassWork owns the
/// retained package and DuckDB projection, not the user's original file.
pub fn delete_model(model_id: &str) -> StorageResult<()> {
    let model_id = clean_required(model_id, "modelId")?;
    let model = db::with_db(|conn| {
        let model = conn
            .query_row(
                "SELECT m.duckdb_path, m.source_package_path,
                        (SELECT json_extract(e.payload_json, '$.baselineDuckdbPath')
                         FROM spreadsheet_model_events e
                         WHERE e.model_id = m.id
                           AND e.event_type = 'spreadsheet_model.imported'
                         ORDER BY e.sequence LIMIT 1)
                 FROM spreadsheet_models m WHERE m.id = ?1",
                params![model_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()?;
        conn.execute(
            "DELETE FROM spreadsheet_models WHERE id = ?1",
            params![model_id],
        )?;
        Ok(model)
    })?;
    let Some((duckdb_path, source_package_path, baseline_duckdb_path)) = model else {
        return Ok(());
    };
    crate::spreadsheet::evict_session(&model_id);
    DUCKDB_CONNECTIONS
        .lock()
        .retain(|(path, _)| path != &duckdb_path);
    let _ = fs::remove_file(duckdb_path);
    if let Some(path) = source_package_path {
        let _ = fs::remove_file(path);
    }
    if let Some(path) = baseline_duckdb_path {
        let _ = fs::remove_file(path);
    }
    Ok(())
}

pub(crate) fn delete_models_for_session(session_id: &str) -> StorageResult<()> {
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return Err("sessionId is required".into());
    }
    let models = db::with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT m.id, m.duckdb_path, m.source_package_path,
                    (SELECT json_extract(e.payload_json, '$.baselineDuckdbPath')
                     FROM spreadsheet_model_events e
                     WHERE e.model_id = m.id
                       AND e.event_type = 'spreadsheet_model.imported'
                     ORDER BY e.sequence LIMIT 1)
             FROM spreadsheet_models m WHERE m.session_id = ?1",
        )?;
        let rows = stmt.query_map(params![session_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?;
        let mut models = Vec::new();
        for row in rows {
            models.push(row?);
        }
        conn.execute(
            "DELETE FROM spreadsheet_models WHERE session_id = ?1",
            params![session_id],
        )?;
        Ok(models)
    })?;

    for (model_id, duckdb_path, source_package_path, baseline_duckdb_path) in models {
        // The one deliberate storage -> spreadsheet edge left in the crate.
        //
        // Deleting a model must drop its live calc engine, and the cache
        // lives in spreadsheet/session.rs. Hoisting this call to the callers
        // does not remove the edge, it relocates it: delete_models_for_session
        // is called from storage/workbench.rs, so the arrow would still start
        // in storage. The alternative — an observer registry — trades a
        // compile-time edge for a runtime registration that, if ever missed,
        // leaves a stale engine bound to a deleted model. A silent
        // correctness bug is a bad price for a tidier diagram.
        // The deliberate residual edge; see delete_model above.
        crate::spreadsheet::evict_session(&model_id);
        DUCKDB_CONNECTIONS
            .lock()
            .retain(|(path, _)| path != &duckdb_path);
        // A cleanup failure leaves only an unreachable cache file. The
        // persisted model/session has still been deleted, so do not make a
        // user retry an operation that has already succeeded.
        let _ = fs::remove_file(&duckdb_path);
        if let Some(path) = source_package_path {
            let _ = fs::remove_file(path);
        }
        if let Some(path) = baseline_duckdb_path {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod chart_reference_tests {
    use super::*;

    /// Locks the shared wire contract: the exact op JSON the frontend
    /// sends must parse, and the state payload must serialize camelCase.
    #[test]
    fn chart_operation_and_state_wire_shapes_match_the_contract() {
        let add: SpreadsheetModelOperation = serde_json::from_str(
            r##"{"type":"add_chart","sheet_name":"Model","anchor_cell":"H2","width":480.0,"height":300.0,"spec":{"kind":"column","title":"Revenue","categories":"Model!$B$3:$M$3","series":[{"name":"Rev","values":"Model!$B$5:$M$5","secondary_axis":false,"color":"#4472C4","point_colors":["#000000",null,"#FFCC00"],"data_labels":{"show":true,"num_format":"#,##0"}}],"y_axis":{"label":"USD","min":0.0},"legend":"bottom","style":{"palette":["#4472C4"],"gridlines":false}}}"##,
        )
        .expect("contract add_chart parses");
        assert!(matches!(add, SpreadsheetModelOperation::AddChart { .. }));
        let rendered = serde_json::to_value(&add).unwrap();
        assert_eq!(rendered["type"], "add_chart");
        assert_eq!(rendered["spec"]["kind"], "column");
        assert_eq!(rendered["spec"]["series"][0]["values"], "Model!$B$5:$M$5");
        // point_colors round-trip snake_case with null gaps preserved.
        assert_eq!(
            rendered["spec"]["series"][0]["point_colors"],
            serde_json::json!(["#000000", null, "#FFCC00"])
        );

        let update: SpreadsheetModelOperation = serde_json::from_str(
            r##"{"type":"update_chart","chart_id":"c1","spec":{"kind":"waterfall","series":[{"values":"Model!$B$1:$B$2","waterfall_role":"base"}]}}"##,
        )
        .expect("contract update_chart parses");
        assert!(matches!(
            update,
            SpreadsheetModelOperation::UpdateChart { .. }
        ));

        let delete: SpreadsheetModelOperation =
            serde_json::from_str(r#"{"type":"delete_chart","chart_id":"c1"}"#)
                .expect("contract delete_chart parses");
        assert!(matches!(
            delete,
            SpreadsheetModelOperation::DeleteChart { .. }
        ));

        let state = SpreadsheetChartState {
            id: "c1".to_string(),
            sheet_name: "Model".to_string(),
            anchor_cell: "H2".to_string(),
            width_px: 480.0,
            height_px: 300.0,
            spec: match add {
                SpreadsheetModelOperation::AddChart { spec, .. } => spec,
                _ => unreachable!(),
            },
            created_at: "t0".to_string(),
            updated_at: "t1".to_string(),
        };
        let wire = serde_json::to_value(&state).unwrap();
        for key in [
            "id",
            "sheetName",
            "anchorCell",
            "widthPx",
            "heightPx",
            "spec",
            "createdAt",
            "updatedAt",
        ] {
            assert!(wire.get(key).is_some(), "state payload must carry {key}");
        }
        // The spec inside the state stays snake_case (it IS the spec JSON);
        // default-false flags are omitted rather than serialized as false.
        assert_eq!(
            wire["spec"]["series"][0]["data_labels"]["num_format"],
            "#,##0"
        );
        assert!(wire["spec"]["series"][0].get("secondary_axis").is_none());
        // Absent point_colors is omitted, not serialized as null.
        let update_rendered = serde_json::to_value(&update).unwrap();
        assert!(update_rendered["spec"]["series"][0]
            .get("point_colors")
            .is_none());
    }

    /// Locks the Track D style wire contract: the exact op JSON the
    /// frontend and agent send must parse with three-state fields intact
    /// (absent = leave unchanged, null = clear, value = set), the op must
    /// round-trip through serialization (ledger fidelity), and the `st`
    /// state must serialize as `{fc, b, bg, bd, al}` with unset aspects
    /// omitted.
    #[test]
    fn set_cell_styles_wire_shapes_match_the_contract() {
        let op: SpreadsheetModelOperation = serde_json::from_str(
            r##"{"type":"set_cell_styles","sheet_name":"Model","styles":[{"cell":"B4","font_color":"#0000FF","bold":true,"fill_color":"#FFF2CC"},{"cell":"B5","font_color":null},{"cell":"B6","bold":null}]}"##,
        )
        .expect("contract set_cell_styles parses");
        let SpreadsheetModelOperation::SetCellStyles { sheet_name, styles } = &op else {
            panic!("expected SetCellStyles, got {op:?}");
        };
        assert_eq!(sheet_name, "Model");
        assert_eq!(styles[0].font_color, Some(Some("#0000FF".to_string())));
        assert_eq!(styles[0].bold, Some(Some(true)));
        assert_eq!(styles[1].font_color, Some(None), "explicit null = clear");
        assert_eq!(styles[1].bold, None, "absent = leave unchanged");
        assert_eq!(styles[2].bold, Some(None));

        // Serialization round-trips the three states: absent fields stay
        // absent, explicit nulls stay null.
        let rendered = serde_json::to_value(&op).unwrap();
        assert_eq!(rendered["type"], "set_cell_styles");
        assert_eq!(rendered["styles"][0]["font_color"], "#0000FF");
        assert_eq!(rendered["styles"][1]["font_color"], serde_json::Value::Null);
        assert!(rendered["styles"][1].get("bold").is_none());
        let reparsed: SpreadsheetModelOperation = serde_json::from_value(rendered).unwrap();
        match reparsed {
            SpreadsheetModelOperation::SetCellStyles {
                styles: reparsed, ..
            } => assert_eq!(&reparsed, styles),
            other => panic!("expected SetCellStyles, got {other:?}"),
        }

        // The `st` wire shape: set aspects only.
        let st = SpreadsheetCellStyle {
            font_color: Some("#0000FF".to_string()),
            fill_color: Some("#FFF2CC".to_string()),
            ..Default::default()
        }
        .to_state();
        assert_eq!(
            serde_json::to_value(&st).unwrap(),
            serde_json::json!({ "fc": "#0000FF", "bg": "#FFF2CC" })
        );
    }

    /// Slice-2 wire contract: border and align directives parse in both
    /// forms (edge set and per-edge replacement), explicit nulls clear,
    /// the op round-trips through serialization, and the `st` state carries
    /// `bd` (camel edge keys t/b/l/r, each `{s, c}`) and `al` (`{h, v}`).
    #[test]
    fn border_and_align_wire_shapes_match_the_contract() {
        let op: SpreadsheetModelOperation = serde_json::from_str(
            r##"{"type":"set_cell_styles","sheet_name":"Model","styles":[
                {"cell":"B2","border":{"edges":"outline","style":"medium","color":"#ff0000"},"align":{"h":"center","v":null}},
                {"cell":"B3","border":{"top":{"style":"thin","color":"#000000"}}},
                {"cell":"B4","border":null,"align":null}
            ]}"##,
        )
        .expect("contract border/align styles parse");
        let SpreadsheetModelOperation::SetCellStyles { styles, .. } = &op else {
            panic!("expected SetCellStyles, got {op:?}");
        };
        let edge_set = styles[0].border.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(edge_set.edges.as_deref(), Some("outline"));
        assert_eq!(edge_set.style.as_deref(), Some("medium"));
        assert!(!edge_set.uses_per_edge_form());
        let align = styles[0].align.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(align.h, Some(Some("center".to_string())), "value = set");
        assert_eq!(align.v, Some(None), "null = clear that axis");
        let per_edge = styles[1].border.as_ref().unwrap().as_ref().unwrap();
        assert!(per_edge.uses_per_edge_form());
        assert_eq!(
            per_edge.top,
            Some(SpreadsheetBorderEdge {
                style: "thin".to_string(),
                color: "#000000".to_string(),
            })
        );
        assert_eq!(styles[2].border, Some(None), "border null clears all");
        assert_eq!(styles[2].align, Some(None), "align null clears both axes");

        // Ledger fidelity: the rendered op reparses identically.
        let rendered = serde_json::to_value(&op).unwrap();
        assert_eq!(rendered["styles"][2]["border"], Value::Null);
        let reparsed: SpreadsheetModelOperation = serde_json::from_value(rendered).unwrap();
        match reparsed {
            SpreadsheetModelOperation::SetCellStyles {
                styles: reparsed, ..
            } => assert_eq!(&reparsed, styles),
            other => panic!("expected SetCellStyles, got {other:?}"),
        }

        // The `st` wire shape for borders + alignment.
        let st = SpreadsheetCellStyle {
            borders: Some(SpreadsheetBorders {
                top: Some(SpreadsheetBorderEdge {
                    style: "medium".to_string(),
                    color: "#FF0000".to_string(),
                }),
                left: Some(SpreadsheetBorderEdge {
                    style: "thin".to_string(),
                    color: "#000000".to_string(),
                }),
                ..Default::default()
            }),
            align_h: Some("center".to_string()),
            ..Default::default()
        }
        .to_state();
        assert_eq!(
            serde_json::to_value(&st).unwrap(),
            serde_json::json!({
                "bd": {
                    "t": { "s": "medium", "c": "#FF0000" },
                    "l": { "s": "thin", "c": "#000000" },
                },
                "al": { "h": "center" },
            })
        );
    }

    #[test]
    fn normalize_hex_color_validates_and_uppercases() {
        assert_eq!(normalize_hex_color("#ffcc00"), Some("#FFCC00".to_string()));
        assert_eq!(
            normalize_hex_color(" #0000FF "),
            Some("#0000FF".to_string())
        );
        for bad in ["0000FF", "#00F", "#GGGGGG", "blue", "#0000FF00", ""] {
            assert_eq!(normalize_hex_color(bad), None, "{bad} must not validate");
        }
    }

    #[test]
    fn split_sheet_qualified_ref_handles_plain_and_quoted_names() {
        assert_eq!(
            split_sheet_qualified_ref("Sheet1!$B$3:$M$3"),
            Some(("Sheet1".to_string(), "$B$3:$M$3"))
        );
        assert_eq!(
            split_sheet_qualified_ref("'My Sheet'!$B$3"),
            Some(("My Sheet".to_string(), "$B$3"))
        );
        assert_eq!(
            split_sheet_qualified_ref("'It''s here'!B2:C4"),
            Some(("It's here".to_string(), "B2:C4"))
        );
        assert_eq!(split_sheet_qualified_ref("$B$3:$M$3"), None);
        assert_eq!(split_sheet_qualified_ref("Sheet1!"), None);
    }

    #[test]
    fn sheet_ref_prefix_quotes_only_when_needed() {
        assert_eq!(sheet_ref_prefix("Model"), "Model");
        assert_eq!(sheet_ref_prefix("My Sheet"), "'My Sheet'");
        assert_eq!(sheet_ref_prefix("It's"), "'It''s'");
        assert_eq!(sheet_ref_prefix("2024"), "'2024'");
        assert_eq!(sheet_ref_prefix("Sheet1"), "Sheet1");
        assert_eq!(sheet_ref_prefix("Q4_v2.final"), "Q4_v2.final");
        // What Excel reads as something else before `!` is quoted: cells in
        // the grid, R1C1 references, booleans, and non-ASCII names.
        for name in [
            "FY2026",
            "Q4",
            "xfd1048576",
            "R1C1",
            "RC",
            "C3",
            "TRUE",
            "Données",
        ] {
            assert_eq!(sheet_ref_prefix(name), format!("'{name}'"), "{name}");
        }
        for name in ["XFE1", "A1048577", "ABCD1", "Cash", "R2D2", "_x"] {
            assert_eq!(sheet_ref_prefix(name), name, "{name}");
        }
    }

    /// A reference to a deleted sheet reads as Excel writes it once the
    /// sheet is gone; only a 3D span's end has no such form and is kept.
    #[test]
    fn references_to_a_deleted_sheet_read_ref_errors() {
        let deleted = vec!["Data".to_string(), "My Data".to_string()];
        let rewrite = |formula: &str| rewrite_sheet_references(formula, &[], &deleted);
        let broken = |formula: &str, expected: &str, sheets: &[&str]| {
            assert_eq!(
                rewrite(formula),
                SheetReferenceRewrite {
                    formula: Some(expected.to_string()),
                    broken: sheets.iter().map(|sheet| sheet.to_string()).collect(),
                    kept: Vec::new(),
                },
                "{formula}"
            );
        };
        broken("=SUM(Data!A1:A2)*2", "=SUM(#REF!A1:A2)*2", &["Data"]);
        broken(
            "data!$A$1,'My Data'!$B:$B",
            "#REF!$A$1,#REF!$B:$B",
            &["data", "My Data"],
        );
        broken("=Data!$3:$5+Data!C:C", "=#REF!$3:$5+#REF!C:C", &["Data"; 2]);
        // A sheet-scoped name went with its sheet; a cell already broken
        // stays one error.
        broken("=Data!Local*2+Data!#REF!", "=#REF!*2+#REF!", &["Data"; 2]);
        broken("=Data!A1B+1", "=#REF!+1", &["Data"]);
        // An error literal is not a sheet named in it.
        let errors = vec!["REF".to_string(), "0".to_string()];
        assert_eq!(
            rewrite_sheet_references("=IFERROR(REF!A1,#REF!)+#DIV/0!+'0'!A1+#N/A", &[], &errors)
                .formula
                .as_deref(),
            Some("=IFERROR(#REF!A1,#REF!)+#DIV/0!+#REF!A1+#N/A")
        );
        assert_eq!(
            rename_sheets_in_formula("=REF!A1+#REF!+A1#", &[("REF".into(), "Refs".into())])
                .as_deref(),
            Some("=Refs!A1+#REF!+A1#")
        );
        // Strings, structured references, other workbooks and other
        // sheets are not this sheet.
        assert_eq!(
            rewrite("=\"Data!A1\"&[1]Data!A1&'[Book.xlsx]Data'!A1&SData!A1&T[Data!x]"),
            SheetReferenceRewrite::default()
        );
        // A 3D span with a deleted end is kept as written and named.
        assert_eq!(
            rewrite("=SUM(Jan:Data!A1)+SUM('Data:Mar'!B2)"),
            SheetReferenceRewrite {
                formula: None,
                broken: Vec::new(),
                kept: vec!["Data".to_string(), "Data".to_string()],
            }
        );
        // Renames and deletes are one mapping.
        let both = rewrite_sheet_references(
            "=Old!A1+Data!A1",
            &[("Old".to_string(), "New Name".to_string())],
            &deleted,
        );
        assert_eq!(both.formula.as_deref(), Some("='New Name'!A1+#REF!A1"));
        assert!(opens_cell_reference(
            &"XFD1048576".chars().collect::<Vec<_>>()
        ));
        assert!(!opens_cell_reference(
            &"Revenue".chars().collect::<Vec<_>>()
        ));
    }

    #[test]
    fn rename_sheets_in_formula_rewrites_only_sheet_prefixes() {
        let renames = vec![("Data".to_string(), "FY 2026".to_string())];
        // Plain and quoted occurrences both rewrite; the new name is
        // quoted because it needs quoting.
        assert_eq!(
            rename_sheets_in_formula("=Data!B1+'Data'!B2=7", &renames).as_deref(),
            Some("='FY 2026'!B1+'FY 2026'!B2=7")
        );
        // Case-insensitive match, the chart-spec contract.
        assert_eq!(
            rename_sheets_in_formula("=SUM(data!A1:A5)", &renames).as_deref(),
            Some("=SUM('FY 2026'!A1:A5)")
        );
        // A longer identifier that merely ends in the old name is not a
        // reference to it, and neither is the old name inside a string
        // literal (even one holding a '!').
        assert_eq!(
            rename_sheets_in_formula("=SData!A1+IF(A1=1,\"Data!B1\",Data2!C1)", &renames),
            None
        );
        // Quoted names un-escape before matching and re-escape on output.
        let quoted = vec![("It's".to_string(), "Model".to_string())];
        assert_eq!(
            rename_sheets_in_formula("='It''s'!A1", &quoted).as_deref(),
            Some("=Model!A1")
        );
        // One simultaneous mapping: a name swap must not double-rewrite.
        let swap = vec![
            ("A".to_string(), "B".to_string()),
            ("B".to_string(), "A".to_string()),
        ];
        assert_eq!(
            rename_sheets_in_formula("=A!C1=B!C1", &swap).as_deref(),
            Some("=B!C1=A!C1")
        );
        // Sheet-scoped names follow too; other workbooks' sheets and text
        // inside brackets never do.
        assert_eq!(
            rename_sheets_in_formula("Data!Local*2+[1]Data!A1+'[Book.xlsx]Data'!A1", &renames)
                .as_deref(),
            Some("'FY 2026'!Local*2+[1]Data!A1+'[Book.xlsx]Data'!A1")
        );
        assert_eq!(
            rename_sheets_in_formula("=SUM(Table1[[#This Row],[Data!x]])", &renames),
            None
        );
        // Both ends of a 3D span, quoted together when either needs it.
        assert_eq!(
            rename_sheets_in_formula("=SUM(Jan:Data!A1,Data:Mar!B2,'Jan:Data'!C3)", &renames)
                .as_deref(),
            Some("=SUM('Jan:FY 2026'!A1,'FY 2026:Mar'!B2,'Jan:FY 2026'!C3)")
        );
        let plain = vec![("Jan".to_string(), "Feb".to_string())];
        assert_eq!(
            rename_sheets_in_formula("=SUM(Jan:Mar!A1)+A1:Jan!B2", &plain).as_deref(),
            Some("=SUM(Feb:Mar!A1)+A1:Feb!B2")
        );
        // Excel compares names case-insensitively beyond ASCII.
        let accented = vec![("Résumé".to_string(), "CV".to_string())];
        assert_eq!(
            rename_sheets_in_formula("='RÉSUMÉ'!A1+résumé!B1", &accented).as_deref(),
            Some("=CV!A1+CV!B1")
        );
    }

    /// The Excel remap cases the structural shift must honor: insert
    /// above/below/inside a range, delete crossing its start or end, a
    /// delete strictly inside, and a whole-range delete (which clamps to
    /// the deletion point instead of Excel's #REF! so the spec string
    /// stays parseable).
    #[test]
    fn shift_a1_range_covers_the_excel_cases() {
        // Rows axis over $B$3:$B$5.
        let shift = |at, count, delete| shift_a1_range("$B$3:$B$5", at, count, true, delete);
        assert_eq!(
            shift(2, 2, false).as_deref(),
            Some("$B$5:$B$7"),
            "insert above"
        );
        assert_eq!(
            shift(4, 2, false).as_deref(),
            Some("$B$3:$B$7"),
            "insert inside grows"
        );
        assert_eq!(
            shift(6, 2, false).as_deref(),
            Some("$B$3:$B$5"),
            "insert below"
        );
        assert_eq!(
            shift(3, 1, false).as_deref(),
            Some("$B$4:$B$6"),
            "insert at start shifts"
        );
        assert_eq!(
            shift(2, 2, true).as_deref(),
            Some("$B$2:$B$3"),
            "delete crossing start"
        );
        assert_eq!(
            shift(5, 2, true).as_deref(),
            Some("$B$3:$B$4"),
            "delete crossing end"
        );
        assert_eq!(
            shift(4, 1, true).as_deref(),
            Some("$B$3:$B$4"),
            "delete inside shrinks"
        );
        assert_eq!(
            shift(2, 5, true).as_deref(),
            Some("$B$2"),
            "whole-range delete clamps"
        );
        assert_eq!(
            shift(6, 2, true).as_deref(),
            Some("$B$3:$B$5"),
            "delete below is a no-op"
        );

        // Columns axis over $B$2:$D$2.
        assert_eq!(
            shift_a1_range("$B$2:$D$2", 3, 1, false, false).as_deref(),
            Some("$B$2:$E$2"),
            "column insert inside grows"
        );
        assert_eq!(
            shift_a1_range("$B$2:$D$2", 2, 3, false, true).as_deref(),
            Some("$B$2"),
            "whole-column-range delete clamps"
        );

        // Single-cell ranges parse and remap too.
        assert_eq!(
            shift_a1_range("B4", 1, 1, true, false).as_deref(),
            Some("$B$5")
        );
        // Unparseable input is reported as None (caller leaves it alone).
        assert_eq!(shift_a1_range("not-a-range", 1, 1, true, false), None);
    }
}

#[cfg(test)]
mod migration_tests {
    use super::*;

    /// Old model files predate `cells.number_format`, the slice-2
    /// `cell_styles` columns, and `sheets.visibility`; opening one must add
    /// the columns instead of failing on SELECTs. `stream_model_for_export`
    /// SELECTs `visibility` on the hot export path, so a model imported
    /// before that column existed must still export.
    #[test]
    fn open_duckdb_adds_missing_columns_to_old_model_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old_model.duckdb");
        {
            let conn = DuckConnection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE cells (
                    id TEXT PRIMARY KEY, model_id TEXT NOT NULL, sheet_id TEXT NOT NULL,
                    sheet_name TEXT NOT NULL, row_index INTEGER NOT NULL,
                    column_index INTEGER NOT NULL, cell_ref TEXT NOT NULL,
                    display_value TEXT, value_json TEXT, formula TEXT,
                    source_id TEXT, assumption_id TEXT, updated_at TEXT NOT NULL
                );
                INSERT INTO cells VALUES ('c1', 'm', 's', 'Sheet1', 1, 1, 'A1',
                    '10%', '\"10%\"', NULL, NULL, NULL, 'now');
                CREATE TABLE cell_styles (
                    id TEXT PRIMARY KEY, model_id TEXT NOT NULL, sheet_id TEXT NOT NULL,
                    cell_ref TEXT NOT NULL, font_color TEXT, bold BOOLEAN,
                    fill_color TEXT, updated_at TEXT NOT NULL
                );
                INSERT INTO cell_styles VALUES ('st1', 'm', 's', 'A1',
                    '#0000FF', TRUE, NULL, 'now');
                CREATE TABLE sheets (
                    id TEXT PRIMARY KEY, model_id TEXT NOT NULL, sheet_index INTEGER NOT NULL,
                    name TEXT NOT NULL, start_row INTEGER NOT NULL,
                    start_column INTEGER NOT NULL, row_count INTEGER NOT NULL,
                    column_count INTEGER NOT NULL
                );
                INSERT INTO sheets VALUES ('s', 'm', 0, 'Sheet1', 1, 1, 1, 1);
                CREATE TABLE named_ranges (
                    id TEXT PRIMARY KEY, model_id TEXT NOT NULL, sheet_id TEXT NOT NULL,
                    name TEXT NOT NULL, range_ref TEXT NOT NULL, created_at TEXT NOT NULL
                );
                INSERT INTO named_ranges VALUES ('n', 'm', 's', 'Revenue', 'Sheet1!$A$1', 'now');",
            )
            .unwrap();
        }
        let conn = open_duckdb(path.to_str().unwrap()).unwrap();
        let conn = conn.lock();
        // A name from before named_ranges.hidden existed reads as visible.
        assert_eq!(
            list_named_ranges_from_conn(&conn, "m")
                .unwrap()
                .into_iter()
                .map(|range| (range.name, range.hidden))
                .collect::<Vec<_>>(),
            vec![("Revenue".to_string(), false)]
        );
        let format: Option<String> = conn
            .query_row(
                "SELECT number_format FROM cells WHERE id = 'c1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(format, None);
        let value_type: Option<String> = conn
            .query_row("SELECT value_type FROM cells WHERE id = 'c1'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(value_type, None, "old files have unknown scalar kinds");
        // The pre-slice-2 style row reads through the shared reader with
        // NULL border/alignment and its original aspects intact.
        let styles = cell_styles_for_sheet(&conn, "m", "s").unwrap();
        assert_eq!(
            styles,
            vec![(
                "A1".to_string(),
                SpreadsheetCellStyle {
                    font_color: Some("#0000FF".to_string()),
                    bold: Some(true),
                    ..Default::default()
                }
            )]
        );
        // The pre-visibility sheet row must READ as visible through the
        // same mapping the export path uses. Asserted through that mapping
        // rather than against a literal, because whether the migration
        // backfills 'visible' or leaves NULL is DuckDB's business — the
        // contract is that an old sheet is never accidentally hidden.
        let stored: Option<String> = conn
            .query_row("SELECT visibility FROM sheets WHERE id = 's'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            stored
                .as_deref()
                .map(SheetVisibility::from_storage_token)
                .unwrap_or_default(),
            SheetVisibility::Visible,
            "an old model file must export as visible, not hidden ({stored:?})"
        );
    }

    /// DuckDB 1.5.4 resets every stored value of a BOOLEAN column whose
    /// `ADD COLUMN IF NOT EXISTS ... DEFAULT` re-runs on an existing column,
    /// so such a column must go through DUCKDB_COLUMNS_ADDED_WHEN_MISSING.
    #[test]
    fn schema_reapplies_no_boolean_default_unconditionally() {
        for sql in DUCKDB_SCHEMA {
            let upper = sql.to_ascii_uppercase();
            assert!(
                !(upper.contains("ADD COLUMN")
                    && upper.contains("BOOLEAN")
                    && upper.contains("DEFAULT")),
                "move this statement to DUCKDB_COLUMNS_ADDED_WHEN_MISSING: {sql}"
            );
        }
    }
}

#[cfg(test)]
mod connection_registry_tests {
    use super::*;

    fn dummy_connection() -> SharedDuckConnection {
        Arc::new(DuckConnectionPair::new(DuckConnection::open_in_memory().unwrap()).unwrap())
    }

    #[test]
    fn duckdb_read_connection_is_independent_of_the_primary_lock() {
        let connection = dummy_connection();
        let _primary = connection.lock();
        let reader = connection.read_lock();
        let value: i64 = reader.query_row("SELECT 42", [], |row| row.get(0)).unwrap();
        assert_eq!(value, 42);
    }

    /// Eviction beyond the cap drops the oldest IDLE entries first; an
    /// entry pinned by an in-flight clone is never dropped.
    #[test]
    fn duckdb_registry_evicts_oldest_idle_beyond_cap() {
        let mut connections: Vec<(String, SharedDuckConnection)> = (0..5)
            .map(|index| (format!("path{index}"), dummy_connection()))
            .collect();
        let in_use = connections[0].1.clone(); // pin the oldest entry
        evict_idle_duckdb_connections(&mut connections, 3);
        let kept: Vec<&str> = connections.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(kept, vec!["path0", "path3", "path4"]);
        drop(in_use);

        // With nothing pinned, eviction trims oldest-first down to the cap.
        evict_idle_duckdb_connections(&mut connections, 1);
        let kept: Vec<&str> = connections.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(kept, vec!["path4"]);
    }

    /// A fully in-use registry stays over cap rather than dropping a live
    /// connection out from under an in-flight caller.
    #[test]
    fn duckdb_registry_never_drops_in_use_connections() {
        let mut connections: Vec<(String, SharedDuckConnection)> = (0..3)
            .map(|index| (format!("busy{index}"), dummy_connection()))
            .collect();
        let pins: Vec<SharedDuckConnection> = connections
            .iter()
            .map(|(_, connection)| connection.clone())
            .collect();
        evict_idle_duckdb_connections(&mut connections, 1);
        assert_eq!(connections.len(), 3);
        drop(pins);
    }

    /// An evicted path re-opens cleanly on the next touch: dropping the
    /// registry Arc closes the file once the last in-flight user releases
    /// it, and re-opening re-runs the idempotent schema and re-caches.
    #[test]
    fn evicted_duckdb_path_reopens_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("evict_reopen.duckdb");
        let path = path.to_str().unwrap();
        let first = open_duckdb(path).unwrap();
        first
            .lock()
            .execute_batch("CREATE TABLE evict_marker AS SELECT 42 AS answer;")
            .unwrap();
        // Evict this entry (drop the registry's Arc) while a user still
        // holds the connection...
        DUCKDB_CONNECTIONS
            .lock()
            .retain(|(cached, _)| cached != path);
        // ...then the last user releases it, closing the file.
        drop(first);
        let reopened = open_duckdb(path).unwrap();
        let answer: i64 = reopened
            .lock()
            .query_row("SELECT answer FROM evict_marker", [], |row| row.get(0))
            .unwrap();
        assert_eq!(answer, 42);
        // Leave no cache entry behind for this temp file.
        DUCKDB_CONNECTIONS
            .lock()
            .retain(|(cached, _)| cached != path);
    }
}

/// DuckDB functions that read the host filesystem, the network or stored
/// credentials. `open_duckdb` disables external access, which is what stops
/// them; naming them here gives the model a refusal it can act on.
const HOST_FUNCTIONS: &[&str] = &[
    "read_csv",
    "read_parquet",
    "read_json",
    "read_ndjson",
    "read_text",
    "read_blob",
    "read_xlsx",
    "sniff_csv",
    "glob",
    "parquet_scan",
    "iceberg_scan",
    "delta_scan",
    "postgres_scan",
    "sqlite_scan",
    "mysql_scan",
    "duckdb_secrets",
    "which_secret",
];

fn read_only_sql(sql: &str) -> Result<&str, Box<dyn std::error::Error + Send + Sync>> {
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return Err("SQL is required.".into());
    }
    let without_final_semicolon = trimmed.strip_suffix(';').unwrap_or(trimmed).trim();
    if without_final_semicolon.contains(';') {
        return Err("Only one read-only SQL statement is allowed.".into());
    }
    let lowered = without_final_semicolon.to_ascii_lowercase();
    // Whether the statement is a query at all is DuckDB's call, not a keyword
    // list's: see `require_query_expression`. Read-only is not the same as
    // confined, so a query that reaches outside the workbook is refused here.
    // Quotes are dropped because `"read_csv"(...)` is the same call.
    // `\w*` catches variants such as `read_csv_auto`.
    let host_call = Regex::new(&format!(r"\b({})\w*\s*\(", HOST_FUNCTIONS.join("|")))?;
    if let Some(blocked) = host_call.captures(&lowered.replace('"', "")) {
        return Err(format!(
            "Spreadsheet model queries may not read outside the workbook \
             ('{}' reads host files or credentials). Use the file tools instead, \
             which apply the file sandbox.",
            &blocked[1]
        )
        .into());
    }
    // `SELECT * FROM 'file.csv'` reads a path without naming a function.
    if lowered.contains("from '") || lowered.contains("from \"") {
        return Err("Spreadsheet model queries may not select directly from a file path.".into());
    }
    Ok(without_final_semicolon)
}

fn duck_value_to_json(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Boolean(value) => Value::Bool(value),
        ValueRef::TinyInt(value) => json!(value),
        ValueRef::SmallInt(value) => json!(value),
        ValueRef::Int(value) => json!(value),
        ValueRef::BigInt(value) => json!(value),
        ValueRef::HugeInt(value) => Value::String(value.to_string()),
        ValueRef::UTinyInt(value) => json!(value),
        ValueRef::USmallInt(value) => json!(value),
        ValueRef::UInt(value) => json!(value),
        ValueRef::UBigInt(value) => json!(value),
        ValueRef::Float(value) => json!(value),
        ValueRef::Double(value) => json!(value),
        ValueRef::Decimal(value) => Value::String(value.to_string()),
        ValueRef::Text(bytes) => Value::String(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => {
            Value::String(base64::engine::general_purpose::STANDARD.encode(bytes))
        }
        other => Value::String(format!("{other:?}")),
    }
}

fn clean_required(value: &str, field: &str) -> StorageResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} is required").into());
    }
    Ok(trimmed.to_string())
}

fn clean_title(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        "Untitled Spreadsheet Model".to_string()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn normalize_formula(formula: &str) -> String {
    let trimmed = formula.trim();
    if trimmed.starts_with('=') {
        trimmed.to_string()
    } else {
        format!("={trimmed}")
    }
}

fn value_to_display_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(value) => value.clone(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {

    /// `read_only_sql` accepted anything starting with `select` that lacked
    /// a handful of spaced keywords, so DuckDB's file-reading table
    /// functions passed straight through and returned host files. That
    /// bypassed the file sandbox entirely.
    #[test]
    fn read_only_sql_refuses_host_file_reads() {
        for sql in [
            "SELECT * FROM read_csv_auto('/Users/someone/.ssh/id_rsa')",
            "select * from read_text('/etc/passwd')",
            "SELECT * FROM read_blob('/etc/shadow')",
            "with x as (select * from read_parquet('/tmp/x.parquet')) select * from x",
            "SELECT * FROM glob('/Users/**')",
            "SELECT * FROM '/tmp/data.csv'",
        ] {
            assert!(
                super::read_only_sql(sql).is_err(),
                "must refuse host file access: {sql}"
            );
        }
    }

    #[test]
    fn read_only_sql_still_allows_ordinary_workbook_queries() {
        for sql in [
            "SELECT * FROM cells WHERE sheet_name = 'Sheet1'",
            "select count(*) from assertions",
            "WITH totals AS (SELECT * FROM cells) SELECT * FROM totals",
            "DESCRIBE cells",
            "SHOW TABLES",
        ] {
            assert!(
                super::read_only_sql(sql).is_ok(),
                "must allow a normal projection query: {sql}"
            );
        }
    }

    use super::*;
    use crate::storage::db::init_with_connection;
    use rusqlite::Connection;
    use tempfile::tempdir;

    /// The transaction refuses writes by itself, without the parser check in
    /// front of it, and a refusal leaves the connection usable.
    #[test]
    fn the_read_only_transaction_refuses_writes_on_its_own() {
        let dir = tempdir().unwrap();
        let shared = open_duckdb(dir.path().join("projection.duckdb").to_str().unwrap()).unwrap();
        let conn = shared.read_lock();
        let copied = dir.path().join("copied.csv");
        for sql in [
            "DELETE FROM cells".to_string(),
            "CREATE TABLE stolen AS SELECT 1".into(),
            // COPY TO is a read to the transaction; the external-access lock
            // is what stops it.
            format!("COPY cells TO '{}'", copied.display()),
        ] {
            let refused = in_read_only_transaction(&conn, || Ok(conn.execute_batch(&sql)?));
            assert!(refused.is_err(), "must refuse: {sql}");
        }
        assert!(!copied.exists());
        in_read_only_transaction(&conn, || Ok(conn.execute_batch("SELECT * FROM cells")?)).unwrap();
    }

    #[test]
    fn source_file_hash_matches_stored_sha256_for_empty_and_multichunk_files() {
        use sha2::{Digest, Sha256};

        let dir = tempdir().unwrap();
        let path = dir.path().join("source.xlsx");
        assert_eq!(source_file_hash(&path), None);
        assert_eq!(source_file_hash(dir.path()), None);
        let bytes: Vec<u8> = (0..200_000).map(|i| (i % 251) as u8).collect();
        for data in [&bytes[..0], &bytes[..]] {
            fs::write(&path, data).unwrap();
            assert_eq!(
                source_file_hash(&path),
                Some(format!("{:x}", Sha256::digest(data)))
            );
        }
    }

    #[test]
    fn cell_upserts_preserve_existing_rows_and_insert_missing_ids() {
        let dir = tempdir().unwrap();
        let connection =
            open_duckdb(dir.path().join("projection.duckdb").to_str().unwrap()).unwrap();
        let conn = connection.lock();
        let cell = |row: i32, value: i32| -> SpreadsheetPostCell {
            serde_json::from_value(json!({
                "sheetId": "s", "sheetName": "Data", "cellRef": format!("A{row}"),
                "row": row, "column": 1, "displayValue": value.to_string(),
                "valueJson": value, "valueType": "n"
            }))
            .unwrap()
        };
        apply_upserted_cells(&conn, "m", &[cell(1, 10)], "first").unwrap();
        conn.execute(
            "UPDATE cells SET source_id = 'source' WHERE id = 'm_s_A1'",
            [],
        )
        .unwrap();
        // A replay may supply an existing id more than once. Both matches
        // must still leave room for the genuinely new row in this batch.
        let batch = [cell(1, 11), cell(1, 11), cell(2, 20)];
        for upserts in [&batch[..], &batch[1..]] {
            apply_upserted_cells(&conn, "m", upserts, "mixed").unwrap();
            let rows: String = conn
                .query_row(
                    "SELECT string_agg(id || '=' || display_value || '/' || coalesce(source_id, ''), ',' ORDER BY id)
                     FROM cells",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(rows, "m_s_A1=11/source,m_s_A2=20/");
        }
    }

    #[test]
    fn derived_cleanup_preserves_unrelated_coordinates_kinds_and_transaction_state() {
        let dir = tempdir().unwrap();
        let connection =
            open_duckdb(dir.path().join("projection.duckdb").to_str().unwrap()).unwrap();
        let conn = connection.lock();
        for (id, model, sheet, cell) in [
            ("target_a", "m", "s", "A1"),
            ("target_b", "m", "s", "B1"),
            ("other_cell", "m", "s", "A2"),
            ("other_sheet", "m", "t", "A1"),
            ("other_model", "n", "s", "A1"),
        ] {
            conn.execute("INSERT INTO dependencies (id,model_id,sheet_id,cell_ref,depends_on_sheet_id,depends_on_cell_ref,dependency_kind,updated_at) VALUES (?1,?2,?3,?4,'s','Z1','formula','synthetic')", duck_params![id,model,sheet,cell]).unwrap();
            conn.execute("INSERT INTO diagnostics VALUES (?1,?2,?3,?4,'formula_error','error','synthetic','synthetic')", duck_params![id,model,sheet,cell]).unwrap();
        }
        for (id, kind) in [
            ("keep_check", "check_structure"),
            ("keep_assertion", "assertion_pass"),
        ] {
            conn.execute("INSERT INTO diagnostics VALUES (?1,'m','s','A1',?2,'info','synthetic','synthetic')", duck_params![id,kind]).unwrap();
        }
        let post = SpreadsheetBatchPostState {
            upserts: vec![serde_json::from_value(json!({"sheetId":"s","sheetName":"Data","cellRef":"B1","row":1,"column":2,"displayValue":"7"})).unwrap()],
            removed: vec![SpreadsheetPostCellRef { sheet_id:"s".into(),cell_ref:"A1".into() }; 2],
            ..Default::default()
        };
        {
            let tx = conn.unchecked_transaction().unwrap();
            apply_derived_projection(&tx, "m", &post, "synthetic").unwrap();
            tx.rollback().unwrap();
        }
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM diagnostics", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 7, "rollback retains the complete pre-state");
        {
            let tx = conn.unchecked_transaction().unwrap();
            apply_derived_projection(&tx, "m", &post, "synthetic").unwrap();
            tx.commit().unwrap();
        }
        let ids = |table: &str| -> Vec<String> {
            conn.prepare(&format!("SELECT id FROM {table} ORDER BY id"))
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        assert_eq!(
            ids("dependencies"),
            ["other_cell", "other_model", "other_sheet"]
        );
        assert_eq!(
            ids("diagnostics"),
            [
                "keep_assertion",
                "keep_check",
                "other_cell",
                "other_model",
                "other_sheet"
            ]
        );
        conn.execute("INSERT INTO diagnostics VALUES ('fresh','m','s','A1','formula_error','error','synthetic','synthetic')",[]).unwrap();
        apply_derived_projection(
            &conn,
            "m",
            &SpreadsheetBatchPostState::default(),
            "synthetic",
        )
        .unwrap();
        assert!(
            ids("diagnostics").contains(&"fresh".into()),
            "an empty delta must not reuse the previous staging keys"
        );
        let next = SpreadsheetBatchPostState {
            removed: vec![SpreadsheetPostCellRef {
                sheet_id: "s".into(),
                cell_ref: "B1".into(),
            }],
            ..Default::default()
        };
        apply_derived_projection(&conn, "m", &next, "synthetic").unwrap();
        assert!(
            ids("diagnostics").contains(&"fresh".into()),
            "a later batch must replace staging keys"
        );
        apply_derived_projection(
            &conn,
            "m",
            &SpreadsheetBatchPostState {
                rebuild_derived_projection: true,
                ..Default::default()
            },
            "synthetic",
        )
        .unwrap();
        assert_eq!(
            ids("diagnostics"),
            ["keep_assertion", "keep_check", "other_model"]
        );
    }

    #[test]
    fn derived_cleanup_crosses_vector_boundaries_without_losing_untouched_rows() {
        let dir = tempdir().unwrap();
        let connection =
            open_duckdb(dir.path().join("projection.duckdb").to_str().unwrap()).unwrap();
        let conn = connection.lock();
        conn.execute_batch("INSERT INTO dependencies (id,model_id,sheet_id,cell_ref,depends_on_sheet_id,depends_on_cell_ref,dependency_kind,updated_at)
            SELECT 'd' || i,'m','s','A' || i,'s','Z1','formula','synthetic' FROM range(5000) t(i);
            INSERT INTO diagnostics SELECT 'e' || i,'m','s','A' || i,'formula_error','error','synthetic','synthetic' FROM range(5000) t(i);
            INSERT INTO diagnostics VALUES ('keep','m','s','A1','check_structure','info','synthetic','synthetic');").unwrap();
        let post = SpreadsheetBatchPostState {
            removed: (0..5000)
                .filter(|i| i % 2 == 1)
                .map(|i| SpreadsheetPostCellRef {
                    sheet_id: "s".into(),
                    cell_ref: format!("A{i}"),
                })
                .collect(),
            ..Default::default()
        };
        let tx = conn.unchecked_transaction().unwrap();
        apply_derived_projection(&tx, "m", &post, "synthetic").unwrap();
        tx.commit().unwrap();
        for table in ["dependencies", "diagnostics"] {
            let (count, odd):(i64,i64)=conn.query_row(&format!("SELECT COUNT(*),SUM(TRY_CAST(SUBSTR(cell_ref,2) AS BIGINT)%2) FROM {table} WHERE {}",if table=="diagnostics" {"diagnostic_kind = 'formula_error'"} else {"TRUE"}),[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
            assert_eq!(
                (count, odd),
                (2500, 0),
                "every even row must survive and every odd row must be removed: {table}"
            );
        }
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM diagnostics WHERE id = 'keep'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
    }

    /// Retain the removed algorithm ONLY as an opt-in benchmark reference.
    /// Both paths see empty derived tables, as in the observed constant-sheet
    /// bottleneck; correctness is checked separately against explicit rows.
    #[test]
    #[ignore = "manual old/new cleanup scaling benchmark; no provider or user data"]
    fn derived_cleanup_scaling_comparison() {
        let dir = tempfile::Builder::new()
            .prefix("glasswork-derived-performance-")
            .tempdir()
            .unwrap();
        let connection =
            open_duckdb(dir.path().join("projection.duckdb").to_str().unwrap()).unwrap();
        let conn = connection.lock();
        let mut measurements = Vec::new();
        for size in [1_000, 20_000, 50_000] {
            let keys = (1..=size)
                .map(|row| SpreadsheetPostCellRef {
                    sheet_id: "s".into(),
                    cell_ref: format!("A{row}"),
                })
                .collect::<Vec<_>>();
            let started = std::time::Instant::now();
            {
                let tx = conn.unchecked_transaction().unwrap();
                let mut dependencies = tx.prepare_cached("DELETE FROM dependencies WHERE model_id = ?1 AND sheet_id = ?2 AND cell_ref = ?3").unwrap();
                let mut diagnostics = tx.prepare_cached("DELETE FROM diagnostics WHERE model_id = ?1 AND sheet_id = ?2 AND cell_ref = ?3 AND diagnostic_kind = 'formula_error'").unwrap();
                for key in &keys {
                    dependencies
                        .execute(duck_params![
                            "m",
                            key.sheet_id.as_str(),
                            key.cell_ref.as_str()
                        ])
                        .unwrap();
                    diagnostics
                        .execute(duck_params![
                            "m",
                            key.sheet_id.as_str(),
                            key.cell_ref.as_str()
                        ])
                        .unwrap();
                }
                drop(dependencies);
                drop(diagnostics);
                tx.commit().unwrap();
            }
            let before = started.elapsed();
            let post = SpreadsheetBatchPostState {
                removed: keys,
                ..Default::default()
            };
            let started = std::time::Instant::now();
            {
                let tx = conn.unchecked_transaction().unwrap();
                apply_derived_projection(&tx, "m", &post, "synthetic").unwrap();
                tx.commit().unwrap();
            }
            let after = started.elapsed();
            measurements.push(json!({"cells":size,"legacySqlExecutions":size*2,"beforeMs":before.as_secs_f64()*1000.0,"afterMs":after.as_secs_f64()*1000.0}));
            eprintln!("[cleanup scaling] cells={size} before={before:?} after={after:?}");
        }
        if std::env::var_os("GW_RELIABILITY_KEEP").is_some() {
            std::fs::write(
                dir.path().join("measurements.json"),
                serde_json::to_vec_pretty(&measurements).unwrap(),
            )
            .unwrap();
            println!("DERIVED_PERFORMANCE_EVIDENCE {}", dir.path().display());
            let _ = dir.keep();
        }
    }

    fn colliding_source_inputs() -> Vec<SpreadsheetModelSourceInput> {
        let source = |source_id: Option<&str>, title: &str| SpreadsheetModelSourceInput {
            source_id: source_id.map(str::to_string),
            title: title.to_string(),
            uri: Some(format!("https://example.com/{title}")),
            source_type: Some(format!("type-{title}")),
            anchor: None,
            excerpt: Some(format!("excerpt-{title}")),
            retrieved_at: Some(format!("2026-10-{:02}T00:00:00Z", title.len())),
        };
        let common = "x".repeat(80);
        vec![
            source(Some("a.b"), "sanitized"),
            source(None, "missing"),
            source(Some("ab"), "legacy-ab"),
            source(Some("ab_2"), "legacy-ab-2"),
            source(Some("source_2"), "legacy-source-2"),
            source(Some(""), "empty"),
            source(Some("..."), "punctuation"),
            source(Some("source_6"), "legacy-source-6"),
            source(Some("source_7"), "legacy-source-7"),
            source(Some(&format!("{common}a")), "long-a"),
            source(Some(&format!("{common}b")), "long-b"),
        ]
    }

    #[test]
    fn source_ids_disambiguate_without_stealing_legacy_candidates() {
        let model_id = "model";
        let common = "x".repeat(80);
        assert_eq!(
            source_model_ids(model_id, &colliding_source_inputs()),
            vec![
                "model_ab_3".to_string(),
                "model_source_2_2".to_string(),
                "model_ab".to_string(),
                "model_ab_2".to_string(),
                "model_source_2".to_string(),
                "model_source_6_2".to_string(),
                "model_source_7_2".to_string(),
                "model_source_6".to_string(),
                "model_source_7".to_string(),
                format!("model_{common}"),
                format!("model_{common}_2"),
            ]
        );
    }

    #[test]
    fn both_import_constructors_store_identical_distinct_source_metadata() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let sources = colliding_source_inputs();
        let regular = create_model(
            &dir.path().join("regular"),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Regular source import".into(),
                source_path: None,
                format: "xlsx".into(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Model".into(),
                    rows: vec![vec!["1".into()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: sources.clone(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        let streamed = create_model_streaming(
            &dir.path().join("streamed"),
            SpreadsheetModelStreamInput {
                project_id: None,
                session_id: None,
                title: "Streamed source import".into(),
                source_path: None,
                format: "xlsx".into(),
                sheets: vec![SpreadsheetModelStreamSheet {
                    name: "Model".into(),
                    start_row: 1,
                    start_column: 1,
                }],
                sources: sources.clone(),
                imported_metadata: BTreeMap::new(),
            },
            &SpreadsheetOperationContext::default(),
            |_sink| Ok(()),
        )
        .unwrap();

        for model_id in [&regular.model_id, &streamed.model_id] {
            let expected_ids = source_model_ids(model_id, &sources);
            let duck = query_model(
                model_id,
                "SELECT id, title, uri, source_type, excerpt, retrieved_at FROM sources ORDER BY id",
                100,
            )
            .unwrap()
            .rows;
            let sqlite = db::with_db(|conn| {
                let mut statement = conn.prepare(
                    "SELECT id, title, uri, source_type, excerpt, retrieved_at
                     FROM spreadsheet_sources WHERE model_id = ?1 ORDER BY id",
                )?;
                let rows = statement
                    .query_map(params![model_id], |row| {
                        Ok(vec![
                            json!(row.get::<_, String>(0)?),
                            json!(row.get::<_, String>(1)?),
                            json!(row.get::<_, Option<String>>(2)?),
                            json!(row.get::<_, Option<String>>(3)?),
                            json!(row.get::<_, Option<String>>(4)?),
                            json!(row.get::<_, Option<String>>(5)?),
                        ])
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .unwrap();
            assert_eq!(duck, sqlite, "SQLite and DuckDB source rows diverged");
            assert_eq!(duck.len(), sources.len());
            assert_eq!(
                duck.iter()
                    .map(|row| row[0].as_str().unwrap().to_string())
                    .collect::<HashSet<_>>(),
                expected_ids.into_iter().collect::<HashSet<_>>()
            );
            for source in &sources {
                assert!(duck.iter().any(|row| {
                    row[1] == json!(source.title)
                        && row[2] == json!(source.uri)
                        && row[3] == json!(source.source_type)
                        && row[4] == json!(source.excerpt)
                        && row[5] == json!(source.retrieved_at)
                }));
            }
        }
    }

    #[test]
    fn cell_value_type_replays_and_old_poststates_remain_compatible() {
        let mut cell: SpreadsheetPostCell = serde_json::from_value(json!({
            "sheetId": "sheet", "sheetName": "Kinds", "cellRef": "A1",
            "row": 1, "column": 1, "displayValue": "#VALUE!",
            "valueJson": "#VALUE!", "calculatedValueJson": "#VALUE!",
            "formula": "=\"#VALUE!\""
        }))
        .unwrap();
        assert_eq!(cell.value_type, None);
        assert!(serde_json::to_value(&cell)
            .unwrap()
            .get("valueType")
            .is_none());
        let dir = tempdir().unwrap();
        let conn = open_duckdb(dir.path().join("value-kinds.duckdb").to_str().unwrap()).unwrap();
        let conn = conn.lock();
        for (sequence, kind) in [(1, "s"), (2, "e"), (3, "s")] {
            cell.value_type = Some(kind.to_string());
            let post = SpreadsheetBatchPostState {
                upserts: vec![cell.clone()],
                ..Default::default()
            };
            apply_post_state_in_tx(&conn, "model", &post, "now", sequence).unwrap();
            let actual: String = conn
                .query_row(
                    "SELECT value_type FROM cells WHERE cell_ref = 'A1'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(actual, kind);
        }
    }

    #[test]
    fn batch_projection_replaces_and_removes_formulas_with_legacy_ids_on_replay() {
        let dir = tempdir().unwrap();
        let conn = open_duckdb(dir.path().join("formula-delta.duckdb").to_str().unwrap()).unwrap();
        let conn = conn.lock();
        let cell = |sheet: &str, reference: &str, value: Value, formula: Option<&str>| {
            SpreadsheetPostCell {
                sheet_id: sheet.into(),
                sheet_name: sheet.into(),
                cell_ref: reference.into(),
                row: 1,
                column: i64::from(reference.as_bytes()[0] - b'A' + 1),
                display_value: value_to_display_string(&value),
                value_json: Some(value.clone()),
                value_type: None,
                formula: formula.map(str::to_string),
                number_format: None,
                calculated_value_json: Some(value),
            }
        };
        let initial = SpreadsheetBatchPostState {
            upserts: vec![
                cell("sheet", "A1", json!(1), Some("=1")),
                cell("sheet", "B1", json!(2), None),
                cell("sheet", "C1", json!(3), Some("=3")),
                cell("sheet", "D1", json!(4), Some("=4")),
                cell("sheet", "E1", json!(5), Some("=5")),
                cell("sheet", "F1", json!("#REF!"), Some("=#REF!")),
                cell("other-sheet", "A1", json!(11), Some("=11")),
            ],
            ..Default::default()
        };
        apply_post_state_in_tx(&conn, "model", &initial, "before", 1).unwrap();
        apply_post_state_in_tx(
            &conn,
            "other-model",
            &SpreadsheetBatchPostState {
                upserts: vec![cell("sheet", "A1", json!(12), Some("=12"))],
                ..Default::default()
            },
            "before",
            1,
        )
        .unwrap();
        // The schema permits arbitrary and duplicate coordinate ids. Both
        // legacy rows must disappear, without touching either scoped decoy.
        conn.execute(
            "UPDATE formulas SET id = 'legacy-A1'
             WHERE model_id = 'model' AND sheet_id = 'sheet' AND cell_ref = 'A1'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO formulas SELECT 'legacy-A1-duplicate', model_id, sheet_id,
                    cell_ref, formula, normalized_formula, updated_at
             FROM formulas WHERE id = 'legacy-A1'",
            [],
        )
        .unwrap();
        let post = SpreadsheetBatchPostState {
            upserts: vec![
                cell("sheet", "A1", json!(0), Some("  ")),
                cell("sheet", "B1", json!(9), Some("=9")),
                cell("sheet", "C1", json!(7), Some("=7")),
            ],
            removed: vec![SpreadsheetPostCellRef {
                sheet_id: "sheet".into(),
                cell_ref: "E1".into(),
            }],
            ..Default::default()
        };
        // The identical delta is applied by live commit and ledger replay.
        for sequence in [2, 3] {
            apply_post_state_in_tx(&conn, "model", &post, "after", sequence).unwrap();
            let mut statement = conn
                .prepare("SELECT model_id, sheet_id, cell_ref, formula FROM formulas ORDER BY model_id, sheet_id, cell_ref")
                .unwrap();
            let actual = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(
                actual,
                vec![
                    (
                        "model".into(),
                        "other-sheet".into(),
                        "A1".into(),
                        "=11".into()
                    ),
                    ("model".into(), "sheet".into(), "B1".into(), "=9".into()),
                    ("model".into(), "sheet".into(), "C1".into(), "=7".into()),
                    ("model".into(), "sheet".into(), "D1".into(), "=4".into()),
                    ("model".into(), "sheet".into(), "F1".into(), "=#REF!".into()),
                    (
                        "other-model".into(),
                        "sheet".into(),
                        "A1".into(),
                        "=12".into()
                    ),
                ]
            );
            let (value, formula): (String, Option<String>) = conn.query_row(
                "SELECT value_json, formula FROM cells WHERE model_id = 'model' AND sheet_id = 'sheet' AND cell_ref = 'A1'",
                [], |row| Ok((row.get(0)?, row.get(1)?)),
            ).unwrap();
            assert_eq!((value.as_str(), formula), ("0", None));
            let error_cache: String = conn.query_row(
                "SELECT calculated_value_json FROM cell_values WHERE model_id = 'model' AND sheet_id = 'sheet' AND cell_ref = 'F1'",
                [], |row| row.get(0),
            ).unwrap();
            assert_eq!(error_cache, "\"#REF!\"");
        }
    }

    #[test]
    fn mixed_legacy_formula_cache_types_survive_export_and_replay() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let source = dir.path().join("mixed-caches.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        workbook
            .add_worksheet()
            .set_name("Model")
            .unwrap()
            .write_string(0, 0, "seed")
            .unwrap();
        workbook.save(&source).unwrap();
        // Unknown functions preserve their supplied caches instead of a
        // recalculation masking the import/export type distinction. B1's
        // legacy input below intentionally differs from this source cache.
        let worksheet = r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><f>_MATCH(1)</f><v>2</v></c><c r="B1"><f>_ORIGINAL(2)</f><v>4</v></c><c r="C1" t="str"><f>_MATCH_TEXT()</f><v>00123</v></c><c r="D1" t="str"><f>_MATCH_EMPTY()</f><v/></c></row></sheetData></worksheet>"#;
        crate::ooxml::rewrite_zip_with_replacements(
            &source,
            &source,
            BTreeMap::from([(
                "xl/worksheets/sheet1.xml".into(),
                worksheet.as_bytes().to_vec(),
            )]),
        )
        .unwrap();
        let mut input = SpreadsheetModelCreateInput {
            project_id: None,
            session_id: None,
            title: "Mixed legacy caches".into(),
            source_path: Some(source.to_string_lossy().into_owned()),
            format: "xlsx".into(),
            sheets: vec![SpreadsheetModelSheetInput {
                name: "Model".into(),
                rows: vec![vec!["2".into(), "8".into(), "00123".into(), "".into()]],
                formulas: BTreeMap::from([
                    ("A1".into(), "=_MATCH(1)".into()),
                    ("B1".into(), "=_CHANGED(2)".into()),
                    ("C1".into(), "=_MATCH_TEXT()".into()),
                    ("D1".into(), "=_MATCH_EMPTY()".into()),
                ]),
                number_formats: BTreeMap::new(),
                start_row: Some(1),
                start_column: Some(1),
            }],
            sources: Vec::new(),
            imported_metadata: BTreeMap::new(),
        };
        // The compatibility caller captures typed caches before creation.
        crate::spreadsheet::capture_legacy_formula_caches(
            &mut input,
            &crate::spreadsheet::operation::SpreadsheetOperationContext::default(),
        )
        .unwrap();
        let created = create_model(&dir.path().join("models"), input).unwrap();
        let assert_projection = || {
            let mut cells = BTreeMap::new();
            stream_model_for_export(&created.model_id, |event| {
                if let SpreadsheetModelExportEvent::Cell(cell) = event {
                    cells.insert(cell.column, (cell.display_value, cell.value_json));
                }
                Ok(())
            })
            .unwrap();
            // Export events use zero-based writer coordinates.
            assert_eq!(cells[&0].1, Some(json!(2)));
            assert_eq!(cells[&1], ("8".into(), None));
            assert_eq!(cells[&2].1, Some(json!("00123")));
            assert_eq!(cells[&3].1, Some(json!("")));
        };
        assert_projection();
        // A legitimate layout edit uses package surgery rather than the
        // zero-edit verbatim-copy path and leaves formula inputs untouched.
        crate::spreadsheet::apply_operations(
            &created.model_id,
            "user",
            vec![SpreadsheetModelOperation::SetColumnWidth {
                sheet_name: "Model".into(),
                col: 1,
                width: 120.0,
            }],
        )
        .unwrap();
        for replay in [false, true] {
            if replay {
                crate::spreadsheet::evict_session(&created.model_id);
                restore_model_from_events(&created.model_id, None).unwrap();
            }
            assert_projection();
            let output = dir.path().join(format!("export-{replay}.xlsx"));
            crate::spreadsheet::export_model_xlsx(&created.model_id, None, &output, false).unwrap();
            let context = crate::spreadsheet::operation::SpreadsheetOperationContext::default();
            let plan = crate::spreadsheet::plan_xlsx_stream(&output, &context).unwrap();
            let mut caches = BTreeMap::new();
            crate::spreadsheet::stream_xlsx_cells(&output, &plan, &context, &mut |cell| {
                if cell.formula.is_some() {
                    caches.insert(cell.column, cell.value_json);
                }
                Ok(())
            })
            .unwrap();
            // Reopened OOXML cells use one-based worksheet coordinates.
            assert_eq!(caches[&1], Some(json!(2)));
            assert_eq!(
                caches[&2],
                Some(json!(8)),
                "unmatched display stays numeric"
            );
            assert_eq!(caches[&3], Some(json!("00123")), "typed text stays text");
            assert_eq!(caches[&4], Some(json!("")), "typed empty cache survives");
        }
        crate::spreadsheet::evict_session(&created.model_id);
    }

    #[test]
    fn live_cell_reads_distinguish_sparse_blanks_from_missing_references() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Blank provenance".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: ["Client Positions", "Other"]
                    .into_iter()
                    .map(|name| SpreadsheetModelSheetInput {
                        name: name.to_string(),
                        rows: vec![
                            vec![
                                "Client".to_string(),
                                "ASSET_A".to_string(),
                                "ASSET_B".to_string(),
                            ],
                            vec!["Example".to_string(), String::new(), "-2".to_string()],
                        ],
                        formulas: BTreeMap::new(),
                        number_formats: BTreeMap::new(),
                        start_row: Some(2),
                        start_column: Some(3),
                    })
                    .collect(),
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        let refs = ["$d$3", "E3", "B3", "D4", "A0"]
            .into_iter()
            .map(|cell| (Some("Client Positions".to_string()), cell.to_string()))
            .chain([
                (Some("Missing sheet".to_string()), "D3".to_string()),
                (None, "D3".to_string()),
            ])
            .collect::<Vec<_>>();
        let cells = read_live_cells(&created.model_id, &refs).unwrap();
        assert_eq!(
            cells.len(),
            2,
            "invalid, out-of-extent and ambiguous refs stay absent"
        );
        assert_eq!(cells[0].sheet_name, "Client Positions");
        assert_eq!(cells[0].cell_ref, "D3");
        assert_eq!(cells[0].display_value.as_deref(), Some(""));
        assert!(
            cells[0].calculated_value_json.is_none(),
            "blank is not zero"
        );
        assert!(cells[0].formula.is_none());
        assert_eq!(cells[1].cell_ref, "E3");
        assert_eq!(cells[1].display_value.as_deref(), Some("-2"));

        crate::spreadsheet::apply_operations(
            &created.model_id,
            "test",
            vec![SpreadsheetModelOperation::DeleteSheet {
                name: "Client Positions".to_string(),
            }],
        )
        .unwrap();
        assert!(
            read_live_cells(
                &created.model_id,
                &[(Some("Client Positions".to_string()), "D3".to_string())],
            )
            .unwrap()
            .is_empty(),
            "deleted sheets must not leave live blank anchors"
        );
    }

    #[test]
    fn model_import_projects_and_queries_cells() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Unit model".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![
                        vec!["Metric".to_string(), "FY27E".to_string()],
                        vec!["Revenue".to_string(), "100".to_string()],
                        vec!["Revenue growth".to_string(), "10%".to_string()],
                        vec!["Next revenue".to_string(), String::new()],
                    ],
                    formulas: BTreeMap::from([("B4".to_string(), "=B2*(1+B3)".to_string())]),
                    number_formats: BTreeMap::from([("B3".to_string(), "0.0%".to_string())]),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();

        let projection = project_model(&created.model_id, Some(100)).unwrap();
        assert_eq!(model_populated_cell_count(&created.model_id).unwrap(), 8);
        assert_eq!(projection.sheets[0].rows[1][0], "Revenue");
        assert_eq!(
            projection.sheets[0].formulas.get("B4"),
            Some(&"=B2*(1+B3)".to_string())
        );

        let result = query_model(
            &created.model_id,
            "SELECT cell_ref, formula FROM cells WHERE formula IS NOT NULL",
            10,
        )
        .unwrap();
        assert_eq!(result.row_count, 1);
        assert_eq!(result.rows[0][0], Value::String("B4".to_string()));
        let formatted = query_model(
            &created.model_id,
            "SELECT number_format FROM cells WHERE cell_ref = 'B3'",
            1,
        )
        .unwrap();
        assert_eq!(formatted.rows[0][0], Value::String("0.0%".to_string()));
    }

    /// The import event replays on every cold open and restore, so the
    /// retained warning list is capped — and a capped list must SAY it is
    /// capped. A silently shortened list that read as complete would be
    /// the same lie the typed warnings exist to prevent.
    #[test]
    fn import_warnings_are_capped_with_a_named_overflow() {
        let warnings: Vec<SpreadsheetImportWarning> = (0..IMPORT_WARNINGS_MAX + 7)
            .map(|index| SpreadsheetImportWarning::UnsupportedNativeChart {
                sheet: "Data".to_string(),
                chart_part: format!("xl/charts/chart{index}.xml"),
            })
            .collect();

        let mut metadata = BTreeMap::new();
        store_import_warnings(&mut metadata, &warnings).unwrap();
        let stored = import_warnings_from_metadata(&metadata);
        assert_eq!(stored.len(), IMPORT_WARNINGS_MAX + 1);
        assert_eq!(
            stored.last(),
            Some(&SpreadsheetImportWarning::AdditionalWarningsOmitted { omitted: 7 })
        );

        // Exactly at the cap drops nothing, so it must claim nothing.
        let mut metadata = BTreeMap::new();
        store_import_warnings(&mut metadata, &warnings[..IMPORT_WARNINGS_MAX]).unwrap();
        let stored = import_warnings_from_metadata(&metadata);
        assert_eq!(stored.len(), IMPORT_WARNINGS_MAX);
        assert!(
            !stored.iter().any(|warning| matches!(
                warning,
                SpreadsheetImportWarning::AdditionalWarningsOmitted { .. }
            )),
            "an uncapped list must not claim an overflow"
        );

        // No warnings stores no key: absence means "no fidelity loss".
        let mut metadata = BTreeMap::new();
        store_import_warnings(&mut metadata, &[]).unwrap();
        assert!(!metadata.contains_key(IMPORT_WARNINGS_METADATA_KEY));
        assert!(import_warnings_from_metadata(&metadata).is_empty());
    }

    #[test]
    fn model_import_warnings_distinguishes_bounded_legacy_and_corrupt_metadata() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let warnings: Vec<SpreadsheetImportWarning> = (0..IMPORT_WARNINGS_MAX + 3)
            .map(|index| SpreadsheetImportWarning::UnsupportedNativeChart {
                sheet: "Data".to_string(),
                chart_part: format!("xl/charts/chart{index}.xml"),
            })
            .collect();
        let mut metadata = BTreeMap::new();
        store_import_warnings(&mut metadata, &warnings).unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Warning projection".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Data".to_string(),
                    rows: vec![vec!["1".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: metadata,
            },
        )
        .unwrap();
        let expected = warnings[..IMPORT_WARNINGS_MAX]
            .iter()
            .cloned()
            .chain(std::iter::once(
                SpreadsheetImportWarning::AdditionalWarningsOmitted { omitted: 3 },
            ))
            .collect::<Vec<_>>();
        assert_eq!(model_import_warnings(&created.model_id).unwrap(), expected);

        let path = format!("$.importedMetadata.\"{IMPORT_WARNINGS_METADATA_KEY}\"");
        db::with_db(|conn| {
            conn.execute(
                "UPDATE spreadsheet_model_events
                 SET payload_json = json_set(payload_json, ?2, ?3)
                 WHERE model_id = ?1 AND event_type = 'spreadsheet_model.imported'",
                params![created.model_id, path, "not a warning list"],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(model_import_warnings(&created.model_id).is_err());

        db::with_db(|conn| {
            conn.execute(
                "UPDATE spreadsheet_model_events
                 SET payload_json = json_remove(payload_json, ?2)
                 WHERE model_id = ?1 AND event_type = 'spreadsheet_model.imported'",
                params![created.model_id, path],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(model_import_warnings(&created.model_id).unwrap().is_empty());
        delete_model(&created.model_id).unwrap();
    }

    #[test]
    fn change_inspector_cell_preview_matches_the_display_limit() {
        let view = include_str!("../../../src/lib/spreadsheetChangeInspection.ts");
        assert!(view.contains(&format!(
            "const DISPLAYED_CELL_CHANGE_LIMIT = {INSPECTOR_CELL_PREVIEW_LIMIT};"
        )));
    }

    #[test]
    fn cold_open_repairs_a_sheet_batch_appended_before_projection_commit() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Interrupted sheet delete".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![
                    SpreadsheetModelSheetInput {
                        name: "Calc".to_string(),
                        rows: vec![vec![], vec!["0".to_string()]],
                        formulas: BTreeMap::from([("A2".to_string(), "=Sheet1!B3".to_string())]),
                        number_formats: BTreeMap::new(),
                        start_row: Some(1),
                        start_column: Some(1),
                    },
                    SpreadsheetModelSheetInput {
                        name: "Sheet1".to_string(),
                        rows: Vec::new(),
                        formulas: BTreeMap::new(),
                        number_formats: BTreeMap::new(),
                        start_row: Some(1),
                        start_column: Some(1),
                    },
                ],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        let calc_id = format!("{}_sheet_1", created.model_id);
        let payload = SpreadsheetBatchEventPayload {
            operations: vec![SpreadsheetModelOperation::DeleteSheet {
                name: "Sheet1".to_string(),
            }],
            materializations: Vec::new(),
            inverse_operations: Vec::new(),
            inverse_group_sizes: Vec::new(),
            undo_of_sequence: None,
            redo_of_sequence: None,
            post: SpreadsheetBatchPostState {
                sheets: vec![SpreadsheetPostSheet {
                    id: calc_id.clone(),
                    name: "Calc".to_string(),
                    sheet_index: 1,
                    start_row: 1,
                    start_column: 1,
                    row_count: 2,
                    column_count: 1,
                }],
                upserts: vec![SpreadsheetPostCell {
                    sheet_id: calc_id,
                    sheet_name: "Calc".to_string(),
                    cell_ref: "A2".to_string(),
                    row: 2,
                    column: 1,
                    display_value: "#REF!".to_string(),
                    value_json: Some(json!("#REF!")),
                    value_type: Some("e".to_string()),
                    formula: Some("=Sheet1!B3".to_string()),
                    number_format: None,
                    calculated_value_json: Some(json!("#REF!")),
                }],
                ..Default::default()
            },
        };

        // Reproduce the ordering window: event committed, projection write
        // absent. The cold-open guard must detect and replay it.
        append_operations_event(&created.model_id, "user", &payload).unwrap();
        let stale_envelope = query_model(
            &created.model_id,
            "SELECT name FROM sheets WHERE name = 'Sheet1'",
            10,
        )
        .unwrap();
        assert_eq!(stale_envelope.row_count, 1);
        // The stale signal must be able to fire: the envelope stamps the
        // projection's watermark, not the ledger head it has already moved
        // past. A ledger-head stamp here would claim rows the model no
        // longer has, and no consumer could tell the served state is stale.
        let ledger_head = latest_event_sequence(&created.model_id).unwrap();
        assert!(
            stale_envelope.ledger_seq.unwrap() < ledger_head,
            "stale projection stamped with the ledger head: envelope {:?}, head {ledger_head}",
            stale_envelope.ledger_seq,
        );
        assert!(repair_projection_from_ledger(&created.model_id).unwrap());
        let fresh_envelope = query_model(
            &created.model_id,
            "SELECT name FROM sheets WHERE name = 'Sheet1'",
            10,
        )
        .unwrap();
        assert_eq!(fresh_envelope.row_count, 0);
        // Repaired projection converges with the ledger head again.
        assert_eq!(
            fresh_envelope.ledger_seq.unwrap(),
            latest_event_sequence(&created.model_id).unwrap()
        );
        let calc = query_model(
            &created.model_id,
            "SELECT display_value, formula FROM cells
             WHERE sheet_name = 'Calc' AND cell_ref = 'A2'",
            10,
        )
        .unwrap();
        assert_eq!(calc.rows[0][0], json!("#REF!"));
        assert_eq!(calc.rows[0][1], json!("=Sheet1!B3"));
        assert!(!repair_projection_from_ledger(&created.model_id).unwrap());
    }

    #[test]
    fn cold_open_repairs_a_style_only_batch_appended_before_projection_commit() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Interrupted style edit".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["1".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        let sheet_id = format!("{}_sheet_1", created.model_id);
        let payload = SpreadsheetBatchEventPayload {
            operations: vec![SpreadsheetModelOperation::SetCellStyles {
                sheet_name: "Sheet1".to_string(),
                styles: vec![crate::spreadsheet::ops::SpreadsheetCellStyleEdit {
                    cell: "A1".to_string(),
                    bold: Some(Some(true)),
                    ..Default::default()
                }],
            }],
            materializations: vec![Default::default()],
            inverse_operations: Vec::new(),
            inverse_group_sizes: Vec::new(),
            undo_of_sequence: None,
            redo_of_sequence: None,
            post: SpreadsheetBatchPostState {
                sheets: vec![SpreadsheetPostSheet {
                    id: sheet_id,
                    name: "Sheet1".to_string(),
                    sheet_index: 1,
                    start_row: 1,
                    start_column: 1,
                    row_count: 1,
                    column_count: 1,
                }],
                ..Default::default()
            },
        };

        append_operations_event(&created.model_id, "agent:test", &payload).unwrap();
        assert_eq!(
            query_model(&created.model_id, "SELECT id FROM cell_styles", 10)
                .unwrap()
                .row_count,
            0
        );
        assert!(repair_projection_from_ledger(&created.model_id).unwrap());
        let style = query_model(
            &created.model_id,
            "SELECT bold FROM cell_styles WHERE cell_ref = 'A1'",
            10,
        )
        .unwrap();
        assert_eq!(style.rows, vec![vec![json!(true)]]);
        assert!(!repair_projection_from_ledger(&created.model_id).unwrap());
    }

    #[test]
    fn cold_open_rebuilds_an_unreadable_projection_in_a_fresh_file() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Unreadable projection".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["still here".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        let target = PathBuf::from(&created.duckdb_path);
        forget_duckdb_connection(&target);
        fs::write(&target, b"not a DuckDB database").unwrap();

        assert!(repair_projection_from_ledger(&created.model_id).unwrap());
        let result = query_model(
            &created.model_id,
            "SELECT display_value FROM cells WHERE cell_ref = 'A1'",
            10,
        )
        .unwrap();
        assert_eq!(result.rows, vec![vec![json!("still here")]]);
        assert_eq!(
            fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| entry.file_name().to_string_lossy().contains(".rebuild-"))
                .count(),
            0,
            "successful recovery must not leave a staging projection"
        );
    }

    #[test]
    fn import_constructor_persists_styles_in_the_initial_materialization() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model_with_styles(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Styled import".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Inputs".to_string(),
                    rows: vec![vec!["7".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
            &BTreeMap::from([(
                "Inputs".to_string(),
                BTreeMap::from([(
                    "A1".to_string(),
                    SpreadsheetCellStyle {
                        bold: Some(true),
                        fill_color: Some("#FFF2CC".to_string()),
                        ..SpreadsheetCellStyle::default()
                    },
                )]),
            )]),
        )
        .unwrap();

        let styles = model_cell_styles(&created.model_id).unwrap();
        let (_, style) = &styles["Inputs"][0];
        assert_eq!(style.bold, Some(true));
        assert_eq!(style.fill_color.as_deref(), Some("#FFF2CC"));
    }

    #[test]
    fn cancelled_chunked_materialization_rolls_back_and_removes_partial_database() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let rows = (0..=SPREADSHEET_IMPORT_CELL_CHUNK_SIZE)
            .map(|row| vec![row.to_string()])
            .collect::<Vec<_>>();
        let mut reports = 0usize;
        let error = create_model_with_styles_and_progress(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Cancelled import".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows,
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
            &BTreeMap::new(),
            &mut |_| {
                reports += 1;
                if reports >= 2 {
                    Err("Workbench import cancelled.".to_string())
                } else {
                    Ok(())
                }
            },
        )
        .unwrap_err();

        assert!(error.to_string().contains("Workbench import cancelled."));
        assert!(
            std::fs::read_dir(dir.path()).unwrap().all(|entry| entry
                .unwrap()
                .path()
                .extension()
                .is_none_or(|ext| ext != "duckdb")),
            "a cancelled import must not leave a partial DuckDB model"
        );
    }

    #[test]
    fn streaming_import_is_bounded_replayable_and_cleans_its_baseline() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let context = SpreadsheetOperationContext::default();
        let created = create_model_streaming(
            dir.path(),
            SpreadsheetModelStreamInput {
                project_id: None,
                session_id: None,
                title: "Streamed import".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelStreamSheet {
                    name: "Data".to_string(),
                    start_row: 1,
                    start_column: 1,
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
            &context,
            |sink| {
                for row in 1..=SPREADSHEET_IMPORT_CELL_CHUNK_SIZE + 3 {
                    sink(SpreadsheetModelStreamCell {
                        sheet_index: 0,
                        row,
                        column: 1,
                        display_value: Some(row.to_string()),
                        value_json: Some(json!(row)),
                        value_type: Some("n".to_string()),
                        formula: None,
                        number_format: None,
                        style: (row == 2).then_some(SpreadsheetCellStyle {
                            bold: Some(true),
                            ..SpreadsheetCellStyle::default()
                        }),
                    })?;
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(created.cell_count, SPREADSHEET_IMPORT_CELL_CHUNK_SIZE + 3);
        let event_payload: String = db::with_db(|connection| {
            Ok(connection.query_row(
                "SELECT payload_json FROM spreadsheet_model_events
                 WHERE model_id = ?1 AND event_type = 'spreadsheet_model.imported'",
                params![created.model_id],
                |row| row.get(0),
            )?)
        })
        .unwrap();
        assert!(
            event_payload.len() < 4_096,
            "stream event must stay metadata-only"
        );
        let event: Value = serde_json::from_str(&event_payload).unwrap();
        let baseline = event["baselineDuckdbPath"].as_str().unwrap().to_string();
        assert!(Path::new(&baseline).is_file());
        assert_eq!(
            query_model(
                &created.model_id,
                "SELECT display_value, value_type FROM cells WHERE cell_ref = 'A8195'",
                1,
            )
            .unwrap()
            .rows[0],
            vec![json!("8195"), json!("n")]
        );
        assert_eq!(
            model_cell_styles(&created.model_id).unwrap()["Data"].len(),
            1
        );

        crate::spreadsheet::apply_operations(
            &created.model_id,
            "test",
            vec![SpreadsheetModelOperation::SetCell {
                sheet: "Data".to_string(),
                cell: "A1".to_string(),
                value: Some(json!(999)),
                formula: None,
            }],
        )
        .unwrap();
        crate::spreadsheet::evict_session(&created.model_id);
        restore_model_from_events(&created.model_id, Some(&created.snapshot_id)).unwrap();
        assert_eq!(
            query_model(
                &created.model_id,
                "SELECT display_value, value_type FROM cells WHERE cell_ref = 'A1'",
                1,
            )
            .unwrap()
            .rows[0],
            vec![json!("1"), json!("n")]
        );

        delete_model(&created.model_id).unwrap();
        assert!(!Path::new(&baseline).exists());
    }

    fn array_range_metadata(ranges: &[&str]) -> BTreeMap<String, String> {
        let mut features = SpreadsheetWorkbookFeatures::default();
        features.array_formula_ranges.insert(
            "Data".to_string(),
            ranges.iter().map(|range| range.to_string()).collect(),
        );
        let mut metadata = BTreeMap::new();
        store_workbook_features(&mut metadata, &features).unwrap();
        metadata
    }

    /// One column of `rows` plain values on a sheet named Data, through the
    /// streaming constructor.
    fn stream_array_range_model(
        root: &Path,
        rows: usize,
        ranges: &[&str],
        context: &SpreadsheetOperationContext,
    ) -> StorageResult<SpreadsheetModelCreated> {
        create_model_streaming(
            root,
            SpreadsheetModelStreamInput {
                project_id: None,
                session_id: None,
                title: "Array ranges".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelStreamSheet {
                    name: "Data".to_string(),
                    start_row: 1,
                    start_column: 1,
                }],
                sources: Vec::new(),
                imported_metadata: array_range_metadata(ranges),
            },
            context,
            |sink| {
                for row in 1..=rows {
                    sink(SpreadsheetModelStreamCell {
                        sheet_index: 0,
                        row,
                        column: 1,
                        display_value: Some(row.to_string()),
                        value_json: Some(json!(row)),
                        value_type: Some("n".to_string()),
                        formula: None,
                        number_format: None,
                        style: None,
                    })?;
                }
                Ok(())
            },
        )
    }

    /// The same model through the compatibility constructor.
    fn materialize_array_range_model(
        root: &Path,
        rows: usize,
        ranges: &[&str],
        on_progress: &mut dyn FnMut(SpreadsheetModelMaterializeProgress) -> Result<(), String>,
    ) -> StorageResult<SpreadsheetModelCreated> {
        create_model_with_styles_and_progress(
            root,
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Array ranges".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Data".to_string(),
                    rows: (1..=rows).map(|row| vec![row.to_string()]).collect(),
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: array_range_metadata(ranges),
            },
            &BTreeMap::new(),
            on_progress,
        )
    }

    fn no_workbook_was_left(root: &Path) -> bool {
        !root.exists()
            || std::fs::read_dir(root).unwrap().all(|entry| {
                entry
                    .unwrap()
                    .path()
                    .extension()
                    .and_then(|ext| ext.to_str())
                    != Some("duckdb")
            })
    }

    fn recorded_spill_cell_count(model_id: &str) -> i64 {
        query_model(model_id, "SELECT COUNT(*) FROM spill_cells", 1)
            .unwrap()
            .rows[0][0]
            .as_i64()
            .unwrap()
    }

    #[test]
    fn matching_array_ranges_is_cancellable_and_leaves_no_workbook() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        // Enough cells to cross several checkpoints inside the pass.
        let rows = ARRAY_RANGE_CHECKPOINT_CELLS * 3;
        let range = format!("A1:A{rows}");

        let dir = tempdir().unwrap();
        let created = stream_array_range_model(
            dir.path(),
            rows,
            &[&range],
            &SpreadsheetOperationContext::default(),
        )
        .unwrap();
        // Every stored cell of the range but the formula's own.
        assert_eq!(
            recorded_spill_cell_count(&created.model_id),
            rows as i64 - 1
        );

        // Streaming: cancelled as the pass starts, after every cell is in.
        let dir = tempdir().unwrap();
        let token = crate::spreadsheet::operation::SpreadsheetCancellationToken::default();
        let cancel = token.clone();
        let context = SpreadsheetOperationContext::new(
            token,
            crate::spreadsheet::operation::SpreadsheetOperationLimits::default(),
        )
        .with_progress(move |progress| {
            if progress.message.starts_with("Matching array formulas") {
                cancel.cancel();
            }
        });
        let error = stream_array_range_model(dir.path(), rows, &[&range], &context).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("spreadsheet_operation_cancelled"),
            "{error}"
        );
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());

        // Compatibility: the pass reports through the caller's progress
        // callback, and its refusal rolls the whole materialization back.
        let dir = tempdir().unwrap();
        let mut pass_reports = 0usize;
        let error = materialize_array_range_model(dir.path(), rows, &[&range], &mut |progress| {
            if progress.sheet_index == progress.sheet_count {
                pass_reports += 1;
                if pass_reports == 3 {
                    return Err("Workbench import cancelled.".to_string());
                }
            }
            Ok(())
        })
        .unwrap_err();
        assert!(error.to_string().contains("Workbench import cancelled."));
        assert_eq!(pass_reports, 3, "cancelled between cells, inside the pass");
        assert!(no_workbook_was_left(dir.path()));
    }

    #[test]
    fn array_ranges_storage_cannot_sweep_are_refused_and_leave_no_workbook() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        for (ranges, named) in [
            (vec!["A1:A9", "A5:B6"], "A5"),
            (vec!["A1:XFD1048576", "B2:C3"], "B2"),
            (vec!["A9:A1"], "A9"),
            (vec!["A1:XFE1"], "A1"),
            (vec!["A1:"], "A1"),
        ] {
            let dir = tempdir().unwrap();
            let streamed = stream_array_range_model(
                dir.path(),
                10,
                &ranges,
                &SpreadsheetOperationContext::default(),
            )
            .unwrap_err()
            .to_string();
            let materialized =
                materialize_array_range_model(dir.path(), 10, &ranges, &mut |_| Ok(()))
                    .unwrap_err()
                    .to_string();
            for error in [streamed, materialized] {
                assert!(
                    error.contains("Worksheet 'Data'")
                        && error.contains(&format!("the array formula in {named} ")),
                    "{ranges:?}: {error}"
                );
                assert!(error.chars().count() < 300, "{error}");
            }
            assert!(no_workbook_was_left(dir.path()), "{ranges:?}");
        }
    }

    /// Measurement, not a gate: what recording imported array ranges costs.
    /// Run one workload at a time, for example
    /// `ARRAY_RANGE_WORKLOAD=disjoint cargo test --lib array_range_import_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "measurement; run by hand"]
    fn array_range_import_cost() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let workload = std::env::var("ARRAY_RANGE_WORKLOAD").unwrap_or_default();
        // (rows, columns, ranges)
        let (rows, columns, ranges): (usize, usize, Vec<String>) = match workload.as_str() {
            // The reported amplification: every range covers every cell.
            "nested-5k" => (
                5_000,
                1,
                (1..=100).map(|n| format!("A1:A{}", 5_000 + n)).collect(),
            ),
            "nested-200k" => (
                10_000,
                20,
                (1..=100).map(|n| format!("A1:T{}", 10_000 + n)).collect(),
            ),
            // A legitimate sheet: 10,000 ten-row arrays side by side.
            "disjoint" => (
                10_000,
                20,
                (0..10_000)
                    .map(|n| {
                        let column = column_label_one_based(1 + n % 10);
                        let first = 1 + (n / 10) * 10;
                        format!("{column}{first}:{column}{}", first + 9)
                    })
                    .collect(),
            ),
            "full-grid" => (10_000, 20, vec!["A1:XFD1048576".to_string()]),
            "none" => (10_000, 20, Vec::new()),
            other => panic!("unknown ARRAY_RANGE_WORKLOAD '{other}'"),
        };
        let range_count = ranges.len();
        let mut features = SpreadsheetWorkbookFeatures::default();
        if !ranges.is_empty() {
            features
                .array_formula_ranges
                .insert("Data".to_string(), ranges);
        }
        let mut imported_metadata = BTreeMap::new();
        store_workbook_features(&mut imported_metadata, &features).unwrap();
        let dir = tempdir().unwrap();
        let started = std::time::Instant::now();
        let result = create_model_streaming(
            dir.path(),
            SpreadsheetModelStreamInput {
                project_id: None,
                session_id: None,
                title: "Array ranges".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelStreamSheet {
                    name: "Data".to_string(),
                    start_row: 1,
                    start_column: 1,
                }],
                sources: Vec::new(),
                imported_metadata,
            },
            &SpreadsheetOperationContext::default(),
            |sink| {
                for row in 1..=rows {
                    for column in 1..=columns {
                        sink(SpreadsheetModelStreamCell {
                            sheet_index: 0,
                            row,
                            column,
                            display_value: Some(row.to_string()),
                            value_json: Some(json!(row)),
                            value_type: Some("n".to_string()),
                            formula: None,
                            number_format: None,
                            style: None,
                        })?;
                    }
                }
                Ok(())
            },
        );
        let elapsed = started.elapsed();
        let outcome = match result {
            Ok(created) => {
                let recorded =
                    query_model(&created.model_id, "SELECT COUNT(*) FROM spill_cells", 1)
                        .unwrap()
                        .rows[0][0]
                        .as_i64()
                        .unwrap();
                format!("imported, {recorded} spill cells recorded")
            }
            Err(error) => format!("refused: {error}"),
        };
        println!(
            "ARRAY_RANGE_COST workload={workload} cells={} ranges={range_count} \
             elapsed_ms={} outcome={outcome}",
            rows * columns,
            elapsed.as_millis()
        );
    }

    #[test]
    fn cancelled_streaming_import_leaves_no_registered_or_file_state() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let token = crate::spreadsheet::operation::SpreadsheetCancellationToken::default();
        let context = SpreadsheetOperationContext::new(
            token.clone(),
            crate::spreadsheet::operation::SpreadsheetOperationLimits::default(),
        );
        let error = create_model_streaming(
            dir.path(),
            SpreadsheetModelStreamInput {
                project_id: None,
                session_id: None,
                title: "Cancelled stream".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelStreamSheet {
                    name: "Data".to_string(),
                    start_row: 1,
                    start_column: 1,
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
            &context,
            |sink| {
                for row in 1..=2_000 {
                    if row == 1_200 {
                        token.cancel();
                    }
                    sink(SpreadsheetModelStreamCell {
                        sheet_index: 0,
                        row,
                        column: 1,
                        display_value: Some(row.to_string()),
                        value_json: Some(json!(row)),
                        value_type: Some("n".to_string()),
                        formula: None,
                        number_format: None,
                        style: None,
                    })?;
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("spreadsheet_operation_cancelled"));
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    #[test]
    fn chunked_import_preserves_cells_formulas_and_formats_across_boundaries() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let rows = (1..=SPREADSHEET_IMPORT_CELL_CHUNK_SIZE + 1)
            .map(|row| vec![row.to_string()])
            .collect::<Vec<_>>();
        let formula_cell = format!("B{}", SPREADSHEET_IMPORT_CELL_CHUNK_SIZE + 2);
        let format_cell = format!("C{}", SPREADSHEET_IMPORT_CELL_CHUNK_SIZE + 3);
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Chunked import".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows,
                    formulas: BTreeMap::from([(formula_cell.clone(), "=A1+1".to_string())]),
                    number_formats: BTreeMap::from([
                        (formula_cell.clone(), "$#,##0.00".to_string()),
                        (format_cell.clone(), "0.0%".to_string()),
                    ]),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();

        assert_eq!(created.cell_count, SPREADSHEET_IMPORT_CELL_CHUNK_SIZE + 3);
        let boundary = query_model(
            &created.model_id,
            &format!(
                "SELECT cell_ref, display_value FROM cells WHERE cell_ref IN ('A{}', 'A{}') ORDER BY row_index",
                SPREADSHEET_IMPORT_CELL_CHUNK_SIZE,
                SPREADSHEET_IMPORT_CELL_CHUNK_SIZE + 1
            ),
            2,
        )
        .unwrap();
        assert_eq!(boundary.row_count, 2);
        assert_eq!(
            boundary.rows[1][1],
            json!((SPREADSHEET_IMPORT_CELL_CHUNK_SIZE + 1).to_string())
        );
        let extras = query_model(
            &created.model_id,
            &format!(
                "SELECT cell_ref, formula, number_format FROM cells WHERE cell_ref IN ('{formula_cell}', '{format_cell}') ORDER BY cell_ref"
            ),
            2,
        )
        .unwrap();
        assert_eq!(extras.row_count, 2);
        assert_eq!(
            extras.rows[0],
            vec![json!(formula_cell), json!("=A1+1"), json!("$#,##0.00")]
        );
        assert_eq!(
            extras.rows[1],
            vec![json!(format_cell), Value::Null, json!("0.0%")]
        );
        // Untruncated queries report total == returned…
        assert_eq!(extras.total_matched, Some(2));
        // …and a capped query still names the TRUE total ("2 of N", never
        // "2 of unknown") via a fresh COUNT of the same query.
        let capped = query_model(
            &created.model_id,
            "SELECT cell_ref FROM cells ORDER BY row_index",
            2,
        )
        .unwrap();
        assert!(capped.truncated);
        assert_eq!(capped.row_count, 2);
        assert_eq!(
            capped.total_matched,
            Some((SPREADSHEET_IMPORT_CELL_CHUNK_SIZE + 3) as u64)
        );

        let restored = restore_model_from_events(&created.model_id, None).unwrap();
        assert_eq!(restored.restored_cell_count, created.cell_count);
    }

    #[test]
    fn workbook_map_bounds_named_ranges_and_retains_scope_and_retrieval() {
        let conn = DuckConnection::open_in_memory().unwrap();
        apply_duckdb_schema(&conn).unwrap();
        conn.execute_batch(
            "INSERT INTO sheets (id, model_id, sheet_index, name, start_row, start_column, row_count, column_count)
             SELECT 's' || i, 'm', i, 'Sheet' || i, 1, 1, 1, 1 FROM range(19) t(i);
             INSERT INTO named_ranges (id, model_id, sheet_id, name, range_ref, created_at, scope_sheet_id, hidden)
             SELECT 'n' || i, 'm', 's0', 'Name' || lpad(i::VARCHAR, 5, '0'),
                    CASE WHEN i=0 THEN repeat('A', 700) ELSE 'Sheet0!$A$1' END,
                    'now', NULL, false FROM range(4000) t(i);
             INSERT INTO named_ranges (id, model_id, sheet_id, name, range_ref, created_at, scope_sheet_id, hidden)
             VALUES ('dup-global','m','s0','Duplicate','Sheet0!$A$1','now',NULL,false),
                    ('dup-local','m','s0','Duplicate','Sheet0!$B$2','now','s1',true);"
        ).unwrap();
        let preview = Value::Object(workbook_map_named_ranges(&conn, "m").unwrap());
        assert_eq!(preview["namedRangeCount"], 4002);
        assert_eq!(preview["namedRanges"].as_array().unwrap().len(), 32);
        assert_eq!(preview["namedRangesOmitted"], 3970);
        assert_eq!(preview["namedRangesNextOffset"], 32);
        assert_eq!(preview["namedRangesComplete"], false);
        assert_eq!(preview["namedRanges"][0]["scopeSheet"], Value::Null);
        assert_eq!(preview["namedRanges"][1]["scopeSheet"], "Sheet1");
        assert_eq!(preview["namedRanges"][1]["hidden"], true);
        assert_eq!(preview["namedRanges"][2]["rangeCharacters"], 700);
        assert_eq!(preview["namedRanges"][2]["rangeTruncated"], true);
        assert_eq!(
            preview["namedRanges"][2]["range"].as_str().unwrap().len(),
            512
        );
        assert!(preview.to_string().len() < 12 * 1024);
        eprintln!("synthetic workbook map: 4002 definitions -> 32 preview rows, {} serialized bytes; full definitions remain queryable", preview.to_string().len());
        // The advertised existing query path exposes full definitions and
        // stable next-page order without another tool or altered source rows.
        let first_page: Vec<String> = conn.prepare(
            "SELECT name FROM named_ranges ORDER BY name, COALESCE(scope_sheet_id,''), id LIMIT 32 OFFSET 0"
        ).unwrap().query_map([], |row| row.get(0)).unwrap().collect::<Result<_,_>>().unwrap();
        assert_eq!(
            first_page,
            preview["namedRanges"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        );
        let next_name: String = conn.query_row(
            "SELECT name FROM named_ranges ORDER BY name, COALESCE(scope_sheet_id,''), id LIMIT 1 OFFSET 32",
            [], |row| row.get(0),
        ).unwrap();
        assert_eq!(next_name, "Name00030");
        let full: String = conn
            .query_row(
                "SELECT range_ref FROM named_ranges WHERE id='n0'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(full.len(), 700);
    }

    #[test]
    fn model_import_projects_freeze_panes_named_ranges_and_charts() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let mut imported_metadata = BTreeMap::new();
        store_workbook_features(
            &mut imported_metadata,
            &SpreadsheetWorkbookFeatures {
                freeze_panes: BTreeMap::from([(
                    "Sheet1".to_string(),
                    SpreadsheetFreezePanes {
                        frozen_rows: 1,
                        frozen_columns: 2,
                    },
                )]),
                named_ranges: vec![SpreadsheetNamedRangeInput {
                    name: "Revenue".to_string(),
                    range_ref: "Sheet1!$B$2:$B$8".to_string(),
                    scope_sheet_name: None,
                    target_sheet_name: Some("Sheet1".to_string()),
                    hidden: false,
                }],
                column_widths: BTreeMap::from([(
                    "Sheet1".to_string(),
                    vec![(1u32, 96u32), (2u32, 154u32)],
                )]),
                charts: vec![SpreadsheetImportedChart {
                    origin: None,
                    sheet_name: "Sheet1".to_string(),
                    anchor_cell: "D2".to_string(),
                    width_px: 480.0,
                    height_px: 300.0,
                    spec: SpreadsheetChartSpec {
                        kind: SpreadsheetChartKind::Column,
                        placement: None,
                        sparkline: None,
                        title: Some("Revenue".to_string()),
                        categories: Some("Sheet1!$A$2:$A$8".to_string()),
                        series: vec![SpreadsheetChartSeries {
                            name: Some("Revenue".to_string()),
                            values: "Sheet1!$B$2:$B$8".to_string(),
                            secondary_axis: false,
                            line_on_combo: false,
                            color: None,
                            point_colors: None,
                            data_labels: None,
                            waterfall_role: None,
                        }],
                        x_axis: None,
                        y_axis: None,
                        y2_axis: None,
                        legend: None,
                        style: None,
                    },
                }],
                array_formula_ranges: BTreeMap::new(),
            },
        )
        .unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Features".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["Header".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata,
            },
        )
        .unwrap();

        let projection = project_model(&created.model_id, None).unwrap();
        assert_eq!(projection.sheets[0].frozen_rows, 1);
        assert_eq!(projection.sheets[0].frozen_columns, 2);
        assert_eq!(projection.named_ranges[0].name, "Revenue");
        assert_eq!(projection.named_ranges[0].sheet_name, "Sheet1");
        let charts = list_model_charts(&created.model_id).unwrap();
        assert_eq!(charts.len(), 1);
        assert_eq!(charts[0].anchor_cell, "D2");
        assert_eq!(charts[0].spec.kind, SpreadsheetChartKind::Column);

        // Imported column widths materialize into the projection (Windows
        // round 3 finding #2) with the op-batch id shape, so later user
        // resizes upsert instead of duplicating.
        let widths = query_model(
            &created.model_id,
            "SELECT col, width FROM column_widths ORDER BY col",
            10,
        )
        .unwrap();
        assert_eq!(widths.row_count, 2);
        assert_eq!(widths.rows[0], vec![json!(1), json!(96.0)]);
        assert_eq!(widths.rows[1], vec![json!(2), json!(154.0)]);

        // C6 workbook map: the compact inventory names sheets, counts,
        // named ranges and charts — and the second read serves from the
        // version-keyed cache.
        let map = workbook_map(&created.model_id).unwrap();
        assert_eq!(map["cached"], Value::Bool(false));
        assert_eq!(map["modelId"], Value::String(created.model_id.clone()));
        let sheets = map["sheets"].as_array().unwrap();
        assert!(!sheets.is_empty());
        assert_eq!(sheets[0]["name"], Value::String("Sheet1".to_string()));
        assert!(sheets[0]["populatedCells"].as_i64().unwrap() > 0);
        assert_eq!(sheets[0]["charts"].as_i64(), Some(1));
        let ranges = map["namedRanges"].as_array().unwrap();
        assert_eq!(ranges[0]["name"], Value::String("Revenue".to_string()));
        let again = workbook_map(&created.model_id).unwrap();
        assert_eq!(again["cached"], Value::Bool(true));
        assert_eq!(again["sheets"], map["sheets"]);
    }

    /// A hidden defined name stays hidden across a cold reopen. The schema
    /// runs on every first open of a model file, and DuckDB 1.5.4 re-applies
    /// a BOOLEAN column's DEFAULT to every row when `ADD COLUMN IF NOT
    /// EXISTS` names a column that already exists.
    #[test]
    fn hidden_named_range_survives_reopening_the_model() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let mut imported_metadata = BTreeMap::new();
        store_workbook_features(
            &mut imported_metadata,
            &SpreadsheetWorkbookFeatures {
                named_ranges: vec![
                    SpreadsheetNamedRangeInput {
                        name: "_xlnm._FilterDatabase".to_string(),
                        range_ref: "Sheet1!$A$1:$A$2".to_string(),
                        scope_sheet_name: Some("Sheet1".to_string()),
                        target_sheet_name: Some("Sheet1".to_string()),
                        hidden: true,
                    },
                    SpreadsheetNamedRangeInput {
                        name: "Revenue".to_string(),
                        range_ref: "Sheet1!$A$1".to_string(),
                        scope_sheet_name: None,
                        target_sheet_name: Some("Sheet1".to_string()),
                        hidden: false,
                    },
                ],
                ..Default::default()
            },
        )
        .unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Hidden names".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["Header".to_string()], vec!["1".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata,
            },
        )
        .unwrap();
        let hidden_flags = || -> Vec<(String, bool)> {
            model_named_ranges(&created.model_id)
                .unwrap()
                .into_iter()
                .map(|range| (range.name, range.hidden))
                .collect()
        };
        let expected = vec![
            ("Revenue".to_string(), false),
            ("_xlnm._FilterDatabase".to_string(), true),
        ];
        assert_eq!(hidden_flags(), expected, "import projects the flag");
        let record = get_model_record(&created.model_id).unwrap();
        for reopen in 1..=2 {
            forget_duckdb_connection(Path::new(&record.duckdb_path));
            assert_eq!(
                hidden_flags(),
                expected,
                "reopen {reopen} must not reset the hidden flag"
            );
        }
    }

    #[test]
    fn imported_width_batch_preserves_duplicates_replay_and_resize() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let mut imported_metadata = BTreeMap::new();
        store_workbook_features(
            &mut imported_metadata,
            &SpreadsheetWorkbookFeatures {
                column_widths: BTreeMap::from([
                    ("A".into(), vec![(1, 90), (2, 110), (1, 120), (16_384, 77)]),
                    ("B".into(), vec![(1, 45)]),
                    ("Missing".into(), vec![(1, 999)]),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Width batching regression".into(),
                source_path: None,
                format: "xlsx".into(),
                sheets: ["A", "B"]
                    .into_iter()
                    .map(|name| SpreadsheetModelSheetInput {
                        name: name.into(),
                        rows: vec![vec!["7".into()]],
                        formulas: BTreeMap::new(),
                        number_formats: BTreeMap::new(),
                        start_row: Some(1),
                        start_column: Some(1),
                    })
                    .collect(),
                sources: Vec::new(),
                imported_metadata,
            },
        )
        .unwrap();
        let widths = || {
            query_model(
                &created.model_id,
                "SELECT sheet_id, col, width, id FROM column_widths ORDER BY sheet_id, col",
                10,
            )
            .unwrap()
            .rows
        };
        let imported = widths();
        assert_eq!(
            imported.len(),
            4,
            "duplicates collapse; absent sheets stay absent"
        );
        assert_eq!(imported[0][2], json!(120.0), "last width declaration wins");
        assert_eq!(imported[1][2], json!(110.0));
        assert_eq!(
            (&imported[2][1], &imported[2][2]),
            (&json!(16_384), &json!(77.0))
        );
        assert_eq!(
            imported[3][2],
            json!(45.0),
            "same column on another sheet is independent"
        );
        assert_eq!(
            imported[0][3],
            json!(format!(
                "{}_{}_sheet_1_colwidth_1",
                created.model_id, created.model_id
            ))
        );

        crate::spreadsheet::apply_operations(
            &created.model_id,
            "width-test",
            vec![
                crate::spreadsheet::ops::SpreadsheetModelOperation::SetColumnWidth {
                    sheet_name: "A".into(),
                    col: 1,
                    width: 150.0,
                },
            ],
        )
        .unwrap();
        let resized = widths();
        assert_eq!(resized.len(), 4, "resize updates the imported row");
        assert_eq!(resized[0][2], json!(150.0));
        assert_eq!(resized[0][3], imported[0][3]);
        assert_eq!(&resized[1..], &imported[1..]);

        restore_model_from_events(&created.model_id, Some(&created.snapshot_id)).unwrap();
        assert_eq!(
            widths(),
            imported,
            "replay clears and restores the same width rows"
        );
        crate::spreadsheet::evict_session(&created.model_id);
        delete_model(&created.model_id).unwrap();
    }

    #[test]
    fn legacy_chart_import_repair_is_idempotent() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Legacy chart model".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["Month".to_string(), "Revenue".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        db::with_db(|conn| {
            let payload: String = conn.query_row(
                "SELECT payload_json FROM spreadsheet_model_events
                 WHERE model_id = ?1 AND event_type = 'spreadsheet_model.imported'",
                params![created.model_id.as_str()],
                |row| row.get(0),
            )?;
            let mut payload: Value = serde_json::from_str(&payload)?;
            payload
                .as_object_mut()
                .unwrap()
                .remove("chartImportRevision");
            conn.execute(
                "UPDATE spreadsheet_model_events SET payload_json = ?1
                 WHERE model_id = ?2 AND event_type = 'spreadsheet_model.imported'",
                params![serde_json::to_string(&payload)?, created.model_id.as_str()],
            )?;
            Ok(())
        })
        .unwrap();

        let imported = SpreadsheetImportedChart {
            origin: None,
            sheet_name: "Sheet1".to_string(),
            anchor_cell: "D2".to_string(),
            width_px: 480.0,
            height_px: 300.0,
            spec: SpreadsheetChartSpec {
                kind: SpreadsheetChartKind::Column,
                placement: None,
                sparkline: None,
                title: Some("Revenue".to_string()),
                categories: Some("Sheet1!$A$2:$A$8".to_string()),
                series: vec![SpreadsheetChartSeries {
                    name: Some("Revenue".to_string()),
                    values: "Sheet1!$B$2:$B$8".to_string(),
                    secondary_axis: false,
                    line_on_combo: false,
                    color: None,
                    point_colors: None,
                    data_labels: None,
                    waterfall_role: None,
                }],
                x_axis: None,
                y_axis: None,
                y2_axis: None,
                legend: None,
                style: None,
            },
        };

        assert_eq!(
            repair_legacy_imported_charts(&created.model_id, std::slice::from_ref(&imported))
                .unwrap(),
            1
        );
        assert_eq!(
            repair_legacy_imported_charts(&created.model_id, &[imported]).unwrap(),
            0
        );
        let charts = list_model_charts(&created.model_id).unwrap();
        assert_eq!(charts.len(), 1);
        assert_eq!(charts[0].anchor_cell, "D2");
    }

    #[test]
    fn import_revision_checks_do_not_deserialize_the_workbook_payload() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Import revision projection".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["Value".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();

        // Keep valid revision scalars but make the replay-heavy `sheets`
        // field impossible to deserialize as an import payload. These checks
        // are called on every edit and must only project the scalar metadata.
        db::with_db(|conn| {
            conn.execute(
                "UPDATE spreadsheet_model_events
                 SET payload_json = json_object(
                     'sheets', 'intentionally-not-a-workbook',
                     'formulaImportRevision', ?1,
                     'numberFormatImportRevision', ?2
                 )
                 WHERE model_id = ?3 AND event_type = 'spreadsheet_model.imported'",
                params![
                    FORMULA_IMPORT_REVISION,
                    NUMBER_FORMAT_IMPORT_REVISION,
                    created.model_id.as_str()
                ],
            )?;
            Ok(())
        })
        .unwrap();

        assert!(!needs_shared_formula_import_repair(&created.model_id).unwrap());
        assert!(!needs_number_format_import_repair(&created.model_id).unwrap());
        assert!(needs_chart_import_repair(&created.model_id).unwrap());
    }

    /// Import affinity: same path + same bytes finds the existing model
    /// (with a live ledger-batch count); changed bytes or a foreign path
    /// finds nothing, so the caller imports fresh.
    #[test]
    fn import_affinity_matches_on_source_path_and_current_hash() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let source = dir.path().join("figures.csv");
        std::fs::write(&source, "Metric,FY27E\nRevenue,100\n").unwrap();
        let source_path = source.to_string_lossy().into_owned();

        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Affinity model".to_string(),
                source_path: Some(source_path.clone()),
                format: "csv".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "figures".to_string(),
                    rows: vec![vec!["Metric".to_string(), "FY27E".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();

        let hash = source_file_hash(&source).expect("source file hashes");
        let reuse = find_reusable_model(&source_path, &hash)
            .unwrap()
            .expect("unchanged file must match the existing model");
        assert_eq!(reuse.model_id, created.model_id);
        assert_eq!(reuse.applied_batches, 0);

        // Ledger batches applied since import ride along in the match.
        apply_operation(
            &created.model_id,
            "unit-test",
            SpreadsheetModelOperation::SetCell {
                sheet: "figures".to_string(),
                cell: "B1".to_string(),
                value: Some(json!("FY28E")),
                formula: None,
            },
        )
        .unwrap();
        let reuse = find_reusable_model(&source_path, &hash).unwrap().unwrap();
        assert_eq!(reuse.applied_batches, 1);

        // A truncated model is never reused: a fresh import (with a larger
        // row cap) must stay possible for the unchanged file.
        mark_model_truncated(&created.model_id).unwrap();
        assert!(find_reusable_model(&source_path, &hash).unwrap().is_none());

        // File changed on disk: the fingerprint no longer matches and the
        // caller must import fresh instead of reusing a stale model.
        std::fs::write(&source, "Metric,FY27E\nRevenue,200\n").unwrap();
        let new_hash = source_file_hash(&source).unwrap();
        assert_ne!(new_hash, hash);
        assert!(find_reusable_model(&source_path, &new_hash)
            .unwrap()
            .is_none());

        // A different path never matches, even with the original hash.
        assert!(find_reusable_model("/tmp/other.csv", &hash)
            .unwrap()
            .is_none());
    }

    #[test]
    fn live_family_prefers_edited_candidate_over_newer_untouched_duplicate() {
        let untouched = LiveSpreadsheetModel {
            model_id: "newer-untouched".to_string(),
            source_path: "/tmp/Forecast_v02.xlsx".to_string(),
            applied_batches: 0,
        };
        let edited = LiveSpreadsheetModel {
            model_id: "older-edited".to_string(),
            source_path: "/tmp/Forecast.xlsx".to_string(),
            applied_batches: 12,
        };

        let preferred = prefer_live_workbench_candidate(Some(untouched), edited);
        assert_eq!(preferred.model_id, "older-edited");
        assert_eq!(preferred.applied_batches, 12);
    }

    #[test]
    fn truncated_flag_defaults_false_and_surfaces_on_the_model_record() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Truncated model".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["Metric".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();

        assert!(!get_model_record(&created.model_id).unwrap().truncated);
        mark_model_truncated(&created.model_id).unwrap();
        assert!(get_model_record(&created.model_id).unwrap().truncated);
    }

    #[test]
    fn model_restore_replays_events_to_snapshot() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Replay model".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![
                        vec!["Metric".to_string(), "FY27E".to_string()],
                        vec!["Revenue".to_string(), "100".to_string()],
                    ],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();

        apply_operation(
            &created.model_id,
            "unit-test",
            SpreadsheetModelOperation::SetCell {
                sheet: "Sheet1".to_string(),
                cell: "B2".to_string(),
                value: Some(json!("125")),
                formula: None,
            },
        )
        .unwrap();
        assert_eq!(
            project_model(&created.model_id, Some(10)).unwrap().sheets[0].rows[1][1],
            "125"
        );

        let restored_import =
            restore_model_from_events(&created.model_id, Some(&created.snapshot_id)).unwrap();
        assert_eq!(
            restored_import.snapshot_id.as_deref(),
            Some(created.snapshot_id.as_str())
        );
        assert_eq!(
            project_model(&created.model_id, Some(10)).unwrap().sheets[0].rows[1][1],
            "100"
        );
        assert!(
            !repair_projection_from_ledger(&created.model_id).unwrap(),
            "an intentional older-snapshot restore is already a valid projection"
        );

        let restored_latest = restore_model_from_events(&created.model_id, None).unwrap();
        assert_eq!(restored_latest.replayed_event_count, 2);
        assert_eq!(
            project_model(&created.model_id, Some(10)).unwrap().sheets[0].rows[1][1],
            "125"
        );
    }

    /// Legacy non-streaming imports rebuild source ids from their import
    /// event. Later operation events already contain those ids, so replay
    /// must preserve a valid source suffix exactly or break the join.
    #[test]
    fn model_restore_preserves_sourced_legacy_assumption_join() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Sourced legacy ledger".into(),
                source_path: None,
                format: "xlsx".into(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Model".into(),
                    rows: vec![vec!["1".into()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: vec![SpreadsheetModelSourceInput {
                    source_id: Some("legacy_source_7".into()),
                    title: "Legacy filing".into(),
                    uri: Some("https://example.com/legacy-filing".into()),
                    source_type: Some("filing".into()),
                    anchor: None,
                    excerpt: Some("Legacy evidence".into()),
                    retrieved_at: Some("2026-10-01T12:00:00Z".into()),
                }],
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        let legacy_source_id = format!("{}_legacy_source_7", created.model_id);
        apply_operation(
            &created.model_id,
            "legacy-agent",
            SpreadsheetModelOperation::AddAssumption {
                label: "Legacy sourced assumption".into(),
                value: Some(json!(42)),
                rationale: Some("Recorded after import".into()),
                source_id: Some(legacy_source_id.clone()),
            },
        )
        .unwrap();

        let restored = restore_model_from_events(&created.model_id, None).unwrap();
        assert_eq!(restored.replayed_event_count, 2);
        let source =
            query_model(&created.model_id, "SELECT id, title, uri FROM sources", 10).unwrap();
        assert_eq!(source.rows[0][0], json!(legacy_source_id));
        let joined = query_model(
            &created.model_id,
            "SELECT a.source_id, s.title, s.uri
             FROM assumptions a
             LEFT JOIN sources s ON s.model_id = a.model_id AND s.id = a.source_id",
            10,
        )
        .unwrap();
        assert_eq!(
            joined.rows,
            vec![vec![
                json!(legacy_source_id),
                json!("Legacy filing"),
                json!("https://example.com/legacy-filing"),
            ]]
        );
    }

    /// Old ledgers must keep replaying: events written before the batch
    /// vocabulary existed (bare operation payloads, no materialization
    /// wrapper, no post-state) are frozen here as a raw JSON fixture.
    #[test]
    fn model_restore_replays_legacy_event_fixture() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Legacy ledger model".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![
                        vec!["Metric".to_string(), "FY27E".to_string()],
                        vec!["Revenue".to_string(), "100".to_string()],
                    ],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();

        // Verbatim payload shape written by the pre-batch implementation:
        // the operation object itself, not wrapped in {operation, ...}.
        let legacy_payload = r#"{"type":"set_cell","sheet":"Sheet1","cell":"B2","value":"777"}"#;
        db::with_db(|conn| {
            conn.execute(
                "INSERT INTO spreadsheet_model_events (
                    id, model_id, session_id, sequence, event_type, actor, payload_json, snapshot_id, created_at
                 ) VALUES (?1, ?2, NULL, 2, 'spreadsheet_model.operation_applied', 'agent', ?3, NULL, ?4)",
                params![
                    format!("{}_event_2", created.model_id),
                    created.model_id,
                    legacy_payload,
                    Utc::now().to_rfc3339(),
                ],
            )?;
            Ok(())
        })
        .unwrap();

        let restored = restore_model_from_events(&created.model_id, None).unwrap();
        assert_eq!(restored.replayed_event_count, 2);
        assert_eq!(
            project_model(&created.model_id, Some(10)).unwrap().sheets[0].rows[1][1],
            "777"
        );
    }

    /// cell_range reads one rectangle; a scattered list is refused with the
    /// SQL that reads it, and no trailing period (the query tool appends
    /// ". " and the schema).
    #[test]
    fn cell_range_refuses_scattered_cells_with_the_sql_route() {
        for range in ["A5:A8,G2,C4", "A7:A8 L6:M7"] {
            let error = spreadsheet_model_template_sql(
                "cell_range",
                &json!({ "sheet": "Typed cells", "range": range }),
            )
            .expect_err("not one rectangle")
            .to_string();
            assert!(error.contains("cell_ref IN"), "{error}");
            assert!(error.contains("sheet_name='Typed cells'"), "{error}");
            assert!(!error.ends_with('.'), "{error}");
        }
    }

    #[test]
    fn audit_scope_and_sql_recovery_match_the_requested_sheet() {
        let conn = DuckConnection::open_in_memory().unwrap();
        apply_duckdb_schema(&conn).unwrap();
        // Lock the advertised template names to parameter admission and executable SQL.
        for &template in spreadsheet_model_query_template_names() {
            let params = match template {
                "dependency_trace" => json!({"cell":"B2"}),
                "cell_range" => json!({"sheet":"Retention", "range":"A1:B2"}),
                "formula_search" => json!({"formula":"SUM"}),
                "row_lookup" => {
                    json!({"sheet":"Retention", "keyColumn":"A", "keyValue":"Player", "valueColumn":"B"})
                }
                _ => json!({}),
            };
            let sql = spreadsheet_model_template_sql(template, &params).unwrap();
            conn.prepare(&sql)
                .unwrap_or_else(|e| panic!("{template}: {e}"));
        }
        conn.execute_batch("INSERT INTO sheets (id,model_id,sheet_index,name,start_row,start_column,row_count,column_count)
            VALUES ('s1','m',0,'Retention',1,1,2,2), ('s2','m',1,'Other',1,1,2,2);
            INSERT INTO cells (id,model_id,sheet_id,sheet_name,row_index,column_index,cell_ref,display_value,formula,updated_at)
            VALUES ('a','m','s1','Retention',1,2,'B1','10',NULL,'now'),
                   ('b','m','s1','Retention',2,2,'B2','20','=B1*2','now'),
                   ('c','m','s2','Other',1,2,'B1','30',NULL,'now'),
                   ('d','m','s2','Other',2,2,'B2','60','=B1*2','now');").unwrap();
        for template in ["hardcode_audit", "formula_audit", "source_coverage"] {
            let sql =
                spreadsheet_model_template_sql(template, &json!({"sheet":"Retention"})).unwrap();
            let mut statement = conn.prepare(&sql).unwrap();
            let names: Vec<String> = statement
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(!names.is_empty());
            assert!(
                names.iter().all(|name| name == "Retention"),
                "{template}: {names:?}"
            );
            let sql = spreadsheet_model_template_sql(template, &Value::Null).unwrap();
            let count: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM ({sql})"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, names.len() as i64 * 2);
        }
        conn.execute_batch("INSERT INTO diagnostics (id,model_id,sheet_id,cell_ref,diagnostic_kind,severity,message,created_at)
            VALUES ('d1','m','s1','B2','formula_error','error','first','now'),
                   ('d2','m','s2','B2','formula_error','error','second','now');").unwrap();
        let sql =
            spreadsheet_model_template_sql("diagnostics", &json!({"sheet":"Retention"})).unwrap();
        let names: Vec<String> = conn
            .prepare(&sql)
            .unwrap()
            .query_map([], |row| row.get(2))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(names, vec!["Retention"]);
        let error = spreadsheet_model_template_sql("hardcode_audit", &json!({"range":"B1:B2"}))
            .unwrap_err()
            .to_string();
        assert!(error.contains("Unsupported parameter 'range'") && error.contains("no query ran"));
        assert!(spreadsheet_model_template_sql("hardcode_audit", &json!({"sheet":5})).is_err());
        assert!(
            spreadsheet_model_template_sql("scenario_outputs", &json!({"sheet":"Retention"}))
                .is_err()
        );
        assert!(read_only_sql("SELECT 1; SELECT 2").is_err());
        assert!(conn
            .query_row("SELECT STRPTIME('', '%m/%d/%Y')", [], |r| r
                .get::<_, String>(0))
            .is_err());
        let count: i64 = conn.query_row("SELECT COUNT(*) FILTER (WHERE TRY_STRPTIME(NULLIF(v, ''), '%m/%d/%Y') IS NULL) FROM (VALUES (''), ('bad'), ('10/16/2026')) t(v)", [], |r| r.get(0)).unwrap();
        assert_eq!(
            count, 2,
            "safe conversion preserves blanks and invalid values for review"
        );
    }

    #[test]
    fn model_query_templates_return_audit_rows() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Template model".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![
                        vec!["Metric".to_string(), "FY27E".to_string()],
                        vec!["Revenue".to_string(), "100".to_string()],
                        vec!["Growth".to_string(), "10%".to_string()],
                        vec!["Next revenue".to_string(), String::new()],
                    ],
                    formulas: BTreeMap::from([("B4".to_string(), "=B2*(1+B3)".to_string())]),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();

        let formula_audit =
            query_model_template(&created.model_id, "formula_audit", &Value::Null, 20).unwrap();
        assert_eq!(formula_audit.row_count, 1);
        assert!(formula_audit.columns.contains(&"formula".to_string()));

        let source_coverage = query_model_template(
            &created.model_id,
            "source_coverage",
            &json!({ "missingOnly": false }),
            20,
        )
        .unwrap();
        assert!(source_coverage.row_count >= 4);
        assert!(source_coverage
            .columns
            .contains(&"coverage_state".to_string()));

        let hardcodes = query_model_template(
            &created.model_id,
            "hardcode_audit",
            &json!({ "minColumn": 2 }),
            20,
        )
        .unwrap();
        assert!(hardcodes.row_count >= 2);

        let range = query_model_template(
            &created.model_id,
            "cell_range",
            &json!({ "sheet": "Sheet1", "range": "A1:B4" }),
            20,
        )
        .unwrap();
        assert_eq!(range.row_count, 8);
        assert_eq!(
            range.columns,
            [
                "sheet_name",
                "cell_ref",
                "display_value",
                "value_type",
                "formula",
                "number_format"
            ]
        );
        let styled = query_model_template(
            &created.model_id,
            "cell_range",
            &json!({ "sheet": "Sheet1", "range": "A1:B4", "styles": true }),
            20,
        )
        .unwrap();
        assert_eq!(styled.row_count, 8);
        assert_eq!(styled.columns.len(), 15, "{:?}", styled.columns);
        for column in ["format_json", "bold", "align_v"] {
            assert!(
                styled.columns.contains(&column.to_string()),
                "{column}: {:?}",
                styled.columns
            );
        }

        let formula_search = query_model_template(
            &created.model_id,
            "formula_search",
            &json!({ "sheet": "Sheet1", "formula": "B2*(1+B3)" }),
            20,
        )
        .unwrap();
        assert_eq!(formula_search.row_count, 1);
        assert_eq!(formula_search.rows[0][0], json!("Sheet1"));
        assert_eq!(formula_search.rows[0][1], json!("B4"));

        let row_lookup = query_model_template(
            &created.model_id,
            "row_lookup",
            &json!({
                "sheet": "Sheet1",
                "keyColumn": "A",
                "keyValue": "Revenue",
                "valueColumn": "B"
            }),
            20,
        )
        .unwrap();
        assert_eq!(row_lookup.row_count, 1);
        assert_eq!(row_lookup.rows[0][0], json!("Sheet1"));
        assert_eq!(row_lookup.rows[0][1], json!("B2"));
    }

    #[test]
    fn model_artifact_path_accepts_only_its_source_and_recorded_exports() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let source = dir.path().join("source.xlsx");
        let exported = dir.path().join("source_v02.xlsx");
        let unrelated = dir.path().join("unrelated.xlsx");
        std::fs::write(&source, b"source").unwrap();
        std::fs::write(&exported, b"export").unwrap();
        std::fs::write(&unrelated, b"other").unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Artifact path model".to_string(),
                source_path: Some(source.to_string_lossy().into_owned()),
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["Value".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        let record = get_model_record(&created.model_id).unwrap();
        let conn = open_duckdb(&record.duckdb_path).unwrap();
        conn.lock()
            .execute(
                "INSERT INTO exports (id, model_id, format, path, created_at)
                 VALUES ('export-1', ?1, 'xlsx', ?2, ?3)",
                duck_params![
                    created.model_id.as_str(),
                    exported.to_string_lossy().as_ref(),
                    Utc::now().to_rfc3339(),
                ],
            )
            .unwrap();

        assert!(model_has_artifact_path(&created.model_id, &source.to_string_lossy()).unwrap());
        assert!(model_has_artifact_path(&created.model_id, &exported.to_string_lossy()).unwrap());
        assert!(!model_has_artifact_path(&created.model_id, &unrelated.to_string_lossy()).unwrap());
    }

    /// The compound indexes builds before their removal created on every open.
    const OLDER_BUILD_INDEXES: [&str; 6] = [
        "CREATE INDEX IF NOT EXISTS idx_cells_model_sheet ON cells(model_id, sheet_id, row_index, column_index)",
        "CREATE INDEX IF NOT EXISTS idx_cells_model_ref ON cells(model_id, sheet_id, cell_ref)",
        "CREATE INDEX IF NOT EXISTS idx_dependencies_model_cell ON dependencies(model_id, sheet_id, cell_ref)",
        "CREATE INDEX IF NOT EXISTS idx_dependencies_precedent ON dependencies(model_id, depends_on_sheet_id, depends_on_first_row, depends_on_last_row)",
        "CREATE INDEX IF NOT EXISTS idx_diagnostics_model ON diagnostics(model_id, created_at)",
        "CREATE INDEX IF NOT EXISTS idx_cell_styles_model_window ON cell_styles(model_id, sheet_id, row_index, column_index)",
    ];

    fn index_names(conn: &DuckConnection) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT index_name FROM duckdb_indexes() ORDER BY index_name")
            .unwrap();
        let names = stmt.query_map([], |row| row.get(0)).unwrap();
        names.collect::<Result<_, _>>().unwrap()
    }

    /// Every stored table: its definition, then all of its rows.
    fn stored_tables(conn: &DuckConnection) -> Vec<(String, Vec<String>)> {
        let mut stmt = conn
            .prepare(
                "SELECT table_name, sql FROM duckdb_tables() WHERE NOT temporary
                 ORDER BY table_name",
            )
            .unwrap();
        let tables = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<Vec<(String, String)>, _>>()
            .unwrap();
        tables
            .into_iter()
            .map(|(table, sql)| {
                let mut stmt = conn
                    .prepare(&format!(
                        "SELECT CAST(t AS VARCHAR) FROM {table} t ORDER BY 1"
                    ))
                    .unwrap();
                let rows = stmt.query_map([], |row| row.get(0)).unwrap();
                (sql, rows.collect::<Result<_, _>>().unwrap())
            })
            .collect()
    }

    /// Reopen the file as an older build does, adding the indexes back, and
    /// write to it. `crash` leaves that work in the write-ahead log.
    fn open_with_an_older_build(path: &Path, author: &str, crash: bool) {
        forget_duckdb_connection(path);
        let conn = DuckConnection::open(path).unwrap();
        for sql in OLDER_BUILD_INDEXES {
            conn.execute_batch(sql).unwrap();
        }
        assert_eq!(index_names(&conn).len(), 7);
        conn.execute("UPDATE comments SET author = ?1", duck_params![author])
            .unwrap();
        conn.execute("UPDATE cells SET row_index = row_index", [])
            .unwrap();
        if crash {
            conn.execute_batch("PRAGMA disable_checkpoint_on_shutdown")
                .unwrap();
        }
        drop(conn);
        let mut wal = path.as_os_str().to_owned();
        wal.push(".wal");
        assert_eq!(Path::new(&wal).exists(), crash);
    }

    #[test]
    fn a_file_with_the_unused_compound_indexes_loses_them_and_keeps_working() {
        use crate::spreadsheet::ops::SpreadsheetCellStyleEdit;
        use crate::spreadsheet::{apply_operations, evict_session, undo};

        for crash in [false, true] {
            let _ = init_with_connection(Connection::open_in_memory().unwrap());
            let dir = tempdir().unwrap();
            let created = create_model(
                dir.path(),
                SpreadsheetModelCreateInput {
                    project_id: None,
                    session_id: None,
                    title: "Older build".to_string(),
                    source_path: None,
                    format: "xlsx".to_string(),
                    sheets: vec![SpreadsheetModelSheetInput {
                        name: "Sheet1".to_string(),
                        rows: (1..=50)
                            .map(|row| vec![row.to_string(), String::new()])
                            .collect(),
                        formulas: (1..=50)
                            .map(|row| (format!("B{row}"), format!("=A{row}*2")))
                            .collect(),
                        number_formats: BTreeMap::new(),
                        start_row: Some(1),
                        start_column: Some(1),
                    }],
                    sources: Vec::new(),
                    imported_metadata: BTreeMap::new(),
                },
            )
            .unwrap();
            let id = created.model_id.as_str();
            let path = PathBuf::from(&created.duckdb_path);
            let set = |cell: &str, value: Option<Value>, formula: Option<&str>| {
                SpreadsheetModelOperation::SetCell {
                    sheet: "Sheet1".to_string(),
                    cell: cell.to_string(),
                    value,
                    formula: formula.map(ToOwned::to_owned),
                }
            };
            let bold = |bold: bool| SpreadsheetModelOperation::SetCellStyles {
                sheet_name: "Sheet1".to_string(),
                styles: vec![SpreadsheetCellStyleEdit {
                    cell: "A3".to_string(),
                    bold: Some(Some(bold)),
                    ..Default::default()
                }],
            };
            apply_operations(
                id,
                "user",
                vec![
                    bold(true),
                    set("D1", None, Some("=1/0")),
                    SpreadsheetModelOperation::AddComment {
                        sheet: "Sheet1".to_string(),
                        cell: "A1".to_string(),
                        body: "Check".to_string(),
                        author: None,
                    },
                ],
            )
            .unwrap();

            // An older build held the file last, then this one, twice over:
            // the second pass is a file that has already been cleaned once.
            for author in ["first", "second"] {
                evict_session(id);
                open_with_an_older_build(&path, author, crash);
                let opened = {
                    let conn = open_duckdb(&created.duckdb_path).unwrap();
                    let conn = conn.lock();
                    assert_eq!(index_names(&conn), ["idx_assertions_model"]);
                    stored_tables(&conn)
                };
                assert!(format!("{opened:?}").contains(author));
                forget_duckdb_connection(&path);
                {
                    let conn = open_duckdb(&created.duckdb_path).unwrap();
                    let conn = conn.lock();
                    assert_eq!(index_names(&conn), ["idx_assertions_model"]);
                    assert_eq!(
                        stored_tables(&conn),
                        opened,
                        "a second open changes nothing"
                    );
                }

                let read = |sql: &str| query_model(id, sql, 100).unwrap().rows;
                let b3 = "SELECT display_value FROM cells WHERE cell_ref = 'B3'";
                let style = "SELECT cell_ref, bold FROM cell_styles";
                assert_eq!(read(b3), [[json!("6")]]);
                assert_eq!(read(style), [[json!("A3"), json!(true)]]);
                apply_operations(id, "user", vec![set("A3", Some(json!(10)), None)]).unwrap();
                assert_eq!(read(b3), [[json!("20")]]);
                apply_operations(id, "user", vec![bold(false)]).unwrap();
                assert_eq!(read(style), [[json!("A3"), json!(false)]]);
                apply_operations(
                    id,
                    "user",
                    vec![SpreadsheetModelOperation::InsertRows {
                        sheet_name: "Sheet1".to_string(),
                        row: 1,
                        count: 2,
                    }],
                )
                .unwrap();
                assert_eq!(read(style), [[json!("A5"), json!(false)]]);
                assert_eq!(
                    read("SELECT display_value, formula FROM cells WHERE cell_ref = 'B5'"),
                    [[json!("20"), json!("=A5*2")]]
                );
                for _ in 0..3 {
                    undo(id).unwrap();
                }
                assert_eq!(read(b3), [[json!("6")]]);
                assert_eq!(read(style), [[json!("A3"), json!(true)]]);
            }
            evict_session(id);
            forget_duckdb_connection(&path);
        }
    }

    /// Deterministic pseudo-random generator (64-bit LCG, Knuth constants).
    /// No rand dependency: replay determinism needs a fixed op sequence, not
    /// statistical quality.
    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, bound: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) % bound
        }
    }

    fn pseudo_random_operation(rng: &mut Lcg, index: usize) -> SpreadsheetModelOperation {
        let cell = format!(
            "{}{}",
            column_label_one_based((rng.below(8) + 1) as usize),
            rng.below(12) + 1
        );
        match rng.below(10) {
            // SetCell dominates: value-only, formula-only, both, and clears.
            0..=2 => SpreadsheetModelOperation::SetCell {
                sheet: "Sheet1".to_string(),
                cell,
                value: Some(json!(rng.below(100_000) as i64)),
                formula: None,
            },
            3..=4 => SpreadsheetModelOperation::SetCell {
                sheet: "Sheet1".to_string(),
                cell,
                value: None,
                formula: Some(format!("=A{}*{}", rng.below(12) + 1, rng.below(9) + 1)),
            },
            5 => SpreadsheetModelOperation::SetCell {
                sheet: "Sheet1".to_string(),
                cell,
                value: Some(json!(format!("label {index}"))),
                formula: Some(format!("=SUM(A1:A{})", rng.below(12) + 1)),
            },
            6 => SpreadsheetModelOperation::SetCell {
                sheet: "Sheet1".to_string(),
                cell,
                value: None,
                formula: None,
            },
            7 => SpreadsheetModelOperation::AddComment {
                sheet: "Sheet1".to_string(),
                cell,
                body: format!("comment {index}"),
                author: if rng.below(2) == 0 {
                    Some(format!("reviewer-{}", rng.below(4)))
                } else {
                    None
                },
            },
            8 => SpreadsheetModelOperation::AddAssumption {
                label: format!("assumption {index}"),
                value: Some(json!(rng.below(1_000) as i64)),
                rationale: if rng.below(2) == 0 {
                    Some(format!("rationale {index}"))
                } else {
                    None
                },
                source_id: None,
            },
            _ => SpreadsheetModelOperation::AttachSource {
                sheet: "Sheet1".to_string(),
                cell,
                title: format!("source {index}"),
                uri: Some(format!("https://example.com/{index}")),
                source_type: Some("web".to_string()),
                anchor: Some(json!({ "page": rng.below(30) + 1 })),
                excerpt: None,
            },
        }
    }

    /// Full semantic state of the materialized model: cells (values +
    /// formulas), comments, assumptions, and sources, in stable order.
    /// Materialized ids are included on purpose — replay must reuse the ids
    /// recorded in the event payloads, not mint new ones.
    fn materialized_state(model_id: &str) -> Vec<Vec<Value>> {
        let mut state = Vec::new();
        for sql in [
            "SELECT sheet_name, cell_ref, display_value, formula
             FROM cells ORDER BY sheet_name, row_index, column_index, cell_ref",
            "SELECT id, sheet_id, cell_ref, author, body, created_at
             FROM comments ORDER BY id",
            "SELECT id, label, value_json, source_id, rationale, created_at
             FROM assumptions ORDER BY id",
            "SELECT id, title, uri, source_type, anchor_json, excerpt, created_at
             FROM sources ORDER BY id",
            "SELECT sheet_id, cell_ref, formula, normalized_formula
             FROM formulas ORDER BY sheet_id, cell_ref",
        ] {
            state.extend(query_model(model_id, sql, 5000).unwrap().rows);
        }
        state
    }

    /// Determinism gate for the op-vocabulary expansion (W3-5): applying a
    /// seeded pseudo-random sequence of every current operation variant and
    /// then replaying the event ledger into a freshly rematerialized model
    /// must reproduce identical cell values, formulas, comments,
    /// assumptions, and sources.
    #[test]
    fn ledger_replay_is_deterministic_over_random_operation_sequences() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Replay determinism model".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![
                        vec!["Metric".to_string(), "FY27E".to_string()],
                        vec!["Revenue".to_string(), "100".to_string()],
                    ],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();

        const OPERATION_COUNT: usize = 200;
        let mut rng = Lcg(0x5EED_CAFE_F00D_D00D);
        for index in 0..OPERATION_COUNT {
            apply_operation(
                &created.model_id,
                "replay-test",
                pseudo_random_operation(&mut rng, index),
            )
            .unwrap();
        }

        let before = materialized_state(&created.model_id);
        assert!(
            before.len() > OPERATION_COUNT / 2,
            "operation sequence should leave substantial state to compare"
        );

        // Replay rematerializes from scratch: the import event wipes every
        // model table, then each operation event re-applies with its
        // recorded materialization ids and timestamps.
        let restored = restore_model_from_events(&created.model_id, None).unwrap();
        assert_eq!(restored.replayed_event_count, OPERATION_COUNT + 1);

        let after = materialized_state(&created.model_id);
        assert_eq!(
            before, after,
            "ledger replay must reproduce identical model state"
        );
    }

    /// Events written before diagnostics carried id/kind/severity must keep
    /// writing byte-identical rows: diagnostic_kind='formula_error',
    /// severity='error', and the derived diag_{model}_formula_{sheet}_{cell}
    /// id.
    #[test]
    fn legacy_diagnostics_payloads_replay_with_the_original_row_shape() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Legacy diagnostics".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["1".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        let sheet_id: String = {
            let result = query_model(&created.model_id, "SELECT id FROM sheets", 1).unwrap();
            result.rows[0][0].as_str().unwrap().to_string()
        };

        // The exact wire shape a pre-assertion event carried: no id, no
        // kind, no severity on the diagnostic; no removedDiagnostics field.
        let payload: SpreadsheetBatchEventPayload = serde_json::from_value(serde_json::json!({
            "operations": [],
            "post": {
                "sheets": [],
                "upserts": [],
                "removed": [],
                "diagnostics": [
                    {"sheetId": sheet_id, "cellRef": "B2", "message": "B2 evaluates to #DIV/0!"}
                ]
            }
        }))
        .unwrap();
        assert!(payload.post.diagnostics[0].id.is_none());
        assert!(payload.post.removed_diagnostics.is_empty());

        let record = get_model_record(&created.model_id).unwrap();
        let conn = open_duckdb(&record.duckdb_path).unwrap();
        let conn = conn.lock();
        apply_batch_event_to_duckdb(
            &conn,
            &created.model_id,
            &payload,
            "2026-01-01T00:00:00Z",
            2,
        )
        .unwrap();
        drop(conn);

        let rows = query_model(
            &created.model_id,
            "SELECT id, diagnostic_kind, severity, message FROM diagnostics",
            10,
        )
        .unwrap();
        assert_eq!(rows.row_count, 1);
        assert_eq!(
            rows.rows[0][0].as_str().unwrap(),
            format!("diag_{}_formula_{}_B2", created.model_id, sheet_id)
        );
        assert_eq!(rows.rows[0][1], Value::String("formula_error".to_string()));
        assert_eq!(rows.rows[0][2], Value::String("error".to_string()));

        // And a default-shaped diagnostic serializes WITHOUT the new fields,
        // so new events for plain formula errors stay byte-compatible too.
        let wire = serde_json::to_value(&payload.post.diagnostics[0]).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({
                "sheetId": sheet_id,
                "cellRef": "B2",
                "message": "B2 evaluates to #DIV/0!"
            })
        );
    }
}
