//! Spreadsheet engine sessions: the op ledger as the single edit path.
//!
//! This module owns the live `CalcEngine` per model (lazy, hydrated from the
//! DuckDB projection), executes operation batches for user and agent alike,
//! keeps the DuckDB projection in sync via engine diffs, and derives
//! inverse-op undo/redo from ledger pre-images. Commands stay thin: they
//! validate, call `apply_operations`/`undo`/`redo`, and emit the
//! `spreadsheet_model:cells_updated` event with the returned outcome.

// The pure primitives live in `sheet_core` so `storage/` can reach them
// without importing this module. Re-exported here so every existing
// `crate::spreadsheet::ops` path keeps resolving.
pub(crate) use crate::sheet_core::a1;
pub use crate::sheet_core::{operation, ops};

mod apply;
mod assertions;
mod compatibility_formulas;
pub(crate) mod date_system;
#[cfg(test)]
mod defined_name_tests;
mod deleted_sheets;
#[cfg(test)]
mod derived_projection_tests;
mod error_triage;
pub(crate) mod export;
#[cfg(test)]
mod export_namespace_tests;
#[cfg(test)]
mod export_package_tests;
mod file_import;
pub(crate) mod model_check;
mod package_budget;
pub(crate) mod package_integrity;
mod package_wiring;
pub(crate) mod pdf_export;
#[cfg(test)]
pub(crate) mod performance;
#[cfg(test)]
mod reliability_tests;
pub(crate) mod render;
mod script;
mod session;
mod text_dates;
mod xlsx_chart;
mod xlsx_import;
pub(crate) mod xlsx_manifest;
pub(crate) mod xlsx_recovery;
mod xlsx_surgery;

pub use assertions::{checks_for_model, SpreadsheetAssertionResult, SpreadsheetCheckRow};
pub(crate) use compatibility_formulas::compatibility_formula_range;
#[cfg(test)]
pub(crate) use compatibility_formulas::tests::{xlsb_fixture, FormulaKind};
pub use error_triage::{SpreadsheetErrorTriage, SpreadsheetErrorTriageCell};

pub use apply::{
    add_next_sheet, add_next_sheet_at, apply_operations, apply_operations_with_context,
    projection_refetch_outcome, redo, redo_as, revert_batch, take_pending_reconcile,
    transfer_sheet, undo, undo_as, undo_state, SpreadsheetAddedSheetOutcome,
    SpreadsheetApplyMetrics, SpreadsheetApplyOutcome, SpreadsheetSheetTabColor,
    SpreadsheetSheetTransferOutcome, SpreadsheetUpdatedCell, SpreadsheetUpdatedColumnWidth,
    SpreadsheetUpdatedRowHeight, SpreadsheetUpdatedSheet, REFETCH_CELL_LIMIT,
};
pub(crate) use apply::{engine_failure_message_sql, warm_projection_dependencies};
pub use export::{
    export_model_csv, export_model_csv_with_context, export_model_sheet_csv,
    export_model_sheet_csv_with_context, export_model_xlsx, export_model_xlsx_with_context,
    model_export_extension,
};
pub use file_import::capture_legacy_formula_caches;
pub(crate) use file_import::{import_spreadsheet_file_streaming, SpreadsheetFileImportRequest};
pub(crate) use package_budget::{open_calamine_bytes, open_calamine_workbook};
pub use script::{run_script, ScriptRunOutcome};
pub use session::{evict_session, warm_session};
pub(crate) use xlsx_import::{
    plan_xlsx_stream, read_xlsx_import_metadata_with_progress, read_xlsx_number_format_maps,
    read_xlsx_shared_formula_maps, read_xlsx_workbook_features, stream_xlsx_cells,
};
pub use xlsx_recovery::host::{recover_workbook_copy_to_new_path, WorkbookRecoveryReceipt};
pub use xlsx_surgery::{export_model_with_surgery, KeptAnchor, KeptAnchorWarning};

/// Emitted once after every apply/undo/redo batch.
pub const CELLS_UPDATED_EVENT: &str = "spreadsheet_model:cells_updated";

/// Wire payload for `CELLS_UPDATED_EVENT`:
/// `{modelId, actor, sequence, refetch, sheets: [{sheetName, cells: [{r, c, v, f?}]}],
/// sheetNames: [..], columnWidths: [{sheetName, col, width}],
/// rowHeights: [{sheetName, row, height}], charts?: [..]}`. `sheetNames` is
/// the model's canonical sheet order after the batch — the grid's
/// authoritative signal for sheet add/rename/delete/reorder. When `refetch`
/// is true the batch changed more than `REFETCH_CELL_LIMIT` cells, `sheets`
/// is empty, and the grid refetches its window; `columnWidths` and
/// `rowHeights` (bounded deltas, `null` size = back to default) still ride
/// along. `charts` (the full post-batch chart list, all sheets) appears
/// only when the batch contained a chart operation or a structural edit
/// changed a chart.
pub fn cells_updated_payload(outcome: &SpreadsheetApplyOutcome) -> serde_json::Value {
    let mut payload = serde_json::json!({
        "modelId": outcome.model_id,
        "actor": outcome.actor,
        "sequence": outcome.sequence,
        "snapshotId": outcome.snapshot_id,
        "refetch": outcome.refetch,
        "sheets": outcome.sheets,
        "sheetNames": outcome.sheet_names,
        "sheetTabColors": outcome.sheet_tab_colors,
        "sheetFreezePanes": outcome.sheet_freeze_panes,
        "columnWidths": outcome.column_widths,
        "rowHeights": outcome.row_heights,
    });
    if let Some(charts) = &outcome.charts {
        payload["charts"] = serde_json::json!(charts);
    }
    // Failed and stale assertions ride the same event the grid already
    // listens to, so verification state reaches the UI without a second
    // round trip. Omitted when empty: an absent key means "nothing to
    // report", never "not checked" — the stale status carries that.
    if !outcome.assertions.is_empty() {
        payload["assertions"] = serde_json::json!(outcome.assertions);
    }
    payload
}

/// Emits `spreadsheet_model:cells_updated` for a completed batch. Same
/// AppHandle-backed pattern as `agent::tauri_approval::AppHandleEmitter`;
/// payload construction stays testable via `cells_updated_payload`.
pub fn emit_cells_updated(app: &tauri::AppHandle, outcome: &SpreadsheetApplyOutcome) {
    emit_model_update(app, outcome, false);
}

/// A historical restore can move the served sequence backwards. Name this
/// transition explicitly so a delayed ordinary event cannot reset a view.
pub fn emit_model_restored(app: &tauri::AppHandle, outcome: &SpreadsheetApplyOutcome) {
    emit_model_update(app, outcome, true);
}

fn emit_model_update(app: &tauri::AppHandle, outcome: &SpreadsheetApplyOutcome, restored: bool) {
    use tauri::Emitter;
    let mut payload = cells_updated_payload(outcome);
    if restored {
        payload["revisionReset"] = serde_json::json!(true);
    }
    if let Err(error) = app.emit(CELLS_UPDATED_EVENT, payload) {
        tracing::warn!(target: "spreadsheet", "emit({CELLS_UPDATED_EVENT}) failed: {error}");
    }
}

/// Emits the hydration-reconcile event stashed on a model's session, if
/// any. Commands that obtained a session call this BEFORE emitting their
/// own batch event so the grid sees the reconciled base state first.
pub fn emit_pending_reconcile(app: &tauri::AppHandle, model_id: &str) {
    if let Some(outcome) = take_pending_reconcile(model_id) {
        emit_cells_updated(app, &outcome);
    }
}

/// Eagerly hydrate an eligible model's engine session (reconciling a stale
/// projection) and emit the reconcile event, if any. Large models remain
/// cold but prepare their compact dependency proof here, allowing independent
/// values/formulas to stay projection-backed without a first-edit scan.
pub fn warm_session_and_emit(app: &tauri::AppHandle, model_id: &str) -> Result<(), String> {
    if !session::supports_eager_calculation(model_id).map_err(|error| error.to_string())? {
        // This command is already dispatched on a background worker by the
        // grid. Build only the compact precedent proof now, so the first
        // constant or independent helper formula does not pay the scan.
        warm_projection_dependencies(model_id).map_err(|error| error.to_string())?;
        tracing::info!(
            target: "spreadsheet",
            "prepared large model {model_id} for projection-backed edits; full calculation session remains cold"
        );
        return Ok(());
    }
    let reconcile = warm_session(model_id).map_err(|error| error.to_string())?;
    if let Some(outcome) = reconcile {
        emit_cells_updated(app, &outcome);
    }
    Ok(())
}
