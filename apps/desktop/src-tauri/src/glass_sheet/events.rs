//! Tells the window what an edit changed: one Tauri event per applied batch,
//! with the payload the engine builds.

use crate::spreadsheet::{
    cells_updated_payload, supports_eager_calculation, take_pending_reconcile,
    warm_projection_dependencies, warm_session, SpreadsheetApplyOutcome,
};

/// Emitted once after every apply/undo/redo batch.
pub const CELLS_UPDATED_EVENT: &str = "spreadsheet_model:cells_updated";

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
    if !supports_eager_calculation(model_id).map_err(|error| error.to_string())? {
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
