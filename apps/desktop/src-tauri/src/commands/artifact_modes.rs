use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::artifact_export::{ArtifactModeExportRequest, ArtifactModeExportResponse};
use crate::artifact_import::{
    ArtifactModeCreateRequest, ArtifactModeImportCancelRequest, ArtifactModeImportRequest,
    ArtifactModeImportResponse,
};
pub use crate::artifact_source::{
    ArtifactModeOpenSourceResponse, ArtifactModeResolveSourceResponse, ArtifactSourceReference,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactModeResolveSourceRequest {
    pub source: ArtifactSourceReference,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactModeOpenSourceRequest {
    pub source: ArtifactSourceReference,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetGridDataEdgeRequest {
    pub model_id: String,
    pub sheet_index: u32,
    pub row: u32,
    pub col: u32,
    pub direction: String,
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_grid_data_edge(
    request: SpreadsheetGridDataEdgeRequest,
) -> Result<crate::storage::spreadsheet_grid::SpreadsheetGridEdgeTarget, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::storage::spreadsheet_grid::data_edge(
            &request.model_id,
            request.sheet_index,
            request.row,
            request.col,
            &request.direction,
        )
        .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Grid edge worker failed: {error}"))?
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetGridFetchRangeRequest {
    pub model_id: String,
    pub sheet_index: u32,
    pub row_start: u32,
    pub row_end: u32,
    pub col_start: u32,
    pub col_end: u32,
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_grid_fetch_range(
    request: SpreadsheetGridFetchRangeRequest,
) -> Result<crate::storage::spreadsheet_grid::SpreadsheetGridRange, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::storage::spreadsheet_grid::fetch_range(
            &request.model_id,
            request.sheet_index,
            request.row_start,
            request.row_end,
            request.col_start,
            request.col_end,
        )
        .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Grid fetch worker failed: {error}"))?
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetApplyOperationsRequest {
    pub expected_ledger_seq: i64,
    pub expected_snapshot_id: String,
    pub model_id: String,
    pub actor: String,
    pub operations: Vec<crate::spreadsheet::ops::SpreadsheetModelOperation>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetModelIdRequest {
    #[serde(default)]
    pub expected_ledger_seq: Option<i64>,
    #[serde(default)]
    pub expected_snapshot_id: Option<String>,
    pub model_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetAddSheetRequest {
    pub expected_ledger_seq: i64,
    pub expected_snapshot_id: String,
    pub model_id: String,
    /// 0-based insertion position; append when omitted. Shift+F11 passes
    /// the active sheet's index (Excel inserts before the active sheet).
    #[serde(default)]
    pub index: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetRevertBatchRequest {
    pub model_id: String,
    pub sequence: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetTransferSheetRequest {
    pub expected_source_ledger_seq: i64,
    pub expected_target_ledger_seq: i64,
    pub expected_source_snapshot_id: String,
    pub expected_target_snapshot_id: String,
    pub source_model_id: String,
    pub target_model_id: String,
    pub source_sheet_name: String,
    pub target_index: Option<u32>,
    pub move_source: bool,
    pub actor: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetApplyResponse {
    pub snapshot_id: Option<String>,
    pub sequence: i64,
    pub changed_cells: usize,
    /// Canonical post-apply sheet state. Returning this directly closes the
    /// correctness gap where a successful structural mutation could precede
    /// (or outlive) its best-effort window event.
    pub sheet_names: Vec<String>,
    pub sheet_tab_colors: Vec<crate::spreadsheet::SpreadsheetSheetTabColor>,
    pub sheet_freeze_panes: Vec<crate::storage::spreadsheet_model::SpreadsheetSheetFreezePanes>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetUndoStateResponse {
    pub undo: bool,
    pub redo: bool,
    /// Durable operation batches recorded after import. Unlike the
    /// process-local undo stack, this survives an app restart and is the
    /// authoritative signal that reopening from disk would discard work.
    pub persisted_edits: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetTransferSheetResponse {
    pub target_sheet_name: String,
    pub target: SpreadsheetApplyResponse,
    pub source: Option<SpreadsheetApplyResponse>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetAddSheetResponse {
    pub sheet_name: String,
    pub apply: SpreadsheetApplyResponse,
}

fn spreadsheet_apply_response(
    app: &AppHandle,
    outcome: crate::spreadsheet::SpreadsheetApplyOutcome,
) -> SpreadsheetApplyResponse {
    // Under `RUST_LOG=latency=debug`, where the batch's time went, inside
    // its command's span. Logged here, not in the engine: `spreadsheet/`
    // may not reach the host's logging (`glasssheet_boundary_locks.rs`).
    tracing::debug!(
        target: crate::crash_report::LATENCY_TARGET,
        strategy = outcome.metrics.strategy,
        stages = ?outcome.metrics.stages,
        "spreadsheet apply"
    );
    // If this call hydrated the session, hydration may have reconciled a
    // stale projection; its event must precede the batch event.
    crate::spreadsheet::emit_pending_reconcile(app, &outcome.model_id);
    crate::spreadsheet::emit_cells_updated(app, &outcome);
    SpreadsheetApplyResponse {
        snapshot_id: outcome.snapshot_id,
        sequence: outcome.sequence,
        changed_cells: outcome.changed_cell_count,
        sheet_names: outcome.sheet_names,
        sheet_tab_colors: outcome.sheet_tab_colors,
        sheet_freeze_panes: outcome.sheet_freeze_panes,
    }
}

/// Ensure a model's engine session exists so hydration recomputes the
/// projection and repairs stale displays (imported formula cells carry the
/// file's cached values until an engine evaluates them). The grid calls
/// this fire-and-forget when it binds a model, so just OPENING a stale
/// model corrects it — no edit required. Body lives in
/// `spreadsheet::warm_session_and_emit`, shared with the import paths.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_session_warm(
    app: AppHandle,
    request: SpreadsheetModelIdRequest,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::spreadsheet::warm_session_and_emit(&app, &request.model_id)
    })
    .await
    .map_err(|error| format!("Spreadsheet warm worker failed: {error}"))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_apply_operations(
    app: AppHandle,
    request: SpreadsheetApplyOperationsRequest,
) -> Result<SpreadsheetApplyResponse, String> {
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        crate::storage::spreadsheet_access::at_snapshot(
            &request.model_id,
            &request.expected_snapshot_id,
            request.expected_ledger_seq,
            || {
                crate::spreadsheet::apply_operations(
                    &request.model_id,
                    &request.actor,
                    request.operations,
                )
            },
        )
        .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Spreadsheet apply worker failed: {error}"))??;
    Ok(spreadsheet_apply_response(&app, outcome))
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_transfer_sheet(
    app: AppHandle,
    request: SpreadsheetTransferSheetRequest,
) -> Result<SpreadsheetTransferSheetResponse, String> {
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        crate::storage::spreadsheet_access::at_two_snapshots(
            (
                &request.source_model_id,
                &request.expected_source_snapshot_id,
                request.expected_source_ledger_seq,
            ),
            (
                &request.target_model_id,
                &request.expected_target_snapshot_id,
                request.expected_target_ledger_seq,
            ),
            || {
                crate::spreadsheet::transfer_sheet(
                    &request.source_model_id,
                    &request.target_model_id,
                    &request.source_sheet_name,
                    request.target_index,
                    request.move_source,
                    &request.actor,
                )
            },
        )
        .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Spreadsheet transfer worker failed: {error}"))??;
    let target_sheet_name = outcome.target_sheet_name;
    let target = spreadsheet_apply_response(&app, outcome.target);
    let source = outcome
        .source
        .map(|source| spreadsheet_apply_response(&app, source));
    Ok(SpreadsheetTransferSheetResponse {
        target_sheet_name,
        target,
        source,
    })
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_add_sheet(
    app: AppHandle,
    request: SpreadsheetAddSheetRequest,
) -> Result<SpreadsheetAddSheetResponse, String> {
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        crate::storage::spreadsheet_access::at_snapshot(
            &request.model_id,
            &request.expected_snapshot_id,
            request.expected_ledger_seq,
            || crate::spreadsheet::add_next_sheet_at(&request.model_id, "user", request.index),
        )
        .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Spreadsheet sheet insertion worker failed: {error}"))??;
    Ok(SpreadsheetAddSheetResponse {
        sheet_name: outcome.sheet_name,
        apply: spreadsheet_apply_response(&app, outcome.apply),
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetSaveStateRequest {
    pub model_id: String,
    /// The file the document is saved to, when it has one.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetSaveState {
    /// The workbook holds edits that its file does not.
    pub unsaved: bool,
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_save_state(
    request: SpreadsheetSaveStateRequest,
) -> Result<SpreadsheetSaveState, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::storage::spreadsheet_model::model_has_unsaved_changes(
            &request.model_id,
            request
                .path
                .as_deref()
                .map(str::trim)
                .filter(|path| !path.is_empty()),
        )
        .map(|unsaved| SpreadsheetSaveState { unsaved })
        .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Spreadsheet save state worker failed: {error}"))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_transfer_targets(
    request: SpreadsheetModelIdRequest,
) -> Result<Vec<crate::storage::workbench::SpreadsheetTransferTarget>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::storage::workbench::spreadsheet_transfer_targets(&request.model_id)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Spreadsheet destination catalogue worker failed: {error}"))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_undo(
    app: AppHandle,
    request: SpreadsheetModelIdRequest,
) -> Result<SpreadsheetApplyResponse, String> {
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        let expected = request
            .expected_snapshot_id
            .as_deref()
            .ok_or("Missing expectedSnapshotId: read the current workbook before undo.")?;
        crate::storage::spreadsheet_access::at_snapshot(
            &request.model_id,
            expected,
            request
                .expected_ledger_seq
                .ok_or("Missing expectedLedgerSeq")?,
            || crate::spreadsheet::undo(&request.model_id),
        )
        .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Spreadsheet undo worker failed: {error}"))??;
    Ok(spreadsheet_apply_response(&app, outcome))
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_redo(
    app: AppHandle,
    request: SpreadsheetModelIdRequest,
) -> Result<SpreadsheetApplyResponse, String> {
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        let expected = request
            .expected_snapshot_id
            .as_deref()
            .ok_or("Missing expectedSnapshotId: read the current workbook before redo.")?;
        crate::storage::spreadsheet_access::at_snapshot(
            &request.model_id,
            expected,
            request
                .expected_ledger_seq
                .ok_or("Missing expectedLedgerSeq")?,
            || crate::spreadsheet::redo(&request.model_id),
        )
        .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Spreadsheet redo worker failed: {error}"))??;
    Ok(spreadsheet_apply_response(&app, outcome))
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_can_undo(
    request: SpreadsheetModelIdRequest,
) -> Result<SpreadsheetUndoStateResponse, String> {
    let (undo, redo) = crate::spreadsheet::undo_state(&request.model_id);
    let persisted_edits =
        crate::storage::spreadsheet_model::model_applied_batches(&request.model_id)
            .map_err(|error| format!("Could not inspect spreadsheet edit history: {error}"))?
            > 0;
    Ok(SpreadsheetUndoStateResponse {
        undo,
        redo,
        persisted_edits,
    })
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_change_batches_list(
    request: SpreadsheetModelIdRequest,
) -> Result<Vec<crate::spreadsheet::ops::SpreadsheetChangeBatch>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::storage::spreadsheet_model::list_change_batches(&request.model_id)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Spreadsheet change history worker failed: {error}"))?
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_revert_batch(
    app: AppHandle,
    request: SpreadsheetRevertBatchRequest,
) -> Result<SpreadsheetApplyResponse, String> {
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        crate::spreadsheet::revert_batch(&request.model_id, request.sequence, "user")
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Spreadsheet revert worker failed: {error}"))??;
    Ok(spreadsheet_apply_response(&app, outcome))
}

/// The model's charts (all sheets) in the wire shape the grid renders —
/// the same list that rides `cells_updated` when a batch touches charts.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_charts_list(
    request: SpreadsheetModelIdRequest,
) -> Result<Vec<crate::spreadsheet::ops::SpreadsheetChartState>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::storage::spreadsheet_model::list_model_charts(&request.model_id)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Chart list worker failed: {error}"))?
}

// ── Workmate code panel (Track M v0) ───────────────────────────────

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetSqlRunRequest {
    pub model_id: String,
    pub sql: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetSqlRunResponse {
    #[serde(flatten)]
    pub result: crate::storage::spreadsheet_model::SpreadsheetModelQueryResult,
    /// DuckDB connection/query/materialization time inside the blocking
    /// worker. This excludes frontend rendering and IPC serialization.
    pub execution_ms: f64,
}

/// Every declared check for a model, with its current verdict.
///
/// The Workbench verification strip used to assemble this itself, sending a
/// four-table SQL join through `spreadsheet_sql_run` and re-composing the
/// diagnostic-id rule as a string concatenation. That put the DuckDB schema
/// in a React component, where a column rename breaks the UI with no
/// compile error on either side. Storage owns its own schema now.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_checks_list(
    request: SpreadsheetModelIdRequest,
) -> Result<Vec<crate::spreadsheet::SpreadsheetCheckRow>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::storage::spreadsheet_model::with_model_connection(&request.model_id, |conn| {
            crate::spreadsheet::checks_for_model(conn, &request.model_id)
        })
        .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Spreadsheet checks worker failed: {error}"))?
}

/// Read-only SQL over the model's DuckDB projection for the Workmate code
/// panel. Reuses `storage::spreadsheet_model::query_model`, which enforces
/// the single-statement read-only guard; results cap at 500 rows.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_sql_run(
    request: SpreadsheetSqlRunRequest,
) -> Result<SpreadsheetSqlRunResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let started = std::time::Instant::now();
        let result =
            crate::storage::spreadsheet_model::query_model(&request.model_id, &request.sql, 500)
                .map_err(|error| error.to_string())?;
        Ok(SpreadsheetSqlRunResponse {
            result,
            execution_ms: started.elapsed().as_secs_f64() * 1_000.0,
        })
    })
    .await
    .map_err(|error| format!("Spreadsheet SQL worker failed: {error}"))?
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetScriptRunRequest {
    pub model_id: String,
    /// Sheet the panel is looking at; the model's first sheet when omitted.
    #[serde(default)]
    pub sheet_name: Option<String>,
    pub code: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetScriptRunResponse {
    /// Script stdout with the edit sentinel stripped.
    pub stdout: String,
    /// Python traceback or apply failure, verbatim for the output box.
    pub error: Option<String>,
    pub edit_count: usize,
    pub applied: bool,
    pub sequence: Option<i64>,
    pub changed_cells: usize,
}

/// Run a Workmate code-panel Python script against the model's active sheet
/// (domain logic in `glass_sheet::script`): dump -> PythonTool ->
/// sentinel -> ONE `SetCells` batch as actor "script". Emits the same
/// `cells_updated` event as every other apply, so the grid repaints live
/// and undo works for free.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn spreadsheet_script_run(
    app: AppHandle,
    request: SpreadsheetScriptRunRequest,
) -> Result<SpreadsheetScriptRunResponse, String> {
    let outcome = crate::glass_sheet::run_script(
        &request.model_id,
        request.sheet_name.as_deref(),
        &request.code,
    )
    .await?;
    let (applied, sequence, changed_cells) = match &outcome.apply {
        Some(apply) => {
            // The script's apply may have hydrated the session; a stashed
            // hydration reconcile must precede the batch event.
            crate::spreadsheet::emit_pending_reconcile(&app, &request.model_id);
            crate::spreadsheet::emit_cells_updated(&app, apply);
            (true, Some(apply.sequence), apply.changed_cell_count)
        }
        None => (false, None, 0),
    };
    Ok(SpreadsheetScriptRunResponse {
        stdout: outcome.stdout,
        error: outcome.error,
        edit_count: outcome.edit_count,
        applied,
        sequence,
        changed_cells,
    })
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn artifact_mode_export(
    app: AppHandle,
    request: ArtifactModeExportRequest,
) -> Result<ArtifactModeExportResponse, String> {
    crate::artifact_export::export(app, request).await
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn artifact_mode_export_cancel(
    request: crate::artifact_export::ArtifactModeExportCancelRequest,
) -> Result<(), String> {
    crate::artifact_export::cancel(request)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactExportRevealRequest {
    pub path: String,
}

/// Reveal an exported file in the platform file manager.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn artifact_export_reveal(
    app: AppHandle,
    request: ArtifactExportRevealRequest,
) -> Result<(), String> {
    crate::artifact_export::reveal(app, request.path)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactExportOpenRequest {
    pub path: String,
}

/// Open an exported file with its default application. This must run
/// Rust-side: the JS shell `open()` scope admits only mailto/tel/http(s)
/// URLs (correct for openInBrowser's URL callers), so every filesystem
/// path fails its regex. Opening from Rust skips that JS-only scope
/// instead of loosening the regex for the whole app.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn artifact_export_open(
    app: AppHandle,
    request: ArtifactExportOpenRequest,
) -> Result<(), String> {
    crate::artifact_export::open(app, request.path)
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn artifact_mode_import(
    app: AppHandle,
    request: ArtifactModeImportRequest,
) -> Result<ArtifactModeImportResponse, String> {
    crate::artifact_import::import(app, request).await
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn artifact_mode_import_cancel(
    request: ArtifactModeImportCancelRequest,
) -> Result<(), String> {
    crate::artifact_import::cancel(request)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbookRecoveryRequest {
    pub path: String,
    pub confirm_recovery: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbookRecoveryResponse {
    pub path: String,
    pub changed_parts: Vec<String>,
    pub source_sha256: String,
    pub disclosure: String,
    pub durability_uncertain: bool,
}

/// Explicit repair-copy action only; normal import never calls recovery.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn workbook_recover_copy(
    app: AppHandle,
    request: WorkbookRecoveryRequest,
) -> Result<Option<WorkbookRecoveryResponse>, String> {
    use crate::spreadsheet::xlsx_recovery::{host::CapturedSource, package::Publication};
    use tauri_plugin_dialog::DialogExt;
    if !request.confirm_recovery {
        return Err("Confirm Recover a copy before continuing.".into());
    }
    let source_path = std::path::PathBuf::from(request.path);
    let suggested = source_path
        .file_stem()
        .and_then(|x| x.to_str())
        .unwrap_or("workbook")
        .to_owned();
    let (source,copy)=tauri::async_runtime::spawn_blocking(move||{
        let source=CapturedSource::read(&source_path)?;
        let copy=source.recover().map_err(|_|"This workbook could not be recovered safely. Open it in its original application and save a new copy.".to_string())?;
        Ok::<_,String>((source,copy))
    }).await.map_err(|_|"Recovery worker did not complete.".to_string())??;
    let extension = source.extension.clone();
    let selected = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Save recovered copy — original unchanged")
            .set_file_name(format!("{suggested}_recovered.{extension}"))
            .add_filter("Recovered workbook", &[extension.as_str()])
            .blocking_save_file()
    })
    .await
    .map_err(|_| "Recovery save dialog did not complete.".to_string())?;
    let Some(selected) = selected else {
        return Ok(None);
    };
    let destination = selected
        .into_path()
        .map_err(|_| "Choose a local file for the recovered copy.".to_string())?;
    let destination_label = destination
        .to_str()
        .ok_or_else(|| "Choose a recovery destination with a Unicode-compatible path.".to_string())?
        .to_owned();
    tauri::async_runtime::spawn_blocking(move||{
        let status=source.publish(&copy,&destination)?;
        Ok(Some(WorkbookRecoveryResponse {
            path:destination_label,changed_parts:copy.changed_parts().to_vec(),
            source_sha256:copy.source_sha256().to_owned(),disclosure:copy.disclosure().to_owned(),
            durability_uncertain:status==Publication::PublishedDurabilityUncertain,
        }))
    }).await.map_err(|_|"Recovery publication worker did not complete. Check the chosen destination before retrying.".to_string())?
}

/// Create a local document through the same typed Workbench model boundary as
/// imports. The native save dialog owns path selection; the supported kinds
/// are a blank XLSX spreadsheet and a one-slide PPTX presentation, so the Add
/// Source UI never learns file semantics.
#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn artifact_mode_create(
    app: AppHandle,
    request: ArtifactModeCreateRequest,
) -> Result<Option<ArtifactModeImportResponse>, String> {
    crate::artifact_import::create(app, request).await
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn artifact_mode_resolve_source(
    request: ArtifactModeResolveSourceRequest,
) -> Result<ArtifactModeResolveSourceResponse, String> {
    Ok(crate::artifact_source::resolve(request.source))
}

#[tauri::command]
#[tracing::instrument(target = "latency", level = "debug", skip_all)]
pub async fn artifact_mode_open_source(
    app: AppHandle,
    request: ArtifactModeOpenSourceRequest,
) -> Result<ArtifactModeOpenSourceResponse, String> {
    crate::artifact_source::open(app, request.source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifact_export::{
        ensure_export_path_exists, ensure_openable_export_path, export_artifact_mode_to_path,
        export_dialog_defaults,
    };
    use crate::artifact_import::{
        is_binary_workbook_path, parse_spreadsheet_workbook_model,
        parse_spreadsheet_workbook_model_with_row_limit, response_from_text, spreadsheet_model,
        validate_import_type,
    };
    use crate::storage::db::init_with_connection;
    use crate::storage::spreadsheet_model::{SpreadsheetExportCell, SpreadsheetExportRow};
    use rusqlite::Connection;
    use rust_xlsxwriter::{Format, Workbook};
    use std::collections::BTreeMap;
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::time::Instant;
    use tempfile::tempdir;

    #[test]
    fn command_module_does_not_own_format_engines() {
        let production = crate::production_source::production_source(
            include_str!("artifact_modes.rs"),
            "artifact_modes.rs",
        );

        for forbidden in [
            "open_workbook_auto",
            "calamine::",
            "rust_xlsxwriter",
            "ZipWriter",
            "write_zip_text",
            "fn source_viewer_html",
            "fn spreadsheet_data_to_text",
            "fn materialize_spreadsheet",
            "fn ensure_openable_export_path",
            "fn export_dialog_defaults",
            "pub async fn workbench_",
        ] {
            assert!(
                !production.contains(forbidden),
                "command module must not own {forbidden}"
            );
        }
    }

    #[test]
    fn import_validation_supports_pdf_projection_and_names_unsupported_types() {
        validate_import_type("word", Path::new("report.pdf")).unwrap();
        for extension in crate::image_preview::IMAGE_EXTENSIONS {
            validate_import_type("word", Path::new(&format!("flyer.{extension}"))).unwrap();
        }
        assert_eq!(
            validate_import_type("word", Path::new("notes.md")).unwrap_err(),
            "Could not import document model: MD is currently an unsupported file type within Workbench."
        );
    }

    #[test]
    fn binary_workbooks_use_the_typed_parser_without_a_text_projection_pass() {
        for extension in ["xlsx", "xlsm", "xls", "xlsb", "ods"] {
            assert!(is_binary_workbook_path(Path::new(&format!(
                "model.{extension}"
            ))));
        }
        assert!(!is_binary_workbook_path(Path::new("model.csv")));
        assert!(!is_binary_workbook_path(Path::new("model.tsv")));
    }

    #[test]
    fn csv_import_uses_columns_and_preserves_quoted_commas() {
        let model = spreadsheet_model(
            "/tmp/transactions.csv",
            "name,amount,note\nAlice,12,\"hello, world\"\nBob,7,plain\nCara,4.00,3.70\n",
        );
        assert_eq!(
            model.sheets[0].rows,
            vec![
                vec!["name", "amount", "note"],
                vec!["Alice", "12", "hello, world"],
                vec!["Bob", "7", "plain"],
                vec!["Cara", "4.00", "3.70"],
            ]
        );
        assert_eq!(
            model.sheets[0].number_formats,
            BTreeMap::from([
                ("B4".to_string(), "0.00".to_string()),
                ("C4".to_string(), "0.00".to_string()),
            ])
        );
    }

    #[test]
    fn tsv_import_uses_tab_delimiters() {
        let model = spreadsheet_model(
            "/tmp/transactions.TSV",
            "name\tamount\tnote\nAlice\t12\tpaid\n",
        );
        assert_eq!(
            model.sheets[0].rows,
            vec![vec!["name", "amount", "note"], vec!["Alice", "12", "paid"],]
        );
    }

    /// Opt-in public-beta import certification over a real retained fixture.
    ///
    /// Run in release mode:
    /// GLASSWORK_LARGE_WORKBOOK_FIXTURE=/absolute/path/to/fixture.xlsx \
    /// GLASSWORK_LARGE_WORKBOOK_EXPECTED_SHA256=<sha256> \
    /// GLASSWORK_LARGE_WORKBOOK_EXPECTED_CELLS=<exact count> \
    /// GLASSWORK_LARGE_IMPORT_MAX_SECONDS=30 \
    /// cargo test --release certify_50mb_million_cell_workbook_import -- --ignored --nocapture
    #[test]
    #[ignore = "requires a real 50MiB+, 1M-populated-cell workbook fixture"]
    fn certify_50mb_million_cell_workbook_import() {
        use sha2::{Digest, Sha256};

        let path = PathBuf::from(
            std::env::var("GLASSWORK_LARGE_WORKBOOK_FIXTURE")
                .expect("GLASSWORK_LARGE_WORKBOOK_FIXTURE must be an absolute workbook path"),
        );
        assert!(path.is_absolute(), "fixture path must be absolute");
        let source = std::fs::read(&path).unwrap();
        let source_bytes = source.len() as u64;
        assert!(
            source_bytes >= 50 * 1024 * 1024,
            "fixture is only {:.1} MiB; certification requires at least 50 MiB",
            source_bytes as f64 / (1024.0 * 1024.0)
        );
        let actual_hash = format!("{:x}", Sha256::digest(&source));
        let expected_hash = std::env::var("GLASSWORK_LARGE_WORKBOOK_EXPECTED_SHA256")
            .expect("real-file certification requires an exact expected SHA-256");
        assert_eq!(actual_hash, expected_hash.to_ascii_lowercase());
        let expected_cells = std::env::var("GLASSWORK_LARGE_WORKBOOK_EXPECTED_CELLS")
            .expect("real-file certification requires an exact expected occupied-cell count")
            .parse::<usize>()
            .unwrap();
        assert!(expected_cells >= 1_000_000);

        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let model_dir = tempdir().unwrap();
        let operation = crate::spreadsheet::operation::SpreadsheetOperationContext::default();
        let started = Instant::now();
        let created = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: model_dir.path(),
                path: &path,
                project_id: None,
                session_id: None,
                title: "Large import certification".to_string(),
            },
            &operation,
        )
        .unwrap()
        .expect("real XLSX/XLSM fixture must use the bounded importer");
        let import_elapsed = started.elapsed();
        assert_eq!(created.cell_count, expected_cells);
        let expected_content_hash =
            crate::spreadsheet::performance::model_content_hash(&created.model_id);

        let sheet = crate::storage::spreadsheet_model::model_sheet_names(&created.model_id)
            .unwrap()
            .into_iter()
            .next()
            .expect("fixture must contain a data sheet");
        let range =
            crate::storage::spreadsheet_grid::fetch_range(&created.model_id, 0, 1, 20, 1, 20)
                .unwrap();
        assert!(!range.cells.is_empty());
        let apply = crate::spreadsheet::apply_operations_with_context(
            &created.model_id,
            "large-certification",
            vec![
                crate::spreadsheet::ops::SpreadsheetModelOperation::SetCell {
                    sheet: sheet.clone(),
                    cell: "A1".to_string(),
                    value: Some(serde_json::json!("m0-certification")),
                    formula: None,
                },
            ],
            &operation,
        )
        .unwrap();
        assert!(!apply.metrics.full_workbook_scan);
        crate::spreadsheet::undo(&created.model_id).unwrap();
        assert_eq!(
            crate::spreadsheet::performance::model_content_hash(&created.model_id),
            expected_content_hash,
            "edit followed by undo must restore the exact imported workbook semantics"
        );

        let check = crate::spreadsheet::model_check::run_model_check_with_context(
            &created.model_id,
            crate::spreadsheet::model_check::ModelCheckOptions {
                rules: Some(vec!["semantic_number_format".to_string()]),
                sheet_scan_budget: 0,
                ..Default::default()
            },
            &operation,
        )
        .unwrap();
        assert!(!check.complete, "a budget-capped check must be loud");

        let mut render_request = crate::spreadsheet::render::RenderRequest::new(&created.model_id);
        render_request.sheet = Some(sheet);
        render_request.range = Some("A1:T20".to_string());
        render_request.output_dir = Some(model_dir.path().to_path_buf());
        let rendered =
            crate::spreadsheet::render::render_model_with_context(&render_request, &operation)
                .unwrap();
        assert!(Path::new(&rendered.png_path).is_file());

        let extension = path.extension().and_then(|value| value.to_str()).unwrap();
        let export_path = model_dir.path().join(format!("large-export.{extension}"));
        crate::spreadsheet::export_model_xlsx_with_context(
            &created.model_id,
            None,
            &export_path,
            false,
            &operation,
        )
        .unwrap();
        let reopened = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: model_dir.path(),
                path: &export_path,
                project_id: None,
                session_id: None,
                title: "Large export reopen".to_string(),
            },
            &operation,
        )
        .unwrap()
        .expect("export must reopen through the bounded importer");
        assert_eq!(reopened.cell_count, expected_cells);
        assert_eq!(
            crate::spreadsheet::performance::model_content_hash(&reopened.model_id),
            expected_content_hash,
            "large workbook export/reopen changed typed values, formulas, formats, styles, or sheet state"
        );

        if let Ok(max_seconds) = std::env::var("GLASSWORK_LARGE_IMPORT_MAX_SECONDS") {
            let max_seconds = max_seconds.parse::<f64>().unwrap();
            assert!(
                import_elapsed.as_secs_f64() <= max_seconds,
                "large import took {:.2}s, above the {:.2}s certification budget",
                import_elapsed.as_secs_f64(),
                max_seconds
            );
        }
        eprintln!(
            "large-lifecycle-cert source_mib={:.1} sha256={} cells={} sheets={} import_ms={:.1} strategy={} engine_cells_read={}",
            source_bytes as f64 / (1024.0 * 1024.0),
            actual_hash,
            created.cell_count,
            created.sheet_count,
            import_elapsed.as_secs_f64() * 1_000.0,
            apply.metrics.strategy,
            apply.metrics.engine_cells_read,
        );
    }

    use zip::ZipArchive;

    /// FINDING regression (F4): the rebuild-consent refusal reached the UI
    /// export as a string the app could only print, so the dialog could
    /// never send the confirmation. It now arrives as data, and the
    /// confirmed request proceeds.
    #[test]
    fn ui_export_returns_the_rebuild_consent_as_data() {
        use crate::spreadsheet::export::ModelExportError;
        use crate::spreadsheet::ops::{SpreadsheetCellEdit, SpreadsheetModelOperation};
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        // A real source plus a cell sparkline reaches the lossy rebuild
        // path without corrupting the provenance/date admission fixture.
        let source = dir.path().join("model.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        workbook
            .add_worksheet()
            .set_name("Data")
            .unwrap()
            .write_number(0, 1, 10.0)
            .unwrap();
        workbook.save(&source).unwrap();
        let original = std::fs::read(&source).unwrap();
        let model_id = crate::storage::spreadsheet_model::create_model(
            &dir.path().join("duckdb"),
            crate::storage::spreadsheet_model::SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Consent".to_string(),
                source_path: Some(source.to_string_lossy().into_owned()),
                format: "xlsx".to_string(),
                sheets: vec![
                    crate::storage::spreadsheet_model::SpreadsheetModelSheetInput {
                        name: "Data".to_string(),
                        rows: vec![vec!["a".to_string(), "10".to_string()]],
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
        .unwrap()
        .model_id;
        crate::spreadsheet::apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Data".to_string(),
                cells: vec![SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: "A9".to_string(),
                    value: Some(serde_json::json!(1.0)),
                    formula: None,
                    number_format: None,
                }],
            }],
        )
        .unwrap();
        crate::spreadsheet::apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::AddChart {
                sheet_name: "Data".into(),
                chart_id: None,
                anchor_cell: "C1".into(),
                width: None,
                height: None,
                spec: serde_json::from_value(serde_json::json!({
                    "kind":"line", "placement":"cell", "series":[{"values":"Data!$B$1:$B$2"}]
                }))
                .unwrap(),
            }],
        )
        .unwrap();
        let request = |confirm_rebuild| ArtifactModeExportRequest {
            kind: "spreadsheet".to_string(),
            title: "Consent".to_string(),
            format: "xlsx".to_string(),
            export_id: None,
            model_id: Some(model_id.clone()),
            snapshot_id: None,
            source_path: None,
            sheet_name: None,
            body_text: None,
            columns: Vec::new(),
            rows: Vec::new(),
            confirm_rebuild,
            save_in_place: false,
        };
        let context = crate::spreadsheet::operation::SpreadsheetOperationContext::default();
        match crate::artifact_export::export_artifact_mode_to_path_with_context(
            &source,
            request(false),
            &context,
        ) {
            Err(ModelExportError::NeedsRebuildConsent(consent)) => {
                assert!(consent.overwrites_original, "{consent:?}");
                assert!(consent.dropped_parts.is_empty(), "{consent:?}");
            }
            other => panic!("expected a typed consent refusal, got {other:?}"),
        }
        assert_eq!(std::fs::read(&source).unwrap(), original);

        let (_, message) = crate::artifact_export::export_artifact_mode_to_path_with_context(
            &source,
            request(true),
            &context,
        )
        .expect("the confirmed export proceeds");
        assert!(message.contains("Rebuilt workbook"), "{message}");
        crate::spreadsheet::evict_session(&model_id);
    }

    /// The dialog must suggest a versioned sibling for source-bound models
    /// (the _vNN export default) and fall back to the title-derived
    /// Downloads name for everything else.
    #[test]
    fn export_dialog_suggests_a_versioned_sibling_for_source_bound_models() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempdir().expect("tempdir");
        let source = dir.path().join("padel model.xlsx");
        std::fs::write(&source, b"original").unwrap();
        let created = crate::storage::spreadsheet_model::create_model(
            dir.path(),
            crate::storage::spreadsheet_model::SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Padel model".to_string(),
                source_path: Some(source.to_string_lossy().into_owned()),
                format: "xlsx".to_string(),
                sheets: vec![
                    crate::storage::spreadsheet_model::SpreadsheetModelSheetInput {
                        name: "Sheet1".to_string(),
                        rows: vec![vec!["a".to_string()]],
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

        let request = |model_id: Option<String>| ArtifactModeExportRequest {
            kind: "spreadsheet".to_string(),
            title: "Padel model".to_string(),
            format: "xlsx".to_string(),
            export_id: None,
            model_id,
            snapshot_id: None,
            source_path: None,
            sheet_name: None,
            body_text: None,
            columns: Vec::new(),
            rows: Vec::new(),
            confirm_rebuild: false,
            save_in_place: false,
        };
        let downloads = Some(PathBuf::from("/downloads"));

        // Source-bound model: versioned sibling name, source's own folder.
        let (name, directory) =
            export_dialog_defaults(&request(Some(created.model_id.clone())), downloads.clone());
        assert_eq!(name, "padel model_v02.xlsx");
        assert_eq!(directory.as_deref(), Some(dir.path()));

        // After Workbench promotes an export, continue from that filename
        // while the model keeps its immutable original-import provenance.
        let promoted = dir.path().join("padel model_v02.xlsx");
        std::fs::write(&promoted, b"version two").unwrap();
        let mut promoted_request = request(Some(created.model_id.clone()));
        promoted_request.source_path = Some(promoted.to_string_lossy().into_owned());
        let (name, directory) = export_dialog_defaults(&promoted_request, downloads.clone());
        assert_eq!(name, "padel model_v03.xlsx");
        assert_eq!(directory.as_deref(), Some(dir.path()));

        // A tab renamed in Workbench names the file, in the source's folder.
        let mut renamed_request = request(Some(created.model_id.clone()));
        renamed_request.title = "Court fees.xlsx".to_string();
        let (name, directory) = export_dialog_defaults(&renamed_request, downloads.clone());
        assert_eq!(name, "Court fees.xlsx");
        assert_eq!(directory.as_deref(), Some(dir.path()));

        // No model id: safe title-derived name in Downloads, unchanged.
        let (name, directory) = export_dialog_defaults(&request(None), downloads.clone());
        assert_eq!(name, "padel-model.xlsx");
        assert_eq!(directory, downloads);
    }

    #[test]
    fn export_path_guard_rejects_missing_file_and_accepts_existing() {
        // artifact_export_reveal gates on this guard before touching the
        // shell (artifact_export_open uses the stricter openable guard).
        let dir = tempdir().expect("tempdir");
        let missing = dir.path().join("gone.xlsx");
        let error = ensure_export_path_exists(&missing.to_string_lossy())
            .expect_err("missing export path must error");
        assert!(
            error.contains("no longer exists"),
            "unexpected error: {error}"
        );

        let present = dir.path().join("model.xlsx");
        std::fs::write(&present, b"stub").expect("write stub file");
        ensure_export_path_exists(&present.to_string_lossy()).expect("existing path must pass");
    }

    /// FINDING regression: artifact_export_open was an unrestricted launch
    /// primitive — directories, .app bundles, and executables all passed
    /// the bare exists() check straight into the OS opener. The openable
    /// guard must reject everything that is not an exported document file.
    #[test]
    fn export_open_guard_rejects_non_document_launch_targets() {
        let dir = tempdir().expect("tempdir");

        // Missing path.
        let missing = dir.path().join("gone.xlsx");
        let error = ensure_openable_export_path(&missing.to_string_lossy())
            .expect_err("missing path must error");
        assert!(
            error.contains("no longer exists"),
            "unexpected error: {error}"
        );

        // A directory (this also covers macOS .app bundles, which are
        // directories) is not a file.
        let bundle = dir.path().join("Evil.app");
        std::fs::create_dir(&bundle).expect("create bundle dir");
        let error = ensure_openable_export_path(&bundle.to_string_lossy())
            .expect_err("directory must be rejected");
        assert!(error.contains("not a file"), "unexpected error: {error}");

        // An executable/script extension is not an exported document.
        let script = dir.path().join("payload.sh");
        std::fs::write(&script, b"#!/bin/sh\n").expect("write script");
        let error = ensure_openable_export_path(&script.to_string_lossy())
            .expect_err("non-document extension must be rejected");
        assert!(
            error.contains("Refusing to open") && error.contains("xlsx"),
            "error must name the allowed formats: {error}"
        );

        // No extension at all.
        let binary = dir.path().join("payload");
        std::fs::write(&binary, b"\x7fELF").expect("write binary");
        ensure_openable_export_path(&binary.to_string_lossy())
            .expect_err("extension-less file must be rejected");

        // A symlink with a document name pointing at a non-document
        // resolves through canonicalize and is rejected.
        #[cfg(unix)]
        {
            let disguised = dir.path().join("report.xlsx");
            std::os::unix::fs::symlink(&script, &disguised).expect("create symlink");
            ensure_openable_export_path(&disguised.to_string_lossy())
                .expect_err("symlink to a non-document must be rejected");
        }

        // Every exported document format passes, case-insensitively.
        for name in [
            "model.xlsx",
            "model.xlsm",
            "model.csv",
            "doc.docx",
            "deck.pptx",
            "report.pdf",
            "flyer.png",
            "photo.jpg",
            "PHOTO.JPEG",
            "SHOUTY.XLSX",
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"stub").expect("write stub");
            ensure_openable_export_path(&path.to_string_lossy())
                .unwrap_or_else(|error| panic!("{name} must be openable: {error}"));
        }
    }

    #[test]
    fn spreadsheet_export_preserves_formulas_and_metadata() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("model.xlsx");
        export_artifact_mode_to_path(
            &path,
            ArtifactModeExportRequest {
                kind: "spreadsheet".to_string(),
                title: "Apple model".to_string(),
                format: "xlsx".to_string(),
                export_id: None,
                model_id: None,
                snapshot_id: None,
                source_path: None,
                sheet_name: None,
                body_text: None,
                columns: vec![
                    "Metric".to_string(),
                    "1Q27E".to_string(),
                    "2Q27E".to_string(),
                ],
                rows: vec![SpreadsheetExportRow {
                    label: "Revenue".to_string(),
                    cells: vec![
                        SpreadsheetExportCell {
                            value: Some(serde_json::json!(100)),
                            formula: None,
                            number_format: None,
                            comment: Some("Base period from filing.".to_string()),
                            provenance_label: Some("AAPL 2024 10-K".to_string()),
                        },
                        SpreadsheetExportCell {
                            value: None,
                            formula: Some("=B2*1.1".to_string()),
                            number_format: None,
                            comment: None,
                            provenance_label: None,
                        },
                    ],
                }],
                confirm_rebuild: false,
                save_in_place: false,
            },
        )
        .unwrap();

        let mut archive = ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut sheet_xml = String::new();
        archive
            .by_name("xl/worksheets/sheet1.xml")
            .unwrap()
            .read_to_string(&mut sheet_xml)
            .unwrap();
        assert!(sheet_xml.contains("<f>B2*1.1</f>"));

        let mut styles_xml = String::new();
        archive
            .by_name("xl/styles.xml")
            .unwrap()
            .read_to_string(&mut styles_xml)
            .unwrap();
        assert!(
            !styles_xml.contains("EAF4FF"),
            "exports must not carry the in-app formula fill"
        );

        let mut shared_strings = String::new();
        archive
            .by_name("xl/sharedStrings.xml")
            .unwrap()
            .read_to_string(&mut shared_strings)
            .unwrap();
        assert!(shared_strings.contains("AAPL 2024 10-K"));
        assert!(shared_strings.contains("Base period from filing."));
    }

    #[test]
    fn workbook_import_filters_glasswork_metadata_sheets() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("glasswork-export.xlsx");
        let mut workbook = Workbook::new();
        let visible = workbook.add_worksheet();
        visible.set_name("Model").unwrap();
        visible.write_string(0, 0, "Metric").unwrap();
        visible.write_string(1, 0, "Revenue").unwrap();

        let sources = workbook.add_worksheet();
        sources.set_name("GlassWork Sources").unwrap();
        sources.set_hidden(true);
        for (col, header) in [
            "Source ID",
            "Title",
            "URI",
            "Type",
            "Excerpt",
            "Retrieved At",
        ]
        .iter()
        .enumerate()
        {
            sources.write_string(0, col as u16, *header).unwrap();
        }
        sources.write_string(1, 0, "source_a").unwrap();
        sources.write_string(1, 1, "FY26 filing").unwrap();
        sources
            .write_string(1, 2, "https://example.com/filing")
            .unwrap();
        sources.write_string(1, 3, "web").unwrap();

        let metadata = workbook.add_worksheet();
        metadata.set_name("GlassWork Model Metadata").unwrap();
        metadata.set_hidden(true);
        metadata.write_string(0, 0, "Key").unwrap();
        metadata.write_string(0, 1, "Value").unwrap();
        metadata.write_string(1, 0, "modelId").unwrap();
        metadata.write_string(1, 1, "sheet_model_original").unwrap();
        metadata.write_string(2, 0, "snapshotId").unwrap();
        metadata.write_string(2, 1, "snapshot_original").unwrap();
        workbook.save(&path).unwrap();

        let model = parse_spreadsheet_workbook_model(&path.to_string_lossy()).unwrap();
        assert_eq!(model.sheets.len(), 1);
        assert_eq!(model.sheets[0].name, "Model");
        assert_eq!(model.provenance_sources.len(), 1);
        assert_eq!(
            model.provenance_sources[0].source_id.as_deref(),
            Some("source_a")
        );
        assert_eq!(
            model.provenance_metadata.get("modelId").map(String::as_str),
            Some("sheet_model_original")
        );
        assert_eq!(
            model
                .provenance_metadata
                .get("snapshotId")
                .map(String::as_str),
            Some("snapshot_original")
        );
    }

    #[test]
    fn workbook_import_prefers_custom_manifest() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("glasswork-manifest-export.xlsx");
        let mut workbook = Workbook::new();
        let visible = workbook.add_worksheet();
        visible.set_name("Model").unwrap();
        visible.write_string(0, 0, "Metric").unwrap();
        visible.write_string(1, 0, "Revenue").unwrap();

        let sources = workbook.add_worksheet();
        sources.set_name("GlassWork Sources").unwrap();
        sources.set_hidden(true);
        for (col, header) in [
            "Source ID",
            "Title",
            "URI",
            "Type",
            "Excerpt",
            "Retrieved At",
        ]
        .iter()
        .enumerate()
        {
            sources.write_string(0, col as u16, *header).unwrap();
        }
        sources.write_string(1, 0, "hidden_source").unwrap();
        sources.write_string(1, 1, "Hidden source").unwrap();

        let metadata = workbook.add_worksheet();
        metadata.set_name("GlassWork Model Metadata").unwrap();
        metadata.set_hidden(true);
        metadata.write_string(0, 0, "Key").unwrap();
        metadata.write_string(0, 1, "Value").unwrap();
        metadata.write_string(1, 0, "modelId").unwrap();
        metadata.write_string(1, 1, "hidden_model").unwrap();
        workbook.save(&path).unwrap();

        let manifest = serde_json::json!({
            "schema": "glasswork.spreadsheet.model.provenance",
            "version": 1,
            "modelId": "manifest_model",
            "snapshotId": "manifest_snapshot",
            "sources": [{
                "id": "manifest_source",
                "title": "Manifest source",
                "uri": "https://example.com/manifest"
            }]
        });
        crate::spreadsheet::xlsx_manifest::embed_xlsx_manifest(&path, &manifest).unwrap();
        let read_manifest = crate::spreadsheet::xlsx_manifest::read_xlsx_manifest(&path)
            .unwrap()
            .unwrap();
        assert_eq!(read_manifest["modelId"], "manifest_model");

        let mut archive = ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        assert!(archive
            .by_name("customXml/glassworkSpreadsheetManifest.xml")
            .is_ok());

        let model = parse_spreadsheet_workbook_model(&path.to_string_lossy()).unwrap();
        assert_eq!(model.sheets.len(), 1);
        assert_eq!(
            model.provenance_metadata.get("modelId").map(String::as_str),
            Some("manifest_model")
        );
        assert_eq!(
            model.provenance_sources[0].source_id.as_deref(),
            Some("manifest_source")
        );
    }

    #[test]
    fn word_export_writes_an_office_package() {
        let dir = tempdir().unwrap();
        let docx = dir.path().join("memo.docx");
        export_artifact_mode_to_path(
            &docx,
            ArtifactModeExportRequest {
                kind: "word".to_string(),
                title: "Memo".to_string(),
                format: "docx".to_string(),
                export_id: None,
                model_id: None,
                snapshot_id: None,
                source_path: None,
                sheet_name: None,
                body_text: Some("Revenue increased with tracked review enabled.".to_string()),
                columns: Vec::new(),
                rows: Vec::new(),
                confirm_rebuild: false,
                save_in_place: false,
            },
        )
        .unwrap();
        let mut docx_archive = ZipArchive::new(std::fs::File::open(&docx).unwrap()).unwrap();
        let mut document_xml = String::new();
        docx_archive
            .by_name("word/document.xml")
            .unwrap()
            .read_to_string(&mut document_xml)
            .unwrap();
        // The writer emits only what the caller supplied. It must never
        // invent tracked changes: it once appended a hard-coded
        // <w:del>old draft language</w:del> / <w:ins>proposed tracked
        // replacement</w:ins> paragraph to every Word export.
        assert!(document_xml.contains("Revenue increased with tracked review enabled."));
        assert!(!document_xml.contains("<w:ins"));
        assert!(!document_xml.contains("<w:del"));
        assert!(!document_xml.contains("Agent review"));
        assert!(!document_xml.contains("old draft language"));
    }

    #[test]
    fn import_model_parses_spreadsheet_text() {
        let response = response_from_text(
            ArtifactModeImportRequest {
                kind: "spreadsheet".to_string(),
                path: "/tmp/model.xlsx".to_string(),
                model_id: None,
                import_id: None,
            },
            "[sheet Inputs]\nMetric | 1Q27E\nRevenue | 100".to_string(),
        );
        let sheets = response.spreadsheet.unwrap().sheets;
        assert_eq!(sheets[0].name, "Inputs");
        assert_eq!(sheets[0].rows[1][0], "Revenue");
    }

    #[test]
    fn workbook_import_preserves_values_and_formula_refs() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("formula-model.xlsx");
        let mut workbook = Workbook::new();
        {
            let sheet = workbook.add_worksheet();
            sheet.write_string(0, 0, "Metric").unwrap();
            sheet.write_string(0, 1, "Value").unwrap();
            sheet.write_string(1, 0, "Revenue").unwrap();
            sheet.write_number(1, 1, 100.0).unwrap();
            sheet.write_string(2, 0, "Revenue x2").unwrap();
            sheet.write_formula(2, 1, "=B2*2").unwrap();
        }
        workbook.save(&path).unwrap();

        let model = parse_spreadsheet_workbook_model(&path.to_string_lossy()).unwrap();
        let sheet = &model.sheets[0];
        assert_eq!(sheet.rows[0][0], "Metric");
        assert_eq!(sheet.rows[1][1], "100");
        assert_eq!(sheet.formulas.get("B3"), Some(&"=B2*2".to_string()));
    }

    #[test]
    fn workbook_import_preserves_source_number_formats() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("formatted-model.xlsx");
        let mut workbook = Workbook::new();
        {
            let sheet = workbook.add_worksheet();
            sheet
                .write_number_with_format(0, 0, 0.07, &Format::new().set_num_format("0.0%"))
                .unwrap();
            sheet
                .write_number_with_format(0, 1, 1_234.5, &Format::new().set_num_format("$#,##0.00"))
                .unwrap();
            sheet
                .write_number_with_format(0, 2, 45_000.0, &Format::new().set_num_format("mm-dd-yy"))
                .unwrap();
        }
        workbook.save(&path).unwrap();

        let model = parse_spreadsheet_workbook_model(&path.to_string_lossy()).unwrap();
        let formats = &model.sheets[0].number_formats;
        assert_eq!(formats.get("A1").map(String::as_str), Some("0.0%"));
        assert_eq!(formats.get("B1").map(String::as_str), Some("$#,##0.00"));
        assert_eq!(formats.get("C1").map(String::as_str), Some("mm-dd-yy"));
    }

    #[test]
    fn workbook_import_preserves_frozen_panes_and_named_ranges() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("workbook-features.xlsx");
        let mut workbook = Workbook::new();
        {
            let sheet = workbook.add_worksheet();
            sheet.set_name("Model").unwrap();
            sheet.set_freeze_panes(1, 2).unwrap();
            sheet.write_string(0, 0, "Header").unwrap();
            sheet.write_number(1, 1, 100.0).unwrap();
        }
        workbook.define_name("Revenue", "=Model!$B$2").unwrap();
        workbook
            .define_name("Model!LocalRevenue", "=Model!$B$2")
            .unwrap();
        workbook.save(&path).unwrap();

        let model = parse_spreadsheet_workbook_model(&path.to_string_lossy()).unwrap();
        assert_eq!(model.sheets[0].frozen_rows, 1);
        assert_eq!(model.sheets[0].frozen_columns, 2);
        assert_eq!(model.named_ranges.len(), 2);
        assert!(model
            .named_ranges
            .iter()
            .any(|range| range.name == "Revenue"));
        assert!(model.named_ranges.iter().any(|range| {
            range.name == "LocalRevenue" && range.scope_sheet_name.as_deref() == Some("Model")
        }));
    }

    #[test]
    fn workbook_import_expands_shared_formula_followers() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("shared-formula-model.xlsx");
        let mut workbook = Workbook::new();
        {
            let sheet = workbook.add_worksheet();
            sheet.set_name("Price Implied Expectations").unwrap();
            for (row, column, value) in [
                (12, 3, 37.9974),
                (13, 3, 25.3316),
                (12, 4, 40.657218),
                (13, 4, 27.104812),
                (12, 5, 43.50322326),
                (13, 5, 29.00214884),
            ] {
                sheet.write_number(row, column, value).unwrap();
            }
            sheet.write_formula(14, 3, "=D13+D14").unwrap();
            sheet.write_formula(14, 4, "=E13+E14").unwrap();
            sheet.write_formula(14, 5, "=F13+F14").unwrap();
        }
        workbook.save(&path).unwrap();

        // Reproduce Excel's compact fill-across representation: only D15
        // holds formula text; E15/F15 point at shared index 3.
        let worksheet_xml = {
            let input = std::fs::File::open(&path).unwrap();
            let mut archive = ZipArchive::new(input).unwrap();
            crate::ooxml::zip_text(&mut archive, "xl/worksheets/sheet1.xml").unwrap()
        };
        let shared_xml = worksheet_xml
            .replace(
                "<f>D13+D14</f>",
                "<f t=\"shared\" ref=\"D15:F15\" si=\"3\">D13+D14</f>",
            )
            .replace("<f>E13+E14</f>", "<f t=\"shared\" si=\"3\"/>")
            .replace("<f>F13+F14</f>", "<f t=\"shared\" si=\"3\"/>");
        assert_ne!(
            shared_xml, worksheet_xml,
            "fixture formulas were not patched"
        );
        crate::ooxml::rewrite_zip_with_replacements(
            &path,
            &path,
            BTreeMap::from([(
                "xl/worksheets/sheet1.xml".to_string(),
                shared_xml.into_bytes(),
            )]),
        )
        .unwrap();

        let model = parse_spreadsheet_workbook_model(&path.to_string_lossy()).unwrap();
        let sheet = &model.sheets[0];
        assert_eq!(
            sheet.formulas.get("D15").map(String::as_str),
            Some("=D13+D14")
        );
        assert_eq!(
            sheet.formulas.get("E15").map(String::as_str),
            Some("=E13+E14")
        );
        assert_eq!(
            sheet.formulas.get("F15").map(String::as_str),
            Some("=F13+F14")
        );
    }

    #[test]
    fn explicitly_bounded_workbook_import_caps_formula_cells_with_rows() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("formula-row-cap.xlsx");
        let max_rows = 32usize;
        let mut workbook = Workbook::new();
        {
            let sheet = workbook.add_worksheet();
            for row in 0..=max_rows as u32 {
                sheet.write_formula(row, 0, "=1+1").unwrap();
            }
        }
        workbook.save(&path).unwrap();

        let model = parse_spreadsheet_workbook_model_with_row_limit(
            &path.to_string_lossy(),
            Some(max_rows),
        )
        .unwrap();
        let sheet = &model.sheets[0];
        assert!(model.truncated);
        assert_eq!(sheet.rows.len(), max_rows);
        assert_eq!(sheet.formulas.len(), max_rows);
        assert!(sheet.formulas.contains_key(&format!("A{max_rows}")));
        assert!(!sheet.formulas.contains_key(&format!("A{}", max_rows + 1)));
    }

    #[test]
    fn normal_workbook_import_retains_rows_beyond_the_legacy_ceiling() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("complete-large-workbook.xlsx");
        let mut workbook = Workbook::new();
        {
            let sheet = workbook.add_worksheet();
            for row in 0..=2_000u32 {
                sheet.write_number(row, 0, row as f64).unwrap();
            }
        }
        workbook.save(&path).unwrap();

        let model = parse_spreadsheet_workbook_model(&path.to_string_lossy()).unwrap();
        let sheet = &model.sheets[0];
        assert!(!model.truncated);
        assert_eq!(sheet.rows.len(), 2_001);
        assert_eq!(sheet.rows[2_000][0], "2000");
    }

    #[test]
    fn source_resolution_keeps_provider_derived_data_honest() {
        let response = crate::artifact_source::resolve(ArtifactSourceReference {
            provenance_state: "provider_derived".to_string(),
            connector_id: Some("capiq".to_string()),
            source_type: Some("financial_data_provider".to_string()),
            external_id: Some("AAPL:IQ_TOTAL_REV".to_string()),
            source_version_hash: None,
            title: "CapIQ total revenue metric".to_string(),
            uri: Some("capiq://metric/AAPL/IQ_TOTAL_REV".to_string()),
            anchor_kind: Some("provider_metric".to_string()),
            page: None,
            table: None,
            row: None,
            column: None,
            xbrl_fact_id: None,
            excerpt: None,
            retrieved_at: None,
        });

        assert!(!response.can_open);
        assert!(response.message.contains("provider-derived metric"));
        assert!(response
            .message
            .contains("underlying filing reference was not exposed"));
    }
}
