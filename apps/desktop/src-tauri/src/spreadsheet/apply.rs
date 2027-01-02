//! The single edit path for spreadsheet models (master plan section 2).
//!
//! User and agent edits both arrive here as batches of
//! `SpreadsheetModelOperation`. The flow per batch:
//!
//! 1. build the inverse batch from engine pre-images (undo source),
//! 2. apply to the live engine — the engine is the mutation authority and
//!    rewrites formula references on structural edits,
//! 3. evaluate once,
//! 4. diff engine state against the session's DuckDB mirror,
//! 5. persist the diff to DuckDB and append ONE append-only ledger event
//!    carrying operations + inverse (pre-images) + post-state,
//! 6. return the changed cells so callers can emit
//!    `spreadsheet_model:cells_updated`.
//!
//! Undo applies the recorded inverse batch through the same path and appends
//! a new event referencing the undone sequence — the ledger never rewinds.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::Serialize;
use serde_json::{Number, Value};

use crate::calc::{
    analyze_formula_references, format_number_with_code, is_engine_private_failure, CalcCell,
    CalcDefinedName, CalcEngine, CellScalar, FormulaReferenceAnalysis, FormulaReferenceAnalyzer,
    IronCalcEngine,
};
use crate::spreadsheet::a1::{
    column_label_one_based, excel_cell_ref, parse_a1_range, parse_cell_ref, EXCEL_MAX_COLUMN,
    EXCEL_MAX_ROW,
};
use crate::spreadsheet::operation::{SpreadsheetOperationContext, SpreadsheetOperationPhase};
use crate::spreadsheet::ops::{
    normalize_hex_color, SpreadsheetAlignDirective, SpreadsheetBorderDirective,
    SpreadsheetCellEdit, SpreadsheetCellStyle, SpreadsheetCellStyleEdit, SpreadsheetCellStyleState,
    SpreadsheetChartState, SpreadsheetModelOperation, SpreadsheetNumberFormat, SPREADSHEET_ALIGN_H,
    SPREADSHEET_ALIGN_V, SPREADSHEET_BORDER_EDGES, SPREADSHEET_BORDER_STYLES,
};
use crate::storage::spreadsheet_model::{
    append_operations_event, append_reconcile_event, apply_batch_event_to_duckdb,
    apply_post_state_in_tx, cell_styles_for_model, cell_styles_for_range, cell_styles_for_sheet,
    change_batch_payload, chart_row, charts_for_model, comments_for_sheet,
    derived_projection_counts, get_model_record, latest_batch_sequence_after,
    latest_event_sequence, list_change_batches, materialization_for_operation, open_duckdb,
    projected_cell_id, sheet_freeze_panes_in_order, sheet_names_in_order,
    sheet_tab_colors_in_order, stage_cell_keys, ProjectionWriteStages,
    SpreadsheetBatchEventPayload, SpreadsheetBatchPostState,
    SpreadsheetModelOperationMaterialization, SpreadsheetModelRecord, SpreadsheetPostCell,
    SpreadsheetPostCellRef, SpreadsheetPostColumnWidth, SpreadsheetPostDefinedName,
    SpreadsheetPostDefinedNames, SpreadsheetPostDependency, SpreadsheetPostDiagnostic,
    SpreadsheetPostRowHeight, SpreadsheetPostSheet, SpreadsheetPostSpillCell,
    SpreadsheetReconcileEventPayload, SpreadsheetSheetFreezePanes, CHART_DEFAULT_HEIGHT_PX,
    CHART_DEFAULT_WIDTH_PX,
};
use duckdb::{params as duck_params, Connection as DuckConnection, OptionalExt as DuckOptionalExt};
use uuid::Uuid;

use super::assertions::{self, load_rects_as_constants, SpreadsheetAssertionResult};
use super::error_triage::{self, SpreadsheetErrorTriage};
use super::session::{
    ensure_hydrated, evict_session, hydration_input_with_type, normalize_formula_input,
    peek_session, projection_session_for, refresh_from_projection, session_for, DomainResult,
    FormulaCellPosition, FormulaDependencyIndex, FormulaPrecedentRange, ModelSession,
    ProjectedCell, SheetInfo, UndoEntry,
};

/// Above this many changed cells the Tauri event says `refetch: true`
/// instead of listing cells; the grid refetches its window.
pub const REFETCH_CELL_LIMIT: usize = 2000;

/// Projection-backed island calculation stays intentionally bounded. Very
/// broad ranges still fall back to the complete engine until chunked island
/// loading lands; ordinary helper formulas touch only a handful of cells.
const COLD_FORMULA_ISLAND_CELL_LIMIT: usize = 100_000;

/// Oldest entries are dropped beyond this depth.
const UNDO_STACK_LIMIT: usize = 100;

/// Ledger actor for UI-initiated undo/redo (the artifact-mode commands).
/// Agent calls go through `undo_as`/`redo_as` so the reversal is attributed
/// to the run's actor instead.
const UNDO_ACTOR: &str = "user";

fn trace_apply_strategy(
    model_id: &str,
    strategy: &str,
    operation_count: usize,
    started: std::time::Instant,
) {
    let elapsed = started.elapsed();
    if elapsed >= std::time::Duration::from_secs(1) {
        tracing::warn!(
            target: "spreadsheet",
            "spreadsheet batch model={model_id} strategy={strategy} operations={operation_count} elapsed_ms={}",
            elapsed.as_millis()
        );
    } else {
        tracing::debug!(
            target: "spreadsheet",
            "spreadsheet batch model={model_id} strategy={strategy} operations={operation_count} elapsed_ms={}",
            elapsed.as_millis()
        );
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetUpdatedCell {
    pub r: u32,
    pub c: u32,
    /// Display value; empty string means the cell was cleared/removed.
    pub v: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nf: Option<String>,
    /// Value-type discriminant ("n"/"b"/"e"/"s"), same contract as
    /// `SpreadsheetGridCell::t`, so live patches classify like fetches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub t: Option<&'static str>,
    /// Cell style (`fc` font color, `b` bold, `bg` fill), present only when
    /// the cell holds one. Entries are full-state: an entry without `st`
    /// means the cell has no style.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub st: Option<SpreadsheetCellStyleState>,
    /// The user-input form of the STORED value ("5.3", not the
    /// format-rounded display "5"). The formula bar and edit drafts read
    /// this; `v` stays the rendered display. Windows round 3 finding #8:
    /// with only `v` on the wire, edits were committed invisibly and the
    /// no-op guard swallowed attempts to type the value the user could
    /// see.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetUpdatedSheet {
    pub sheet_name: String,
    pub cells: Vec<SpreadsheetUpdatedCell>,
}

/// One column-width change in a batch outcome. `width: None` means the
/// column reverted to the default width (the grid falls back to its own
/// default). Bounded by the number of custom widths a batch can touch —
/// widths ride along even on `refetch` batches because the width list is
/// tiny compared to a cell list.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetUpdatedColumnWidth {
    pub sheet_name: String,
    /// 1-based column index.
    pub col: u32,
    /// Engine pixels.
    pub width: Option<f64>,
}

/// One row-height change in a batch outcome — the row axis of
/// `SpreadsheetUpdatedColumnWidth`. `height: None` means the row reverted
/// to the default height (the grid falls back to its own default).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetUpdatedRowHeight {
    pub sheet_name: String,
    /// 1-based row index.
    pub row: u32,
    /// Engine pixels.
    pub height: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetSheetTabColor {
    pub sheet_name: String,
    pub color: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetApplyOutcome {
    pub model_id: String,
    pub actor: String,
    pub sequence: i64,
    /// Snapshot row created by the batch; `None` for hydration-reconcile
    /// outcomes, which append only the ledger event (no snapshot row).
    pub snapshot_id: Option<String>,
    pub changed_cell_count: usize,
    /// True when the batch changed more than `REFETCH_CELL_LIMIT` cells;
    /// `sheets` is then empty and consumers refetch their window.
    pub refetch: bool,
    pub sheets: Vec<SpreadsheetUpdatedSheet>,
    /// Canonical sheet order after the batch — the grid's authoritative
    /// signal for sheet add/rename/delete/reorder.
    pub sheet_names: Vec<String>,
    /// Full post-batch tab-color state. The list is tiny and structural UI
    /// needs it immediately after apply/undo/restart.
    pub sheet_tab_colors: Vec<SpreadsheetSheetTabColor>,
    /// Full post-batch frozen panes, one entry per sheet, same contract as
    /// `sheet_tab_colors`.
    pub sheet_freeze_panes: Vec<SpreadsheetSheetFreezePanes>,
    /// Column-width delta of the batch; empty for most batches.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub column_widths: Vec<SpreadsheetUpdatedColumnWidth>,
    /// Row-height delta of the batch; empty for most batches.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub row_heights: Vec<SpreadsheetUpdatedRowHeight>,
    /// Full post-batch chart list (all sheets). Present when the batch
    /// contained a chart operation OR a structural/rename operation changed
    /// any chart; absent on unrelated cell batches. Rides the
    /// `cells_updated` event like `columnWidths` (bounded — charts are few
    /// — so it survives `refetch` batches too).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charts: Option<Vec<SpreadsheetChartState>>,
    /// Declared assertions this batch broke or could not evaluate ("fail" /
    /// "stale"). Passes stay queryable in the diagnostics projection rather
    /// than filling every outcome. A non-empty list means the batch violated
    /// a declared model invariant — fix it or explain it, never ignore it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub assertions: Vec<SpreadsheetAssertionResult>,
    /// Post-apply error read-back (master plan SL5): error values in the
    /// cells this batch wrote or dirtied, triaged new / resolved /
    /// preexisting against the pre-batch state, shift-aware across
    /// structural edits. The scan runs on EVERY apply/undo/redo batch —
    /// `refetch` elides only the outcome's cell list, never this scan — so
    /// an absent field means "scanned clean". `None` (and absent from the
    /// wire) also on hydration-reconcile and restore-refetch outcomes,
    /// which are not edit batches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_triage: Option<SpreadsheetErrorTriage>,
    /// Internal complexity evidence for performance gates. It is deliberately
    /// absent from the IPC payload: callers need workbook deltas, while the
    /// core's tests and traces prove how those deltas were produced.
    #[serde(skip_serializing)]
    pub metrics: SpreadsheetApplyMetrics,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpreadsheetApplyMetrics {
    pub strategy: &'static str,
    pub engine_cells_read: usize,
    pub affected_formula_cells: usize,
    pub full_workbook_scan: bool,
    pub stages: SpreadsheetApplyStages,
}

/// Wall time of the stages of one applied batch that the latency harness
/// (`performance.rs`) reports. Untimed work sits between them, so they do
/// not add up to the batch. A stage the batch's strategy does not run stays
/// zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpreadsheetApplyStages {
    /// Acquiring the session: the date-system check, which hashes a retained
    /// source package on every call, then the session lookup, or its build
    /// on a first touch. Set by `apply_operations_with_context`; undo, redo
    /// and revert leave it zero.
    pub session: Duration,
    /// Promoting a lightweight session to the full engine, which a large
    /// workbook pays on its first batch that needs one.
    pub hydrate: Duration,
    /// Building the formula dependency index. A formula or structural edit
    /// drops it and the next batch builds it again.
    pub dependency_index: Duration,
    /// The engine's calculation (full-engine strategy).
    pub evaluate: Duration,
    /// The temporary engine a cold workbook builds, loads and evaluates to
    /// recalculate the formulas an edit reaches.
    pub cold_formula_island: Duration,
    /// Appending the batch's event to the SQLite ledger.
    pub ledger_append: Duration,
    /// Writing the batch's post-state to the DuckDB projection.
    pub projection: ProjectionWriteStages,
    /// Reading the changed cells' styles for the outcome.
    pub styles_read: Duration,
}

/// Runs `work` and adds its wall time to `stage`.
fn timed<T>(stage: &mut Duration, work: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let value = work();
    *stage += started.elapsed();
    value
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetSheetTransferOutcome {
    pub target_sheet_name: String,
    pub target: SpreadsheetApplyOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<SpreadsheetApplyOutcome>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetAddedSheetOutcome {
    pub sheet_name: String,
    pub apply: SpreadsheetApplyOutcome,
}

/// Insert the next conventional `SheetN` name from the model's canonical
/// live sheet list. The UI must not mint this name from its imported
/// snapshot: a previously committed sheet can otherwise be invisible there
/// and make the first insert after restart fail with "already exists".
///
/// The retry closes the small race between choosing a name and entering the
/// ordinary apply lock (for example, a simultaneous agent add-sheet).
pub fn add_next_sheet(model_id: &str, actor: &str) -> DomainResult<SpreadsheetAddedSheetOutcome> {
    add_next_sheet_at(model_id, actor, None)
}

/// Excel's Shift+F11 inserts the new sheet BEFORE the active one; the tab
/// bar's "+" appends. Same conventional-name allocation either way.
pub fn add_next_sheet_at(
    model_id: &str,
    actor: &str,
    index: Option<u32>,
) -> DomainResult<SpreadsheetAddedSheetOutcome> {
    let workbook_owner = crate::storage::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    for _ in 0..1_000 {
        let name = {
            let session = session_for(model_id)?;
            let mut session = session.lock();
            let projected_names = session
                .sheets
                .iter()
                .map(|sheet| sheet.name.clone())
                .collect::<Vec<_>>();
            let engine_names = session.engine.sheet_names();
            if projected_names != engine_names {
                // A previously failed structural batch may have mutated the
                // in-memory engine before its ledger transaction aborted.
                // Sheet creation must be based on committed workbook truth,
                // not that orphaned engine state.
                refresh_from_projection(&mut session, model_id)?;
            }
            next_conventional_sheet_name(session.sheets.iter().map(|sheet| sheet.name.as_str()))
        };
        match apply_operations(
            model_id,
            actor,
            vec![SpreadsheetModelOperation::AddSheet {
                name: name.clone(),
                index,
            }],
        ) {
            Ok(apply) => {
                return Ok(SpreadsheetAddedSheetOutcome {
                    sheet_name: name,
                    apply,
                });
            }
            Err(error) if error.to_string().contains("already exists") => continue,
            Err(error) => return Err(error),
        }
    }
    Err("Could not allocate a unique worksheet name.".into())
}

fn next_conventional_sheet_name<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let names = names.map(str::to_ascii_lowercase).collect::<HashSet<_>>();
    let mut index = 1_u32;
    loop {
        let candidate = format!("Sheet{index}");
        if !names.contains(&candidate.to_ascii_lowercase()) {
            return candidate;
        }
        index = index.saturating_add(1);
    }
}

pub fn apply_operations(
    model_id: &str,
    actor: &str,
    operations: Vec<SpreadsheetModelOperation>,
) -> DomainResult<SpreadsheetApplyOutcome> {
    apply_operations_with_context(
        model_id,
        actor,
        operations,
        &SpreadsheetOperationContext::default(),
    )
}

pub fn apply_operations_with_context(
    model_id: &str,
    actor: &str,
    operations: Vec<SpreadsheetModelOperation>,
    context: &SpreadsheetOperationContext,
) -> DomainResult<SpreadsheetApplyOutcome> {
    let workbook_owner = crate::storage::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    if operations.is_empty() {
        return Err("At least one operation is required.".into());
    }
    let operation_count = operations.len();
    context.report(
        SpreadsheetOperationPhase::Applying,
        Some(0),
        Some(operation_count as u64),
        "Applying workbook changes",
    )?;
    let operations = assign_annotation_ids(model_id, operations);
    let session_started = Instant::now();
    let session = if operations
        .iter()
        .all(|operation| !operation.is_engine_operation())
    {
        projection_session_for(model_id)?
    } else {
        session_for(model_id)?
    };
    let session_elapsed = session_started.elapsed();
    let mut session = session.lock();
    let ledger_before = ledger_sequence(model_id)?;
    let (mut outcome, inverse) = match apply_batch_dispatch(
        &mut session,
        model_id,
        actor,
        &operations,
        None,
        None,
        context,
    ) {
        Ok(result) => result,
        Err(error) => {
            recover_session(&mut session, model_id);
            // A batch the ledger recorded happened, and its inverse was lost
            // with the error. The older entries were captured against the
            // state before it, so neither shortcut may replay them; the
            // inspector's Revert still reads the durable inverse.
            match settle(model_id, ledger_before) {
                Settlement::Refused => {}
                Settlement::Committed(_) => {
                    session.undo_stack.clear();
                    session.redo_stack.clear();
                }
                Settlement::Unknown => evict_session(model_id),
            }
            return Err(error);
        }
    };
    session.undo_stack.push(UndoEntry {
        operations,
        inverse,
        sequence: outcome.sequence,
    });
    if session.undo_stack.len() > UNDO_STACK_LIMIT {
        session.undo_stack.remove(0);
    }
    session.redo_stack.clear();
    outcome.metrics.stages.session = session_elapsed;
    context.report_committed(
        Some(operation_count as u64),
        Some(operation_count as u64),
        "Workbook changes committed",
    );
    Ok(outcome)
}

/// Copy or move one complete sheet between two live Workbench spreadsheet
/// models. The transfer is expressed as ordinary ledger operations in both
/// documents: the target receives one reversible add/restore batch and, for
/// a move, the source receives one reversible delete batch only after the
/// copy succeeds.
pub fn transfer_sheet(
    source_model_id: &str,
    target_model_id: &str,
    source_sheet_name: &str,
    target_index: Option<u32>,
    move_source: bool,
    actor: &str,
) -> DomainResult<SpreadsheetSheetTransferOutcome> {
    let (first, second) = if source_model_id < target_model_id {
        (source_model_id, target_model_id)
    } else {
        (target_model_id, source_model_id)
    };
    let first_owner = crate::storage::spreadsheet_access::owner(first);
    let second_owner = crate::storage::spreadsheet_access::owner(second);
    let _first_access = first_owner.lock();
    let _second_access = second_owner.lock();

    if source_model_id == target_model_id {
        return Err("Cross-document sheet transfer requires two different models.".into());
    }

    let (source_name, source_sheet_count, mut restore) = {
        let session = session_for(source_model_id)?;
        let mut session = session.lock();
        ensure_hydrated(&mut session, source_model_id)?;
        let source_position = canonical_position(&session, source_sheet_name)?;
        let source_name = session.sheets[source_position].name.clone();
        let source_sheet_id = session.sheets[source_position].id.clone();
        let record = get_model_record(source_model_id)?;
        let conn = open_duckdb(&record.duckdb_path)?;
        let conn = conn.lock();
        let mut restore = band_restore(&session, &source_name, |_, _| true)?;
        restore.extend(width_pre_images(&session, &source_name, |_| true)?);
        restore.extend(height_pre_images(&session, &source_name, |_| true)?);
        restore.extend(comment_pre_images(
            &session,
            &conn,
            source_model_id,
            &source_name,
            |_, _| true,
        )?);
        restore.extend(style_pre_images(
            &session,
            &conn,
            source_model_id,
            &source_name,
            |_, _| true,
        )?);
        restore.extend(source_pre_images(
            &session,
            &conn,
            source_model_id,
            &source_name,
        )?);
        restore.extend(chart_add_pre_images(
            &conn,
            source_model_id,
            &source_sheet_id,
        )?);
        if let Some(color) = sheet_tab_colors_in_order(&conn, source_model_id)?
            .into_iter()
            .find_map(|(name, color)| (name == source_name).then_some(color))
            .flatten()
        {
            restore.push(SpreadsheetModelOperation::SetSheetTabColor {
                name: source_name.clone(),
                color: Some(color),
            });
        }
        restore.extend(freeze_panes_pre_image(
            &conn,
            source_model_id,
            &source_name,
        )?);
        (source_name, session.sheets.len(), restore)
    };
    if move_source && source_sheet_count <= 1 {
        return Err("Cannot move the only sheet out of a spreadsheet.".into());
    }

    let (target_name, target_position) = {
        let target = session_for(target_model_id)?;
        let target = target.lock();
        let existing = target
            .sheets
            .iter()
            .map(|sheet| sheet.name.to_ascii_lowercase())
            .collect::<HashSet<_>>();
        let mut candidate = source_name.clone();
        let mut suffix = 2;
        while existing.contains(&candidate.to_ascii_lowercase()) {
            candidate = format!("{source_name} ({suffix})");
            suffix += 1;
        }
        let position = target_index
            .map(|index| (index as usize).min(target.sheets.len()))
            .unwrap_or(target.sheets.len());
        (candidate, position)
    };

    for operation in &mut restore {
        retarget_restored_sheet(operation, &source_name, &target_name);
    }
    let mut target_operations = vec![SpreadsheetModelOperation::AddSheet {
        name: target_name.clone(),
        index: Some(target_position as u32),
    }];
    target_operations.extend(restore);
    let target = apply_operations(target_model_id, actor, target_operations)?;

    let source = if move_source {
        Some(apply_operations(
            source_model_id,
            actor,
            vec![SpreadsheetModelOperation::DeleteSheet { name: source_name }],
        )?)
    } else {
        None
    };
    Ok(SpreadsheetSheetTransferOutcome {
        target_sheet_name: target_name,
        target,
        source,
    })
}

/// Mint ids for `AddChart`/`AddAssertion` operations that lack one BEFORE
/// the batch runs, so the ledger op, its materialization, undo's inverse,
/// and a later redo all agree on the id. Redo re-applies the recorded
/// operations verbatim — an id minted at materialization time would change
/// on redo and orphan any following operation that references the original.
fn assign_annotation_ids(
    model_id: &str,
    operations: Vec<SpreadsheetModelOperation>,
) -> Vec<SpreadsheetModelOperation> {
    operations
        .into_iter()
        .map(|operation| match operation {
            SpreadsheetModelOperation::AddChart {
                sheet_name,
                anchor_cell,
                width,
                height,
                spec,
                chart_id: None,
            } => SpreadsheetModelOperation::AddChart {
                sheet_name,
                anchor_cell,
                width,
                height,
                spec,
                chart_id: Some(format!("chart_{}_{}", model_id, Uuid::new_v4().simple())),
            },
            SpreadsheetModelOperation::AddAssertion {
                label,
                formula,
                tolerance,
                sheet_name,
                severity,
                assertion_id: None,
            } => SpreadsheetModelOperation::AddAssertion {
                label,
                formula,
                tolerance,
                sheet_name,
                severity,
                assertion_id: Some(format!(
                    "assertion_{}_{}",
                    model_id,
                    Uuid::new_v4().simple()
                )),
            },
            other => other,
        })
        .collect()
}

/// After a failed batch the live engine may hold half-applied mutations the
/// ledger never saw; left in place, the next batch's diff would attribute
/// them to the wrong event. Rebuild the session from the last committed
/// DuckDB projection (undo/redo history stays valid — it was captured
/// against committed state); if even that fails, evict the session so the
/// next touch rehydrates cold.
fn recover_session(session: &mut ModelSession, model_id: &str) {
    let recovery = crate::storage::spreadsheet_model::repair_projection_from_ledger(model_id)
        .and_then(|_| refresh_from_projection(session, model_id));
    if let Err(error) = recovery {
        tracing::warn!(
            target: "spreadsheet",
            "session recovery for {model_id} failed ({error}); evicting"
        );
        evict_session(model_id);
    }
}

pub fn undo(model_id: &str) -> DomainResult<SpreadsheetApplyOutcome> {
    undo_as(model_id, UNDO_ACTOR)
}

pub fn undo_as(model_id: &str, actor: &str) -> DomainResult<SpreadsheetApplyOutcome> {
    let workbook_owner = crate::storage::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    let session = session_for(model_id)?;
    let mut session = session.lock();
    let ledger_before = ledger_sequence(model_id)?;
    let Some(entry) = session.undo_stack.pop() else {
        return Err("Nothing to undo for this model.".into());
    };
    match apply_batch_dispatch(
        &mut session,
        model_id,
        actor,
        &entry.inverse.clone(),
        Some(entry.sequence),
        None,
        &SpreadsheetOperationContext::default(),
    ) {
        Ok((outcome, _)) => {
            session.redo_stack.push(entry);
            Ok(outcome)
        }
        Err(error) => {
            recover_session(&mut session, model_id);
            // The ledger decides which stack the entry belongs to. If the
            // inverse was appended before the failure, recovery replayed it
            // and the undo happened: leaving the entry undoable let a second
            // Cmd+Z apply the inverse again, to rows it was never recorded
            // against. Otherwise recovery restored the pre-undo state and
            // the entry stays undoable.
            match settle(model_id, ledger_before) {
                Settlement::Committed(_) => session.redo_stack.push(entry),
                Settlement::Refused => session.undo_stack.push(entry),
                Settlement::Unknown => evict_session(model_id),
            }
            Err(error)
        }
    }
}

#[cfg(test)]
thread_local! {
    static FAIL_SETTLEMENT_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What the ledger holds for a batch whose apply returned an error.
enum Settlement {
    /// The batch was appended at this sequence, so recovery replayed it.
    Committed(i64),
    /// Nothing was appended: recovery restored the state before the batch.
    Refused,
    /// The ledger could not be read, so no shortcut history can be trusted.
    Unknown,
}

/// Settle a failed batch against the ledger as it stood at `ledger_before`.
/// The caller holds the workbook's access lock, so a batch event newer than
/// that is its own. Recovery's reconcile events are not counted.
fn settle(model_id: &str, ledger_before: i64) -> Settlement {
    #[cfg(test)]
    if FAIL_SETTLEMENT_READ.with(|fault| fault.replace(false)) {
        return Settlement::Unknown;
    }
    match latest_batch_sequence_after(model_id, ledger_before) {
        Ok(Some(sequence)) => Settlement::Committed(sequence),
        Ok(None) => Settlement::Refused,
        Err(_) => Settlement::Unknown,
    }
}

fn ledger_sequence(model_id: &str) -> Result<i64, String> {
    latest_event_sequence(model_id).map_err(|error| error.to_string())
}

pub fn redo(model_id: &str) -> DomainResult<SpreadsheetApplyOutcome> {
    redo_as(model_id, UNDO_ACTOR)
}

pub fn redo_as(model_id: &str, actor: &str) -> DomainResult<SpreadsheetApplyOutcome> {
    let workbook_owner = crate::storage::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    let session = session_for(model_id)?;
    let mut session = session.lock();
    let ledger_before = ledger_sequence(model_id)?;
    let Some(entry) = session.redo_stack.pop() else {
        return Err("Nothing to redo for this model.".into());
    };
    match apply_batch_dispatch(
        &mut session,
        model_id,
        actor,
        &entry.operations.clone(),
        None,
        Some(entry.sequence),
        &SpreadsheetOperationContext::default(),
    ) {
        Ok((outcome, inverse)) => {
            session.undo_stack.push(UndoEntry {
                operations: entry.operations,
                inverse,
                sequence: outcome.sequence,
            });
            Ok(outcome)
        }
        Err(error) => {
            recover_session(&mut session, model_id);
            // As in `undo_as`: a redo the ledger recorded happened. Its
            // inverse is the entry's own, since the workbook is back in the
            // state the entry first produced.
            match settle(model_id, ledger_before) {
                Settlement::Committed(sequence) => {
                    session.undo_stack.push(UndoEntry { sequence, ..entry });
                }
                Settlement::Refused => session.redo_stack.push(entry),
                Settlement::Unknown => evict_session(model_id),
            }
            Err(error)
        }
    }
}

/// Revert the latest active authored batch selected in Workbench's change
/// inspector. Unlike the in-memory shortcut undo, this is restart-safe: it
/// loads the recorded inverse from the append-only ledger. Only the latest
/// active batch is accepted, so an old pre-image can never overwrite newer
/// work.
pub fn revert_batch(
    model_id: &str,
    sequence: i64,
    actor: &str,
) -> DomainResult<SpreadsheetApplyOutcome> {
    let workbook_owner = crate::storage::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    let batches = list_change_batches(model_id)?;
    let selected = batches
        .iter()
        .find(|batch| batch.sequence == sequence)
        .ok_or_else(|| format!("Spreadsheet change batch {sequence} was not found."))?;
    if !selected.can_revert {
        return Err(
            "Only the latest active spreadsheet change batch can be reverted. Revert newer changes first."
                .into(),
        );
    }
    let revert_sequence = selected.revert_sequence;
    let payload = change_batch_payload(model_id, revert_sequence)?;
    let session = session_for(model_id)?;
    let mut session = session.lock();
    let ledger_before = ledger_sequence(model_id)?;
    // A warm session normally has this entry at the top. A cold session has
    // no reconstructed shortcut stack, which is precisely why this command
    // reads the durable inverse. Either way, remove one matching logical
    // top so a subsequent Cmd+Z cannot apply the same inverse twice.
    let shortcut_entry = session.undo_stack.pop();
    let reverted = |payload: SpreadsheetBatchEventPayload| UndoEntry {
        operations: payload.operations,
        inverse: payload.inverse_operations,
        sequence: revert_sequence,
    };
    match apply_batch_dispatch(
        &mut session,
        model_id,
        actor,
        &payload.inverse_operations,
        Some(revert_sequence),
        None,
        &SpreadsheetOperationContext::default(),
    ) {
        Ok((outcome, _)) => {
            session.redo_stack.push(reverted(payload));
            Ok(outcome)
        }
        Err(error) => {
            recover_session(&mut session, model_id);
            // As in `undo_as`: a revert the ledger recorded happened.
            match settle(model_id, ledger_before) {
                Settlement::Committed(_) => session.redo_stack.push(reverted(payload)),
                Settlement::Refused => session.undo_stack.extend(shortcut_entry),
                Settlement::Unknown => evict_session(model_id),
            }
            Err(error)
        }
    }
}

/// Full-refetch outcome announcing an out-of-band projection rewrite (a
/// ledger restore): `refetch: true` with the current sheet and chart lists
/// so open grids invalidate their caches and refetch, and chart views
/// re-render the restored state. Stamped with the ledger's latest sequence
/// — the ledger never rewinds, so the grid's monotonic gate admits it.
pub fn projection_refetch_outcome(
    model_id: &str,
    actor: &str,
) -> DomainResult<SpreadsheetApplyOutcome> {
    let workbook_owner = crate::storage::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    let record = get_model_record(model_id)?;
    let sequence = latest_event_sequence(&record.model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    let sheet_names = sheet_names_in_order(&conn, &record.model_id)?;
    let charts = chart_states(&conn, &record.model_id)?;
    Ok(SpreadsheetApplyOutcome {
        model_id: record.model_id.clone(),
        actor: actor.to_string(),
        sequence,
        snapshot_id: None,
        changed_cell_count: 0,
        refetch: true,
        sheets: Vec::new(),
        sheet_names,
        sheet_tab_colors: tab_color_states(&conn, &record.model_id)?,
        sheet_freeze_panes: sheet_freeze_panes_in_order(&conn, &record.model_id)?,
        column_widths: Vec::new(),
        row_heights: Vec::new(),
        charts: Some(charts),
        assertions: Vec::new(),
        // A projection rewrite announcement, not an edit batch: nothing
        // was scanned, so no triage claim is made.
        error_triage: None,
        metrics: SpreadsheetApplyMetrics::default(),
    })
}

/// (can undo, can redo). Does not hydrate: a cold session has no history.
pub fn undo_state(model_id: &str) -> (bool, bool) {
    match peek_session(model_id) {
        Some(session) => {
            let session = session.lock();
            (
                !session.undo_stack.is_empty(),
                !session.redo_stack.is_empty(),
            )
        }
        None => (false, false),
    }
}

/// Apply through a projection-only path while a large session is cold when
/// that is provably calculation-independent; otherwise promote once and use
/// the full engine path. This keeps one public mutation contract and one
/// ledger format regardless of which execution strategy was selected.
fn apply_batch_dispatch(
    session: &mut ModelSession,
    model_id: &str,
    actor: &str,
    operations: &[SpreadsheetModelOperation],
    undo_of_sequence: Option<i64>,
    redo_of_sequence: Option<i64>,
    context: &SpreadsheetOperationContext,
) -> DomainResult<(SpreadsheetApplyOutcome, Vec<SpreadsheetModelOperation>)> {
    let started = std::time::Instant::now();
    let mut hydrate = Duration::ZERO;
    if !session.hydrated {
        if let Some(mut result) = try_apply_cold_formula_batch(
            session,
            model_id,
            actor,
            operations,
            undo_of_sequence,
            redo_of_sequence,
            context,
        )? {
            result.0.metrics.strategy = "cold-formula-island";
            trace_apply_strategy(model_id, "cold-formula-island", operations.len(), started);
            return Ok(result);
        }
        if let Some(mut result) = try_apply_projection_only_batch(
            session,
            model_id,
            actor,
            operations,
            undo_of_sequence,
            redo_of_sequence,
            context,
        )? {
            result.0.metrics.strategy = "cold-value-island";
            trace_apply_strategy(model_id, "cold-value-island", operations.len(), started);
            return Ok(result);
        }
        if operations
            .iter()
            .all(|operation| !operation.is_engine_operation())
        {
            let mut result = apply_batch(
                session,
                model_id,
                actor,
                operations,
                undo_of_sequence,
                redo_of_sequence,
                context,
            )?;
            result.0.metrics.strategy = "cold-annotation";
            trace_apply_strategy(model_id, "cold-annotation", operations.len(), started);
            return Ok(result);
        }
        // A resize changes no cell: the cold engine holds every custom size
        // (`lazy_session`), which is all its pre-image and its diff read.
        if operations
            .iter()
            .all(|operation| !operation.is_engine_operation() || operation.is_dimension_operation())
        {
            let mut result = apply_batch(
                session,
                model_id,
                actor,
                operations,
                undo_of_sequence,
                redo_of_sequence,
                context,
            )?;
            result.0.metrics.strategy = "cold-dimension";
            trace_apply_strategy(model_id, "cold-dimension", operations.len(), started);
            return Ok(result);
        }
        timed(&mut hydrate, || ensure_hydrated(session, model_id))?;
    }
    let mut result = apply_batch(
        session,
        model_id,
        actor,
        operations,
        undo_of_sequence,
        redo_of_sequence,
        context,
    );
    if let Ok((outcome, _)) = &mut result {
        outcome.metrics.strategy = "full-engine";
        outcome.metrics.stages.hydrate = hydrate;
    }
    trace_apply_strategy(model_id, "full-engine", operations.len(), started);
    result
}

/// Evaluate a formula-only batch from its bounded projection precedents.
///
/// This covers both direct formula entry and Excel-style fill (Cmd+D/Cmd+R),
/// including newly-authored formulas that feed existing formulas. The tiny
/// engine contains only the new formulas, their static precedent rectangles,
/// and the statically-known downstream island. Dynamic references and broad
/// islands still fall back to the complete engine path.
fn try_apply_cold_formula_batch(
    session: &mut ModelSession,
    model_id: &str,
    actor: &str,
    operations: &[SpreadsheetModelOperation],
    undo_of_sequence: Option<i64>,
    redo_of_sequence: Option<i64>,
    context: &SpreadsheetOperationContext,
) -> DomainResult<Option<(SpreadsheetApplyOutcome, Vec<SpreadsheetModelOperation>)>> {
    if session.hydrated {
        return Ok(None);
    }
    if crate::storage::spreadsheet_model::needs_shared_formula_import_repair(model_id)?
        || crate::storage::spreadsheet_model::needs_number_format_import_repair(model_id)?
    {
        return Ok(None);
    }

    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    let mut stages = SpreadsheetApplyStages::default();
    if session.formula_dependencies.is_none() {
        session.formula_dependencies = Some(timed(&mut stages.dependency_index, || {
            formula_dependency_index(&conn, &record.model_id, &session.sheets, None)
        })?);
    }
    let mut raw_edits = Vec::new();
    for (operation_index, operation) in operations.iter().enumerate() {
        match operation {
            SpreadsheetModelOperation::SetCell {
                sheet,
                cell,
                value,
                formula,
            } => raw_edits.push((
                operation_index,
                sheet.clone(),
                SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: cell.clone(),
                    value: value.clone(),
                    formula: formula.clone(),
                    number_format: None,
                },
            )),
            SpreadsheetModelOperation::SetCells { sheet_name, cells } => raw_edits.extend(
                cells
                    .iter()
                    .cloned()
                    .map(|edit| (operation_index, sheet_name.clone(), edit)),
            ),
            _ => return Ok(None),
        }
    }
    if raw_edits.is_empty() {
        return Ok(None);
    }

    let mut prepared = Vec::with_capacity(raw_edits.len());
    let mut formula_indexes = Vec::with_capacity(raw_edits.len());
    let mut seen = HashSet::with_capacity(raw_edits.len());
    for (operation_index, sheet_key, mut edit) in raw_edits {
        let formula = edit
            .formula
            .as_deref()
            .filter(|formula| !formula.trim().is_empty())
            .map(normalize_formula_input)
            .or_else(|| {
                edit.value
                    .as_ref()
                    .and_then(Value::as_str)
                    .filter(|value| value.starts_with('='))
                    .map(normalize_formula_input)
            });
        let Some(formula) = formula else {
            // Mixed constant/formula fills are handled conservatively by the
            // complete engine until the mixed-batch projection slice lands.
            return Ok(None);
        };
        edit.formula = Some(formula.clone());
        edit.value = None;

        let sheet_index = canonical_position(session, &sheet_key)?;
        let sheet = &session.sheets[sheet_index];
        let (col, row) = parse_cell_ref(&edit.cell_ref)
            .ok_or_else(|| format!("Invalid A1 cell reference: {}", edit.cell_ref))?;
        let (row, col) = (row as i32, col as i32);
        let cell_ref = format!("{}{row}", column_label_one_based(col as usize));
        if !seen.insert((sheet.id.clone(), cell_ref.clone())) {
            return Ok(None);
        }
        edit.cell_ref = cell_ref.clone();
        let precedent_index =
            formula_precedents_for_cell(&formula, &sheet.name, row, col, &session.sheets);
        if precedent_index.blocks_projection_edits() {
            return Ok(None);
        }
        prepared.push(ProjectionOnlyEdit {
            operation_index,
            sheet_index,
            sheet_id: sheet.id.clone(),
            sheet_name: sheet.name.clone(),
            cell_ref,
            row,
            col,
            edit,
            previous: None,
        });
        formula_indexes.push(precedent_index);
    }
    load_previous_cells(
        &conn,
        &record.model_id,
        session.canonical_cell_ids,
        &mut prepared,
    )?;

    let dependencies = session
        .formula_dependencies
        .as_ref()
        .expect("formula dependency index initialized");
    let edited_positions = prepared
        .iter()
        .map(|edit| FormulaCellPosition {
            sheet_index: edit.sheet_index,
            row: edit.row,
            col: edit.col,
        })
        .collect::<Vec<_>>();
    let Some(affected_formulas) = dependencies.affected_formulas(&edited_positions) else {
        return Ok(None);
    };

    let mut range_index = FormulaDependencyIndex::default();
    range_index.precedents =
        dependencies.precedents_for_formulas(&affected_formulas, &session.sheets);
    range_index.precedents.extend(
        formula_indexes
            .iter()
            .flat_map(|index| index.precedents.iter().cloned()),
    );
    // Copied-down formulas reference adjacent rows. Collapse those rectangles
    // before querying DuckDB so a 1,000-row fill is one range read, not 1,000
    // individually prepared scans of the projection.
    range_index.compact();
    let ranges = range_index.precedents;
    let requested_cells = ranges.iter().try_fold(0usize, |total, range| {
        let rows = usize::try_from(range.last_row - range.first_row + 1).ok()?;
        let columns = usize::try_from(range.last_col - range.first_col + 1).ok()?;
        total.checked_add(rows.checked_mul(columns)?)
    });
    if requested_cells.is_none_or(|count| count > COLD_FORMULA_ISLAND_CELL_LIMIT) {
        return Ok(None);
    }

    // Assertions whose precedents this batch touches evaluate on the SAME
    // island engine: their rectangles load leniently after the batch's own
    // ranges (below), so they can never trip the strict fallback or force
    // hydration. Anything that does not fit the island budget goes stale —
    // never silently passed, never a promotion of the whole batch.
    let assertion_defs = if session.assertion_count > 0 {
        assertions::load_assertion_defs(&conn, &record.model_id, &session.sheets)?
    } else {
        Vec::new()
    };
    let changed_for_assertions = edited_positions
        .iter()
        .chain(affected_formulas.iter())
        .filter_map(|position| {
            session
                .sheets
                .get(position.sheet_index)
                .map(|sheet| (sheet.id.clone(), position.row, position.col))
        })
        .collect::<Vec<_>>();
    let (checkable_assertions, stale_assertions) = assertions::partition_by_island_budget(
        assertions::intersecting_defs(&assertion_defs, &changed_for_assertions),
        requested_cells.unwrap_or(0),
    );

    let edited_position_set = edited_positions.iter().copied().collect::<HashSet<_>>();
    let affected_position_set = affected_formulas.iter().copied().collect::<HashSet<_>>();
    let island_started = Instant::now();
    let mut engine = IronCalcEngine::new_empty()?;
    if session.sheets[0].name != "Sheet1" {
        engine.rename_sheet("Sheet1", &session.sheets[0].name)?;
    }
    for other in session.sheets.iter().skip(1) {
        engine.add_sheet(&other.name)?;
    }

    let mut loaded = HashSet::new();
    for range in &ranges {
        let mut stmt = conn.prepare_cached(
            "SELECT row_index, column_index, COALESCE(display_value, ''), value_json,
                    formula, number_format, value_type
             FROM cells
             WHERE model_id = ?1 AND sheet_id = ?2
               AND row_index BETWEEN ?3 AND ?4
               AND column_index BETWEEN ?5 AND ?6
             ORDER BY row_index, column_index",
        )?;
        let mut rows = stmt.query(duck_params![
            record.model_id.as_str(),
            range.sheet_id.as_str(),
            range.first_row as i64,
            range.last_row as i64,
            range.first_col as i64,
            range.last_col as i64,
        ])?;
        while let Some(precedent) = rows.next()? {
            let position = FormulaCellPosition {
                sheet_index: range.sheet_index,
                row: precedent.get::<_, i64>(0)? as i32,
                col: precedent.get::<_, i64>(1)? as i32,
            };
            if edited_position_set.contains(&position)
                || affected_position_set.contains(&position)
                || !loaded.insert(position)
            {
                continue;
            }
            let display: String = precedent.get(2)?;
            let value_json_text: Option<String> = precedent.get(3)?;
            let precedent_formula: Option<String> = precedent.get(4)?;
            // A cached formula error cannot be faithfully reconstructed as
            // a constant input. Let complete hydration preserve its error
            // type and calculation semantics.
            if precedent_formula.is_some()
                && (display.starts_with('#')
                    || value_json_text
                        .as_deref()
                        .is_some_and(|value| value.contains("\"#")))
            {
                return Ok(None);
            }
            let value_json = value_json_text
                .as_deref()
                .map(serde_json::from_str::<Value>)
                .transpose()?;
            if let Some(input) = hydration_input_with_type(
                value_json.as_ref(),
                &display,
                None,
                precedent.get::<_, Option<String>>(6)?.as_deref(),
            ) {
                engine.set_input(
                    position.sheet_index as u32,
                    position.row,
                    position.col,
                    &input,
                )?;
            }
            if let Some(number_format) = precedent.get::<_, Option<String>>(5)? {
                engine.set_cell_number_format(
                    position.sheet_index as u32,
                    position.row,
                    position.col,
                    &number_format,
                )?;
            }
        }
    }

    let mut affected_previous = Vec::new();
    let recalculated = affected_formulas
        .iter()
        .copied()
        .filter(|position| !edited_position_set.contains(position))
        .collect::<Vec<_>>();
    let Some(recalculated) =
        projected_cells_at_positions(&conn, &record.model_id, session, &recalculated)?
    else {
        return Ok(None);
    };
    for (position, cell_ref, previous) in recalculated {
        let Some(formula) = previous.formula.as_deref() else {
            // A stale dependency edge can mark a former formula cell whose
            // formula was later plugged with a constant. The precedent load
            // loop skipped it as affected, so its current value exists only
            // in the projection: load it, or other affected formulas that
            // read it would evaluate against Empty.
            if let Some(input) = hydration_input_with_type(
                previous.value_json.as_ref(),
                &previous.display,
                None,
                previous.value_type.as_deref(),
            ) {
                engine.set_input(
                    position.sheet_index as u32,
                    position.row,
                    position.col,
                    &input,
                )?;
            }
            if let Some(format) = &previous.number_format {
                engine.set_cell_number_format(
                    position.sheet_index as u32,
                    position.row,
                    position.col,
                    format,
                )?;
            }
            continue;
        };
        engine.set_input(
            position.sheet_index as u32,
            position.row,
            position.col,
            formula,
        )?;
        if let Some(format) = &previous.number_format {
            engine.set_cell_number_format(
                position.sheet_index as u32,
                position.row,
                position.col,
                format,
            )?;
        }
        affected_previous.push((position, cell_ref, previous));
    }

    if !checkable_assertions.is_empty() {
        // Cells actually installed into the engine (the batch's edits plus
        // the affected formulas set above) must not be overwritten with
        // stale constants. Affected positions that were SKIPPED above — a
        // stale dependency edge to a cell whose formula was later plugged
        // with a constant — are NOT live: their current value exists only
        // in the projection, so the rect loader must be allowed to load it,
        // or the assertion would evaluate against a hole.
        let live_positions = edited_positions
            .iter()
            .chain(affected_previous.iter().map(|(position, _, _)| position))
            .filter_map(|position| {
                session
                    .sheets
                    .get(position.sheet_index)
                    .map(|sheet| (sheet.id.clone(), position.row, position.col))
            })
            .collect::<HashSet<_>>();
        let mut assertion_loaded = loaded
            .iter()
            .map(|position| (position.sheet_index, position.row, position.col))
            .collect::<HashSet<_>>();
        for def in &checkable_assertions {
            load_rects_as_constants(
                &mut engine,
                &conn,
                &record.model_id,
                &def.rects,
                &live_positions,
                &mut assertion_loaded,
            )?;
        }
    }

    for item in &prepared {
        engine.set_input(
            item.sheet_index as u32,
            item.row,
            item.col,
            item.edit
                .formula
                .as_deref()
                .expect("formula edit checked above"),
        )?;
        if let Some(format) = item
            .edit
            .number_format
            .as_ref()
            .map(SpreadsheetNumberFormat::as_engine_code)
            .or_else(|| {
                item.previous
                    .as_ref()
                    .and_then(|cell| cell.number_format.as_deref())
            })
        {
            engine.set_cell_number_format(item.sheet_index as u32, item.row, item.col, format)?;
        }
    }
    let dirty_cells = prepared
        .iter()
        .map(|item| CalcCell::new(item.sheet_index as u32, item.row, item.col))
        .chain(affected_previous.iter().map(|(position, _, _)| {
            CalcCell::new(position.sheet_index as u32, position.row, position.col)
        }))
        .collect::<Vec<_>>();
    engine.evaluate_dirty(&dirty_cells);
    stages.cold_formula_island = island_started.elapsed();

    // Post-batch state is live in the island; check the declared invariants
    // it touches. Stale entries are recorded loudly, never dropped.
    let mut assertion_rows = Vec::new();
    let mut assertion_results = Vec::new();
    assertions::evaluate_defs_on_engine(
        &mut engine,
        &record.model_id,
        &session.sheets,
        &checkable_assertions,
        &mut assertion_rows,
        &mut assertion_results,
    );
    for def in stale_assertions {
        assertions::record_stale(
            &record.model_id,
            def,
            &session.sheets,
            "precedents exceed the cold-formula island budget".to_string(),
            &mut assertion_rows,
            &mut assertion_results,
        );
    }

    // Pre-batch error codes of every cell this island can change, captured
    // before the loops below consume the pre-images (SL5 triage input).
    let mut pre_errors: HashMap<String, HashMap<(i32, i32), String>> = HashMap::new();
    for item in &prepared {
        if let Some(code) = item.previous.as_ref().and_then(|cell| {
            error_triage::error_code(cell.value_json.as_ref(), cell.value_type.as_deref())
        }) {
            pre_errors
                .entry(item.sheet_id.clone())
                .or_default()
                .insert((item.row, item.col), code.to_string());
        }
    }
    for (position, _, previous) in &affected_previous {
        if let Some(code) =
            error_triage::error_code(previous.value_json.as_ref(), previous.value_type.as_deref())
        {
            let sheet = &session.sheets[position.sheet_index];
            pre_errors
                .entry(sheet.id.clone())
                .or_default()
                .insert((position.row, position.col), code.to_string());
        }
    }

    let mut post = SpreadsheetBatchPostState::default();
    let mut per_operation_inverse: Vec<Vec<SpreadsheetCellEdit>> =
        vec![Vec::new(); operations.len()];
    for item in &prepared {
        per_operation_inverse[item.operation_index]
            .push(projection_pre_image(&item.cell_ref, item.previous.as_ref()));
        let scalar = engine.cell_value(item.sheet_index as u32, item.row, item.col)?;
        let formula = engine.cell_formula(item.sheet_index as u32, item.row, item.col)?;
        let value_json = scalar_to_json(&scalar);
        let next = ProjectedCell {
            display: engine.formatted_value(item.sheet_index as u32, item.row, item.col)?,
            value_json: value_json.clone(),
            value_type: scalar_value_type(&scalar),
            formula,
            number_format: engine.cell_number_format(
                item.sheet_index as u32,
                item.row,
                item.col,
            )?,
        };
        if item.previous.as_ref() == Some(&next) {
            continue;
        }
        post.upserts.push(SpreadsheetPostCell {
            sheet_id: item.sheet_id.clone(),
            sheet_name: item.sheet_name.clone(),
            cell_ref: item.cell_ref.clone(),
            row: item.row as i64,
            column: item.col as i64,
            display_value: next.display,
            value_json: next.value_json,
            value_type: next.value_type,
            formula: next.formula,
            number_format: next.number_format,
            calculated_value_json: value_json,
        });
    }
    for (position, cell_ref, previous) in affected_previous {
        let scalar = engine.cell_value(position.sheet_index as u32, position.row, position.col)?;
        let formula =
            engine.cell_formula(position.sheet_index as u32, position.row, position.col)?;
        let value_json = scalar_to_json(&scalar);
        let next = ProjectedCell {
            display: engine.formatted_value(
                position.sheet_index as u32,
                position.row,
                position.col,
            )?,
            value_json: value_json.clone(),
            value_type: scalar_value_type(&scalar),
            formula,
            number_format: engine.cell_number_format(
                position.sheet_index as u32,
                position.row,
                position.col,
            )?,
        };
        if next == previous {
            continue;
        }
        let sheet = &session.sheets[position.sheet_index];
        post.upserts.push(SpreadsheetPostCell {
            sheet_id: sheet.id.clone(),
            sheet_name: sheet.name.clone(),
            cell_ref,
            row: position.row as i64,
            column: position.col as i64,
            display_value: next.display,
            value_json: next.value_json,
            value_type: next.value_type,
            formula: next.formula,
            number_format: next.number_format,
            calculated_value_json: value_json,
        });
    }
    post.upserts
        .sort_by_key(|cell| (cell.sheet_id.clone(), cell.row, cell.column));
    post.sheets = projection_post_sheets(&conn, &record.model_id, session, &post, &HashMap::new())?;
    (post.dependencies, post.diagnostics) = derived_projection_for_post(session, &post)?;
    post.diagnostics.extend(assertion_rows);
    let inverse = per_operation_inverse
        .into_iter()
        .enumerate()
        .rev()
        .filter_map(|(index, cells)| {
            let sheet_name = match &operations[index] {
                SpreadsheetModelOperation::SetCell { sheet, .. } => {
                    canonical_position(session, sheet)
                        .ok()
                        .map(|position| session.sheets[position].name.clone())
                }
                SpreadsheetModelOperation::SetCells { sheet_name, .. } => {
                    canonical_position(session, sheet_name)
                        .ok()
                        .map(|position| session.sheets[position].name.clone())
                }
                _ => None,
            }?;
            Some(SpreadsheetModelOperation::SetCells { sheet_name, cells })
        })
        .collect::<Vec<_>>();
    let payload = SpreadsheetBatchEventPayload {
        operations: operations.to_vec(),
        materializations: vec![Default::default(); operations.len()],
        inverse_operations: inverse.clone(),
        inverse_group_sizes: Vec::new(),
        undo_of_sequence,
        redo_of_sequence,
        post,
    };
    // SL5 error read-back; cell-only island, so the shift map is identity.
    let error_triage = error_triage::triage_batch_errors(
        &payload.post,
        &error_triage::BatchShiftMap::default(),
        |sheet_id, row, col| {
            pre_errors
                .get(sheet_id)
                .and_then(|cells| cells.get(&(row, col)))
                .cloned()
        },
        Vec::new(),
    );
    context.report(
        SpreadsheetOperationPhase::Committing,
        Some(operations.len() as u64),
        Some(operations.len() as u64),
        "Committing workbook changes",
    )?;
    let now = Utc::now().to_rfc3339();
    let (snapshot_id, sequence) = timed(&mut stages.ledger_append, || {
        append_operations_event(&record.model_id, actor, &payload)
    })?;
    stages.projection =
        apply_batch_event_to_duckdb(&conn, &record.model_id, &payload, &now, sequence)?;

    apply_post_to_projected_mirror(session, &payload.post);
    // Existing formulas did not move. Extend the proof with each new
    // formula's precedents instead of reparsing an otherwise unchanged book.
    // Retaining replaced formulas' old ranges is safely conservative.
    if let Some(dependencies) = session.formula_dependencies.as_mut() {
        for (item, precedent_index) in prepared.iter().zip(formula_indexes) {
            dependencies.include_formula(
                FormulaCellPosition {
                    sheet_index: item.sheet_index,
                    row: item.row,
                    col: item.col,
                },
                precedent_index,
            );
        }
        // One compaction for the complete fill. Compacting after every row
        // turns a large Cmd+D batch into quadratic bookkeeping.
        dependencies.compact();
    }
    let changed_cell_count = payload.post.upserts.len();
    let refetch = changed_cell_count > REFETCH_CELL_LIMIT;
    let mut sheets = if refetch {
        Vec::new()
    } else {
        outcome_sheets(session, &payload.post)
    };
    if !refetch {
        let styles = timed(&mut stages.styles_read, || {
            outcome_styles(&conn, &record.model_id, session, &sheets)
        })?;
        attach_style_states(&mut sheets, session, &styles, &[], &HashMap::new());
    }
    Ok(Some((
        SpreadsheetApplyOutcome {
            model_id: record.model_id.clone(),
            actor: actor.to_string(),
            sequence,
            snapshot_id: Some(snapshot_id),
            changed_cell_count,
            refetch,
            sheets,
            sheet_names: session
                .sheets
                .iter()
                .map(|sheet| sheet.name.clone())
                .collect(),
            sheet_tab_colors: tab_color_states(&conn, &record.model_id)?,
            sheet_freeze_panes: sheet_freeze_panes_in_order(&conn, &record.model_id)?,
            column_widths: Vec::new(),
            row_heights: Vec::new(),
            charts: None,
            assertions: assertion_results,
            error_triage,
            metrics: SpreadsheetApplyMetrics {
                engine_cells_read: dirty_cells.len(),
                affected_formula_cells: dirty_cells.len(),
                stages,
                ..SpreadsheetApplyMetrics::default()
            },
        },
        inverse,
    )))
}

#[derive(Clone)]
struct ProjectionOnlyEdit {
    operation_index: usize,
    sheet_index: usize,
    sheet_id: String,
    sheet_name: String,
    cell_ref: String,
    row: i32,
    col: i32,
    edit: SpreadsheetCellEdit,
    previous: Option<ProjectedCell>,
}

/// Cold-session fast path for value-only batches. A tiny one-column IronCalc
/// model parses the edited inputs (dates/currency/percent/text). If formulas
/// consume those cells, a second temporary engine recalculates only their
/// statically-known downstream island. Both routes use the normal append-only
/// batch event and exact pre/post images.
fn try_apply_projection_only_batch(
    session: &mut ModelSession,
    model_id: &str,
    actor: &str,
    operations: &[SpreadsheetModelOperation],
    undo_of_sequence: Option<i64>,
    redo_of_sequence: Option<i64>,
    context: &SpreadsheetOperationContext,
) -> DomainResult<Option<(SpreadsheetApplyOutcome, Vec<SpreadsheetModelOperation>)>> {
    if session.hydrated {
        return Ok(None);
    }

    // Legacy models that still need source-package repair must take the
    // hydration path once so the repaired formula/format truth is not
    // bypassed by a direct edit.
    if crate::storage::spreadsheet_model::needs_shared_formula_import_repair(model_id)?
        || crate::storage::spreadsheet_model::needs_number_format_import_repair(model_id)?
    {
        return Ok(None);
    }

    let mut raw_edits: Vec<(usize, String, SpreadsheetCellEdit)> = Vec::new();
    for (operation_index, operation) in operations.iter().enumerate() {
        match operation {
            SpreadsheetModelOperation::SetCell {
                sheet,
                cell,
                value,
                formula,
            } => {
                if formula
                    .as_deref()
                    .is_some_and(|item| !item.trim().is_empty())
                    || value.as_ref().is_some_and(value_starts_formula)
                {
                    return Ok(None);
                }
                raw_edits.push((
                    operation_index,
                    sheet.clone(),
                    SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: cell.clone(),
                        value: value.clone(),
                        formula: None,
                        number_format: None,
                    },
                ));
            }
            SpreadsheetModelOperation::SetCells { sheet_name, cells } => {
                if cells.iter().any(|edit| {
                    edit.formula
                        .as_deref()
                        .is_some_and(|item| !item.trim().is_empty())
                        || edit.value.as_ref().is_some_and(value_starts_formula)
                }) {
                    return Ok(None);
                }
                raw_edits.extend(
                    cells
                        .iter()
                        .cloned()
                        .map(|edit| (operation_index, sheet_name.clone(), edit)),
                );
            }
            _ => return Ok(None),
        }
    }
    if raw_edits.is_empty() {
        return Ok(None);
    }

    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    let mut prepared = Vec::with_capacity(raw_edits.len());
    let mut seen = HashSet::with_capacity(raw_edits.len());
    for (operation_index, sheet_key, mut edit) in raw_edits {
        let position = canonical_position(session, &sheet_key)?;
        let sheet = &session.sheets[position];
        let (col, row) = parse_cell_ref(&edit.cell_ref)
            .ok_or_else(|| format!("Invalid A1 cell reference: {}", edit.cell_ref))?;
        let cell_ref = format!("{}{row}", column_label_one_based(col));
        // The engine path's sequential pre-images make duplicate targets
        // legal. Keep this first lazy slice simple and exact by promoting
        // those uncommon batches instead of reimplementing sequencing.
        if !seen.insert((sheet.id.clone(), cell_ref.clone())) {
            return Ok(None);
        }
        edit.cell_ref = cell_ref.clone();
        prepared.push(ProjectionOnlyEdit {
            operation_index,
            sheet_index: position,
            sheet_id: sheet.id.clone(),
            sheet_name: sheet.name.clone(),
            cell_ref,
            row: row as i32,
            col: col as i32,
            edit,
            previous: None,
        });
    }
    load_previous_cells(
        &conn,
        &record.model_id,
        session.canonical_cell_ids,
        &mut prepared,
    )?;

    // Build a conservative AST index once. Independent edits need no formula
    // work; precedent edits receive the exact downstream formula island.
    // Dynamic/volatile/unresolved formulas still promote to full hydration.
    let mut stages = SpreadsheetApplyStages::default();
    if session.formula_dependencies.is_none() {
        session.formula_dependencies = Some(timed(&mut stages.dependency_index, || {
            formula_dependency_index(&conn, &record.model_id, &session.sheets, None)
        })?);
    }
    let dependencies = session
        .formula_dependencies
        .as_ref()
        .expect("formula dependency index initialized");
    let edited_positions = prepared
        .iter()
        .map(|edit| FormulaCellPosition {
            sheet_index: edit.sheet_index,
            row: edit.row,
            col: edit.col,
        })
        .collect::<Vec<_>>();
    let Some(affected_formulas) = dependencies.affected_formulas(&edited_positions) else {
        return Ok(None);
    };

    let mut parser = IronCalcEngine::new_empty()?;
    let mut parser_rows = Vec::with_capacity(prepared.len());
    for (index, item) in prepared.iter().enumerate() {
        let Some(value) = item.edit.value.as_ref().filter(|value| !value.is_null()) else {
            parser_rows.push(None);
            continue;
        };
        let parser_row = (index + 1) as i32;
        if let Some(format) = item
            .previous
            .as_ref()
            .and_then(|cell| cell.number_format.as_deref())
        {
            parser.set_cell_number_format(0, parser_row, 1, format)?;
        }
        parser.set_input(0, parser_row, 1, &engine_input_for(value)?)?;
        if let Some(format) = &item.edit.number_format {
            parser.set_cell_number_format(0, parser_row, 1, format.as_engine_code())?;
        }
        parser_rows.push(Some(parser_row));
    }
    // Constants are fully typed by `set_input`; no formula cache exists in
    // this one-column parser model, so workbook-wide evaluation is wasted.

    let mut next_cells = Vec::with_capacity(prepared.len());
    for parser_row in parser_rows {
        let next = match parser_row {
            None => None,
            Some(row) => {
                let formula = parser.cell_formula(0, row, 1)?;
                if formula.is_some() {
                    // Value strings beginning with '=' were rejected above;
                    // keep this defensive guard before the ledger append.
                    return Ok(None);
                }
                let scalar = parser.cell_value(0, row, 1)?;
                let value_json = scalar_to_json(&scalar);
                let display = parser.formatted_value(0, row, 1)?;
                if display.is_empty() && value_json.is_none() {
                    None
                } else {
                    Some(ProjectedCell {
                        display,
                        value_json,
                        value_type: scalar_value_type(&scalar),
                        formula: None,
                        number_format: parser.cell_number_format(0, row, 1)?,
                    })
                }
            }
        };
        next_cells.push(next);
    }

    // Pre-batch error codes of every cell this batch can change (SL5
    // triage input); the island helper adds its affected formula cells.
    let mut pre_errors: HashMap<String, HashMap<(i32, i32), String>> = HashMap::new();
    for item in &prepared {
        if let Some(code) = item.previous.as_ref().and_then(|cell| {
            error_triage::error_code(cell.value_json.as_ref(), cell.value_type.as_deref())
        }) {
            pre_errors
                .entry(item.sheet_id.clone())
                .or_default()
                .insert((item.row, item.col), code.to_string());
        }
    }

    let mut post = SpreadsheetBatchPostState::default();
    let mut removed_by_sheet: HashMap<String, Vec<String>> = HashMap::new();
    let mut per_operation_inverse: Vec<Vec<SpreadsheetCellEdit>> =
        vec![Vec::new(); operations.len()];
    for (item, next) in prepared.iter().zip(&next_cells) {
        per_operation_inverse[item.operation_index]
            .push(projection_pre_image(&item.cell_ref, item.previous.as_ref()));
        if next == &item.previous {
            continue;
        }
        match next {
            Some(cell) => post.upserts.push(SpreadsheetPostCell {
                sheet_id: item.sheet_id.clone(),
                sheet_name: item.sheet_name.clone(),
                cell_ref: item.cell_ref.clone(),
                row: item.row as i64,
                column: item.col as i64,
                display_value: cell.display.clone(),
                value_json: cell.value_json.clone(),
                value_type: cell.value_type.clone(),
                formula: None,
                number_format: cell.number_format.clone(),
                calculated_value_json: cell.value_json.clone(),
            }),
            None if item.previous.is_some() => {
                post.removed.push(SpreadsheetPostCellRef {
                    sheet_id: item.sheet_id.clone(),
                    cell_ref: item.cell_ref.clone(),
                });
                removed_by_sheet
                    .entry(item.sheet_id.clone())
                    .or_default()
                    .push(item.cell_ref.clone());
            }
            None => {}
        }
    }
    if !affected_formulas.is_empty()
        && !timed(&mut stages.cold_formula_island, || {
            append_cold_formula_island(
                &conn,
                &record.model_id,
                session,
                dependencies,
                &prepared,
                &next_cells,
                &affected_formulas,
                &mut post,
                &mut pre_errors,
            )
        })?
    {
        return Ok(None);
    }
    post.upserts
        .sort_by_key(|cell| (cell.sheet_id.clone(), cell.row, cell.column));
    post.removed
        .sort_by_key(|cell| (cell.sheet_id.clone(), cell.cell_ref.clone()));
    post.sheets =
        projection_post_sheets(&conn, &record.model_id, session, &post, &removed_by_sheet)?;
    (post.dependencies, post.diagnostics) = derived_projection_for_post(session, &post)?;

    // A value-only batch can still break a declared invariant. An island is
    // built ONLY when an intersecting assertion exists; otherwise this path
    // is untouched. If it ran with no engine at all, the result is
    // assertion_stale — never assertion_pass.
    let (assertion_rows, assertion_results) = if session.assertion_count > 0 {
        assertions::evaluate_intersecting_cold(&conn, &record.model_id, &session.sheets, &post)?
    } else {
        (Vec::new(), Vec::new())
    };
    post.diagnostics.extend(assertion_rows);

    let inverse = per_operation_inverse
        .into_iter()
        .enumerate()
        .rev()
        .filter_map(|(index, cells)| {
            let sheet_name = match &operations[index] {
                SpreadsheetModelOperation::SetCell { sheet, .. } => {
                    canonical_position(session, sheet)
                        .ok()
                        .map(|position| session.sheets[position].name.clone())
                }
                SpreadsheetModelOperation::SetCells { sheet_name, .. } => {
                    canonical_position(session, sheet_name)
                        .ok()
                        .map(|position| session.sheets[position].name.clone())
                }
                _ => None,
            }?;
            Some(SpreadsheetModelOperation::SetCells { sheet_name, cells })
        })
        .collect::<Vec<_>>();

    let payload = SpreadsheetBatchEventPayload {
        operations: operations.to_vec(),
        materializations: vec![Default::default(); operations.len()],
        inverse_operations: inverse.clone(),
        inverse_group_sizes: Vec::new(),
        undo_of_sequence,
        redo_of_sequence,
        post,
    };
    // SL5 error read-back; cell-only island, so the shift map is identity.
    let error_triage = error_triage::triage_batch_errors(
        &payload.post,
        &error_triage::BatchShiftMap::default(),
        |sheet_id, row, col| {
            pre_errors
                .get(sheet_id)
                .and_then(|cells| cells.get(&(row, col)))
                .cloned()
        },
        Vec::new(),
    );
    context.report(
        SpreadsheetOperationPhase::Committing,
        Some(operations.len() as u64),
        Some(operations.len() as u64),
        "Committing workbook changes",
    )?;
    let now = Utc::now().to_rfc3339();
    let (snapshot_id, sequence) = timed(&mut stages.ledger_append, || {
        append_operations_event(&record.model_id, actor, &payload)
    })?;
    stages.projection =
        apply_batch_event_to_duckdb(&conn, &record.model_id, &payload, &now, sequence)?;
    // Replacing/removing a formula can leave obsolete precedent ranges in
    // the cached proof. They are safe false positives, so keep the cache:
    // undo/redo of a helper formula must not reparse the complete workbook.

    let changed_cell_count = payload.post.upserts.len() + payload.post.removed.len();
    let refetch = changed_cell_count > REFETCH_CELL_LIMIT;
    let mut sheets = if refetch {
        Vec::new()
    } else {
        outcome_sheets(session, &payload.post)
    };
    if !refetch {
        let styles = timed(&mut stages.styles_read, || {
            outcome_styles(&conn, &record.model_id, session, &sheets)
        })?;
        attach_style_states(&mut sheets, session, &styles, &[], &HashMap::new());
    }
    Ok(Some((
        SpreadsheetApplyOutcome {
            model_id: record.model_id.clone(),
            actor: actor.to_string(),
            sequence,
            snapshot_id: Some(snapshot_id),
            changed_cell_count,
            refetch,
            sheets,
            sheet_names: session
                .sheets
                .iter()
                .map(|sheet| sheet.name.clone())
                .collect(),
            sheet_tab_colors: tab_color_states(&conn, &record.model_id)?,
            sheet_freeze_panes: sheet_freeze_panes_in_order(&conn, &record.model_id)?,
            column_widths: Vec::new(),
            row_heights: Vec::new(),
            charts: None,
            assertions: assertion_results,
            error_triage,
            metrics: SpreadsheetApplyMetrics {
                engine_cells_read: prepared.len() + affected_formulas.len(),
                affected_formula_cells: affected_formulas.len(),
                stages,
                ..SpreadsheetApplyMetrics::default()
            },
        },
        inverse,
    )))
}

#[allow(clippy::too_many_arguments)]
fn append_cold_formula_island(
    conn: &DuckConnection,
    model_id: &str,
    session: &ModelSession,
    dependencies: &FormulaDependencyIndex,
    edits: &[ProjectionOnlyEdit],
    next_edits: &[Option<ProjectedCell>],
    affected: &[FormulaCellPosition],
    post: &mut SpreadsheetBatchPostState,
    pre_errors: &mut HashMap<String, HashMap<(i32, i32), String>>,
) -> DomainResult<bool> {
    let ranges = dependencies.precedents_for_formulas(affected, &session.sheets);
    let requested_cells = ranges.iter().try_fold(0usize, |total, range| {
        let rows = usize::try_from(range.last_row - range.first_row + 1).ok()?;
        let columns = usize::try_from(range.last_col - range.first_col + 1).ok()?;
        total.checked_add(rows.checked_mul(columns)?)
    });
    if requested_cells.is_none_or(|count| count > COLD_FORMULA_ISLAND_CELL_LIMIT) {
        return Ok(false);
    }

    let mut formulas = Vec::with_capacity(affected.len());
    let Some(cells) = projected_cells_at_positions(conn, model_id, session, affected)? else {
        return Ok(false);
    };
    for (position, cell_ref, previous) in cells {
        if previous.formula.is_some() {
            // A recalculated formula cell can change out of (or stay in) an
            // error state; record its pre-batch code for the SL5 triage.
            if let Some(code) = error_triage::error_code(
                previous.value_json.as_ref(),
                previous.value_type.as_deref(),
            ) {
                pre_errors
                    .entry(session.sheets[position.sheet_index].id.clone())
                    .or_default()
                    .insert((position.row, position.col), code.to_string());
            }
            formulas.push((position, cell_ref, previous));
        }
    }
    // Stale conservative edges can survive formula removal. Recalculating an
    // empty island is unnecessary but remains projection-safe.
    if formulas.is_empty() {
        return Ok(true);
    }

    let formula_positions = formulas
        .iter()
        .map(|(position, _, _)| *position)
        .collect::<HashSet<_>>();
    let edited_positions = edits
        .iter()
        .map(|edit| FormulaCellPosition {
            sheet_index: edit.sheet_index,
            row: edit.row,
            col: edit.col,
        })
        .collect::<HashSet<_>>();

    let mut engine = IronCalcEngine::new_empty()?;
    if session.sheets[0].name != "Sheet1" {
        engine.rename_sheet("Sheet1", &session.sheets[0].name)?;
    }
    for sheet in session.sheets.iter().skip(1) {
        engine.add_sheet(&sheet.name)?;
    }

    let mut loaded = HashSet::new();
    for range in &ranges {
        let mut stmt = conn.prepare_cached(
            "SELECT row_index, column_index, COALESCE(display_value, ''), value_json,
                    formula, number_format, value_type
             FROM cells
             WHERE model_id = ?1 AND sheet_id = ?2
               AND row_index BETWEEN ?3 AND ?4
               AND column_index BETWEEN ?5 AND ?6
             ORDER BY row_index, column_index",
        )?;
        let mut rows = stmt.query(duck_params![
            model_id,
            range.sheet_id.as_str(),
            range.first_row as i64,
            range.last_row as i64,
            range.first_col as i64,
            range.last_col as i64,
        ])?;
        while let Some(row) = rows.next()? {
            let position = FormulaCellPosition {
                sheet_index: range.sheet_index,
                row: row.get::<_, i64>(0)? as i32,
                col: row.get::<_, i64>(1)? as i32,
            };
            if formula_positions.contains(&position)
                || edited_positions.contains(&position)
                || !loaded.insert(position)
            {
                continue;
            }
            let display: String = row.get(2)?;
            let value_json_text: Option<String> = row.get(3)?;
            let precedent_formula: Option<String> = row.get(4)?;
            if precedent_formula.is_some()
                && (display.starts_with('#')
                    || value_json_text
                        .as_deref()
                        .is_some_and(|value| value.contains("\"#")))
            {
                return Ok(false);
            }
            let value_json = value_json_text
                .as_deref()
                .map(serde_json::from_str::<Value>)
                .transpose()?;
            if let Some(input) = hydration_input_with_type(
                value_json.as_ref(),
                &display,
                None,
                row.get::<_, Option<String>>(6)?.as_deref(),
            ) {
                engine.set_input(
                    position.sheet_index as u32,
                    position.row,
                    position.col,
                    &input,
                )?;
            }
            if let Some(number_format) = row.get::<_, Option<String>>(5)? {
                engine.set_cell_number_format(
                    position.sheet_index as u32,
                    position.row,
                    position.col,
                    &number_format,
                )?;
            }
        }
    }

    for (edit, next) in edits.iter().zip(next_edits) {
        let Some(next) = next else {
            continue;
        };
        if let Some(input) = hydration_input_with_type(
            next.value_json.as_ref(),
            &next.display,
            None,
            next.value_type.as_deref(),
        ) {
            engine.set_input(edit.sheet_index as u32, edit.row, edit.col, &input)?;
        }
        if let Some(number_format) = &next.number_format {
            engine.set_cell_number_format(
                edit.sheet_index as u32,
                edit.row,
                edit.col,
                number_format,
            )?;
        }
    }

    for (position, _, previous) in &formulas {
        engine.set_input(
            position.sheet_index as u32,
            position.row,
            position.col,
            previous.formula.as_deref().expect("formula checked above"),
        )?;
        if let Some(number_format) = &previous.number_format {
            engine.set_cell_number_format(
                position.sheet_index as u32,
                position.row,
                position.col,
                number_format,
            )?;
        }
    }
    let dirty_cells = formulas
        .iter()
        .map(|(position, _, _)| {
            CalcCell::new(position.sheet_index as u32, position.row, position.col)
        })
        .collect::<Vec<_>>();
    engine.evaluate_dirty(&dirty_cells);

    for (position, cell_ref, previous) in formulas {
        let sheet = &session.sheets[position.sheet_index];
        let scalar = engine.cell_value(position.sheet_index as u32, position.row, position.col)?;
        let formula =
            engine.cell_formula(position.sheet_index as u32, position.row, position.col)?;
        let value_json = scalar_to_json(&scalar);
        let next = ProjectedCell {
            display: engine.formatted_value(
                position.sheet_index as u32,
                position.row,
                position.col,
            )?,
            value_json: value_json.clone(),
            value_type: scalar_value_type(&scalar),
            formula,
            number_format: engine.cell_number_format(
                position.sheet_index as u32,
                position.row,
                position.col,
            )?,
        };
        if next == previous {
            continue;
        }
        post.upserts.push(SpreadsheetPostCell {
            sheet_id: sheet.id.clone(),
            sheet_name: sheet.name.clone(),
            cell_ref,
            row: position.row as i64,
            column: position.col as i64,
            display_value: next.display,
            value_json: next.value_json,
            value_type: next.value_type,
            formula: next.formula,
            number_format: next.number_format,
            calculated_value_json: value_json,
        });
    }
    Ok(true)
}

fn value_starts_formula(value: &Value) -> bool {
    value.as_str().is_some_and(|text| text.starts_with('='))
}

fn formula_dependency_index(
    conn: &DuckConnection,
    model_id: &str,
    sheets: &[SheetInfo],
    mut projection: Option<&mut Vec<SpreadsheetPostDependency>>,
) -> DomainResult<FormulaDependencyIndex> {
    let sheet_names = sheets
        .iter()
        .map(|sheet| sheet.name.clone())
        .collect::<Vec<_>>();
    let mut analyzer = FormulaReferenceAnalyzer::new(sheet_names);
    let mut index = FormulaDependencyIndex::default();
    // Copied-down formulas have different A1 strings but identical relative
    // ASTs. Cache by a context-normalized shape (and sheet), so a 70k-row
    // formula column parses once rather than 70k times.
    let mut stmt = conn.prepare(
        "SELECT c.sheet_name, c.row_index, c.column_index, c.formula
         FROM cells c
         WHERE c.model_id = ?1 AND c.formula IS NOT NULL AND TRIM(c.formula) <> ''
         ORDER BY c.sheet_name, c.row_index, c.column_index",
    )?;
    let mut rows = stmt.query(duck_params![model_id])?;
    while let Some(row) = rows.next()? {
        let sheet_name: String = row.get(0)?;
        let formula_row = row.get::<_, i64>(1)? as i32;
        let formula_col = row.get::<_, i64>(2)? as i32;
        let formula: String = row.get(3)?;
        let Some(sheet_index) = sheets.iter().position(|sheet| sheet.name == sheet_name) else {
            // The projection names a sheet this session does not have, so
            // nothing about this workbook can be proven. This one still
            // aborts: it means the two are out of sync, not that a single
            // formula is unknowable.
            index.mark_unbounded(FormulaCellPosition {
                sheet_index: 0,
                row: formula_row,
                col: formula_col,
            });
            index.precedents.clear();
            break;
        };
        let position = FormulaCellPosition {
            sheet_index,
            row: formula_row,
            col: formula_col,
        };
        let formula_index = dependency_index_from_analysis(
            analyzer.analyze(&formula, &sheet_name, formula_row, formula_col),
            sheets,
            position,
        );
        if let Some(projection) = projection.as_deref_mut() {
            let cell_ref = format!(
                "{}{formula_row}",
                column_label_one_based(formula_col as usize)
            );
            push_projection_dependencies(
                &sheets[sheet_index].id,
                &cell_ref,
                &formula_index,
                projection,
            );
        }
        // A formula that cannot be bounded no longer ends the scan. It is
        // recorded as always-dirty and every other formula's exact edges are
        // still collected, so one `TODAY()` costs one cell's precision
        // instead of the whole workbook's incremental recalculation.
        index.include_formula(position, formula_index);
        // Bound peak memory while reading copied-down formula bands.
        if index.precedents.len() >= 8_192 {
            index.compact();
        }
    }
    index.compact();
    Ok(index)
}

/// Prepare the conservative precedent proof used by projection-backed edits
/// before the user commits their first value. Workbench calls this from its
/// fire-and-forget session warm-up for large models, moving the one-time
/// formula scan off the edit's critical path without hydrating every cell
/// into IronCalc.
pub(crate) fn warm_projection_dependencies(model_id: &str) -> DomainResult<()> {
    let started = std::time::Instant::now();
    let session = session_for(model_id)?;
    let mut session = session.lock();
    if session.hydrated || session.formula_dependencies.is_some() {
        return Ok(());
    }
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    // Large models never reach `reconcile_after_hydration` on open, so this
    // is their only chance to publish a dependency projection. The scan
    // already parses every formula for the in-memory proof; writing the rows
    // in the same pass is what keeps `dependency_trace` and Model Check's
    // circularity rule from reporting emptiness as cleanliness.
    let mut projection = Vec::new();
    session.formula_dependencies = Some(formula_dependency_index(
        &conn,
        &record.model_id,
        &session.sheets,
        Some(&mut projection),
    )?);
    crate::storage::spreadsheet_model::replace_dependency_projection(
        &conn,
        &record.model_id,
        &projection,
        &chrono::Utc::now().to_rfc3339(),
    )?;
    tracing::info!(
        target: "spreadsheet",
        "prepared projection dependency index model={model_id} rows={} elapsed_ms={}",
        projection.len(),
        started.elapsed().as_millis()
    );
    Ok(())
}

/// The dependency rows a full rebuild writes for the stored cells.
#[cfg(test)]
pub(super) fn rebuilt_dependencies(model_id: &str) -> Vec<SpreadsheetPostDependency> {
    let session = session_for(model_id).unwrap();
    let session = session.lock();
    let record = get_model_record(model_id).unwrap();
    let conn = open_duckdb(&record.duckdb_path).unwrap();
    let conn = conn.lock();
    let mut rows = Vec::new();
    formula_dependency_index(&conn, model_id, &session.sheets, Some(&mut rows)).unwrap();
    rows
}

pub(super) fn formula_precedents_for_cell(
    formula: &str,
    sheet_name: &str,
    row: i32,
    col: i32,
    sheets: &[SheetInfo],
) -> FormulaDependencyIndex {
    let sheet_names = sheets
        .iter()
        .map(|sheet| sheet.name.clone())
        .collect::<Vec<_>>();
    let analysis = analyze_formula_references(formula, sheet_name, row, col, &sheet_names);
    let sheet_index = sheets
        .iter()
        .position(|sheet| sheet.name == sheet_name)
        .unwrap_or_default();
    dependency_index_from_analysis(
        analysis,
        sheets,
        FormulaCellPosition {
            sheet_index,
            row,
            col,
        },
    )
}

fn dependency_index_from_analysis(
    analysis: FormulaReferenceAnalysis,
    sheets: &[SheetInfo],
    position: FormulaCellPosition,
) -> FormulaDependencyIndex {
    let mut index = FormulaDependencyIndex::default();
    if analysis.spills {
        index.mark_spilling(position);
    }
    if analysis.unknown_precedents {
        index.mark_unbounded(position);
        return index;
    }
    if analysis.volatile {
        index.mark_volatile(position);
    }
    for precedent in analysis.ranges {
        let Some(sheet) = sheets.get(precedent.sheet_index) else {
            index.mark_unbounded(position);
            index.precedents.clear();
            return index;
        };
        index.precedents.push(FormulaPrecedentRange {
            sheet_index: precedent.sheet_index,
            sheet_id: sheet.id.clone(),
            first_row: precedent.first_row,
            last_row: precedent.last_row,
            first_col: precedent.first_col,
            last_col: precedent.last_col,
        });
    }
    index.compact();
    index
}

#[allow(clippy::too_many_arguments)]
fn append_derived_projection_for_cell(
    session: &ModelSession,
    sheet: &SheetInfo,
    row: i32,
    col: i32,
    cell_ref: &str,
    formula: &str,
    calculated_value: Option<&Value>,
    calculated_value_type: Option<&str>,
    dependencies: &mut Vec<SpreadsheetPostDependency>,
    diagnostics: &mut Vec<SpreadsheetPostDiagnostic>,
) {
    let index = formula_precedents_for_cell(formula, &sheet.name, row, col, &session.sheets);
    push_projection_dependencies(&sheet.id, cell_ref, &index, dependencies);
    if let Some(Value::String(error)) = calculated_value {
        if calculated_value_type == Some("e") {
            diagnostics.push(SpreadsheetPostDiagnostic {
                sheet_id: sheet.id.clone(),
                cell_ref: cell_ref.to_string(),
                message: if is_engine_private_failure(error) {
                    format!("{cell_ref} could not recalculate ({error}). A retained cached result may be stale; do not treat it as freshly calculated. Resolve the unsupported formula or verify its affected dependents externally before relying on them.")
                } else {
                    format!("{cell_ref} evaluates to {error}")
                },
                // Defaults ('formula_error'/'error'/derived id) keep these
                // rows byte-identical to pre-assertion events.
                id: None,
                kind: None,
                severity: None,
            });
        }
    }
}

/// SQL predicate over a diagnostic message column, true exactly when the
/// message names an engine-private failure — the reader's side of the
/// "could not recalculate" prose written above. The markers come from the
/// calculation boundary, so export disclosure and agent classification
/// cannot drift from the writer. `contains` has no wildcard syntax.
pub(crate) fn engine_failure_message_sql(column: &str) -> String {
    let clauses = crate::calc::engine_private_failure_markers()
        .iter()
        .map(|marker| format!("contains({column}, '{}')", marker.replace('\'', "''")))
        .collect::<Vec<_>>();
    format!("({})", clauses.join(" OR "))
}

/// Project one formula cell's precedents. Every formula cell produces at
/// least one row so a reader can distinguish three states that used to look
/// identical: real edges, precedents we cannot name (`unknown`), and a
/// formula that genuinely references nothing (`none`).
fn push_projection_dependencies(
    sheet_id: &str,
    cell_ref: &str,
    index: &FormulaDependencyIndex,
    dependencies: &mut Vec<SpreadsheetPostDependency>,
) {
    let sentinel = |kind: &str| SpreadsheetPostDependency {
        sheet_id: sheet_id.to_string(),
        cell_ref: cell_ref.to_string(),
        // Points at the cell itself with a zero rectangle, which no
        // downstream range query can match (rows and columns are 1-based).
        depends_on_sheet_id: sheet_id.to_string(),
        depends_on_cell_ref: cell_ref.to_string(),
        depends_on_cell_end: cell_ref.to_string(),
        first_row: 0,
        last_row: 0,
        first_col: 0,
        last_col: 0,
        dependency_kind: kind.to_string(),
    };
    if !index.unbounded.is_empty() {
        dependencies.push(sentinel("unknown"));
        return;
    }
    if index.precedents.is_empty() {
        dependencies.push(sentinel("none"));
        return;
    }
    // Volatile formulas (`=A1+TODAY()`) have exact precedents and project
    // like any other. Only unknowable ones are held back.
    for precedent in &index.precedents {
        let top_left = format!(
            "{}{}",
            column_label_one_based(precedent.first_col as usize),
            precedent.first_row
        );
        let bottom_right = format!(
            "{}{}",
            column_label_one_based(precedent.last_col as usize),
            precedent.last_row
        );
        dependencies.push(SpreadsheetPostDependency {
            sheet_id: sheet_id.to_string(),
            cell_ref: cell_ref.to_string(),
            depends_on_sheet_id: precedent.sheet_id.clone(),
            depends_on_cell_ref: top_left,
            depends_on_cell_end: bottom_right,
            first_row: precedent.first_row as i64,
            last_row: precedent.last_row as i64,
            first_col: precedent.first_col as i64,
            last_col: precedent.last_col as i64,
            dependency_kind: if precedent.first_row == precedent.last_row
                && precedent.first_col == precedent.last_col
            {
                "cell".to_string()
            } else {
                "range".to_string()
            },
        });
    }
}

fn derived_projection_for_post(
    session: &ModelSession,
    post: &SpreadsheetBatchPostState,
) -> DomainResult<(
    Vec<SpreadsheetPostDependency>,
    Vec<SpreadsheetPostDiagnostic>,
)> {
    let mut dependencies = Vec::new();
    let mut diagnostics = Vec::new();
    for cell in &post.upserts {
        let Some(formula) = cell.formula.as_deref() else {
            continue;
        };
        let Some(sheet) = session
            .sheets
            .iter()
            .find(|sheet| sheet.id == cell.sheet_id)
        else {
            continue;
        };
        // The projection may intentionally retain a source cache when the
        // engine cannot calculate this formula. Diagnostics must still see
        // the engine result: a structural rewrite can upsert that retained
        // cell and otherwise erase its existing calculation-limit warning.
        // Cold islands supply their evaluated result in the post-state.
        let (calculated_value, calculated_value_type) = if session.hydrated {
            let scalar = session.engine.cell_value(
                engine_index(session, &sheet.name)?,
                cell.row as i32,
                cell.column as i32,
            )?;
            (scalar_to_json(&scalar), scalar_value_type(&scalar))
        } else {
            (cell.calculated_value_json.clone(), cell.value_type.clone())
        };
        append_derived_projection_for_cell(
            session,
            sheet,
            cell.row as i32,
            cell.column as i32,
            &cell.cell_ref,
            formula,
            calculated_value.as_ref(),
            calculated_value_type.as_deref(),
            &mut dependencies,
            &mut diagnostics,
        );
    }
    Ok((dependencies, diagnostics))
}

fn full_derived_projection(
    session: &ModelSession,
) -> DomainResult<(
    Vec<SpreadsheetPostDependency>,
    Vec<SpreadsheetPostDiagnostic>,
)> {
    let mut dependencies = Vec::new();
    let mut diagnostics = Vec::new();
    for sheet in &session.sheets {
        let Some(cells) = session.projected.get(&sheet.id) else {
            continue;
        };
        let engine_sheet = engine_index(session, &sheet.name)?;
        let mut formulas = cells
            .iter()
            .filter_map(|(&(row, col), cell)| {
                cell.formula.as_deref().map(|formula| (row, col, formula))
            })
            .collect::<Vec<_>>();
        formulas.sort_by_key(|(row, col, _)| (*row, *col));
        for (row, col, formula) in formulas {
            let cell_ref = format!("{}{row}", column_label_one_based(col as usize));
            let scalar = session.engine.cell_value(engine_sheet, row, col)?;
            let calculated_value = scalar_to_json(&scalar);
            let calculated_value_type = scalar_value_type(&scalar);
            append_derived_projection_for_cell(
                session,
                sheet,
                row,
                col,
                &cell_ref,
                formula,
                calculated_value.as_ref(),
                calculated_value_type.as_deref(),
                &mut dependencies,
                &mut diagnostics,
            );
        }
    }
    Ok((dependencies, diagnostics))
}

/// Above this many cells one join costs less than a lookup each.
const POINT_READ_CELL_LIMIT: usize = 16;

/// The columns `projected_cell_from_row` reads, in its order.
const PROJECTED_CELL_COLUMNS: &str =
    "COALESCE(c.display_value, ''), c.value_json, c.formula, c.number_format, c.value_type";

fn projected_cell_from_row(row: &duckdb::Row<'_>) -> DomainResult<ProjectedCell> {
    let value_json_text: Option<String> = row.get(1)?;
    Ok(ProjectedCell {
        display: row.get(0)?,
        value_json: value_json_text
            .as_deref()
            .map(serde_json::from_str::<Value>)
            .transpose()?,
        formula: row
            .get::<_, Option<String>>(2)?
            .filter(|formula| !formula.trim().is_empty()),
        number_format: row.get(3)?,
        value_type: row.get(4)?,
    })
}

/// Read distinct cells, given as (sheet id, cell reference), in the order
/// asked; `None` for a cell the file does not hold.
///
/// DuckDB uses an index for an equality on one column only, so a filter on
/// model, sheet and reference scans the table. The primary key does not, and
/// many cells are read in one join on it. `canonical_ids` is false for a file
/// whose keys are not `projected_cell_id`: there each cell pays its scan.
fn projected_cells_from_duckdb(
    conn: &DuckConnection,
    model_id: &str,
    canonical_ids: bool,
    cells: &[(&str, &str)],
) -> DomainResult<Vec<Option<ProjectedCell>>> {
    if canonical_ids && cells.len() > POINT_READ_CELL_LIMIT {
        // Rolled back when dropped. Keys left staged double the commit of the
        // write that follows, which clears them inside its own transaction.
        let staging = conn.unchecked_transaction()?;
        stage_cell_keys(&staging, cells.iter().copied())?;
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {PROJECTED_CELL_COLUMNS}, c.sheet_id, c.cell_ref
             FROM stage_cell_keys k
             JOIN cells c ON c.id = ?1 || '_' || k.sheet_id || '_' || k.cell_ref"
        ))?;
        let mut rows = stmt.query(duck_params![model_id])?;
        let mut found: HashMap<(String, String), ProjectedCell> =
            HashMap::with_capacity(cells.len());
        while let Some(row) = rows.next()? {
            found.insert((row.get(5)?, row.get(6)?), projected_cell_from_row(row)?);
        }
        return Ok(cells
            .iter()
            .map(|(sheet_id, cell_ref)| found.remove(&(sheet_id.to_string(), cell_ref.to_string())))
            .collect());
    }
    let filter = if canonical_ids {
        "c.id = ?1"
    } else {
        "c.model_id = ?1 AND c.sheet_id = ?2 AND c.cell_ref = ?3"
    };
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {PROJECTED_CELL_COLUMNS} FROM cells c WHERE {filter}"
    ))?;
    cells
        .iter()
        .map(|(sheet_id, cell_ref)| {
            let mut rows = if canonical_ids {
                stmt.query(duck_params![projected_cell_id(
                    model_id, sheet_id, cell_ref
                )])?
            } else {
                stmt.query(duck_params![model_id, sheet_id, cell_ref])?
            };
            rows.next()?.map(projected_cell_from_row).transpose()
        })
        .collect()
}

/// Fill in what each edited cell holds before the batch.
fn load_previous_cells(
    conn: &DuckConnection,
    model_id: &str,
    canonical_ids: bool,
    edits: &mut [ProjectionOnlyEdit],
) -> DomainResult<()> {
    let keys = edits
        .iter()
        .map(|edit| (edit.sheet_id.as_str(), edit.cell_ref.as_str()))
        .collect::<Vec<_>>();
    let previous = projected_cells_from_duckdb(conn, model_id, canonical_ids, &keys)?;
    for (edit, previous) in edits.iter_mut().zip(previous) {
        edit.previous = previous;
    }
    Ok(())
}

/// The stored cells at `positions`, in that order, with their references; a
/// position that holds no cell is left out. `None` when a position names a
/// sheet the session does not have.
fn projected_cells_at_positions(
    conn: &DuckConnection,
    model_id: &str,
    session: &ModelSession,
    positions: &[FormulaCellPosition],
) -> DomainResult<Option<Vec<(FormulaCellPosition, String, ProjectedCell)>>> {
    let mut refs = Vec::with_capacity(positions.len());
    for position in positions {
        let Some(sheet) = session.sheets.get(position.sheet_index) else {
            return Ok(None);
        };
        let column = column_label_one_based(position.col as usize);
        refs.push((sheet.id.as_str(), format!("{column}{}", position.row)));
    }
    let keys = refs
        .iter()
        .map(|(sheet_id, cell_ref)| (*sheet_id, cell_ref.as_str()))
        .collect::<Vec<_>>();
    let cells = projected_cells_from_duckdb(conn, model_id, session.canonical_cell_ids, &keys)?;
    Ok(Some(
        positions
            .iter()
            .zip(refs)
            .zip(cells)
            .filter_map(|((position, (_, cell_ref)), cell)| Some((*position, cell_ref, cell?)))
            .collect(),
    ))
}

fn projection_pre_image(cell_ref: &str, previous: Option<&ProjectedCell>) -> SpreadsheetCellEdit {
    let number_format = Some(SpreadsheetNumberFormat::from_engine(
        previous.and_then(|cell| cell.number_format.clone()),
    ));
    let Some(previous) = previous else {
        return SpreadsheetCellEdit {
            cached_value_type: None,
            cell_ref: cell_ref.to_string(),
            value: None,
            formula: None,
            number_format,
        };
    };
    let value = previous.value_json.clone().map(|value| match value {
        Value::String(text)
            if previous.formula.is_none() && previous.value_type.as_deref() != Some("e") =>
        {
            Value::String(format!("'{text}"))
        }
        other => other,
    });
    SpreadsheetCellEdit {
        cached_value_type: previous.formula.as_ref().and(previous.value_type.clone()),
        cell_ref: cell_ref.to_string(),
        value,
        formula: previous.formula.clone(),
        number_format,
    }
}

fn projection_post_sheets(
    conn: &DuckConnection,
    model_id: &str,
    session: &ModelSession,
    post: &SpreadsheetBatchPostState,
    removed_by_sheet: &HashMap<String, Vec<String>>,
) -> DomainResult<Vec<SpreadsheetPostSheet>> {
    let mut result = Vec::with_capacity(session.sheets.len());
    for (position, sheet) in session.sheets.iter().enumerate() {
        let (mut row_count, mut column_count): (i64, i64) = conn.query_row(
            "SELECT row_count, column_count FROM sheets
             WHERE model_id = ?1 AND id = ?2",
            duck_params![model_id, sheet.id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if let Some(removed) = removed_by_sheet.get(&sheet.id) {
            let excluded = removed
                .iter()
                .map(|cell| format!("'{cell}'"))
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT COALESCE(MAX(row_index), 0), COALESCE(MAX(column_index), 0)
                 FROM cells WHERE model_id = ?1 AND sheet_id = ?2
                   AND cell_ref NOT IN ({excluded})"
            );
            (row_count, column_count) =
                conn.query_row(&sql, duck_params![model_id, sheet.id.as_str()], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
        }
        for cell in post.upserts.iter().filter(|cell| cell.sheet_id == sheet.id) {
            row_count = row_count.max(cell.row);
            column_count = column_count.max(cell.column);
        }
        result.push(SpreadsheetPostSheet {
            id: sheet.id.clone(),
            name: sheet.name.clone(),
            sheet_index: (position + 1) as i64,
            start_row: sheet.start_row,
            start_column: sheet.start_column,
            row_count,
            column_count,
        });
    }
    Ok(result)
}

type ConstantEditRef<'a> = (&'a str, Option<&'a Value>, Option<&'a str>);

#[derive(Debug)]
enum CalculationPlan {
    Skip,
    Dirty(Vec<FormulaCellPosition>),
    Full,
}

pub(super) fn is_structural_operation(operation: &SpreadsheetModelOperation) -> bool {
    matches!(
        operation,
        SpreadsheetModelOperation::InsertRows { .. }
            | SpreadsheetModelOperation::DeleteRows { .. }
            | SpreadsheetModelOperation::InsertCols { .. }
            | SpreadsheetModelOperation::DeleteCols { .. }
            | SpreadsheetModelOperation::AddSheet { .. }
            | SpreadsheetModelOperation::RenameSheet { .. }
            | SpreadsheetModelOperation::DeleteSheet { .. }
            | SpreadsheetModelOperation::MoveSheet { .. }
            | SpreadsheetModelOperation::CopySheet { .. }
    )
}

/// `dependency_index` receives the time spent building the formula
/// dependency index, when this batch had to.
fn calculation_plan_for_batch(
    session: &mut ModelSession,
    conn: &DuckConnection,
    model_id: &str,
    operations: &[SpreadsheetModelOperation],
    dependency_index: &mut Duration,
) -> DomainResult<CalculationPlan> {
    let mut targets = Vec::new();
    let mut formula_targets = Vec::new();
    for operation in operations {
        let (sheet_key, edits): (&str, Vec<ConstantEditRef<'_>>) = match operation {
            SpreadsheetModelOperation::SetCell {
                sheet,
                cell,
                value,
                formula,
            } => (sheet, vec![(cell, value.as_ref(), formula.as_deref())]),
            SpreadsheetModelOperation::SetCells { sheet_name, cells } => (
                sheet_name,
                cells
                    .iter()
                    .map(|edit| {
                        (
                            edit.cell_ref.as_str(),
                            edit.value.as_ref(),
                            edit.formula.as_deref(),
                        )
                    })
                    .collect(),
            ),
            // Listed explicitly rather than behind an `if
            // is_structural_operation(..)` guard: a guarded arm does not
            // count toward exhaustiveness, so it would let a new variant
            // slip through the match this function depends on.
            SpreadsheetModelOperation::InsertRows { .. }
            | SpreadsheetModelOperation::DeleteRows { .. }
            | SpreadsheetModelOperation::InsertCols { .. }
            | SpreadsheetModelOperation::DeleteCols { .. }
            | SpreadsheetModelOperation::AddSheet { .. }
            | SpreadsheetModelOperation::RenameSheet { .. }
            | SpreadsheetModelOperation::DeleteSheet { .. }
            | SpreadsheetModelOperation::MoveSheet { .. }
            | SpreadsheetModelOperation::CopySheet { .. } => return Ok(CalculationPlan::Full),
            // A fill authors a block of new formulas; extending each one a
            // second time just to plan would double the work. Full
            // evaluation is the honest plan at fill scale.
            SpreadsheetModelOperation::FillDown { .. } => return Ok(CalculationPlan::Full),
            // Exhaustive on purpose: a `_` arm meant a NEW operation
            // contributed no recalculation targets, so its cells kept stale
            // values with no error. These variants genuinely need none —
            // they touch annotations and projection state, not formulas.
            SpreadsheetModelOperation::SetColumnWidth { .. }
            | SpreadsheetModelOperation::SetRowHeight { .. }
            | SpreadsheetModelOperation::SetSheetTabColor { .. }
            | SpreadsheetModelOperation::SetFreezePanes { .. }
            | SpreadsheetModelOperation::SetCellStyles { .. }
            | SpreadsheetModelOperation::AddComment { .. }
            | SpreadsheetModelOperation::AddAssumption { .. }
            | SpreadsheetModelOperation::AttachSource { .. }
            | SpreadsheetModelOperation::RemoveSource { .. }
            | SpreadsheetModelOperation::DetachSource { .. }
            | SpreadsheetModelOperation::AddChart { .. }
            | SpreadsheetModelOperation::AddAssertion { .. }
            | SpreadsheetModelOperation::RemoveAssertion { .. }
            | SpreadsheetModelOperation::UpdateChart { .. }
            | SpreadsheetModelOperation::DeleteChart { .. } => continue,
        };
        let position = canonical_position(session, sheet_key)?;
        let sheet = &session.sheets[position];
        for (cell_ref, value, formula) in edits {
            let (col, row) = parse_cell_ref(cell_ref)
                .ok_or_else(|| format!("Invalid A1 cell reference: {cell_ref}"))?;
            let target = FormulaCellPosition {
                sheet_index: position,
                row: row as i32,
                col: col as i32,
            };
            let new_formula = formula
                .filter(|formula| !formula.trim().is_empty())
                .map(normalize_formula_input)
                .or_else(|| {
                    value
                        .and_then(Value::as_str)
                        .filter(|value| value.starts_with('='))
                        .map(normalize_formula_input)
                });
            if let Some(new_formula) = new_formula {
                // Static formula entry is the common modeling keystroke. Its
                // own cell plus the old graph's downstream island is enough
                // for IronCalc's dirty evaluator. Dynamic/volatile refs keep
                // the conservative full-workbook path.
                let precedents = formula_precedents_for_cell(
                    &new_formula,
                    &sheet.name,
                    target.row,
                    target.col,
                    &session.sheets,
                );
                // On a lightweight session the engine holds only part of the
                // workbook, so an unbounded new formula still forces the
                // complete path. Once hydrated, the cell being edited is
                // already a dirty-set seed, which is all completeness needs.
                if precedents.requires_full_evaluation()
                    || (precedents.blocks_projection_edits() && !session.hydrated)
                {
                    return Ok(CalculationPlan::Full);
                }
                formula_targets.push(target);
            }
            targets.push(target);
        }
    }
    if targets.is_empty() {
        return Ok(CalculationPlan::Skip);
    }
    if session.formula_dependencies.is_none() {
        session.formula_dependencies = Some(timed(dependency_index, || {
            formula_dependency_index(conn, model_id, &session.sheets, None)
        })?);
    }
    let dependencies = session
        .formula_dependencies
        .as_ref()
        .expect("formula dependency index initialized");
    if dependencies.requires_full_evaluation() {
        return Ok(CalculationPlan::Full);
    }
    let bounded = dependencies.affected_formulas(&targets);
    // A hydrated session holds the whole workbook in the engine, so a
    // *complete* dirty set is sufficient — it does not also have to be a
    // proof that everything outside it is independent. Unknowable and
    // volatile formulas join the set instead of forcing a full recalculation.
    let affected = match bounded {
        Some(affected) => Some(affected),
        None if session.hydrated => Some(dependencies.complete_dirty_set(&targets)),
        None => None,
    };
    Ok(match affected {
        Some(mut affected) => {
            affected.extend(formula_targets);
            affected.sort_unstable();
            affected.dedup();
            if affected.is_empty() {
                CalculationPlan::Skip
            } else {
                CalculationPlan::Dirty(affected)
            }
        }
        None => CalculationPlan::Full,
    })
}

fn diff_cell_batch_post_state(
    session: &ModelSession,
    conn: &DuckConnection,
    model_id: &str,
    operations: &[SpreadsheetModelOperation],
    formula_cells: Option<&[FormulaCellPosition]>,
    shifts: &error_triage::BatchShiftMap,
    context: &SpreadsheetOperationContext,
) -> DomainResult<Option<(SpreadsheetBatchPostState, usize)>> {
    if operations.iter().any(is_structural_operation) {
        return Ok(None);
    }
    // Cells the batch's operations name directly. Everything else in the
    // candidate set is recalculation read-back, whose committed formula
    // text and number format must survive the diff (see
    // [preserve_committed_cell]).
    let mut candidates: HashSet<(usize, i32, i32)> = HashSet::new();
    let mut width_touches = Vec::new();
    let mut height_touches = Vec::new();
    for operation in operations {
        let cell_edit = match operation {
            SpreadsheetModelOperation::SetCell { sheet, cell, .. } => (sheet, vec![cell.as_str()]),
            SpreadsheetModelOperation::SetCells { sheet_name, cells } => (
                sheet_name,
                cells.iter().map(|cell| cell.cell_ref.as_str()).collect(),
            ),
            SpreadsheetModelOperation::SetColumnWidth {
                sheet_name, col, ..
            } => {
                width_touches.push((canonical_position(session, sheet_name)?, *col as i32));
                continue;
            }
            SpreadsheetModelOperation::SetRowHeight {
                sheet_name, row, ..
            } => {
                height_touches.push((canonical_position(session, sheet_name)?, *row as i32));
                continue;
            }
            SpreadsheetModelOperation::FillDown {
                sheet_name,
                source_ref,
                target_end_row,
            } => {
                // Freshly filled cells are not in the projected mirror yet,
                // so the formula-cells fallback cannot find them — the
                // target rect must enter the candidate set explicitly.
                let rect = fill_down_rect(source_ref, *target_end_row)?;
                let position = canonical_position(session, sheet_name)?;
                for row in rect.target_rows() {
                    for col in rect.first_col..=rect.last_col {
                        candidates.insert((position, row as i32, col as i32));
                    }
                }
                continue;
            }
            // Exhaustive on purpose. These operations touch no cell the
            // diff needs to preserve.
            SpreadsheetModelOperation::InsertRows { .. }
            | SpreadsheetModelOperation::DeleteRows { .. }
            | SpreadsheetModelOperation::InsertCols { .. }
            | SpreadsheetModelOperation::DeleteCols { .. }
            | SpreadsheetModelOperation::AddSheet { .. }
            | SpreadsheetModelOperation::RenameSheet { .. }
            | SpreadsheetModelOperation::DeleteSheet { .. }
            | SpreadsheetModelOperation::MoveSheet { .. }
            | SpreadsheetModelOperation::CopySheet { .. }
            | SpreadsheetModelOperation::SetSheetTabColor { .. }
            | SpreadsheetModelOperation::SetFreezePanes { .. }
            | SpreadsheetModelOperation::SetCellStyles { .. }
            | SpreadsheetModelOperation::AddComment { .. }
            | SpreadsheetModelOperation::AddAssumption { .. }
            | SpreadsheetModelOperation::AttachSource { .. }
            | SpreadsheetModelOperation::RemoveSource { .. }
            | SpreadsheetModelOperation::DetachSource { .. }
            | SpreadsheetModelOperation::AddChart { .. }
            | SpreadsheetModelOperation::AddAssertion { .. }
            | SpreadsheetModelOperation::RemoveAssertion { .. }
            | SpreadsheetModelOperation::UpdateChart { .. }
            | SpreadsheetModelOperation::DeleteChart { .. } => continue,
        };
        let (sheet_key, cells) = cell_edit;
        let sheet_key = sheet_key.as_str();
        let position = canonical_position(session, sheet_key)?;
        for cell_ref in cells {
            let (col, row) = parse_cell_ref(cell_ref)
                .ok_or_else(|| format!("Invalid A1 cell reference: {cell_ref}"))?;
            candidates.insert((position, row as i32, col as i32));
        }
    }
    let direct: HashSet<(usize, i32, i32)> = candidates.clone();
    match formula_cells {
        Some(formula_cells) => {
            candidates.extend(
                formula_cells
                    .iter()
                    .map(|cell| (cell.sheet_index, cell.row, cell.col)),
            );
        }
        None => {
            for (position, sheet) in session.sheets.iter().enumerate() {
                if let Some(cells) = session.projected.get(&sheet.id) {
                    candidates.extend(cells.iter().filter_map(|(&(row, col), cell)| {
                        cell.formula.as_ref().map(|_| (position, row, col))
                    }));
                }
            }
        }
    }

    let mut ordered = candidates.into_iter().collect::<Vec<_>>();
    ordered.sort_unstable();
    let engine_cells_read = ordered.len();
    let mut post = SpreadsheetBatchPostState::default();
    let mut removed_by_sheet: HashMap<String, Vec<String>> = HashMap::new();
    for (index, (position, row, col)) in ordered.into_iter().enumerate() {
        if index.is_multiple_of(1_024) {
            context.checkpoint()?;
        }
        let sheet = &session.sheets[position];
        let engine_sheet = engine_index(session, &sheet.name)?;
        let previous = session
            .projected
            .get(&sheet.id)
            .and_then(|cells| cells.get(&(row, col)));
        let display = session.engine.formatted_value(engine_sheet, row, col)?;
        let formula = session.engine.cell_formula(engine_sheet, row, col)?;
        let scalar = session.engine.cell_value(engine_sheet, row, col)?;
        let value_json = scalar_to_json(&scalar);
        let number_format = session.engine.cell_number_format(engine_sheet, row, col)?;
        let next = if display.is_empty() && formula.is_none() && value_json.is_none() {
            None
        } else {
            let cell = ProjectedCell {
                display,
                value_json,
                value_type: scalar_value_type(&scalar),
                formula,
                number_format,
            };
            match previous {
                Some(committed) if !direct.contains(&(position, row, col)) => {
                    Some(preserve_committed_cell(committed, cell))
                }
                // Direct writes take engine truth, except an op-restored
                // committed cache the engine cannot evaluate (the same
                // rule the structural full-diff applies; see
                // [preserve_op_cached_cell]).
                _ => Some(match shifts.direct_write(&sheet.id, row, col) {
                    Some(write) => preserve_op_cached_cell(write, cell),
                    None => cell,
                }),
            }
        };
        if next.as_ref() == previous {
            continue;
        }
        let cell_ref = format!("{}{row}", column_label_one_based(col as usize));
        match next {
            Some(cell) => post.upserts.push(SpreadsheetPostCell {
                sheet_id: sheet.id.clone(),
                sheet_name: sheet.name.clone(),
                cell_ref,
                row: row as i64,
                column: col as i64,
                display_value: cell.display,
                value_json: cell.value_json.clone(),
                value_type: cell.value_type.clone(),
                formula: cell.formula,
                number_format: cell.number_format,
                calculated_value_json: cell.value_json,
            }),
            None if previous.is_some() => {
                post.removed.push(SpreadsheetPostCellRef {
                    sheet_id: sheet.id.clone(),
                    cell_ref: cell_ref.clone(),
                });
                removed_by_sheet
                    .entry(sheet.id.clone())
                    .or_default()
                    .push(cell_ref);
            }
            None => {}
        }
    }
    width_touches.sort_unstable();
    width_touches.dedup();
    for (position, col) in width_touches {
        let sheet = &session.sheets[position];
        let engine_sheet = engine_index(session, &sheet.name)?;
        let current = session
            .engine
            .column_widths(engine_sheet)?
            .into_iter()
            .find_map(|(candidate, width)| (candidate == col).then_some(width));
        let previous = session
            .widths
            .get(&sheet.id)
            .and_then(|widths| widths.get(&col))
            .copied();
        if current != previous {
            post.column_widths.push(SpreadsheetPostColumnWidth {
                sheet_id: sheet.id.clone(),
                sheet_name: sheet.name.clone(),
                col: col as i64,
                width: current,
            });
        }
    }
    height_touches.sort_unstable();
    height_touches.dedup();
    for (position, row) in height_touches {
        let sheet = &session.sheets[position];
        let engine_sheet = engine_index(session, &sheet.name)?;
        let current = session
            .engine
            .row_heights(engine_sheet)?
            .into_iter()
            .find_map(|(candidate, height)| (candidate == row).then_some(height));
        let previous = session
            .heights
            .get(&sheet.id)
            .and_then(|heights| heights.get(&row))
            .copied();
        if current != previous {
            post.row_heights.push(SpreadsheetPostRowHeight {
                sheet_id: sheet.id.clone(),
                sheet_name: sheet.name.clone(),
                row: row as i64,
                height: current,
            });
        }
    }
    post.sheets = projection_post_sheets(conn, model_id, session, &post, &removed_by_sheet)?;
    Ok(Some((post, engine_cells_read)))
}

fn post_changes_formula_topology(session: &ModelSession, post: &SpreadsheetBatchPostState) -> bool {
    post.upserts.iter().any(|cell| {
        session
            .projected
            .get(&cell.sheet_id)
            .and_then(|cells| cells.get(&(cell.row as i32, cell.column as i32)))
            .and_then(|previous| previous.formula.as_deref())
            != cell.formula.as_deref()
    }) || post.removed.iter().any(|cell| {
        session
            .projected
            .get(&cell.sheet_id)
            .and_then(|cells| {
                parse_cell_ref(&cell.cell_ref)
                    .and_then(|(col, row)| cells.get(&(row as i32, col as i32)))
            })
            .and_then(|previous| previous.formula.as_deref())
            .is_some()
    })
}

/// Every cell an array formula fills and the cell of that formula, as the
/// session's `spilled` set holds them.
type SpilledCells = HashMap<(String, String), Option<String>>;

fn engine_spill_cells(session: &ModelSession) -> DomainResult<SpilledCells> {
    let a1 = |(row, col): (i32, i32)| format!("{}{row}", column_label_one_based(col as usize));
    let mut cells = HashMap::new();
    for sheet in &session.sheets {
        let engine_sheet = engine_index(session, &sheet.name)?;
        for (cell, formula) in session.engine.spill_cells(engine_sheet)? {
            cells.insert((sheet.id.clone(), a1(cell)), Some(a1(formula)));
        }
    }
    Ok(cells)
}

/// Put the engine's spill set into `post` when it is not the stored one.
/// `spilled_now` is the set when the caller already read it.
fn record_spill_cells(
    session: &ModelSession,
    post: &mut SpreadsheetBatchPostState,
    spilled_now: Option<SpilledCells>,
) -> DomainResult<()> {
    let spilled_now = match spilled_now {
        Some(cells) => cells,
        // A batch that did not recalculate everything cannot have moved a
        // spill.
        None => return Ok(()),
    };
    if spilled_now != session.spilled {
        let mut cells = spilled_now
            .into_iter()
            .map(
                |((sheet_id, cell_ref), anchor_ref)| SpreadsheetPostSpillCell {
                    sheet_id,
                    cell_ref,
                    anchor_ref,
                },
            )
            .collect::<Vec<_>>();
        cells.sort_by(|a, b| (&a.sheet_id, &a.cell_ref).cmp(&(&b.sheet_id, &b.cell_ref)));
        post.spill_cells = Some(cells);
    }
    Ok(())
}

/// Make the session's spill set the one a committed `post` stored.
fn adopt_spill_cells(session: &mut ModelSession, post: &SpreadsheetBatchPostState) {
    if let Some(cells) = &post.spill_cells {
        session.spilled = cells
            .iter()
            .map(|cell| {
                (
                    (cell.sheet_id.clone(), cell.cell_ref.clone()),
                    cell.anchor_ref.clone(),
                )
            })
            .collect();
    }
}

fn apply_post_to_projected_mirror(session: &mut ModelSession, post: &SpreadsheetBatchPostState) {
    for cell in &post.removed {
        let Some((col, row)) = parse_cell_ref(&cell.cell_ref) else {
            continue;
        };
        if let Some(cells) = session.projected.get_mut(&cell.sheet_id) {
            cells.remove(&(row as i32, col as i32));
        }
    }
    for cell in &post.upserts {
        session
            .projected
            .entry(cell.sheet_id.clone())
            .or_default()
            .insert(
                (cell.row as i32, cell.column as i32),
                ProjectedCell {
                    display: cell.display_value.clone(),
                    value_json: cell.value_json.clone(),
                    value_type: cell.value_type.clone(),
                    formula: cell.formula.clone(),
                    number_format: cell.number_format.clone(),
                },
            );
    }
    for width in &post.column_widths {
        let widths = session.widths.entry(width.sheet_id.clone()).or_default();
        match width.width {
            Some(value) => {
                widths.insert(width.col as i32, value);
            }
            None => {
                widths.remove(&(width.col as i32));
            }
        }
    }
    for height in &post.row_heights {
        let heights = session.heights.entry(height.sheet_id.clone()).or_default();
        match height.height {
            Some(value) => {
                heights.insert(height.row as i32, value);
            }
            None => {
                heights.remove(&(height.row as i32));
            }
        }
    }
}

fn apply_batch(
    session: &mut ModelSession,
    model_id: &str,
    actor: &str,
    operations: &[SpreadsheetModelOperation],
    undo_of_sequence: Option<i64>,
    redo_of_sequence: Option<i64>,
    context: &SpreadsheetOperationContext,
) -> DomainResult<(SpreadsheetApplyOutcome, Vec<SpreadsheetModelOperation>)> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    let mut stages = SpreadsheetApplyStages::default();
    let calculation_plan = calculation_plan_for_batch(
        session,
        &conn,
        &record.model_id,
        operations,
        &mut stages.dependency_index,
    )?;

    // Pre-batch sheet identities for the post-apply error triage: the ops
    // below mutate `session.sheets` in place, and the triage's shift map
    // must resolve each op's sheet name against the state that op saw.
    let triage_pre_sheets: Vec<(String, String)> = session
        .sheets
        .iter()
        .map(|sheet| (sheet.id.clone(), sheet.name.clone()))
        .collect();
    // Sheet and row/column edits can rewrite defined names, which live in
    // the engine and in no operation; the event records both sides.
    let structural = operations.iter().any(is_structural_operation);
    let names_before = structural.then(|| engine_defined_names(session));
    let mut materializations = Vec::with_capacity(operations.len());
    let mut per_operation_inverses: Vec<Vec<SpreadsheetModelOperation>> = Vec::new();
    // Chart/assertion ids added OR removed earlier in THIS batch: the
    // projection lags until the post-batch write, so a same-batch duplicate
    // add would pass the projection check, append, and then poison the
    // ledger with an event whose DuckDB write can never succeed — replay
    // would fail forever. A same-batch duplicate remove would likewise pass
    // and record a duplicate add inverse that undo can never replay.
    let mut batch_annotation_ids: HashSet<String> = HashSet::new();
    let mut batch_source_cells = HashSet::new();
    for operation in operations {
        if operation.is_engine_operation() {
            materializations.push(Default::default());
            per_operation_inverses.push(build_inverse(
                session,
                &conn,
                &record.model_id,
                operation,
            )?);
            apply_engine_operation(session, model_id, operation)?;
        } else {
            // Source inverses read the pre-batch binding. Removing the same
            // binding twice, or removing one just replaced by AttachSource,
            // would record an inverse for a source that no longer matches.
            // A remove followed by attach is a valid source replacement.
            if let SpreadsheetModelOperation::AttachSource { sheet, cell, .. }
            | SpreadsheetModelOperation::RemoveSource { sheet, cell } = operation
            {
                let position = canonical_position(session, sheet)?;
                let coordinates = parse_cell_ref(cell)
                    .ok_or_else(|| format!("Invalid A1 cell reference: {cell}"))?;
                let key = (session.sheets[position].id.clone(), coordinates);
                if matches!(operation, SpreadsheetModelOperation::RemoveSource { .. })
                    && batch_source_cells.contains(&key)
                {
                    return Err(format!("Source at {sheet}!{cell} was already attached or removed earlier in this batch; remove it in a separate batch.").into());
                }
                batch_source_cells.insert(key);
            }
            // A note belongs to one cell. A range or a qualified address
            // would replay forever, and neither XLSX writer can place it.
            if let SpreadsheetModelOperation::AddComment { cell, .. } = operation {
                excel_cell_ref(cell).ok_or_else(|| {
                    format!(
                        "Invalid cell for add_comment: '{cell}'. A note belongs to one cell \
                         inside Excel's grid, such as B2."
                    )
                })?;
            }
            let materialization = materialization_for_operation(model_id, operation);
            // Chart, style, and assertion ops get inverses (unlike the
            // other annotation ops): pre-images read from the projection
            // BEFORE the ledger append, consistent with cell pre-images.
            // This also validates the op — a bad op must fail here, before
            // the append.
            per_operation_inverses.push(annotation_inverse(
                session,
                &conn,
                &record.model_id,
                operation,
                &materialization,
                &batch_annotation_ids,
            )?);
            if let Some(chart_id) = &materialization.chart_id {
                batch_annotation_ids.insert(chart_id.clone());
            }
            if let Some(assertion_id) = &materialization.assertion_id {
                batch_annotation_ids.insert(assertion_id.clone());
            }
            // Removals have no materialization id; track them here so a
            // duplicate remove in the same batch fails pre-append.
            match operation {
                SpreadsheetModelOperation::RemoveAssertion { assertion_id } => {
                    batch_annotation_ids.insert(assertion_id.clone());
                }
                SpreadsheetModelOperation::DeleteChart { chart_id } => {
                    batch_annotation_ids.insert(chart_id.clone());
                }
                _ => {}
            }
            materializations.push(materialization);
        }
    }
    if let (true, Some(sequence)) = (structural, undo_of_sequence) {
        restore_defined_names(session, &record.model_id, sequence)?;
    }
    match &calculation_plan {
        CalculationPlan::Skip => {}
        CalculationPlan::Dirty(cells) => {
            let dirty_cells = cells
                .iter()
                .map(|cell| {
                    let sheet = &session.sheets[cell.sheet_index];
                    Ok(CalcCell::new(
                        engine_index(session, &sheet.name)?,
                        cell.row,
                        cell.col,
                    ))
                })
                .collect::<DomainResult<Vec<_>>>()?;
            timed(&mut stages.evaluate, || {
                session.engine.evaluate_dirty(&dirty_cells)
            });
        }
        CalculationPlan::Full => timed(&mut stages.evaluate, || session.engine.evaluate()),
    }

    // Chart ride-along inputs, captured before the projection write.
    let has_chart_operation = operations.iter().any(|operation| {
        matches!(
            operation,
            SpreadsheetModelOperation::AddChart { .. }
                | SpreadsheetModelOperation::UpdateChart { .. }
                | SpreadsheetModelOperation::DeleteChart { .. }
        )
    });
    // Source links ride the windowed grid response. Their annotation op
    // does not appear in the engine cell diff, so attach/detach (including
    // undo) must invalidate visible windows to refresh provenance chips.
    let has_source_operation = operations.iter().any(|operation| {
        matches!(
            operation,
            SpreadsheetModelOperation::AttachSource { .. }
                | SpreadsheetModelOperation::RemoveSource { .. }
                | SpreadsheetModelOperation::DetachSource { .. }
        )
    });
    let may_remap_charts = operations.iter().any(|operation| {
        matches!(
            operation,
            SpreadsheetModelOperation::InsertRows { .. }
                | SpreadsheetModelOperation::DeleteRows { .. }
                | SpreadsheetModelOperation::InsertCols { .. }
                | SpreadsheetModelOperation::DeleteCols { .. }
                | SpreadsheetModelOperation::RenameSheet { .. }
                | SpreadsheetModelOperation::DeleteSheet { .. }
        )
    });
    let charts_before = if !has_chart_operation && may_remap_charts {
        Some(chart_states(&conn, &record.model_id)?)
    } else {
        None
    };
    // Structural edits can shift/drop arbitrary styled cells, and a mixed
    // batch can rename or delete the sheet named by an earlier style op.
    // Those cases retain the complete before/after diff. Only a pure direct
    // style batch owns a stable exact target list and can stay proportional
    // to that list.
    let may_remap_styles = operations.iter().any(|operation| {
        matches!(
            operation,
            SpreadsheetModelOperation::InsertRows { .. }
                | SpreadsheetModelOperation::DeleteRows { .. }
                | SpreadsheetModelOperation::InsertCols { .. }
                | SpreadsheetModelOperation::DeleteCols { .. }
                | SpreadsheetModelOperation::DeleteSheet { .. }
        )
    });
    let has_style_operation = operations
        .iter()
        .any(|operation| matches!(operation, SpreadsheetModelOperation::SetCellStyles { .. }));
    let targeted_style_batch = has_style_operation
        && operations
            .iter()
            .all(|operation| matches!(operation, SpreadsheetModelOperation::SetCellStyles { .. }));
    let style_targets = if targeted_style_batch {
        style_targets_for_operations(session, operations)?
    } else {
        Vec::new()
    };
    let styles_before = if may_remap_styles || (has_style_operation && !targeted_style_batch) {
        Some(cell_styles_for_model(&conn, &record.model_id)?)
    } else {
        None
    };

    let inverse_group_sizes = per_operation_inverses.iter().map(Vec::len).collect();
    let inverse: Vec<SpreadsheetModelOperation> =
        per_operation_inverses.into_iter().rev().flatten().collect();

    // Cell-only batches cannot change unrelated constants, dimensions,
    // widths, or heights. Diff only the edited cells plus formula cells
    // after calculation instead of formatting every populated cell in a
    // 100k+ workbook on every Enter. Structural/annotation batches retain
    // the complete mirror rebuild.
    let formula_cells = match &calculation_plan {
        CalculationPlan::Skip => Some(&[][..]),
        CalculationPlan::Dirty(cells) => Some(cells.as_slice()),
        CalculationPlan::Full => None,
    };
    // The batch's shift map serves two consumers: the full-diff read-back
    // resolves committed pre-images through it (a structural batch moves
    // cells, so a cell's committed truth lives at its PRE-batch address),
    // and the post-apply error triage classifies moved errors with it.
    let shifts = error_triage::batch_shift_map(&triage_pre_sheets, operations);
    // A spill cell holds no formula, so the cell-only read-back below would
    // never visit it. A dirty plan cannot occur beside one (see
    // `FormulaDependencyIndex::spilling`), so only a full plan pays the scan.
    let spilled_now = match &calculation_plan {
        CalculationPlan::Full => Some(engine_spill_cells(session)?),
        CalculationPlan::Skip | CalculationPlan::Dirty(_) => None,
    };
    let spills = spilled_now
        .as_ref()
        .is_some_and(|now| !now.is_empty() || !session.spilled.is_empty());
    let targeted_post = if spills {
        None
    } else {
        diff_cell_batch_post_state(
            session,
            &conn,
            &record.model_id,
            operations,
            formula_cells,
            &shifts,
            context,
        )?
    };
    let affected_formula_cells = match &calculation_plan {
        CalculationPlan::Dirty(cells) => cells.len(),
        CalculationPlan::Skip | CalculationPlan::Full => 0,
    };
    let (mut post, full_mirrors, engine_cells_read, full_workbook_scan) = match targeted_post {
        Some((post, engine_cells_read)) => (post, None, engine_cells_read, false),
        None => {
            let (post, projected, widths, heights, engine_cells_read) =
                diff_post_state(session, DiffPreservation::Structural(&shifts), context)?;
            (
                post,
                Some((projected, widths, heights)),
                engine_cells_read,
                true,
            )
        }
    };
    record_spill_cells(session, &mut post, spilled_now)?;
    (post.dependencies, post.diagnostics) = derived_projection_for_post(session, &post)?;
    if let Some(before) = names_before {
        let after = engine_defined_names(session);
        if before != after {
            post.defined_names = Some(SpreadsheetPostDefinedNames { before, after });
        }
    }
    // The single assertion choke point: every batch by any actor
    // re-evaluates the assertions whose precedents it touched, and the
    // result rows ride the recorded post-state so replay needs no engine.
    let assertion_effects = assertions::evaluate_for_batch(
        session,
        &conn,
        &record.model_id,
        &post,
        operations,
        &materializations,
    )?;
    post.dependencies.extend(assertion_effects.dependencies);
    post.diagnostics.extend(assertion_effects.diagnostics);
    post.removed_diagnostics = assertion_effects.removed_diagnostics;
    let mut outcome_sheets = outcome_sheets(session, &post);
    let outcome_column_widths = outcome_column_widths(&post);
    let outcome_row_heights = outcome_row_heights(&post);

    let payload = SpreadsheetBatchEventPayload {
        operations: operations.to_vec(),
        materializations,
        inverse_operations: inverse.clone(),
        inverse_group_sizes,
        undo_of_sequence,
        redo_of_sequence,
        post,
    };
    // Post-apply error read-back (SL5): triage the diffed cells' error
    // values against the pre-batch mirror BEFORE the mirror advances below.
    // The recorded post-state is already in hand, so this runs on every
    // batch — `refetch` elides the outcome's cell list, never this scan.
    let error_triage = {
        let destroyed = error_triage::destroyed_pre_errors(&shifts, &session.projected);
        error_triage::triage_batch_errors(
            &payload.post,
            &shifts,
            |sheet_id, row, col| {
                session
                    .projected
                    .get(sheet_id)
                    .and_then(|cells| cells.get(&(row, col)))
                    .and_then(|cell| {
                        error_triage::error_code(
                            cell.value_json.as_ref(),
                            cell.value_type.as_deref(),
                        )
                    })
                    .map(str::to_string)
            },
            destroyed,
        )
    };
    // Ordering invariant: the ledger event is appended BEFORE the DuckDB
    // projection write. A projection delta lost to a crash between the two
    // self-heals — replay re-applies the event's recorded post-state — while
    // a projection without its event would be unrecoverable divergence.
    context.report(
        SpreadsheetOperationPhase::Committing,
        Some(operations.len() as u64),
        Some(operations.len() as u64),
        "Committing workbook changes",
    )?;
    let now = Utc::now().to_rfc3339();
    let (snapshot_id, sequence) = timed(&mut stages.ledger_append, || {
        append_operations_event(&record.model_id, actor, &payload)
    })?;
    stages.projection =
        apply_batch_event_to_duckdb(&conn, &record.model_id, &payload, &now, sequence)?;
    session.assertion_count = session
        .assertion_count
        .saturating_add_signed(assertion_effects.count_delta as isize);

    // Attach the full post-batch chart list when the batch had a chart op,
    // or when a structural/rename op actually changed a chart (anchor,
    // range, or sheet name) — never on unrelated cell batches.
    let charts = if has_chart_operation {
        Some(chart_states(&conn, &record.model_id)?)
    } else if let Some(before) = charts_before {
        let after = chart_states(&conn, &record.model_id)?;
        (after != before).then_some(after)
    } else {
        None
    };

    // Post-batch styles, and the cells whose ONLY change was a style change
    // (invisible to the engine diff above). Those cells get their own
    // outcome entries; every emitted cell also carries its current style so
    // entries stay full-state.
    let engine_touched: HashSet<(&str, &str)> = payload
        .post
        .upserts
        .iter()
        .map(|cell| (cell.sheet_id.as_str(), cell.cell_ref.as_str()))
        .chain(
            payload
                .post
                .removed
                .iter()
                .map(|cell| (cell.sheet_id.as_str(), cell.cell_ref.as_str())),
        )
        .collect();
    let styles_after = if styles_before.is_some() {
        cell_styles_for_model(&conn, &record.model_id)?
    } else {
        let mut current = timed(&mut stages.styles_read, || {
            outcome_styles(&conn, &record.model_id, session, &outcome_sheets)
        })?;
        current.extend(styles_for_refs(
            &conn,
            &record.model_id,
            session,
            &style_targets,
        )?);
        current
    };
    let style_only: Vec<(String, String)> = match &styles_before {
        Some(before) => {
            let mut refs: Vec<(String, String)> = before
                .keys()
                .chain(styles_after.keys())
                .filter(|key| before.get(*key) != styles_after.get(*key))
                .filter(|(sheet_id, cell_ref)| {
                    !engine_touched.contains(&(sheet_id.as_str(), cell_ref.as_str()))
                })
                .cloned()
                .collect();
            refs.sort();
            refs.dedup();
            refs
        }
        None => style_targets
            .into_iter()
            .filter(|(sheet_id, cell_ref)| {
                !engine_touched.contains(&(sheet_id.as_str(), cell_ref.as_str()))
            })
            .collect(),
    };
    let style_only_cells = projected_cells_for_refs(&conn, &record.model_id, session, &style_only)?;

    let formula_topology_changed = post_changes_formula_topology(session, &payload.post);
    if let Some((projected, widths, heights)) = full_mirrors {
        session.projected = projected;
        session.widths = widths;
        session.heights = heights;
    } else {
        apply_post_to_projected_mirror(session, &payload.post);
    }
    adopt_spill_cells(session, &payload.post);
    // Dependency positions contain sheet ordinals and cell coordinates. A
    // structural edit can move them without changing any formula text.
    if structural || formula_topology_changed {
        session.formula_dependencies = None;
    }

    let changed_cell_count =
        payload.post.upserts.len() + payload.post.removed.len() + style_only.len();
    let refetch = has_source_operation || changed_cell_count > REFETCH_CELL_LIMIT;
    if !refetch {
        attach_style_states(
            &mut outcome_sheets,
            session,
            &styles_after,
            &style_only,
            &style_only_cells,
        );
    }
    let outcome = SpreadsheetApplyOutcome {
        model_id: record.model_id.clone(),
        actor: actor.to_string(),
        sequence,
        snapshot_id: Some(snapshot_id),
        changed_cell_count,
        refetch,
        sheets: if refetch { Vec::new() } else { outcome_sheets },
        sheet_names: session
            .sheets
            .iter()
            .map(|sheet| sheet.name.clone())
            .collect(),
        sheet_tab_colors: tab_color_states(&conn, &record.model_id)?,
        sheet_freeze_panes: sheet_freeze_panes_in_order(&conn, &record.model_id)?,
        column_widths: outcome_column_widths,
        row_heights: outcome_row_heights,
        charts,
        assertions: assertion_effects.results,
        error_triage,
        metrics: SpreadsheetApplyMetrics {
            engine_cells_read,
            affected_formula_cells,
            full_workbook_scan,
            stages,
            ..SpreadsheetApplyMetrics::default()
        },
    };
    Ok((outcome, inverse))
}

/// The engine's defined names, each scope named by its sheet: the form the
/// ledger records, since sheet positions shift and sheet ids are not the
/// engine's.
fn engine_defined_names(session: &ModelSession) -> Vec<SpreadsheetPostDefinedName> {
    let sheets = session.engine.sheet_names();
    session
        .engine
        .defined_names()
        .into_iter()
        .filter_map(|name| {
            let scope_sheet = match name.scope {
                Some(scope) => Some(sheets.get(scope as usize)?.clone()),
                None => None,
            };
            Some(SpreadsheetPostDefinedName {
                name: name.name,
                scope_sheet,
                formula: name.formula,
            })
        })
        .collect()
}

/// Undoing a batch that changed defined names puts back the names it
/// found. Its inverse operations cannot: a row insert does not turn the
/// `#REF!` a row delete left back into a reference.
fn restore_defined_names(
    session: &mut ModelSession,
    model_id: &str,
    undone_sequence: i64,
) -> DomainResult<()> {
    let Some(names) = change_batch_payload(model_id, undone_sequence)?
        .post
        .defined_names
    else {
        return Ok(());
    };
    let sheets = session.engine.sheet_names();
    let restored = names
        .before
        .into_iter()
        .filter_map(|name| {
            let scope = match &name.scope_sheet {
                Some(sheet) => Some(sheets.iter().position(|engine| engine == sheet)? as u32),
                None => None,
            };
            Some(CalcDefinedName {
                name: name.name,
                scope,
                formula: name.formula,
            })
        })
        .collect::<Vec<_>>();
    session.engine.set_defined_names(&restored)?;
    Ok(())
}

/// The wire-shaped chart list, all sheets, in stable order.
fn chart_states(conn: &DuckConnection, model_id: &str) -> DomainResult<Vec<SpreadsheetChartState>> {
    Ok(charts_for_model(conn, model_id)?
        .into_iter()
        .map(|row| row.state)
        .collect())
}

fn tab_color_states(
    conn: &DuckConnection,
    model_id: &str,
) -> DomainResult<Vec<SpreadsheetSheetTabColor>> {
    Ok(sheet_tab_colors_in_order(conn, model_id)?
        .into_iter()
        .map(|(sheet_name, color)| SpreadsheetSheetTabColor { sheet_name, color })
        .collect())
}

/// The operation that freezes a sheet's panes again when the sheet is added
/// back or transferred; nothing when it has none.
fn freeze_panes_pre_image(
    conn: &DuckConnection,
    model_id: &str,
    sheet_name: &str,
) -> DomainResult<Option<SpreadsheetModelOperation>> {
    Ok(sheet_freeze_panes_in_order(conn, model_id)?
        .into_iter()
        .find(|panes| panes.sheet_name == sheet_name && (panes.rows > 0 || panes.columns > 0))
        .map(|panes| SpreadsheetModelOperation::SetFreezePanes {
            sheet_name: panes.sheet_name,
            rows: panes.rows,
            columns: panes.columns,
        }))
}

/// Position in the canonical sheet order, resolved by name (or DuckDB id
/// for parity with the legacy operation path).
fn canonical_position(session: &ModelSession, sheet: &str) -> DomainResult<usize> {
    session
        .sheets
        .iter()
        .position(|info| info.name == sheet || info.id == sheet)
        .ok_or_else(|| format!("Sheet '{sheet}' was not found in this model.").into())
}

/// Engine sheet index, resolved by name: the engine's internal order can
/// diverge from the canonical order after undoing a sheet delete.
fn engine_index(session: &ModelSession, sheet: &str) -> DomainResult<u32> {
    let position = canonical_position(session, sheet)?;
    let name = session.sheets[position].name.as_str();
    session
        .engine
        .sheet_names()
        .iter()
        .position(|candidate| candidate == name)
        .map(|index| index as u32)
        .ok_or_else(|| format!("Sheet '{name}' is missing from the calculation engine.").into())
}

// ── Engine application ────────────────────────────────────────────

fn apply_engine_operation(
    session: &mut ModelSession,
    model_id: &str,
    operation: &SpreadsheetModelOperation,
) -> DomainResult<()> {
    match operation {
        SpreadsheetModelOperation::SetCell {
            sheet,
            cell,
            value,
            formula,
        } => {
            let edit = SpreadsheetCellEdit {
                cached_value_type: None,
                cell_ref: cell.clone(),
                value: value.clone(),
                formula: formula.clone(),
                number_format: None,
            };
            set_cells(session, sheet, std::slice::from_ref(&edit))
        }
        SpreadsheetModelOperation::SetCells { sheet_name, cells } => {
            set_cells(session, sheet_name, cells)
        }
        SpreadsheetModelOperation::FillDown {
            sheet_name,
            source_ref,
            target_end_row,
        } => fill_down(session, sheet_name, source_ref, *target_end_row),
        SpreadsheetModelOperation::InsertRows {
            sheet_name,
            row,
            count,
        } => structural_edit(session, sheet_name, *row, *count, Axis::Rows, false),
        SpreadsheetModelOperation::DeleteRows {
            sheet_name,
            row,
            count,
        } => structural_edit(session, sheet_name, *row, *count, Axis::Rows, true),
        SpreadsheetModelOperation::InsertCols {
            sheet_name,
            col,
            count,
        } => structural_edit(session, sheet_name, *col, *count, Axis::Cols, false),
        SpreadsheetModelOperation::DeleteCols {
            sheet_name,
            col,
            count,
        } => structural_edit(session, sheet_name, *col, *count, Axis::Cols, true),
        SpreadsheetModelOperation::SetColumnWidth {
            sheet_name,
            col,
            width,
        } => {
            if *col == 0 {
                return Err("col is 1-based and must be >= 1.".into());
            }
            if !width.is_finite() || *width < 0.0 {
                return Err("width must be a non-negative number of pixels.".into());
            }
            let index = engine_index(session, sheet_name)?;
            session
                .engine
                .set_column_width(index, *col as i32, *width)?;
            Ok(())
        }
        SpreadsheetModelOperation::SetRowHeight {
            sheet_name,
            row,
            height,
        } => {
            if *row == 0 {
                return Err("row is 1-based and must be >= 1.".into());
            }
            if !height.is_finite() || *height < 0.0 {
                return Err("height must be a non-negative number of pixels.".into());
            }
            let index = engine_index(session, sheet_name)?;
            session.engine.set_row_height(index, *row as i32, *height)?;
            Ok(())
        }
        SpreadsheetModelOperation::AddSheet { name, index } => {
            let name = name.trim();
            if name.is_empty() {
                return Err("Sheet name is required.".into());
            }
            if session.sheets.iter().any(|sheet| sheet.name == name) {
                return Err(format!("Sheet '{name}' already exists.").into());
            }
            session.engine.add_sheet(name)?;
            let position = index
                .map(|value| (value as usize).min(session.sheets.len()))
                .unwrap_or(session.sheets.len());
            let info = SheetInfo {
                id: format!("{model_id}_sheet_{}", Uuid::new_v4().simple()),
                name: name.to_string(),
                start_row: 1,
                start_column: 1,
            };
            session.projected.insert(info.id.clone(), HashMap::new());
            session.widths.insert(info.id.clone(), HashMap::new());
            session.heights.insert(info.id.clone(), HashMap::new());
            session.sheets.insert(position, info);
            // The engine adds at the end; host insertion may be before an
            // existing sheet. Align both orders before formula evaluation.
            sync_engine_sheet_order(session)?;
            Ok(())
        }
        SpreadsheetModelOperation::MoveSheet { name, index } => {
            let position = canonical_position(session, name)?;
            let target = (*index as usize).min(session.sheets.len().saturating_sub(1));
            if position != target {
                let info = session.sheets.remove(position);
                session.sheets.insert(target, info);
                sync_engine_sheet_order(session)?;
            }
            Ok(())
        }
        SpreadsheetModelOperation::CopySheet {
            source,
            name,
            index,
        } => {
            let name = name.trim();
            if name.is_empty() {
                return Err("Sheet name is required.".into());
            }
            if session
                .sheets
                .iter()
                .any(|sheet| sheet.name.eq_ignore_ascii_case(name))
            {
                return Err(format!("Sheet '{name}' already exists.").into());
            }
            let source_position = canonical_position(session, source)?;
            let source_start_row = session.sheets[source_position].start_row;
            let source_start_column = session.sheets[source_position].start_column;
            let source_engine_index = engine_index(session, source)?;
            let target = (*index as usize).min(session.sheets.len());
            session
                .engine
                .copy_sheet(source_engine_index, name, target as u32)?;
            let info = SheetInfo {
                id: format!("{model_id}_sheet_{}", Uuid::new_v4().simple()),
                name: name.to_string(),
                start_row: source_start_row,
                start_column: source_start_column,
            };
            session.projected.insert(info.id.clone(), HashMap::new());
            session.widths.insert(info.id.clone(), HashMap::new());
            session.heights.insert(info.id.clone(), HashMap::new());
            session.sheets.insert(target, info);
            sync_engine_sheet_order(session)?;
            Ok(())
        }
        SpreadsheetModelOperation::RenameSheet { old, new } => {
            let new = new.trim();
            if new.is_empty() {
                return Err("New sheet name is required.".into());
            }
            let position = canonical_position(session, old)?;
            if session
                .sheets
                .iter()
                .any(|sheet| sheet.name == new && sheet.name != session.sheets[position].name)
            {
                return Err(format!("Sheet '{new}' already exists.").into());
            }
            session
                .engine
                .rename_sheet(&session.sheets[position].name.clone(), new)?;
            session.sheets[position].name = new.to_string();
            Ok(())
        }
        SpreadsheetModelOperation::DeleteSheet { name } => {
            if session.sheets.len() == 1 {
                return Err("Cannot delete the only sheet in the model.".into());
            }
            let position = canonical_position(session, name)?;
            let engine_index = engine_index(session, &session.sheets[position].name.clone())?;
            session.engine.delete_sheet(engine_index)?;
            let removed = session.sheets.remove(position);
            session.projected.remove(&removed.id);
            session.widths.remove(&removed.id);
            session.heights.remove(&removed.id);
            Ok(())
        }
        other => Err(format!(
            "Operation is not an engine operation: {}",
            serde_json::to_value(other)?
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        )
        .into()),
    }
}

fn sync_engine_sheet_order(session: &mut ModelSession) -> DomainResult<()> {
    let desired = session
        .sheets
        .iter()
        .map(|sheet| sheet.name.clone())
        .collect::<Vec<_>>();
    for (target, name) in desired.iter().enumerate() {
        let current = session
            .engine
            .sheet_names()
            .iter()
            .position(|candidate| candidate == name)
            .ok_or_else(|| format!("Sheet '{name}' is missing from the calculation engine."))?;
        if current != target {
            session.engine.move_sheet(current as u32, target as u32)?;
        }
    }
    Ok(())
}

fn set_cells(
    session: &mut ModelSession,
    sheet: &str,
    edits: &[SpreadsheetCellEdit],
) -> DomainResult<()> {
    let index = engine_index(session, sheet)?;
    for edit in edits {
        let (col, row) = parse_cell_ref(&edit.cell_ref)
            .ok_or_else(|| format!("Invalid A1 cell reference: {}", edit.cell_ref))?;
        let formula = edit
            .formula
            .as_deref()
            .filter(|value| !value.trim().is_empty());
        if let Some(formula) = formula {
            session.engine.set_input(
                index,
                row as i32,
                col as i32,
                &normalize_formula_input(formula),
            )?;
        } else if let Some(value) = edit.value.as_ref().filter(|value| !value.is_null()) {
            session
                .engine
                .set_input(index, row as i32, col as i32, &engine_input_for(value)?)?;
        } else {
            session.engine.clear_cell(index, row as i32, col as i32)?;
        }
        // The format directive wins over whatever the input parse assigned
        // (typing "$5,000" sets a currency format; an inverse edit then
        // restores the pre-edit format, General included). `None` leaves
        // the engine's choice alone.
        if let Some(format) = &edit.number_format {
            session.engine.set_cell_number_format(
                index,
                row as i32,
                col as i32,
                format.as_engine_code(),
            )?;
        }
    }
    Ok(())
}

fn engine_input_for(value: &Value) -> DomainResult<String> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Number(number) => Ok(number.to_string()),
        Value::Bool(true) => Ok("TRUE".to_string()),
        Value::Bool(false) => Ok("FALSE".to_string()),
        other => Err(format!("Unsupported cell value type: {other}").into()),
    }
}

/// Ceiling on cells one `fill_down` may write. Far above real schedules
/// (a 360-month amortization × 8 columns is 2,880 cells) but low enough
/// that a mistyped `target_end_row` fails loudly instead of freezing the
/// session.
const MAX_FILL_DOWN_CELLS: usize = 100_000;

/// Validated `fill_down` geometry: the source block (1-based, inclusive)
/// and the last target row. Shared by application and inverse construction
/// so both enumerate exactly the same target cells.
#[derive(Debug)]
struct FillDownRect {
    first_col: usize,
    last_col: usize,
    first_row: usize,
    last_row: usize,
    target_end_row: usize,
}

impl FillDownRect {
    fn target_rows(&self) -> std::ops::RangeInclusive<usize> {
        (self.last_row + 1)..=self.target_end_row
    }
}

fn fill_down_rect(source_ref: &str, target_end_row: u32) -> DomainResult<FillDownRect> {
    let ((start_col, start_row), (end_col, end_row)) = parse_a1_range(source_ref)
        .ok_or_else(|| format!("Invalid A1 source range: '{source_ref}'"))?;
    let rect = FillDownRect {
        first_col: start_col.min(end_col),
        last_col: start_col.max(end_col),
        first_row: start_row.min(end_row),
        last_row: start_row.max(end_row),
        target_end_row: target_end_row as usize,
    };
    if rect.target_end_row <= rect.last_row {
        return Err(format!(
            "target_end_row {target_end_row} must be below the source block '{source_ref}' \
             (its last row is {})",
            rect.last_row
        )
        .into());
    }
    let cells = (rect.target_end_row - rect.last_row) * (rect.last_col - rect.first_col + 1);
    if cells > MAX_FILL_DOWN_CELLS {
        return Err(format!(
            "fill_down would write {cells} cells (limit {MAX_FILL_DOWN_CELLS}); \
             split the fill into smaller ranges"
        )
        .into());
    }
    Ok(rect)
}

/// Excel-style copy-fill downward: formulas extend with relative references
/// shifted by the row delta (absolute `$` anchors hold), values and number
/// formats copy verbatim, and a blank source cell blanks its targets. A
/// multi-row source block repeats cyclically, matching the fill handle.
fn fill_down(
    session: &mut ModelSession,
    sheet_name: &str,
    source_ref: &str,
    target_end_row: u32,
) -> DomainResult<()> {
    let rect = fill_down_rect(source_ref, target_end_row)?;
    let position = canonical_position(session, sheet_name)?;
    let sheet_id = session.sheets[position].id.clone();
    let index = engine_index(session, sheet_name)?;
    let source_rows = rect.last_row - rect.first_row + 1;
    let mut edits = Vec::new();
    for target_row in rect.target_rows() {
        let source_row = rect.first_row + (target_row - rect.last_row - 1) % source_rows;
        for col in rect.first_col..=rect.last_col {
            let target_ref = format!("{}{target_row}", column_label_one_based(col));
            let extended = session.engine.extend_formula_to(
                index,
                source_row as i32,
                col as i32,
                target_row as i32,
                col as i32,
            )?;
            if let Some(formula) = extended {
                let number_format = Some(SpreadsheetNumberFormat::from_engine(
                    session
                        .engine
                        .cell_number_format(index, source_row as i32, col as i32)?,
                ));
                edits.push(SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: target_ref,
                    value: None,
                    formula: Some(formula),
                    number_format,
                });
            } else {
                // Value, text, or blank source: the pre-image edit already
                // reproduces it exactly (apostrophe-forced text, number
                // format, blanks clear) — re-anchor it at the target row.
                let source_cell = format!("{}{source_row}", column_label_one_based(col));
                let mut edit = pre_image_edit(session, &sheet_id, index, &source_cell)?;
                edit.cell_ref = target_ref;
                edits.push(edit);
            }
        }
    }
    set_cells(session, sheet_name, &edits)
}

#[derive(Clone, Copy, PartialEq)]
enum Axis {
    Rows,
    Cols,
}

/// Insert/delete rows or columns, then repair re-typed text cells.
///
/// IronCalc's `move_cell` re-enters shifted cell content through
/// `set_user_input` (an upstream FIXME), so quote-forced text like "10%"
/// would silently become the number 0.1 during a shift. We capture text
/// cells before the edit and re-force any that changed type at their
/// post-edit coordinates.
fn structural_edit(
    session: &mut ModelSession,
    sheet_name: &str,
    start: u32,
    count: u32,
    axis: Axis,
    delete: bool,
) -> DomainResult<()> {
    if start == 0 {
        return Err("row/col is 1-based and must be >= 1.".into());
    }
    if count == 0 {
        return Err("count must be >= 1.".into());
    }
    let index = engine_index(session, sheet_name)?;

    let mut texts = Vec::new();
    for (row, col) in session.engine.occupied_cells(index)? {
        if session.engine.cell_formula(index, row, col)?.is_some() {
            continue;
        }
        if let CellScalar::Text(text) = session.engine.cell_value(index, row, col)? {
            if !text.is_empty() {
                texts.push((row, col, text));
            }
        }
    }

    let (start, count) = (start as i32, count as i32);
    match (axis, delete) {
        (Axis::Rows, false) => session.engine.insert_rows(index, start, count)?,
        (Axis::Rows, true) => session.engine.delete_rows(index, start, count)?,
        (Axis::Cols, false) => session.engine.insert_cols(index, start, count)?,
        (Axis::Cols, true) => session.engine.delete_cols(index, start, count)?,
    }

    for (row, col, text) in texts {
        let moving = if axis == Axis::Rows { row } else { col };
        let mapped = if delete {
            if moving >= start && moving < start + count {
                continue; // the cell itself was deleted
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
        let (new_row, new_col) = if axis == Axis::Rows {
            (mapped, col)
        } else {
            (row, mapped)
        };
        match session.engine.cell_value(index, new_row, new_col)? {
            CellScalar::Text(current) if current == text => {}
            _ => session
                .engine
                .set_input(index, new_row, new_col, &format!("'{text}"))?,
        }
    }
    Ok(())
}

// ── Inverse (pre-image) construction ──────────────────────────────

fn build_inverse(
    session: &ModelSession,
    conn: &DuckConnection,
    model_id: &str,
    operation: &SpreadsheetModelOperation,
) -> DomainResult<Vec<SpreadsheetModelOperation>> {
    match operation {
        SpreadsheetModelOperation::SetCell { sheet, cell, .. } => {
            let position = canonical_position(session, sheet)?;
            let sheet_id = session.sheets[position].id.clone();
            let sheet_name = session.sheets[position].name.clone();
            let index = engine_index(session, &sheet_name)?;
            Ok(vec![SpreadsheetModelOperation::SetCells {
                sheet_name,
                cells: vec![pre_image_edit(session, &sheet_id, index, cell)?],
            }])
        }
        SpreadsheetModelOperation::SetCells { sheet_name, cells } => {
            let position = canonical_position(session, sheet_name)?;
            let sheet_id = session.sheets[position].id.clone();
            let sheet_name = session.sheets[position].name.clone();
            let index = engine_index(session, &sheet_name)?;
            let cells = cells
                .iter()
                .map(|edit| pre_image_edit(session, &sheet_id, index, &edit.cell_ref))
                .collect::<DomainResult<Vec<_>>>()?;
            Ok(vec![SpreadsheetModelOperation::SetCells {
                sheet_name,
                cells,
            }])
        }
        SpreadsheetModelOperation::FillDown {
            sheet_name,
            source_ref,
            target_end_row,
        } => {
            // Pre-image of every target cell, including the empty ones —
            // undoing a fill into blank space must blank it again, so this
            // cannot go through `band_restore` (occupied cells only).
            let position = canonical_position(session, sheet_name)?;
            let sheet_id = session.sheets[position].id.clone();
            let sheet_name = session.sheets[position].name.clone();
            let index = engine_index(session, &sheet_name)?;
            let rect = fill_down_rect(source_ref, *target_end_row)?;
            let mut cells = Vec::new();
            for row in rect.target_rows() {
                for col in rect.first_col..=rect.last_col {
                    let cell_ref = format!("{}{row}", column_label_one_based(col));
                    cells.push(pre_image_edit(session, &sheet_id, index, &cell_ref)?);
                }
            }
            Ok(vec![SpreadsheetModelOperation::SetCells {
                sheet_name,
                cells,
            }])
        }
        SpreadsheetModelOperation::InsertRows {
            sheet_name,
            row,
            count,
        } => Ok(vec![SpreadsheetModelOperation::DeleteRows {
            sheet_name: sheet_name.clone(),
            row: *row,
            count: *count,
        }]),
        SpreadsheetModelOperation::InsertCols {
            sheet_name,
            col,
            count,
        } => Ok(vec![SpreadsheetModelOperation::DeleteCols {
            sheet_name: sheet_name.clone(),
            col: *col,
            count: *count,
        }]),
        SpreadsheetModelOperation::DeleteRows {
            sheet_name,
            row,
            count,
        } => {
            let mut inverse = vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: sheet_name.clone(),
                row: *row,
                count: *count,
            }];
            inverse.extend(band_restore(session, sheet_name, |cell_row, _| {
                cell_row >= *row as i32 && cell_row < (*row + *count) as i32
            })?);
            // Custom heights of the deleted band are gone after the delete
            // (heights outside it shift back with the inverse insert); the
            // pre-images restore them at their original rows.
            inverse.extend(height_pre_images(session, sheet_name, |height_row| {
                height_row >= *row as i32 && height_row < (*row + *count) as i32
            })?);
            inverse.extend(formula_pre_images(session, None)?);
            inverse.extend(comment_pre_images(
                session,
                conn,
                model_id,
                sheet_name,
                |comment_row, _| {
                    comment_row >= *row as usize && comment_row < (*row + *count) as usize
                },
            )?);
            inverse.extend(style_pre_images(
                session,
                conn,
                model_id,
                sheet_name,
                |style_row, _| style_row >= *row as usize && style_row < (*row + *count) as usize,
            )?);
            inverse.extend(chart_update_pre_images(conn, model_id)?);
            Ok(inverse)
        }
        SpreadsheetModelOperation::MoveSheet { name, index } => {
            let previous = canonical_position(session, name)? as u32;
            if (*index as usize) >= session.sheets.len() {
                return Err(format!(
                    "Sheet move index {index} is outside this {}-sheet workbook.",
                    session.sheets.len()
                )
                .into());
            }
            Ok(vec![SpreadsheetModelOperation::MoveSheet {
                name: name.clone(),
                index: previous,
            }])
        }
        SpreadsheetModelOperation::CopySheet {
            source,
            name,
            index,
        } => {
            canonical_position(session, source)?;
            if name.trim().is_empty() {
                return Err("Sheet name is required.".into());
            }
            if session
                .sheets
                .iter()
                .any(|sheet| sheet.name.eq_ignore_ascii_case(name.trim()))
            {
                return Err(format!("Sheet '{}' already exists.", name.trim()).into());
            }
            if (*index as usize) > session.sheets.len() {
                return Err(format!(
                    "Sheet copy index {index} is outside this {}-sheet workbook.",
                    session.sheets.len()
                )
                .into());
            }
            Ok(vec![SpreadsheetModelOperation::DeleteSheet {
                name: name.trim().to_string(),
            }])
        }
        SpreadsheetModelOperation::DeleteCols {
            sheet_name,
            col,
            count,
        } => {
            let mut inverse = vec![SpreadsheetModelOperation::InsertCols {
                sheet_name: sheet_name.clone(),
                col: *col,
                count: *count,
            }];
            inverse.extend(band_restore(session, sheet_name, |_, cell_col| {
                cell_col >= *col as i32 && cell_col < (*col + *count) as i32
            })?);
            // Custom widths of the deleted band are gone after the delete
            // (widths outside it shift back with the inverse insert); the
            // pre-images restore them at their original columns.
            inverse.extend(width_pre_images(session, sheet_name, |width_col| {
                width_col >= *col as i32 && width_col < (*col + *count) as i32
            })?);
            inverse.extend(formula_pre_images(session, None)?);
            inverse.extend(comment_pre_images(
                session,
                conn,
                model_id,
                sheet_name,
                |_, comment_col| {
                    comment_col >= *col as usize && comment_col < (*col + *count) as usize
                },
            )?);
            inverse.extend(style_pre_images(
                session,
                conn,
                model_id,
                sheet_name,
                |_, style_col| style_col >= *col as usize && style_col < (*col + *count) as usize,
            )?);
            inverse.extend(chart_update_pre_images(conn, model_id)?);
            Ok(inverse)
        }
        SpreadsheetModelOperation::SetColumnWidth {
            sheet_name, col, ..
        } => {
            let index = engine_index(session, sheet_name)?;
            // The engine reports the default width for non-custom columns,
            // and setting the default clears the custom flag — so this one
            // pre-image also undoes "resize a default column".
            let previous = session.engine.column_width(index, *col as i32)?;
            Ok(vec![SpreadsheetModelOperation::SetColumnWidth {
                sheet_name: sheet_name.clone(),
                col: *col,
                width: previous,
            }])
        }
        SpreadsheetModelOperation::SetRowHeight {
            sheet_name, row, ..
        } => {
            let index = engine_index(session, sheet_name)?;
            // The engine reports the default height for non-custom rows,
            // and setting the default clears the custom flag — so this one
            // pre-image also undoes "resize a default row".
            let previous = session.engine.row_height(index, *row as i32)?;
            Ok(vec![SpreadsheetModelOperation::SetRowHeight {
                sheet_name: sheet_name.clone(),
                row: *row,
                height: previous,
            }])
        }
        SpreadsheetModelOperation::AddSheet { name, .. } => {
            Ok(vec![SpreadsheetModelOperation::DeleteSheet {
                name: name.clone(),
            }])
        }
        SpreadsheetModelOperation::RenameSheet { old, new } => {
            Ok(vec![SpreadsheetModelOperation::RenameSheet {
                old: new.clone(),
                new: old.clone(),
            }])
        }
        SpreadsheetModelOperation::DeleteSheet { name } => {
            let position = canonical_position(session, name)?;
            let sheet_name = session.sheets[position].name.clone();
            let mut inverse = vec![SpreadsheetModelOperation::AddSheet {
                name: sheet_name.clone(),
                index: Some(position as u32),
            }];
            // Full content of the deleted sheet, then its custom column
            // widths and row heights, then formulas elsewhere that may have
            // collapsed to #REF! when the sheet vanished, then the sheet's
            // comments (the projection write drops them with the sheet;
            // restored ones re-anchor by name to the re-added sheet).
            inverse.extend(band_restore(session, &sheet_name, |_, _| true)?);
            inverse.extend(width_pre_images(session, &sheet_name, |_| true)?);
            inverse.extend(height_pre_images(session, &sheet_name, |_| true)?);
            inverse.extend(freeze_panes_pre_image(conn, model_id, &sheet_name)?);
            inverse.extend(formula_pre_images(session, Some(&sheet_name))?);
            inverse.extend(comment_pre_images(
                session,
                conn,
                model_id,
                &sheet_name,
                |_, _| true,
            )?);
            // The projection write drops the sheet's styles with it; these
            // restore them on the re-added sheet (resolved by name).
            inverse.extend(style_pre_images(
                session,
                conn,
                model_id,
                &sheet_name,
                |_, _| true,
            )?);
            // The projection write drops the sheet's charts with it; these
            // re-add them (original ids) on the re-added sheet.
            inverse.extend(chart_add_pre_images(
                conn,
                model_id,
                session.sheets[position].id.as_str(),
            )?);
            Ok(inverse)
        }
        // Exhaustive on purpose: a `_` arm here gave any NEW operation an
        // empty inverse, so undo became a silent no-op that reported
        // success. Adding a variant must fail to compile until someone
        // decides what undoing it means.
        // Annotation operations (charts, comments, assumptions, assertions, cell
        // styles, source attachment, tab colour, frozen panes). Their inverses come from
        // `annotation_inverse`, which owns the projection tables they touch.
        SpreadsheetModelOperation::SetSheetTabColor { .. }
        | SpreadsheetModelOperation::SetFreezePanes { .. }
        | SpreadsheetModelOperation::SetCellStyles { .. }
        | SpreadsheetModelOperation::AddComment { .. }
        | SpreadsheetModelOperation::AddAssumption { .. }
        | SpreadsheetModelOperation::AttachSource { .. }
        | SpreadsheetModelOperation::RemoveSource { .. }
        | SpreadsheetModelOperation::DetachSource { .. }
        | SpreadsheetModelOperation::AddChart { .. }
        | SpreadsheetModelOperation::AddAssertion { .. }
        | SpreadsheetModelOperation::RemoveAssertion { .. }
        | SpreadsheetModelOperation::UpdateChart { .. }
        | SpreadsheetModelOperation::DeleteChart { .. } => Ok(Vec::new()),
    }
}

/// Pre-image of one cell as a `SpreadsheetCellEdit` that reproduces it via
/// `set_input`. Text is apostrophe-prefixed so numeric-looking text survives
/// the round trip (see the session hydration text trap). The pre-image
/// always records the cell's number format — explicitly `General` for
/// unformatted cells — so replaying the inverse restores the format the
/// new input would otherwise overwrite (typing "$5,000" over a "10%" cell
/// must undo back to a percent rendering, not "$0").
///
/// A formula pre-image also carries the COMMITTED cached value (`sheet_id`
/// resolves it in the projected mirror): for a formula IronCalc cannot
/// evaluate, the engine's own value is a private failure marker, not the
/// cache. Formula wins on apply, so the value is inert for the engine —
/// it exists so the restore's diff can keep the committed cache when the
/// engine still cannot evaluate the restored text (see
/// [preserve_op_cached_cell]).
fn pre_image_edit(
    session: &ModelSession,
    sheet_id: &str,
    engine_index: u32,
    cell_ref: &str,
) -> DomainResult<SpreadsheetCellEdit> {
    let (col, row) =
        parse_cell_ref(cell_ref).ok_or_else(|| format!("Invalid A1 cell reference: {cell_ref}"))?;
    let cell_ref = format!("{}{row}", column_label_one_based(col));
    let number_format = Some(SpreadsheetNumberFormat::from_engine(
        session
            .engine
            .cell_number_format(engine_index, row as i32, col as i32)?,
    ));
    if let Some(formula) = session
        .engine
        .cell_formula(engine_index, row as i32, col as i32)?
    {
        let (value, cached_value_type) = committed_cache(session, sheet_id, row as i32, col as i32);
        return Ok(SpreadsheetCellEdit {
            cached_value_type,
            cell_ref,
            value,
            formula: Some(formula),
            number_format,
        });
    }
    let value = match session
        .engine
        .cell_value(engine_index, row as i32, col as i32)?
    {
        CellScalar::Empty => None,
        CellScalar::Number(number) => Number::from_f64(number).map(Value::Number),
        CellScalar::Bool(boolean) => Some(Value::Bool(boolean)),
        CellScalar::Text(text) => Some(Value::String(format!("'{text}"))),
        CellScalar::Error(error) => Some(Value::String(error)),
    };
    Ok(SpreadsheetCellEdit {
        cached_value_type: None,
        cell_ref,
        value,
        formula: None,
        number_format,
    })
}

/// The committed formula cache and its kind. Missing mirrors make no cache
/// claim; retained errors and same-spelling text remain distinct on undo.
fn committed_cache(
    session: &ModelSession,
    sheet_id: &str,
    row: i32,
    col: i32,
) -> (Option<Value>, Option<String>) {
    session
        .projected
        .get(sheet_id)
        .and_then(|cells| cells.get(&(row, col)))
        .map(|cell| (cell.value_json.clone(), cell.value_type.clone()))
        .unwrap_or_default()
}

/// One `SetCells` restoring every occupied cell of `sheet_name` matching the
/// band predicate, captured at pre-operation coordinates.
fn band_restore(
    session: &ModelSession,
    sheet_name: &str,
    in_band: impl Fn(i32, i32) -> bool,
) -> DomainResult<Vec<SpreadsheetModelOperation>> {
    let position = canonical_position(session, sheet_name)?;
    let sheet_id = session.sheets[position].id.clone();
    let index = engine_index(session, &session.sheets[position].name)?;
    let mut cells = Vec::new();
    for (row, col) in session.engine.occupied_cells(index)? {
        if !in_band(row, col) {
            continue;
        }
        let cell_ref = format!("{}{row}", column_label_one_based(col as usize));
        cells.push(pre_image_edit(session, &sheet_id, index, &cell_ref)?);
    }
    if cells.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![SpreadsheetModelOperation::SetCells {
        sheet_name: sheet_name.to_string(),
        cells,
    }])
}

/// `SetColumnWidth` pre-images for every custom-width column of
/// `sheet_name` matching the band predicate, captured at pre-operation
/// coordinates. Destructive operations drop the band's widths; replaying
/// these after the inverse insert (or sheet re-add) restores them.
fn width_pre_images(
    session: &ModelSession,
    sheet_name: &str,
    in_band: impl Fn(i32) -> bool,
) -> DomainResult<Vec<SpreadsheetModelOperation>> {
    let index = engine_index(session, sheet_name)?;
    let mut operations = Vec::new();
    for (col, width) in session.engine.column_widths(index)? {
        if col < 1 || !in_band(col) {
            continue;
        }
        operations.push(SpreadsheetModelOperation::SetColumnWidth {
            sheet_name: sheet_name.to_string(),
            col: col as u32,
            width,
        });
    }
    Ok(operations)
}

/// `SetRowHeight` pre-images for every custom-height row of `sheet_name`
/// matching the band predicate, captured at pre-operation coordinates —
/// the row axis of `width_pre_images`.
fn height_pre_images(
    session: &ModelSession,
    sheet_name: &str,
    in_band: impl Fn(i32) -> bool,
) -> DomainResult<Vec<SpreadsheetModelOperation>> {
    let index = engine_index(session, sheet_name)?;
    let mut operations = Vec::new();
    for (row, height) in session.engine.row_heights(index)? {
        if row < 1 || !in_band(row) {
            continue;
        }
        operations.push(SpreadsheetModelOperation::SetRowHeight {
            sheet_name: sheet_name.to_string(),
            row: row as u32,
            height,
        });
    }
    Ok(operations)
}

/// Formula pre-images across all sheets (except `skip_sheet`). Structural
/// deletes can damage references anywhere (cross-sheet included) into
/// `#REF!`; restoring the recorded formula text after the inverse insert
/// repairs them exactly.
fn formula_pre_images(
    session: &ModelSession,
    skip_sheet: Option<&str>,
) -> DomainResult<Vec<SpreadsheetModelOperation>> {
    let mut operations = Vec::new();
    for sheet in &session.sheets {
        if skip_sheet == Some(sheet.name.as_str()) {
            continue;
        }
        let index = engine_index(session, &sheet.name)?;
        let mut cells = Vec::new();
        for (row, col) in session.engine.occupied_cells(index)? {
            if let Some(formula) = session.engine.cell_formula(index, row, col)? {
                let (value, cached_value_type) = committed_cache(session, &sheet.id, row, col);
                cells.push(SpreadsheetCellEdit {
                    cached_value_type,
                    cell_ref: format!("{}{row}", column_label_one_based(col as usize)),
                    // Committed cache ride-along, as in [pre_image_edit]:
                    // a dependent poisoned by an unparseable formula keeps
                    // its committed value through the restore's diff.
                    value,
                    formula: Some(formula),
                    // Structural #REF! damage never touches formats; leave
                    // whatever the cell holds alone on restore.
                    number_format: None,
                });
            }
        }
        if !cells.is_empty() {
            operations.push(SpreadsheetModelOperation::SetCells {
                sheet_name: sheet.name.clone(),
                cells,
            });
        }
    }
    Ok(operations)
}

/// `AddComment` pre-images for every comment matching the band predicate
/// (row, col), captured from the last committed projection. Destructive
/// structural operations delete matching comments in the projection write;
/// these operations restore them on undo. Note: captured against pre-BATCH
/// comment state — exact only for the batch's first destructive operation
/// per sheet, which covers every batch the UI and agent tools emit today.
fn comment_pre_images(
    session: &ModelSession,
    conn: &DuckConnection,
    model_id: &str,
    sheet: &str,
    in_band: impl Fn(usize, usize) -> bool,
) -> DomainResult<Vec<SpreadsheetModelOperation>> {
    let position = canonical_position(session, sheet)?;
    let sheet_name = session.sheets[position].name.clone();
    let sheet_id = session.sheets[position].id.as_str();
    let mut operations = Vec::new();
    for (cell_ref, author, body) in comments_for_sheet(conn, model_id, sheet_id)? {
        let Some((col, row)) = parse_cell_ref(&cell_ref) else {
            continue;
        };
        if !in_band(row, col) {
            continue;
        }
        operations.push(SpreadsheetModelOperation::AddComment {
            sheet: sheet_name.clone(),
            cell: cell_ref,
            body,
            author: Some(author),
        });
    }
    Ok(operations)
}

/// `SetCellStyles` pre-images for every styled cell matching the band
/// predicate (row, col), captured from the last committed projection.
/// Destructive structural operations drop the band's styles in the
/// projection write; these operations restore them on undo — the style
/// analogue of `comment_pre_images`, with the same pre-batch capture
/// caveat. Entries carry every aspect explicitly so replay reproduces the
/// exact prior rows.
fn style_pre_images(
    session: &ModelSession,
    conn: &DuckConnection,
    model_id: &str,
    sheet: &str,
    in_band: impl Fn(usize, usize) -> bool,
) -> DomainResult<Vec<SpreadsheetModelOperation>> {
    let position = canonical_position(session, sheet)?;
    let sheet_name = session.sheets[position].name.clone();
    let sheet_id = session.sheets[position].id.as_str();
    let mut entries = Vec::new();
    for (cell_ref, style) in cell_styles_for_sheet(conn, model_id, sheet_id)? {
        let Some((col, row)) = parse_cell_ref(&cell_ref) else {
            continue;
        };
        if !in_band(row, col) {
            continue;
        }
        entries.push(SpreadsheetCellStyleEdit {
            cell: cell_ref,
            font_color: Some(style.font_color),
            bold: Some(style.bold),
            italic: Some(style.italic),
            underline: Some(style.underline),
            fill_color: Some(style.fill_color),
            border: Some(
                style
                    .borders
                    .as_ref()
                    .map(SpreadsheetBorderDirective::replacing),
            ),
            align: Some(Some(SpreadsheetAlignDirective {
                h: Some(style.align_h),
                v: Some(style.align_v),
            })),
        });
    }
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![SpreadsheetModelOperation::SetCellStyles {
        sheet_name,
        styles: entries,
    }])
}

/// Source citations attached to a sheet, represented in the public operation
/// vocabulary so cross-document copies preserve cell provenance.
fn source_pre_images(
    session: &ModelSession,
    conn: &DuckConnection,
    model_id: &str,
    sheet: &str,
) -> DomainResult<Vec<SpreadsheetModelOperation>> {
    let position = canonical_position(session, sheet)?;
    let sheet_name = session.sheets[position].name.clone();
    let sheet_id = session.sheets[position].id.as_str();
    let mut statement = conn.prepare(
        "SELECT c.cell_ref, s.title, s.uri, s.source_type, s.anchor_json, s.excerpt
         FROM cells c
         JOIN sources s ON s.model_id = c.model_id AND s.id = c.source_id
         WHERE c.model_id = ?1 AND c.sheet_id = ?2
         ORDER BY c.row_index, c.column_index",
    )?;
    let mut rows = statement.query(duck_params![model_id, sheet_id])?;
    let mut operations = Vec::new();
    while let Some(row) = rows.next()? {
        let anchor_json: String = row.get(4)?;
        operations.push(SpreadsheetModelOperation::AttachSource {
            sheet: sheet_name.clone(),
            cell: row.get(0)?,
            title: row.get(1)?,
            uri: row.get(2)?,
            source_type: row.get(3)?,
            anchor: serde_json::from_str(&anchor_json).ok(),
            excerpt: row.get(5)?,
        });
    }
    Ok(operations)
}

fn formula_sheet_prefix(sheet_name: &str) -> String {
    format!("'{}'!", sheet_name.replace('\'', "''"))
}

fn rewrite_transferred_reference(reference: &mut String, source: &str, target: &str) {
    let quoted_source = formula_sheet_prefix(source);
    let plain_source = format!("{source}!");
    let replacement = formula_sheet_prefix(target);
    *reference = reference
        .replace(&quoted_source, &replacement)
        .replace(&plain_source, &replacement);
}

/// Operations captured from a source projection refer to its original sheet
/// name. Retarget the small operation vocabulary used by a sheet snapshot;
/// formulas and chart ranges receive the same qualified-name rewrite.
fn retarget_restored_sheet(operation: &mut SpreadsheetModelOperation, source: &str, target: &str) {
    match operation {
        SpreadsheetModelOperation::SetCells { sheet_name, cells } => {
            *sheet_name = target.to_string();
            for cell in cells {
                if let Some(formula) = cell.formula.as_mut() {
                    rewrite_transferred_reference(formula, source, target);
                }
            }
        }
        SpreadsheetModelOperation::SetColumnWidth { sheet_name, .. }
        | SpreadsheetModelOperation::SetRowHeight { sheet_name, .. }
        | SpreadsheetModelOperation::SetFreezePanes { sheet_name, .. }
        | SpreadsheetModelOperation::SetCellStyles { sheet_name, .. } => {
            *sheet_name = target.to_string();
        }
        SpreadsheetModelOperation::AddComment { sheet, .. }
        | SpreadsheetModelOperation::AttachSource { sheet, .. } => {
            *sheet = target.to_string();
        }
        SpreadsheetModelOperation::SetSheetTabColor { name, .. } => {
            *name = target.to_string();
        }
        SpreadsheetModelOperation::AddChart {
            sheet_name,
            spec,
            chart_id,
            ..
        } => {
            *sheet_name = target.to_string();
            // Cross-model chart ids are target-owned; mint a fresh id.
            *chart_id = None;
            spec.for_each_reference_mut(|reference| {
                rewrite_transferred_reference(reference, source, target);
            });
        }
        _ => {}
    }
}

/// Pre-append validation of one border directive: exactly one form (the
/// `{edges, style, color?}` edge set or the per-edge replacement), known
/// vocabulary, valid colors. Teaching-quality errors — the message names
/// the accepted values, because once appended a bad directive replays
/// forever.
fn validate_border_directive(directive: &SpreadsheetBorderDirective) -> DomainResult<()> {
    let uses_edges_form =
        directive.edges.is_some() || directive.style.is_some() || directive.color.is_some();
    if uses_edges_form && directive.uses_per_edge_form() {
        return Err(
            "Border directive cannot mix \"edges\" with per-edge entries (top/right/bottom/left)."
                .into(),
        );
    }
    let known_style = |style: &str| -> DomainResult<()> {
        if SPREADSHEET_BORDER_STYLES.contains(&style) {
            Ok(())
        } else {
            Err(format!(
                "Invalid border style '{style}': expected \"thin\", \"medium\", \"thick\", or \"double\"."
            )
            .into())
        }
    };
    if directive.uses_per_edge_form() {
        for edge in [
            &directive.top,
            &directive.right,
            &directive.bottom,
            &directive.left,
        ]
        .into_iter()
        .flatten()
        {
            known_style(&edge.style)?;
            normalize_hex_color(&edge.color)
                .ok_or_else(|| format!("Invalid color '{}': expected \"#RRGGBB\".", edge.color))?;
        }
        return Ok(());
    }
    let Some(edges) = directive.edges.as_deref() else {
        return Err(
            "Border directive needs \"edges\" (e.g. {\"edges\":\"outline\",\"style\":\"thin\"}), \
             or null to clear all borders."
                .into(),
        );
    };
    if !SPREADSHEET_BORDER_EDGES.contains(&edges) {
        return Err(format!(
            "Invalid border edges '{edges}': expected \"all\", \"outline\", \"top\", \"bottom\", \
             \"left\", \"right\", or \"none\"."
        )
        .into());
    }
    match directive.style.as_deref() {
        Some(style) => known_style(style)?,
        None if edges != "none" => {
            return Err(format!(
                "Border directive with edges \"{edges}\" needs a \"style\": \"thin\", \"medium\", \
                 \"thick\", or \"double\"."
            )
            .into());
        }
        None => {}
    }
    if let Some(color) = directive.color.as_deref() {
        normalize_hex_color(color)
            .ok_or_else(|| format!("Invalid color '{color}': expected \"#RRGGBB\"."))?;
    }
    Ok(())
}

/// Pre-append validation of one alignment directive: known axis values
/// (null clears an axis and always validates).
fn validate_align_directive(directive: &SpreadsheetAlignDirective) -> DomainResult<()> {
    if let Some(Some(h)) = &directive.h {
        if !SPREADSHEET_ALIGN_H.contains(&h.as_str()) {
            return Err(format!(
                "Invalid horizontal alignment '{h}': expected \"left\", \"center\", or \"right\" \
                 (or null to clear)."
            )
            .into());
        }
    }
    if let Some(Some(v)) = &directive.v {
        if !SPREADSHEET_ALIGN_V.contains(&v.as_str()) {
            return Err(format!(
                "Invalid vertical alignment '{v}': expected \"top\", \"middle\", or \"bottom\" \
                 (or null to clear)."
            )
            .into());
        }
    }
    Ok(())
}

/// Inverse (and pre-append validation) of one chart, style, or source
/// operation; empty for the other annotation operations. Pre-images read the
/// projection, which still holds pre-batch state at this point — the same
/// trust the comment pre-images place in it. `batch_annotation_ids` holds
/// chart/assertion ids added or removed EARLIER in the same batch, which the
/// projection cannot see yet.
fn annotation_inverse(
    session: &ModelSession,
    conn: &DuckConnection,
    model_id: &str,
    operation: &SpreadsheetModelOperation,
    materialization: &SpreadsheetModelOperationMaterialization,
    batch_annotation_ids: &HashSet<String>,
) -> DomainResult<Vec<SpreadsheetModelOperation>> {
    match operation {
        SpreadsheetModelOperation::SetSheetTabColor { name, color } => {
            let position = canonical_position(session, name)?;
            if let Some(color) = color {
                normalize_hex_color(color)
                    .ok_or_else(|| format!("Invalid color '{color}': expected \"#RRGGBB\"."))?;
            }
            let previous: Option<String> = conn.query_row(
                "SELECT tab_color FROM sheets WHERE model_id = ?1 AND id = ?2",
                duck_params![model_id, session.sheets[position].id.as_str()],
                |row| row.get(0),
            )?;
            Ok(vec![SpreadsheetModelOperation::SetSheetTabColor {
                name: session.sheets[position].name.clone(),
                color: previous,
            }])
        }
        SpreadsheetModelOperation::SetFreezePanes {
            sheet_name,
            rows,
            columns,
        } => {
            let position = canonical_position(session, sheet_name)?;
            // At least one row and column must stay free to scroll.
            if *rows as usize >= EXCEL_MAX_ROW || *columns as usize >= EXCEL_MAX_COLUMN {
                return Err(format!(
                    "Cannot freeze {rows} rows and {columns} columns: a sheet has \
                     {EXCEL_MAX_ROW} rows and {EXCEL_MAX_COLUMN} columns."
                )
                .into());
            }
            // A sheet added earlier in this batch, as when undo brings back a
            // deleted one, is not projected yet and had no panes before.
            let (rows, columns) = conn
                .query_row(
                    "SELECT CAST(frozen_rows AS UINTEGER), CAST(frozen_columns AS UINTEGER)
                     FROM sheets WHERE model_id = ?1 AND id = ?2",
                    duck_params![model_id, session.sheets[position].id.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?
                .unwrap_or((0, 0));
            Ok(vec![SpreadsheetModelOperation::SetFreezePanes {
                sheet_name: session.sheets[position].name.clone(),
                rows,
                columns,
            }])
        }
        SpreadsheetModelOperation::AttachSource { sheet, cell, .. } => {
            let position = canonical_position(session, sheet)?;
            let (col, row) =
                parse_cell_ref(cell).ok_or_else(|| format!("Invalid A1 cell reference: {cell}"))?;
            let normalized_cell = format!("{}{row}", column_label_one_based(col));
            let mut source_stmt = conn.prepare(
                "SELECT source_id FROM cells
                 WHERE model_id = ?1 AND sheet_id = ?2 AND cell_ref = ?3",
            )?;
            let mut source_rows = source_stmt.query(duck_params![
                model_id,
                session.sheets[position].id.as_str(),
                normalized_cell.as_str()
            ])?;
            let previous_source_id = match source_rows.next()? {
                Some(row) => row.get::<_, Option<String>>(0)?,
                None => None,
            };
            let source_id = materialization
                .source_id
                .clone()
                .ok_or("Source id was not materialized for attach_source.")?;
            Ok(vec![SpreadsheetModelOperation::DetachSource {
                sheet: sheet.clone(),
                cell: normalized_cell,
                source_id,
                previous_source_id,
            }])
        }
        SpreadsheetModelOperation::RemoveSource { sheet, cell } => {
            let position = canonical_position(session, sheet)?;
            let (col, row) =
                parse_cell_ref(cell).ok_or_else(|| format!("Invalid A1 cell reference: {cell}"))?;
            let normalized_cell = format!("{}{row}", column_label_one_based(col));
            let mut statement = conn.prepare(
                "SELECT s.title, s.uri, s.source_type, s.anchor_json, s.excerpt
                 FROM cells c
                 JOIN sources s ON s.model_id = c.model_id AND s.id = c.source_id
                 WHERE c.model_id = ?1 AND c.sheet_id = ?2 AND c.cell_ref = ?3",
            )?;
            let mut rows = statement.query(duck_params![
                model_id,
                session.sheets[position].id.as_str(),
                normalized_cell.as_str()
            ])?;
            let row = rows
                .next()?
                .ok_or_else(|| format!("No source is attached to {sheet}!{normalized_cell}."))?;
            let anchor_json: String = row.get(3)?;
            Ok(vec![SpreadsheetModelOperation::AttachSource {
                sheet: sheet.clone(),
                cell: normalized_cell,
                title: row.get(0)?,
                uri: row.get(1)?,
                source_type: row.get(2)?,
                anchor: serde_json::from_str(&anchor_json).ok(),
                excerpt: row.get(4)?,
            }])
        }
        SpreadsheetModelOperation::DetachSource { sheet, cell, .. } => {
            canonical_position(session, sheet)?;
            parse_cell_ref(cell).ok_or_else(|| format!("Invalid A1 cell reference: {cell}"))?;
            Ok(Vec::new())
        }
        SpreadsheetModelOperation::SetCellStyles { sheet_name, styles } => {
            // Validate against the SESSION sheet list (the sheet may have
            // been added earlier in this batch; DuckDB lags until the
            // projection write).
            let position = canonical_position(session, sheet_name)?;
            let resolved_name = session.sheets[position].name.clone();
            let sheet_id = session.sheets[position].id.clone();
            if styles.is_empty() {
                return Err("set_cell_styles requires at least one styles entry.".into());
            }
            // A bad ref, color, border, or alignment must fail HERE: once
            // appended the op replays forever.
            for edit in styles {
                parse_cell_ref(&edit.cell)
                    .ok_or_else(|| format!("Invalid A1 cell reference: {}", edit.cell))?;
                for color in [&edit.font_color, &edit.fill_color]
                    .into_iter()
                    .flatten()
                    .flatten()
                {
                    normalize_hex_color(color)
                        .ok_or_else(|| format!("Invalid color '{color}': expected \"#RRGGBB\"."))?;
                }
                if let Some(Some(directive)) = &edit.border {
                    validate_border_directive(directive)?;
                }
                if let Some(Some(directive)) = &edit.align {
                    validate_align_directive(directive)?;
                }
            }
            // One full pre-image entry (every aspect present) per touched
            // cell, so replaying the inverse restores the exact prior
            // style — including "no style at all". Captured against
            // pre-batch state, like comment pre-images.
            let target_refs = styles
                .iter()
                .filter_map(|edit| {
                    parse_cell_ref(&edit.cell).map(|(col, row)| {
                        (
                            sheet_id.clone(),
                            format!("{}{row}", column_label_one_based(col)),
                        )
                    })
                })
                .collect::<Vec<_>>();
            let current = styles_for_refs(conn, model_id, session, &target_refs)?
                .into_iter()
                .map(|((_, cell_ref), style)| (cell_ref, style))
                .collect::<HashMap<_, _>>();
            let mut seen: HashSet<String> = HashSet::new();
            let mut inverse_entries = Vec::new();
            for edit in styles {
                let (col, row) = parse_cell_ref(&edit.cell).expect("validated above");
                let cell = format!("{}{row}", column_label_one_based(col));
                if !seen.insert(cell.clone()) {
                    continue;
                }
                let prior = current.get(&cell);
                inverse_entries.push(SpreadsheetCellStyleEdit {
                    font_color: Some(prior.and_then(|style| style.font_color.clone())),
                    bold: Some(prior.and_then(|style| style.bold)),
                    italic: Some(prior.and_then(|style| style.italic)),
                    underline: Some(prior.and_then(|style| style.underline)),
                    fill_color: Some(prior.and_then(|style| style.fill_color.clone())),
                    // The per-edge REPLACE form restores the exact prior
                    // edge set (a partial-edge merge undoes precisely);
                    // no prior borders inverts to an explicit clear.
                    border: Some(
                        prior
                            .and_then(|style| style.borders.as_ref())
                            .map(SpreadsheetBorderDirective::replacing),
                    ),
                    align: Some(Some(SpreadsheetAlignDirective {
                        h: Some(prior.and_then(|style| style.align_h.clone())),
                        v: Some(prior.and_then(|style| style.align_v.clone())),
                    })),
                    cell,
                });
            }
            Ok(vec![SpreadsheetModelOperation::SetCellStyles {
                sheet_name: resolved_name,
                styles: inverse_entries,
            }])
        }
        SpreadsheetModelOperation::AddChart {
            sheet_name,
            anchor_cell,
            width,
            height,
            spec,
            ..
        } => {
            // Validate against the SESSION sheet list (the sheet may have
            // been added earlier in this batch; DuckDB lags until the
            // projection write).
            canonical_position(session, sheet_name)?;
            parse_cell_ref(anchor_cell)
                .ok_or_else(|| format!("Invalid A1 anchor cell: {anchor_cell}"))?;
            // A spec neither exporter can map must fail HERE: once appended
            // it replays forever and every export would permanently fall
            // back to the lossy rebuild. Same mapping both exporters run;
            // cheap (no I/O).
            super::xlsx_chart::validate_exportable_spec(
                spec,
                width.unwrap_or(CHART_DEFAULT_WIDTH_PX),
                height.unwrap_or(CHART_DEFAULT_HEIGHT_PX),
            )
            .map_err(|error| format!("Chart spec cannot be exported to XLSX: {error}"))?;
            let chart_id = materialization
                .chart_id
                .clone()
                .ok_or("Chart id was not materialized for add_chart.")?;
            if chart_row(conn, model_id, &chart_id)?.is_some()
                || batch_annotation_ids.contains(&chart_id)
            {
                return Err(format!("Chart id already exists: {chart_id}").into());
            }
            Ok(vec![SpreadsheetModelOperation::DeleteChart { chart_id }])
        }
        SpreadsheetModelOperation::UpdateChart {
            chart_id,
            sheet_name,
            anchor_cell,
            width,
            height,
            spec,
        } => {
            if let Some(sheet) = sheet_name {
                canonical_position(session, sheet)?;
            }
            if let Some(anchor) = anchor_cell {
                parse_cell_ref(anchor)
                    .ok_or_else(|| format!("Invalid A1 anchor cell: {anchor}"))?;
            }
            let row = chart_row(conn, model_id, chart_id)?
                .ok_or_else(|| format!("Chart not found: {chart_id}"))?;
            if let Some(spec) = spec {
                // Same pre-append exportability gate as AddChart.
                super::xlsx_chart::validate_exportable_spec(
                    spec,
                    width.unwrap_or(row.state.width_px),
                    height.unwrap_or(row.state.height_px),
                )
                .map_err(|error| format!("Chart spec cannot be exported to XLSX: {error}"))?;
            }
            Ok(vec![SpreadsheetModelOperation::UpdateChart {
                chart_id: chart_id.clone(),
                sheet_name: Some(row.state.sheet_name),
                anchor_cell: Some(row.state.anchor_cell),
                width: Some(row.state.width_px),
                height: Some(row.state.height_px),
                spec: Some(row.state.spec),
            }])
        }
        SpreadsheetModelOperation::DeleteChart { chart_id } => {
            // The projection lags this batch, so a duplicate delete of the
            // same id would pass the existence check twice and record an
            // inverse ([add X, add X]) that undo can never replay — gate on
            // ids this batch already touched, before the append.
            if batch_annotation_ids.contains(chart_id) {
                return Err(format!(
                    "Chart {chart_id} was already added or removed earlier in this batch."
                )
                .into());
            }
            let row = chart_row(conn, model_id, chart_id)?
                .ok_or_else(|| format!("Chart not found: {chart_id}"))?;
            Ok(vec![SpreadsheetModelOperation::AddChart {
                sheet_name: row.state.sheet_name,
                anchor_cell: row.state.anchor_cell,
                width: Some(row.state.width_px),
                height: Some(row.state.height_px),
                spec: row.state.spec,
                chart_id: Some(chart_id.clone()),
            }])
        }
        SpreadsheetModelOperation::AddAssertion {
            label,
            formula,
            tolerance,
            sheet_name,
            severity,
            ..
        } => {
            // A durable, re-evaluated invariant must be deterministic and
            // boundable, and a bad assertion must fail HERE, before the
            // ledger append: once appended the op replays forever.
            if label.trim().is_empty() {
                return Err("add_assertion requires a non-empty 'label'.".into());
            }
            if formula.trim().is_empty() || formula.trim() == "=" {
                return Err("add_assertion requires a non-empty 'formula'.".into());
            }
            if let Some(tolerance) = tolerance {
                if !tolerance.is_finite() || *tolerance < 0.0 {
                    return Err(
                        "add_assertion 'tolerance' must be a non-negative finite number.".into(),
                    );
                }
            }
            if let Some(severity) = severity {
                let severity = severity.to_ascii_lowercase();
                if severity != "error" && severity != "warning" {
                    return Err(format!(
                        "add_assertion 'severity' must be \"error\" or \"warning\", got \
                         \"{severity}\"."
                    )
                    .into());
                }
            }
            let anchor_name = match sheet_name {
                // Validate against the SESSION sheet list (the sheet may
                // have been added earlier in this batch).
                Some(name) => {
                    let position = canonical_position(session, name)?;
                    session.sheets[position].name.clone()
                }
                None => session
                    .sheets
                    .first()
                    .map(|sheet| sheet.name.clone())
                    .ok_or("Model has no sheets.")?,
            };
            let normalized = normalize_formula_input(formula);
            if crate::calc::formula_may_depend_globally(&normalized) {
                return Err(format!(
                    "Assertion formula '{formula}' uses a dynamic or volatile function \
                     (INDIRECT, OFFSET, RAND, RANDBETWEEN, NOW, TODAY). A durable assertion is \
                     re-evaluated after every batch and must be deterministic — reference the \
                     cells directly instead."
                )
                .into());
            }
            let index =
                formula_precedents_for_cell(&normalized, &anchor_name, 1, 1, &session.sheets);
            if index.blocks_projection_edits() {
                return Err(format!(
                    "Assertion formula '{formula}' could not be statically analyzed (defined \
                     names, structured references, or sheet names that do not exist are not \
                     supported in assertions). Use direct sheet-qualified cell references."
                )
                .into());
            }
            // The engine evaluates assertions in a reserved scratch cell
            // (XFD1048576); a formula reading it would observe itself.
            if index.precedents.iter().any(|rect| {
                rect.first_row <= 1_048_576
                    && rect.last_row >= 1_048_576
                    && rect.first_col <= 16_384
                    && rect.last_col >= 16_384
            }) {
                return Err(format!(
                    "Assertion formula '{formula}' references XFD1048576, which is reserved as \
                     the assertion scratch cell."
                )
                .into());
            }
            let assertion_id = materialization
                .assertion_id
                .clone()
                .ok_or("Assertion id was not materialized for add_assertion.")?;
            if crate::storage::spreadsheet_model::assertion_row(conn, model_id, &assertion_id)?
                .is_some()
                || batch_annotation_ids.contains(&assertion_id)
            {
                return Err(format!("Assertion id already exists: {assertion_id}").into());
            }
            Ok(vec![SpreadsheetModelOperation::RemoveAssertion {
                assertion_id,
            }])
        }
        SpreadsheetModelOperation::RemoveAssertion { assertion_id } => {
            // The projection lags this batch, so a duplicate remove of the
            // same id would pass the existence check twice and record an
            // inverse ([add X, add X]) that can never re-apply — gate on
            // ids this batch already touched, before the append.
            if batch_annotation_ids.contains(assertion_id) {
                return Err(format!(
                    "Assertion {assertion_id} was already added or removed earlier in this batch."
                )
                .into());
            }
            let row =
                crate::storage::spreadsheet_model::assertion_row(conn, model_id, assertion_id)?
                    .ok_or_else(|| format!("Assertion not found: {assertion_id}"))?;
            // Pre-image inverse carrying the SAME id, so undo/redo restores
            // it exactly (the AddChart idiom).
            let sheet_name = row.sheet_id.as_deref().and_then(|sheet_id| {
                session
                    .sheets
                    .iter()
                    .find(|sheet| sheet.id == sheet_id)
                    .map(|sheet| sheet.name.clone())
            });
            Ok(vec![SpreadsheetModelOperation::AddAssertion {
                label: row.label,
                formula: row.formula,
                tolerance: row.tolerance,
                sheet_name,
                severity: Some(row.severity),
                assertion_id: Some(assertion_id.clone()),
            }])
        }
        // Exhaustive on purpose: a `_` arm here gave any NEW operation an
        // empty inverse, so undo became a silent no-op that reported
        // success. Adding a variant must fail to compile until someone
        // decides what undoing it means.
        // Engine operations. Their inverses come from `build_inverse`, which owns
        // the cell/sheet pre-images.
        SpreadsheetModelOperation::SetCell { .. }
        | SpreadsheetModelOperation::SetCells { .. }
        | SpreadsheetModelOperation::FillDown { .. }
        | SpreadsheetModelOperation::InsertRows { .. }
        | SpreadsheetModelOperation::DeleteRows { .. }
        | SpreadsheetModelOperation::InsertCols { .. }
        | SpreadsheetModelOperation::DeleteCols { .. }
        | SpreadsheetModelOperation::SetColumnWidth { .. }
        | SpreadsheetModelOperation::SetRowHeight { .. }
        | SpreadsheetModelOperation::AddSheet { .. }
        | SpreadsheetModelOperation::RenameSheet { .. }
        | SpreadsheetModelOperation::DeleteSheet { .. }
        | SpreadsheetModelOperation::MoveSheet { .. }
        | SpreadsheetModelOperation::CopySheet { .. }
        | SpreadsheetModelOperation::AddComment { .. }
        | SpreadsheetModelOperation::AddAssumption { .. } => Ok(Vec::new()),
    }
}

/// `UpdateChart` full pre-images for every chart in the model, appended to
/// the inverse of destructive structural edits. The inverse insert
/// re-shifts anchors and ranges, but a clamped anchor or a shrunk range
/// cannot be recovered by shifting alone — these run LAST in the inverse
/// batch and restore the exact pre-delete state (mirrors
/// `formula_pre_images` capturing all formulas).
fn chart_update_pre_images(
    conn: &DuckConnection,
    model_id: &str,
) -> DomainResult<Vec<SpreadsheetModelOperation>> {
    Ok(charts_for_model(conn, model_id)?
        .into_iter()
        .map(|row| SpreadsheetModelOperation::UpdateChart {
            chart_id: row.state.id,
            sheet_name: Some(row.state.sheet_name),
            anchor_cell: Some(row.state.anchor_cell),
            width: Some(row.state.width_px),
            height: Some(row.state.height_px),
            spec: Some(row.state.spec),
        })
        .collect())
}

/// `AddChart` pre-images for every chart anchored on `sheet_id`: the
/// projection write drops a deleted sheet's charts with it, and these
/// restore them (with their original ids) after the inverse re-adds the
/// sheet — the chart analogue of `comment_pre_images` on delete_sheet.
fn chart_add_pre_images(
    conn: &DuckConnection,
    model_id: &str,
    sheet_id: &str,
) -> DomainResult<Vec<SpreadsheetModelOperation>> {
    Ok(charts_for_model(conn, model_id)?
        .into_iter()
        .filter(|row| row.sheet_id == sheet_id)
        .map(|row| SpreadsheetModelOperation::AddChart {
            sheet_name: row.state.sheet_name,
            anchor_cell: row.state.anchor_cell,
            width: Some(row.state.width_px),
            height: Some(row.state.height_px),
            spec: row.state.spec,
            chart_id: Some(row.state.id),
        })
        .collect())
}

// ── Diff against the DuckDB mirror ────────────────────────────────

type ProjectedSheets = HashMap<String, HashMap<(i32, i32), ProjectedCell>>;
type ProjectedWidths = HashMap<String, HashMap<i32, f64>>;
type ProjectedHeights = HashMap<String, HashMap<i32, f64>>;

/// Committed-truth guard for diff read-backs over formula cells the current
/// batch did not directly edit. The engine's state is only truth where it
/// faithfully computed something: an engine-private failure display keeps
/// the committed cell wholesale (the import's cached value beats a marker
/// Excel cannot even hold), and a surviving formula keeps its committed
/// text and number format — IronCalc's printer normalizes syntax it did
/// parse (`(-1)` becomes `-1`) and its input path infers number formats,
/// and persisting either would overwrite file truth the ledger never
/// touched. An untyped cache that already shows the engine's own marker
/// came from an engine, not a package, so it takes the engine's kind.
fn preserve_committed_cell(committed: &ProjectedCell, engine: ProjectedCell) -> ProjectedCell {
    if committed.formula.is_none() || engine.formula.is_none() {
        return engine;
    }
    if engine.value_type.as_deref() == Some("e") && is_engine_private_failure(&engine.display) {
        if committed.value_type.is_none() && committed.display == engine.display {
            return ProjectedCell {
                value_type: engine.value_type,
                ..committed.clone()
            };
        }
        return formatted_kept_cache(committed.clone());
    }
    ProjectedCell {
        display: engine.display,
        value_json: engine.value_json,
        value_type: engine.value_type,
        formula: committed.formula.clone(),
        number_format: committed.number_format.clone(),
    }
}

/// Structural read-back owns changed formula text and calculated values,
/// but only a direct write owns a new authored number format. Preserve
/// the shifted pre-image's format (including General) rather than promote
/// IronCalc's inferred format. Direct writes are handled before this guard.
/// Engine-private failures still keep the committed cache under the
/// engine's rewritten formula text.
fn preserve_shifted_committed_cell(
    committed: &ProjectedCell,
    engine: ProjectedCell,
) -> ProjectedCell {
    if committed.formula.is_none() || engine.formula.is_none() {
        return engine;
    }
    if engine.value_type.as_deref() == Some("e") && is_engine_private_failure(&engine.display) {
        return formatted_kept_cache(ProjectedCell {
            display: committed.display.clone(),
            value_json: committed.value_json.clone(),
            value_type: committed.value_type.clone(),
            formula: engine.formula,
            number_format: committed.number_format.clone(),
        });
    }
    formatted_kept_cache(ProjectedCell {
        number_format: committed.number_format.clone(),
        ..engine
    })
}

/// Direct-write counterpart of [preserve_shifted_committed_cell]: the one
/// direct write whose engine read-back is NOT truth. A directly-written
/// cell normally takes engine state wholesale — but when the op supplied a
/// formula WITH a cached value (an inverse pre-image restoring a destroyed
/// or overwritten cell, or any op declaring a cache the way an imported
/// package does), the engine's read-back evaluates to an engine-private
/// failure, and the formula text survived the engine byte-identical (no
/// AST, so no rewrite), the op's cache is the only faithful statement of
/// the cell's value. Recording the marker instead would send surgery's
/// export down the literal-shared-string path even though the ledger
/// round-tripped the formula exactly. A user-typed new formula carries no
/// cached value, so its failure still surfaces; a rewritten (parseable)
/// formula no longer matches the op text, so engine truth still wins.
fn preserve_op_cached_cell(
    write: &error_triage::DirectWritePayload,
    engine: ProjectedCell,
) -> ProjectedCell {
    let (Some(value), Some(formula)) = (&write.value, &write.formula) else {
        return engine;
    };
    if engine.value_type.as_deref() != Some("e")
        || !is_engine_private_failure(&engine.display)
        || engine.formula.as_deref() != Some(formula.as_str())
    {
        return engine;
    }
    formatted_kept_cache(ProjectedCell {
        display: cached_value_display(value),
        value_json: Some(value.clone()),
        value_type: write
            .cached_value_type
            .clone()
            .or_else(|| Some(crate::storage::spreadsheet_grid::value_type_of_json(value).into())),
        formula: engine.formula,
        number_format: engine.number_format,
    })
}

/// A kept numeric cache displayed the way the engine displays a result it
/// calculated. The import stores a formula's saved `<v>` text verbatim
/// ("0.2335751812980944" under `0.0%`, "-3.7580113514795288E-2"), and the
/// engine formats only what it calculates, so a cell it cannot calculate
/// kept that text, while `display_value` is formatted text: the agent read
/// the raw number where the user saw 23.4%.
fn formatted_kept_cache(cell: ProjectedCell) -> ProjectedCell {
    let Some(number) = cell
        .value_json
        .as_ref()
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
    else {
        return cell;
    };
    match format_number_with_code(number, cell.number_format.as_deref().unwrap_or("General")) {
        Some(display) => ProjectedCell { display, ..cell },
        None => cell,
    }
}

/// Display text for an op-supplied cached value. Committed caches are
/// integer-normalized (`scalar_to_json`), so numbers print the way the
/// projection's own text does; booleans follow the engine's rendering.
fn cached_value_display(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "TRUE".to_string(),
        Value::Bool(false) => "FALSE".to_string(),
        other => other.to_string(),
    }
}

/// How the full-diff read-back treats committed state for cells the batch
/// did not directly edit. The engine's read-back is only truth where it
/// faithfully computed something; each variant names the committed
/// pre-image it protects and where that pre-image now lives.
#[derive(Clone, Copy)]
enum DiffPreservation<'a> {
    /// Hydration reconcile: no ledger batch touched any cell, so every
    /// address is its own pre-image. Engine-private failures and
    /// re-printed formulas keep their committed state (see
    /// [preserve_committed_cell]), and cells the engine cannot represent
    /// at all (empty-string text cells never hydrate) are retained instead
    /// of removed — with nothing edited, a missing engine cell is a
    /// representation gap, never a deletion.
    ImportTruth,
    /// Structural batch: cells moved, so a committed pre-image lives at
    /// the address the batch's shift map folds BACK to (see
    /// [preserve_shifted_committed_cell]); directly-written cells take
    /// engine truth, except an op-restored committed cache the engine
    /// cannot evaluate (see [preserve_op_cached_cell]). Cells a structural
    /// delete destroyed stay removed — here a missing engine cell IS a
    /// deletion — but committed cells the engine cannot represent at all
    /// (empty-string text and format-only cells never hydrate, so no
    /// read-back address holds them) are folded FORWARD through the shift
    /// map and retained at their post-batch addresses instead of dying
    /// with the batch.
    Structural(&'a error_triage::BatchShiftMap),
}

fn diff_post_state(
    session: &ModelSession,
    preservation: DiffPreservation<'_>,
    context: &SpreadsheetOperationContext,
) -> DomainResult<(
    SpreadsheetBatchPostState,
    ProjectedSheets,
    ProjectedWidths,
    ProjectedHeights,
    usize,
)> {
    let mut post = SpreadsheetBatchPostState::default();
    let mut post_projected: ProjectedSheets = HashMap::new();
    let mut post_widths: ProjectedWidths = HashMap::new();
    let mut post_heights: ProjectedHeights = HashMap::new();
    let empty = HashMap::new();
    let empty_widths: HashMap<i32, f64> = HashMap::new();
    let mut engine_cells_read = 0usize;

    for (position, sheet) in session.sheets.iter().enumerate() {
        context.checkpoint()?;
        let index = engine_index(session, &sheet.name)?;
        let previous = session.projected.get(&sheet.id).unwrap_or(&empty);
        let occupied = session.engine.occupied_cells(index)?;
        let mut post_cells: HashMap<(i32, i32), ProjectedCell> =
            HashMap::with_capacity(occupied.len());
        let (mut max_row, mut max_col) = (0i64, 0i64);

        for (cell_index, (row, col)) in occupied.into_iter().enumerate() {
            engine_cells_read += 1;
            if cell_index.is_multiple_of(1_024) {
                context.checkpoint()?;
            }
            let display = session.engine.formatted_value(index, row, col)?;
            let formula = session.engine.cell_formula(index, row, col)?;
            let scalar = session.engine.cell_value(index, row, col)?;
            let number_format = session.engine.cell_number_format(index, row, col)?;
            let value_json = scalar_to_json(&scalar);
            if display.is_empty() && formula.is_none() && value_json.is_none() {
                continue;
            }
            max_row = max_row.max(row as i64);
            max_col = max_col.max(col as i64);
            let mut cell = ProjectedCell {
                display,
                value_json,
                value_type: scalar_value_type(&scalar),
                formula,
                number_format,
            };
            match preservation {
                DiffPreservation::ImportTruth => {
                    if let Some(committed) = previous.get(&(row, col)) {
                        cell = preserve_committed_cell(committed, cell);
                    }
                }
                DiffPreservation::Structural(shifts) => {
                    if let Some(write) = shifts.direct_write(&sheet.id, row, col) {
                        cell = preserve_op_cached_cell(write, cell);
                    } else if let Some(committed) = shifts
                        .pre_address(&sheet.id, row, col)
                        .and_then(|address| previous.get(&address))
                    {
                        cell = preserve_shifted_committed_cell(committed, cell);
                    }
                }
            }
            if previous.get(&(row, col)) != Some(&cell) {
                post.upserts.push(SpreadsheetPostCell {
                    sheet_id: sheet.id.clone(),
                    sheet_name: sheet.name.clone(),
                    cell_ref: format!("{}{row}", column_label_one_based(col as usize)),
                    row: row as i64,
                    column: col as i64,
                    display_value: cell.display.clone(),
                    value_json: cell.value_json.clone(),
                    value_type: cell.value_type.clone(),
                    formula: cell.formula.clone(),
                    number_format: cell.number_format.clone(),
                    calculated_value_json: cell.value_json.clone(),
                });
            }
            post_cells.insert((row, col), cell);
        }

        match preservation {
            DiffPreservation::ImportTruth => {
                for (&(row, col), committed) in previous {
                    if let std::collections::hash_map::Entry::Vacant(slot) =
                        post_cells.entry((row, col))
                    {
                        max_row = max_row.max(row as i64);
                        max_col = max_col.max(col as i64);
                        slot.insert(committed.clone());
                    }
                }
            }
            DiffPreservation::Structural(shifts) => {
                // Committed cells absent from the read-back are either
                // destroyed (no post address — their removal below is the
                // point of the delete) or engine-unrepresentable: those
                // follow the batch's shifts to their post addresses, where
                // the read-back and direct writes still win. Without this a
                // row insert silently dropped every empty-string text cell
                // from the projection and the export.
                //
                // A cell an array formula filled is the exception: the
                // engine wrote it, so its absence means the formula fills
                // it no longer, and keeping it would leave the old result
                // behind as a value that blocks the formula next time.
                let mut retained: Vec<((i32, i32), &ProjectedCell)> = previous
                    .iter()
                    .filter_map(|(&(row, col), committed)| {
                        let (post_row, post_col) = shifts.post_address(&sheet.id, row, col)?;
                        let absent = !post_cells.contains_key(&(post_row, post_col))
                            && shifts.direct_write(&sheet.id, post_row, post_col).is_none();
                        let was_spilled = || {
                            let cell_ref = format!("{}{row}", column_label_one_based(col as usize));
                            session.spilled.contains_key(&(sheet.id.clone(), cell_ref))
                        };
                        (absent && !was_spilled()).then_some(((post_row, post_col), committed))
                    })
                    .collect();
                retained.sort_unstable_by_key(|(key, _)| *key);
                for ((row, col), committed) in retained {
                    max_row = max_row.max(row as i64);
                    max_col = max_col.max(col as i64);
                    if previous.get(&(row, col)) != Some(committed) {
                        post.upserts.push(SpreadsheetPostCell {
                            sheet_id: sheet.id.clone(),
                            sheet_name: sheet.name.clone(),
                            cell_ref: format!("{}{row}", column_label_one_based(col as usize)),
                            row: row as i64,
                            column: col as i64,
                            display_value: committed.display.clone(),
                            value_json: committed.value_json.clone(),
                            value_type: committed.value_type.clone(),
                            formula: committed.formula.clone(),
                            number_format: committed.number_format.clone(),
                            calculated_value_json: committed.value_json.clone(),
                        });
                    }
                    post_cells.insert((row, col), committed.clone());
                }
                let mut removed_keys: Vec<(i32, i32)> = previous
                    .keys()
                    .filter(|key| !post_cells.contains_key(key))
                    .copied()
                    .collect();
                removed_keys.sort_unstable();
                for (row, col) in removed_keys {
                    post.removed.push(SpreadsheetPostCellRef {
                        sheet_id: sheet.id.clone(),
                        cell_ref: format!("{}{row}", column_label_one_based(col as usize)),
                    });
                }
            }
        }

        post.sheets.push(SpreadsheetPostSheet {
            id: sheet.id.clone(),
            name: sheet.name.clone(),
            sheet_index: (position + 1) as i64,
            start_row: sheet.start_row,
            start_column: sheet.start_column,
            row_count: max_row,
            column_count: max_col,
        });
        post_projected.insert(sheet.id.clone(), post_cells);

        // Column-width diff against the widths mirror. Custom widths change
        // through SetColumnWidth AND through structural column edits (the
        // engine shifts its width ranges), so widths are diffed like cells
        // instead of being derived from the batch's operations.
        let previous_widths = session.widths.get(&sheet.id).unwrap_or(&empty_widths);
        let mut sheet_widths: HashMap<i32, f64> = HashMap::new();
        for (col, width) in session.engine.column_widths(index)? {
            if col < 1 {
                continue;
            }
            if previous_widths.get(&col) != Some(&width) {
                post.column_widths.push(SpreadsheetPostColumnWidth {
                    sheet_id: sheet.id.clone(),
                    sheet_name: sheet.name.clone(),
                    col: col as i64,
                    width: Some(width),
                });
            }
            sheet_widths.insert(col, width);
        }
        let mut reverted: Vec<i32> = previous_widths
            .keys()
            .filter(|col| !sheet_widths.contains_key(col))
            .copied()
            .collect();
        reverted.sort_unstable();
        for col in reverted {
            post.column_widths.push(SpreadsheetPostColumnWidth {
                sheet_id: sheet.id.clone(),
                sheet_name: sheet.name.clone(),
                col: col as i64,
                width: None,
            });
        }
        post_widths.insert(sheet.id.clone(), sheet_widths);

        // Row-height diff against the heights mirror, the row axis of the
        // width diff above: custom heights change through SetRowHeight AND
        // through structural row edits (the engine shifts its row entries),
        // so heights are diffed like cells too.
        let previous_heights = session.heights.get(&sheet.id).unwrap_or(&empty_widths);
        let mut sheet_heights: HashMap<i32, f64> = HashMap::new();
        for (row, height) in session.engine.row_heights(index)? {
            if row < 1 {
                continue;
            }
            if previous_heights.get(&row) != Some(&height) {
                post.row_heights.push(SpreadsheetPostRowHeight {
                    sheet_id: sheet.id.clone(),
                    sheet_name: sheet.name.clone(),
                    row: row as i64,
                    height: Some(height),
                });
            }
            sheet_heights.insert(row, height);
        }
        let mut reverted_heights: Vec<i32> = previous_heights
            .keys()
            .filter(|row| !sheet_heights.contains_key(row))
            .copied()
            .collect();
        reverted_heights.sort_unstable();
        for row in reverted_heights {
            post.row_heights.push(SpreadsheetPostRowHeight {
                sheet_id: sheet.id.clone(),
                sheet_name: sheet.name.clone(),
                row: row as i64,
                height: None,
            });
        }
        post_heights.insert(sheet.id.clone(), sheet_heights);
    }
    Ok((
        post,
        post_projected,
        post_widths,
        post_heights,
        engine_cells_read,
    ))
}

fn scalar_value_type(scalar: &CellScalar) -> Option<String> {
    match scalar {
        CellScalar::Empty => None,
        CellScalar::Number(_) => Some("n".into()),
        CellScalar::Bool(_) => Some("b".into()),
        CellScalar::Text(_) => Some("s".into()),
        CellScalar::Error(_) => Some("e".into()),
    }
}

fn scalar_to_json(scalar: &CellScalar) -> Option<Value> {
    match scalar {
        CellScalar::Empty => None,
        // Integral values persist as JSON integers so the projection prints
        // them the way the package's own text does ("2022", never "2022.0")
        // and a recalculation read-back cannot re-type every whole number
        // in the export.
        CellScalar::Number(number) => {
            let integer = *number as i64;
            if integer as f64 == *number {
                Some(Value::Number(Number::from(integer)))
            } else {
                Number::from_f64(*number).map(Value::Number)
            }
        }
        // Empty text reaches here only as a formula's result: the calc
        // adapter reads engine placeholders and quote-forced blanks as
        // `Empty`, so it is a typed value, not a fabricated cell.
        CellScalar::Text(text) => Some(Value::String(text.clone())),
        CellScalar::Bool(boolean) => Some(Value::Bool(*boolean)),
        CellScalar::Error(error) => Some(Value::String(error.clone())),
    }
}

fn outcome_sheets(
    session: &ModelSession,
    post: &SpreadsheetBatchPostState,
) -> Vec<SpreadsheetUpdatedSheet> {
    let name_by_id: HashMap<&str, &str> = session
        .sheets
        .iter()
        .map(|sheet| (sheet.id.as_str(), sheet.name.as_str()))
        .collect();
    let mut cells_by_sheet: HashMap<&str, Vec<SpreadsheetUpdatedCell>> = HashMap::new();
    for cell in &post.upserts {
        cells_by_sheet
            .entry(cell.sheet_id.as_str())
            .or_default()
            .push(SpreadsheetUpdatedCell {
                r: cell.row.max(1) as u32,
                c: cell.column.max(1) as u32,
                v: cell.display_value.clone(),
                f: cell.formula.clone(),
                nf: cell.number_format.clone(),
                t: crate::storage::spreadsheet_grid::retained_value_type(
                    cell.value_type.as_deref(),
                )
                .or_else(|| {
                    cell.value_json
                        .as_ref()
                        .map(crate::storage::spreadsheet_grid::value_type_of_json)
                }),
                st: None,
                raw: cell
                    .value_json
                    .as_ref()
                    .and_then(crate::storage::spreadsheet_grid::raw_input_of_json),
            });
    }
    for removed in &post.removed {
        let Some((col, row)) = parse_cell_ref(&removed.cell_ref) else {
            continue;
        };
        cells_by_sheet
            .entry(removed.sheet_id.as_str())
            .or_default()
            .push(SpreadsheetUpdatedCell {
                r: row as u32,
                c: col as u32,
                v: String::new(),
                f: None,
                nf: None,
                t: None,
                st: None,
                raw: None,
            });
    }
    session
        .sheets
        .iter()
        .filter_map(|sheet| {
            let mut cells = cells_by_sheet.remove(sheet.id.as_str())?;
            cells.sort_by_key(|cell| (cell.r, cell.c));
            Some(SpreadsheetUpdatedSheet {
                sheet_name: name_by_id
                    .get(sheet.id.as_str())
                    .copied()
                    .unwrap_or(sheet.name.as_str())
                    .to_string(),
                cells,
            })
        })
        .collect()
}

/// Current styles for only the cells carried by a small live-update outcome.
/// The range query scans the model's style rows in DuckDB but returns only the
/// edit's window, so a one-cell edit never loads the workbook's styles.
fn outcome_styles(
    conn: &DuckConnection,
    model_id: &str,
    session: &ModelSession,
    sheets: &[SpreadsheetUpdatedSheet],
) -> DomainResult<HashMap<(String, String), SpreadsheetCellStyle>> {
    let id_by_name: HashMap<&str, &str> = session
        .sheets
        .iter()
        .map(|sheet| (sheet.name.as_str(), sheet.id.as_str()))
        .collect();
    let mut styles = HashMap::new();
    for sheet in sheets {
        let Some(sheet_id) = id_by_name.get(sheet.sheet_name.as_str()) else {
            continue;
        };
        let Some(min_row) = sheet.cells.iter().map(|cell| cell.r).min() else {
            continue;
        };
        let max_row = sheet
            .cells
            .iter()
            .map(|cell| cell.r)
            .max()
            .unwrap_or(min_row);
        let min_col = sheet.cells.iter().map(|cell| cell.c).min().unwrap_or(1);
        let max_col = sheet
            .cells
            .iter()
            .map(|cell| cell.c)
            .max()
            .unwrap_or(min_col);
        for (cell_ref, style) in cell_styles_for_range(
            conn,
            model_id,
            sheet_id,
            min_row as i64,
            max_row as i64,
            min_col as i64,
            max_col as i64,
        )? {
            styles.insert(((*sheet_id).to_string(), cell_ref), style);
        }
    }
    Ok(styles)
}

/// Canonical cells explicitly targeted by style operations in this batch.
/// Structural style motion is handled by the complete before/after path.
fn style_targets_for_operations(
    session: &ModelSession,
    operations: &[SpreadsheetModelOperation],
) -> DomainResult<Vec<(String, String)>> {
    let mut targets = Vec::new();
    for operation in operations {
        let SpreadsheetModelOperation::SetCellStyles { sheet_name, styles } = operation else {
            continue;
        };
        let position = canonical_position(session, sheet_name)?;
        let sheet_id = session.sheets[position].id.clone();
        for edit in styles {
            let (col, row) = parse_cell_ref(&edit.cell)
                .ok_or_else(|| format!("Invalid A1 cell reference: {}", edit.cell))?;
            targets.push((
                sheet_id.clone(),
                format!("{}{row}", column_label_one_based(col)),
            ));
        }
    }
    targets.sort();
    targets.dedup();
    Ok(targets)
}

/// Current styles for an exact bounded target set. One range query per sheet
/// uses the existing numeric index; filtering the returned rows back to the
/// requested refs keeps a one-cell toggle independent of workbook style count.
fn styles_for_refs(
    conn: &DuckConnection,
    model_id: &str,
    session: &ModelSession,
    refs: &[(String, String)],
) -> DomainResult<HashMap<(String, String), SpreadsheetCellStyle>> {
    let live_sheet_ids = session
        .sheets
        .iter()
        .map(|sheet| sheet.id.as_str())
        .collect::<HashSet<_>>();
    let mut by_sheet = HashMap::<String, Vec<String>>::new();
    for (sheet_id, cell_ref) in refs {
        if live_sheet_ids.contains(sheet_id.as_str()) {
            by_sheet
                .entry(sheet_id.clone())
                .or_default()
                .push(cell_ref.clone());
        }
    }

    let mut styles = HashMap::new();
    for (sheet_id, cell_refs) in by_sheet {
        let requested = cell_refs.iter().cloned().collect::<HashSet<_>>();
        let positions = cell_refs
            .iter()
            .filter_map(|cell_ref| parse_cell_ref(cell_ref))
            .collect::<Vec<_>>();
        let Some(min_row) = positions.iter().map(|(_, row)| *row).min() else {
            continue;
        };
        let max_row = positions
            .iter()
            .map(|(_, row)| *row)
            .max()
            .unwrap_or(min_row);
        let min_col = positions.iter().map(|(col, _)| *col).min().unwrap_or(1);
        let max_col = positions
            .iter()
            .map(|(col, _)| *col)
            .max()
            .unwrap_or(min_col);
        for (cell_ref, style) in cell_styles_for_range(
            conn,
            model_id,
            &sheet_id,
            min_row as i64,
            max_row as i64,
            min_col as i64,
            max_col as i64,
        )? {
            if requested.contains(&cell_ref) {
                styles.insert((sheet_id.clone(), cell_ref), style);
            }
        }
    }
    Ok(styles)
}

/// Projection content for exact style-only targets. Lightweight annotation
/// sessions deliberately do not mirror every workbook cell, so their live
/// update entries read just these cells from DuckDB instead of forcing engine
/// hydration or emitting empty values.
fn projected_cells_for_refs(
    conn: &DuckConnection,
    model_id: &str,
    session: &ModelSession,
    refs: &[(String, String)],
) -> DomainResult<HashMap<(String, String), ProjectedCell>> {
    let live_sheet_ids = session
        .sheets
        .iter()
        .map(|sheet| sheet.id.as_str())
        .collect::<HashSet<_>>();
    let mut by_sheet = HashMap::<String, Vec<String>>::new();
    for (sheet_id, cell_ref) in refs {
        if live_sheet_ids.contains(sheet_id.as_str()) {
            by_sheet
                .entry(sheet_id.clone())
                .or_default()
                .push(cell_ref.clone());
        }
    }

    let mut cells = HashMap::new();
    for (sheet_id, cell_refs) in by_sheet {
        let requested = cell_refs.iter().cloned().collect::<HashSet<_>>();
        let positions = cell_refs
            .iter()
            .filter_map(|cell_ref| parse_cell_ref(cell_ref))
            .collect::<Vec<_>>();
        let Some(min_row) = positions.iter().map(|(_, row)| *row).min() else {
            continue;
        };
        let max_row = positions
            .iter()
            .map(|(_, row)| *row)
            .max()
            .unwrap_or(min_row);
        let min_col = positions.iter().map(|(col, _)| *col).min().unwrap_or(1);
        let max_col = positions
            .iter()
            .map(|(col, _)| *col)
            .max()
            .unwrap_or(min_col);
        let mut statement = conn.prepare(
            "SELECT cell_ref, COALESCE(display_value, ''), value_json, formula, number_format, value_type
             FROM cells
             WHERE model_id = ?1 AND sheet_id = ?2
               AND row_index BETWEEN ?3 AND ?4
               AND column_index BETWEEN ?5 AND ?6",
        )?;
        let mut rows = statement.query(duck_params![
            model_id,
            sheet_id.as_str(),
            min_row as i64,
            max_row as i64,
            min_col as i64,
            max_col as i64,
        ])?;
        while let Some(row) = rows.next()? {
            let cell_ref: String = row.get(0)?;
            if !requested.contains(&cell_ref) {
                continue;
            }
            let value_json_text: Option<String> = row.get(2)?;
            cells.insert(
                (sheet_id.clone(), cell_ref),
                ProjectedCell {
                    display: row.get(1)?,
                    value_json: value_json_text
                        .as_deref()
                        .map(serde_json::from_str)
                        .transpose()?,
                    formula: row.get(3)?,
                    number_format: row.get(4)?,
                    value_type: row.get(5)?,
                },
            );
        }
    }
    Ok(cells)
}

fn outcome_column_widths(post: &SpreadsheetBatchPostState) -> Vec<SpreadsheetUpdatedColumnWidth> {
    post.column_widths
        .iter()
        .map(|width| SpreadsheetUpdatedColumnWidth {
            sheet_name: width.sheet_name.clone(),
            col: width.col.max(1) as u32,
            width: width.width,
        })
        .collect()
}

fn outcome_row_heights(post: &SpreadsheetBatchPostState) -> Vec<SpreadsheetUpdatedRowHeight> {
    post.row_heights
        .iter()
        .map(|height| SpreadsheetUpdatedRowHeight {
            sheet_name: height.sheet_name.clone(),
            row: height.row.max(1) as u32,
            height: height.height,
        })
        .collect()
}

/// Attach the current style to every outcome cell (entries are full-state:
/// no `st` means no style) and append entries for `style_only` cells —
/// cells whose ONLY change was a style change, which the engine diff cannot
/// see. Their content fields come from the post-batch projection mirror
/// (`session.projected`, already updated by the caller). Skipped entirely
/// on `refetch` batches: the grid refetches its window and `fetch_range`
/// carries the styles.
fn attach_style_states(
    sheets: &mut Vec<SpreadsheetUpdatedSheet>,
    session: &ModelSession,
    styles_after: &HashMap<(String, String), SpreadsheetCellStyle>,
    style_only: &[(String, String)],
    style_only_cells: &HashMap<(String, String), ProjectedCell>,
) {
    let id_by_name: HashMap<&str, &str> = session
        .sheets
        .iter()
        .map(|sheet| (sheet.name.as_str(), sheet.id.as_str()))
        .collect();
    for sheet in sheets.iter_mut() {
        let Some(sheet_id) = id_by_name.get(sheet.sheet_name.as_str()) else {
            continue;
        };
        for cell in &mut sheet.cells {
            let cell_ref = format!("{}{}", column_label_one_based(cell.c as usize), cell.r);
            cell.st = styles_after
                .get(&((*sheet_id).to_string(), cell_ref))
                .map(SpreadsheetCellStyle::to_state);
        }
    }
    for (sheet_id, cell_ref) in style_only {
        // A sheet deleted in this batch no longer exists; its style delta
        // has nothing to render.
        let Some(info) = session.sheets.iter().find(|sheet| &sheet.id == sheet_id) else {
            continue;
        };
        let Some((col, row)) = parse_cell_ref(cell_ref) else {
            continue;
        };
        let projected = style_only_cells
            .get(&(sheet_id.clone(), cell_ref.clone()))
            .or_else(|| {
                session
                    .projected
                    .get(sheet_id)
                    .and_then(|cells| cells.get(&(row as i32, col as i32)))
            });
        let entry = SpreadsheetUpdatedCell {
            r: row as u32,
            c: col as u32,
            v: projected
                .map(|cell| cell.display.clone())
                .unwrap_or_default(),
            f: projected.and_then(|cell| cell.formula.clone()),
            nf: projected.and_then(|cell| cell.number_format.clone()),
            t: projected.and_then(|cell| {
                crate::storage::spreadsheet_grid::retained_value_type(cell.value_type.as_deref())
                    .or_else(|| {
                        cell.value_json
                            .as_ref()
                            .map(crate::storage::spreadsheet_grid::value_type_of_json)
                    })
            }),
            st: styles_after
                .get(&(sheet_id.clone(), cell_ref.clone()))
                .map(SpreadsheetCellStyle::to_state),
            raw: projected.and_then(|cell| {
                cell.value_json
                    .as_ref()
                    .and_then(crate::storage::spreadsheet_grid::raw_input_of_json)
            }),
        };
        let sheet = match sheets
            .iter_mut()
            .position(|sheet| sheet.sheet_name == info.name)
        {
            Some(position) => &mut sheets[position],
            None => {
                sheets.push(SpreadsheetUpdatedSheet {
                    sheet_name: info.name.clone(),
                    cells: Vec::new(),
                });
                sheets.last_mut().expect("just pushed")
            }
        };
        // style_only excludes engine-touched refs, so no duplicate entries.
        sheet.cells.push(entry);
    }
    for sheet in sheets.iter_mut() {
        sheet.cells.sort_by_key(|cell| (cell.r, cell.c));
    }
}

// ── Hydration reconcile ───────────────────────────────────────────

/// The ids of the sheets where a reconcile's upsert changed more than a
/// cell's display text, sorted (see
/// `SpreadsheetReconcileEventPayload::value_changed_sheets`). A cell the
/// projection did not hold counts as changed.
fn value_changed_sheets(session: &ModelSession, post: &SpreadsheetBatchPostState) -> Vec<String> {
    let mut changed: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for cell in &post.upserts {
        if changed.contains(cell.sheet_id.as_str()) {
            continue;
        }
        let same_value = session
            .projected
            .get(&cell.sheet_id)
            .and_then(|cells| cells.get(&(cell.row as i32, cell.column as i32)))
            .is_some_and(|committed| {
                committed.value_json == cell.value_json
                    && committed.value_type == cell.value_type
                    && committed.formula == cell.formula
                    && committed.number_format == cell.number_format
            });
        if !same_value {
            changed.insert(&cell.sheet_id);
        }
    }
    changed.into_iter().map(str::to_string).collect()
}

/// Actor recorded on hydration-reconcile events and outcomes.
const RECONCILE_ACTOR: &str = "system";

/// Reconcile a freshly hydrated session against the projection it loaded
/// from. Imports store the FILE'S cached displays (no engine runs at
/// import), so the first evaluation can diverge from the stored state;
/// without this pass the divergence sat in the mirrors and was silently
/// flushed into the NEXT batch's post-state, mis-attributing the cells and
/// leaving just-opened models stale.
///
/// The correction is derived state, not an operation: it appends a
/// `spreadsheet_model.reconciled` event (post-state only — replay stays
/// deterministic) but never an operations batch, never an undo entry, and
/// never a snapshot row (volatile functions such as TODAY/NOW make every
/// open reconcile; see `append_reconcile_event`).
/// Ordering invariant as in `apply_batch`: event first, projection second.
/// Returns the outcome to stash as `pending_reconcile` so the caller that
/// hydrated can emit CELLS_UPDATED_EVENT before its own batch event.
pub(super) fn reconcile_after_hydration(
    session: &mut ModelSession,
    record: &SpreadsheetModelRecord,
    conn: &DuckConnection,
) -> DomainResult<Option<SpreadsheetApplyOutcome>> {
    let (mut post, post_projected, post_widths, post_heights, engine_cells_read) = diff_post_state(
        session,
        DiffPreservation::ImportTruth,
        &SpreadsheetOperationContext::default(),
    )?;
    let (dependencies, diagnostics) = full_derived_projection(session)?;
    let stored_counts = derived_projection_counts(conn, &record.model_id)?;
    let derived_counts_changed = stored_counts != (dependencies.len(), diagnostics.len());
    post.dependencies = dependencies;
    post.diagnostics = diagnostics;
    post.rebuild_derived_projection = true;
    record_spill_cells(session, &mut post, Some(engine_spill_cells(session)?))?;
    if post.upserts.is_empty()
        && post.spill_cells.is_none()
        && post.removed.is_empty()
        && post.column_widths.is_empty()
        && post.row_heights.is_empty()
        && !derived_counts_changed
    {
        return Ok(None);
    }
    // Hydration recomputed the workbook, so declared invariants may have
    // flipped; the rebuild flag re-evaluates every assertion through the
    // fresh engine and records the state in this reconcile's post-state.
    let assertion_effects =
        assertions::evaluate_for_batch(session, conn, &record.model_id, &post, &[], &[])?;
    post.diagnostics.extend(assertion_effects.diagnostics);
    let changed_cell_count = post.upserts.len() + post.removed.len();
    let mut outcome_sheets = outcome_sheets(session, &post);
    let column_widths = outcome_column_widths(&post);
    let row_heights = outcome_row_heights(&post);

    // Read against the projection this reconcile is about to replace.
    let value_changed_sheets = Some(value_changed_sheets(session, &post));
    let payload = SpreadsheetReconcileEventPayload {
        post,
        value_changed_sheets,
    };
    let now = Utc::now().to_rfc3339();
    let sequence = append_reconcile_event(&record.model_id, &payload)?;
    apply_post_state_in_tx(conn, &record.model_id, &payload.post, &now, sequence)?;

    session.projected = post_projected;
    session.widths = post_widths;
    session.heights = post_heights;
    adopt_spill_cells(session, &payload.post);

    let refetch = changed_cell_count > REFETCH_CELL_LIMIT;
    if !refetch {
        // Styles are not engine state and cannot change here, but the
        // emitted entries are full-state — a reconciled cell that holds a
        // style must carry it or the grid would clear the style.
        let styles = outcome_styles(conn, &record.model_id, session, &outcome_sheets)?;
        attach_style_states(&mut outcome_sheets, session, &styles, &[], &HashMap::new());
    }
    Ok(Some(SpreadsheetApplyOutcome {
        model_id: record.model_id.clone(),
        actor: RECONCILE_ACTOR.to_string(),
        sequence,
        snapshot_id: None,
        changed_cell_count,
        refetch,
        sheets: if refetch { Vec::new() } else { outcome_sheets },
        sheet_names: session
            .sheets
            .iter()
            .map(|sheet| sheet.name.clone())
            .collect(),
        sheet_tab_colors: tab_color_states(conn, &record.model_id)?,
        sheet_freeze_panes: sheet_freeze_panes_in_order(conn, &record.model_id)?,
        column_widths,
        row_heights,
        // Hydration reconcile is derived engine state; charts are not
        // engine state and cannot change here.
        charts: None,
        assertions: assertion_effects.results,
        // Derived state, not an edit batch: the first real batch after
        // hydration triages against the reconciled mirror instead.
        error_triage: None,
        metrics: SpreadsheetApplyMetrics {
            engine_cells_read,
            full_workbook_scan: true,
            ..SpreadsheetApplyMetrics::default()
        },
    }))
}

/// Drain the reconcile outcome stashed by session hydration, if any.
/// Every command that obtained a session emits this BEFORE its own batch
/// event so consumers see the reconciled base state first.
pub fn take_pending_reconcile(model_id: &str) -> Option<SpreadsheetApplyOutcome> {
    peek_session(model_id).and_then(|session| session.lock().pending_reconcile.take())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spreadsheet::ops::{
        SpreadsheetChartKind, SpreadsheetChartSeries, SpreadsheetChartSpec,
    };
    use crate::spreadsheet::session::{evict_session, install_lazy_session_for_test};
    use crate::storage::db::init_with_connection;
    use crate::storage::spreadsheet_model::{
        create_model, project_model, query_model, query_model_template, restore_model_from_events,
        SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
    };
    use rusqlite::Connection;
    use serde_json::json;
    use std::collections::BTreeMap;
    use tempfile::tempdir;

    fn model_with(dir: &std::path::Path, sheets: Vec<SpreadsheetModelSheetInput>) -> String {
        create_model(
            dir,
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Engine model".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets,
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id
    }

    fn simple_sheet(
        name: &str,
        column_b: &[&str],
        formulas: &[(&str, &str)],
    ) -> SpreadsheetModelSheetInput {
        SpreadsheetModelSheetInput {
            name: name.to_string(),
            rows: column_b
                .iter()
                .enumerate()
                .map(|(index, value)| vec![format!("r{}", index + 1), value.to_string()])
                .collect(),
            formulas: formulas
                .iter()
                .map(|(cell, formula)| (cell.to_string(), formula.to_string()))
                .collect(),
            number_formats: BTreeMap::new(),
            start_row: Some(1),
            start_column: Some(1),
        }
    }

    #[test]
    fn cancellation_after_engine_mutation_recovers_without_committing() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["before"], &[])]);
        let cancellation = crate::spreadsheet::operation::SpreadsheetCancellationToken::default();
        let stop_on_start = cancellation.clone();
        let context = SpreadsheetOperationContext::new(cancellation, Default::default())
            .with_progress(move |progress| {
                if progress.phase == SpreadsheetOperationPhase::Applying {
                    // The initial report has passed its checkpoint. The
                    // engine mutates next; the diff checkpoint must observe
                    // this Stop and recover from durable state.
                    stop_on_start.cancel();
                }
            });

        let error = apply_operations_with_context(
            &model_id,
            "agent:test-cancel",
            vec![SpreadsheetModelOperation::SetCell {
                sheet: "Sheet1".to_string(),
                cell: "B1".to_string(),
                value: Some(json!("after")),
                formula: None,
            }],
            &context,
        )
        .expect_err("the operation should stop before commit");
        assert!(error
            .to_string()
            .contains("spreadsheet_operation_cancelled"));

        let rows = query_model(
            &model_id,
            "SELECT display_value FROM cells WHERE sheet_name = 'Sheet1' AND cell_ref = 'B1'",
            10,
        )
        .unwrap()
        .rows;
        assert_eq!(rows, vec![vec![json!("before")]]);

        // The in-memory session was rebuilt too: a later ordinary edit can
        // commit without reviving the cancelled value.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCell {
                sheet: "Sheet1".to_string(),
                cell: "C1".to_string(),
                value: Some(json!("later")),
                formula: None,
            }],
        )
        .unwrap();
        let rows = query_model(
            &model_id,
            "SELECT cell_ref, display_value FROM cells WHERE sheet_name = 'Sheet1' ORDER BY cell_ref",
            10,
        )
        .unwrap()
        .rows;
        assert_eq!(
            rows,
            vec![
                vec![json!("A1"), json!("r1")],
                vec![json!("B1"), json!("before")],
                vec![json!("C1"), json!("later")],
            ]
        );
    }

    #[test]
    fn cold_large_model_compacts_copied_precedents_and_keeps_the_index_across_history() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let mut formulas = BTreeMap::new();
        let rows = (1..=1_024)
            .map(|row| {
                formulas.insert(format!("D{row}"), format!("=B{row}+1"));
                formulas.insert(format!("E{row}"), format!("=C{row}*2"));
                vec![
                    format!("row-{row}"),
                    row.to_string(),
                    (row * 2).to_string(),
                    (row + 1).to_string(),
                    (row * 4).to_string(),
                ]
            })
            .collect();
        let model_id = model_with(
            dir.path(),
            vec![SpreadsheetModelSheetInput {
                name: "tlog".to_string(),
                rows,
                formulas,
                number_formats: BTreeMap::new(),
                start_row: Some(1),
                start_column: Some(1),
            }],
        );
        let session = install_lazy_session_for_test(&model_id).unwrap();

        apply_operations(
            &model_id,
            "user",
            vec![set_cells("tlog", &[("H2000", Some(json!(42)), None)])],
        )
        .unwrap();
        {
            let session = session.lock();
            assert!(!session.hydrated);
            let precedents = &session.formula_dependencies.as_ref().unwrap().precedents;
            assert_eq!(
                precedents.len(),
                2,
                "two copied formula columns should collapse to two precedent bands"
            );
            assert!(precedents.iter().any(|range| {
                range.first_col == 2
                    && range.last_col == 2
                    && range.first_row == 1
                    && range.last_row == 1_024
            }));
            assert!(precedents.iter().any(|range| {
                range.first_col == 3
                    && range.last_col == 3
                    && range.first_row == 1
                    && range.last_row == 1_024
            }));
        }

        apply_operations(
            &model_id,
            "user",
            vec![set_cells("tlog", &[("I2000", None, Some("=H2000*2"))])],
        )
        .unwrap();
        {
            let session = session.lock();
            assert!(!session.hydrated);
            assert_eq!(
                session
                    .formula_dependencies
                    .as_ref()
                    .unwrap()
                    .precedents
                    .len(),
                3,
                "the new formula should add one band without rebuilding the index"
            );
        }

        undo(&model_id).unwrap();
        {
            let session = session.lock();
            assert!(!session.hydrated);
            assert_eq!(
                session
                    .formula_dependencies
                    .as_ref()
                    .unwrap()
                    .precedents
                    .len(),
                3,
                "removing a formula may leave a conservative stale band, but must not discard the index"
            );
        }

        let started = std::time::Instant::now();
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("tlog", &[("B512", Some(json!(9_000)), None)])],
        )
        .unwrap();
        let elapsed = started.elapsed();
        assert_eq!(outcome.changed_cell_count, 2);
        assert_eq!(sheet_cell_row(&model_id, "tlog", "D512").unwrap().0, "9001");
        assert!(!session.lock().hydrated);
        println!("[bench 2k copied formulas] dependent_constant_edit={elapsed:?}");
    }

    #[test]
    fn large_model_warm_prepares_projection_edits_without_hydrating() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let mut formulas = BTreeMap::new();
        formulas.insert("D1".to_string(), "=B1+1".to_string());
        formulas.insert("D2".to_string(), "=B2+1".to_string());
        let model_id = model_with(
            dir.path(),
            vec![SpreadsheetModelSheetInput {
                name: "tlog".to_string(),
                rows: vec![
                    vec![
                        "first".to_string(),
                        "1".to_string(),
                        "".to_string(),
                        "2".to_string(),
                    ],
                    vec![
                        "second".to_string(),
                        "2".to_string(),
                        "".to_string(),
                        "3".to_string(),
                    ],
                ],
                formulas,
                number_formats: BTreeMap::new(),
                start_row: Some(1),
                start_column: Some(1),
            }],
        );
        let session = install_lazy_session_for_test(&model_id).unwrap();
        assert!(session.lock().formula_dependencies.is_none());

        warm_projection_dependencies(&model_id).unwrap();

        let session = session.lock();
        assert!(!session.hydrated);
        let dependencies = session.formula_dependencies.as_ref().unwrap();
        assert_eq!(dependencies.precedents.len(), 1);
        assert!(dependencies.permits_edit(&session.sheets[0].id, 50, 8));
        assert!(!dependencies.permits_edit(&session.sheets[0].id, 1, 2));
    }

    fn set_cells(
        sheet: &str,
        edits: &[(&str, Option<Value>, Option<&str>)],
    ) -> SpreadsheetModelOperation {
        SpreadsheetModelOperation::SetCells {
            sheet_name: sheet.to_string(),
            cells: edits
                .iter()
                .map(|(cell_ref, value, formula)| SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: cell_ref.to_string(),
                    value: value.clone(),
                    formula: formula.map(ToOwned::to_owned),
                    number_format: None,
                })
                .collect(),
        }
    }

    fn sheet_cell_row(
        model_id: &str,
        sheet_name: &str,
        cell_ref: &str,
    ) -> Option<(String, Option<String>)> {
        let result = query_model(
            model_id,
            &format!(
                "SELECT display_value, formula FROM cells
                 WHERE cell_ref = '{cell_ref}' AND sheet_name = '{sheet_name}'"
            ),
            10,
        )
        .unwrap();
        result.rows.first().map(|row| {
            (
                row[0].as_str().unwrap_or_default().to_string(),
                row[1].as_str().map(ToOwned::to_owned),
            )
        })
    }

    /// Semantic model state for undo/redo identity: sheet list (names in
    /// order) plus all cells (values, formulas). Sheet/cell IDs are excluded
    /// on purpose — undoing a sheet delete mints a new sheet id.
    fn semantic_state(model_id: &str) -> Vec<Vec<Value>> {
        let mut state = query_model(
            model_id,
            "SELECT name, sheet_index FROM sheets ORDER BY sheet_index",
            5000,
        )
        .unwrap()
        .rows;
        state.extend(
            query_model(
                model_id,
                "SELECT sheet_name, cell_ref, display_value, formula, value_json, number_format, value_type
                 FROM cells ORDER BY sheet_name, row_index, column_index",
                5000,
            )
            .unwrap()
            .rows,
        );
        // Column widths and row heights join through sheets for the NAME
        // (sheet ids are re-minted when a sheet delete is undone; semantic
        // identity must not depend on them).
        state.extend(
            query_model(
                model_id,
                "SELECT s.name, w.col, w.width FROM column_widths w
                 JOIN sheets s ON s.id = w.sheet_id AND s.model_id = w.model_id
                 ORDER BY s.name, w.col",
                5000,
            )
            .unwrap()
            .rows,
        );
        state.extend(
            query_model(
                model_id,
                "SELECT s.name, h.row, h.height FROM row_heights h
                 JOIN sheets s ON s.id = h.sheet_id AND s.model_id = h.model_id
                 ORDER BY s.name, h.row",
                5000,
            )
            .unwrap()
            .rows,
        );
        // Cell styles join through sheets for the NAME, same reasoning as
        // widths/heights above.
        state.extend(
            query_model(
                model_id,
                "SELECT s.name, c.cell_ref, c.font_color, c.bold, c.italic, c.underline, c.fill_color,
                        c.border_json, c.align_h, c.align_v
                 FROM cell_styles c
                 JOIN sheets s ON s.id = c.sheet_id AND s.model_id = c.model_id
                 ORDER BY s.name, c.cell_ref",
                5000,
            )
            .unwrap()
            .rows,
        );
        state
    }

    /// Full replay-identity state: includes sheet/cell ids and every derived
    /// table — ledger replay must reproduce the exact materialization.
    fn full_state(model_id: &str) -> Vec<Vec<Value>> {
        let mut state = Vec::new();
        for sql in [
            "SELECT id, name, sheet_index, start_row, start_column, row_count, column_count
             FROM sheets ORDER BY sheet_index",
            "SELECT sheet_id, cell_ref, display_value, formula, value_json, number_format, value_type
             FROM cells ORDER BY sheet_id, row_index, column_index",
            "SELECT sheet_id, cell_ref, value_json, calculated_value_json
             FROM cell_values ORDER BY sheet_id, cell_ref",
            "SELECT sheet_id, cell_ref, formula, normalized_formula
             FROM formulas ORDER BY sheet_id, cell_ref",
            "SELECT id, sheet_id, cell_ref, author, body FROM comments ORDER BY id",
            "SELECT id, label, value_json, rationale FROM assumptions ORDER BY id",
            "SELECT id, title, uri FROM sources ORDER BY id",
            "SELECT id, sheet_id, col, width FROM column_widths ORDER BY id",
            "SELECT id, sheet_id, row, height FROM row_heights ORDER BY id",
            "SELECT id, sheet_id, cell_ref, font_color, bold, italic, underline, fill_color,
                    border_json, align_h, align_v
             FROM cell_styles ORDER BY id",
            // Timestamps excluded like everywhere else in this helper: the
            // live write and its replay stamp rows milliseconds apart.
            "SELECT id, sheet_id, sheet_name, anchor_cell, width_px, height_px, spec_json
             FROM charts ORDER BY id",
        ] {
            state.extend(query_model(model_id, sql, 5000).unwrap().rows);
        }
        state
    }

    /// Chart rows without timestamps, for step-identity assertions.
    fn chart_table(model_id: &str) -> Vec<Vec<Value>> {
        query_model(
            model_id,
            "SELECT id, sheet_name, anchor_cell, width_px, height_px, spec_json
             FROM charts ORDER BY id",
            100,
        )
        .unwrap()
        .rows
    }

    fn chart_spec(values: &str, categories: &str) -> SpreadsheetChartSpec {
        SpreadsheetChartSpec {
            kind: SpreadsheetChartKind::Column,
            placement: None,
            sparkline: None,
            title: Some("Test chart".to_string()),
            categories: Some(categories.to_string()),
            series: vec![SpreadsheetChartSeries {
                name: None,
                values: values.to_string(),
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
        }
    }

    fn add_chart(values: &str, categories: &str, anchor: &str) -> SpreadsheetModelOperation {
        SpreadsheetModelOperation::AddChart {
            sheet_name: "Sheet1".to_string(),
            anchor_cell: anchor.to_string(),
            width: None,
            height: None,
            spec: chart_spec(values, categories),
            chart_id: None,
        }
    }

    /// (anchor_cell, categories, first series values) of the single chart.
    fn single_chart_refs(model_id: &str) -> (String, String, String) {
        let rows = query_model(
            model_id,
            "SELECT anchor_cell, spec_json FROM charts ORDER BY id",
            10,
        )
        .unwrap()
        .rows;
        assert_eq!(rows.len(), 1, "expected exactly one chart");
        let anchor = rows[0][0].as_str().unwrap().to_string();
        let spec: SpreadsheetChartSpec =
            serde_json::from_str(rows[0][1].as_str().unwrap()).unwrap();
        (
            anchor,
            spec.categories.clone().unwrap_or_default(),
            spec.series[0].values.clone(),
        )
    }

    #[test]
    fn inserted_sheet_ordinals_match_host_order_and_survive_undo_redo() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Inputs", &["10", "777"], &[]),
                simple_sheet(
                    "Summary",
                    &[],
                    &[
                        ("B1", "=SHEET()"),
                        ("B2", "=SHEET(\"Summary\")"),
                        ("B3", "=Inputs!B1*2"),
                    ],
                ),
            ],
        );
        // Constructed models have no imported formula caches. Populate the
        // initial live projection through the normal public edit path.
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Inputs", &[("B1", Some(json!(10)), None)])],
        )
        .unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Summary", "B1").unwrap().0, "2");
        assert_eq!(sheet_cell_row(&model_id, "Summary", "B2").unwrap().0, "2");
        let inserted = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::AddSheet {
                name: "Inserted".into(),
                index: Some(1),
            }],
        )
        .unwrap();
        assert_eq!(inserted.sheet_names, vec!["Inputs", "Inserted", "Summary"]);
        assert_eq!(
            sheet_cell_row(&model_id, "Summary", "B1").unwrap().0,
            "3",
            "SHEET() must follow actual tab order"
        );
        assert_eq!(sheet_cell_row(&model_id, "Summary", "B2").unwrap().0, "3");
        undo(&model_id).unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Summary", "B1").unwrap().0, "2");
        redo(&model_id).unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Summary", "B1").unwrap().0, "3");
        apply_operations(
            &model_id,
            "user",
            vec![set_cells(
                "Inserted",
                &[
                    ("B1", None, Some("=SHEET()")),
                    ("B2", None, Some("=Summary!B3")),
                ],
            )],
        )
        .unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Inserted", "B1").unwrap().0, "2");
        assert_eq!(sheet_cell_row(&model_id, "Inserted", "B2").unwrap().0, "20");
        apply_operations(
            &model_id,
            "user",
            vec![
                SpreadsheetModelOperation::AddSheet {
                    name: "Appended".into(),
                    index: None,
                },
                set_cells("Appended", &[("B1", None, Some("=SHEET()"))]),
            ],
        )
        .unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Appended", "B1").unwrap().0, "4");
        assert_eq!(sheet_cell_row(&model_id, "Summary", "B1").unwrap().0, "3");
        assert_eq!(sheet_cell_row(&model_id, "Summary", "B3").unwrap().0, "20");
        assert_eq!(sheet_cell_row(&model_id, "Inputs", "B2").unwrap().0, "777");
        let saved = dir.path().join("inserted-ordinals.xlsx");
        crate::spreadsheet::export_model_xlsx(&model_id, None, &saved, false).unwrap();
        use calamine::{Data, Reader};
        let mut wb = crate::spreadsheet::open_calamine_workbook(&saved).unwrap();
        assert_eq!(
            wb.worksheet_range("Summary").unwrap().get_value((0, 1)),
            Some(&Data::Float(3.0))
        );
        assert_eq!(
            wb.worksheet_range("Summary").unwrap().get_value((1, 1)),
            Some(&Data::Float(3.0))
        );
        assert_eq!(
            wb.worksheet_range("Inserted").unwrap().get_value((0, 1)),
            Some(&Data::Float(2.0))
        );
        evict_session(&model_id);
    }

    #[test]
    fn moved_sheet_keeps_formula_edit_dependents_current() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Inputs", &["100", "120", "777"], &[]),
                simple_sheet(
                    "Calc",
                    &[],
                    &[
                        ("B1", "=Inputs!B1-80"),
                        ("B2", "=Inputs!B2-90"),
                        ("C1", "=B1/Inputs!B1"),
                    ],
                ),
                simple_sheet(
                    "Summary",
                    &["", "", "999"],
                    &[("B1", "=SUM(Calc!B1:B2)"), ("C1", "=B1/SUM(Inputs!B1:B2)")],
                ),
            ],
        );
        apply_operations(
            &model_id,
            "user",
            vec![set_cells(
                "Inputs",
                &[
                    ("B1", Some(json!(150)), None),
                    ("B2", Some(json!(180)), None),
                ],
            )],
        )
        .unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Summary", "B1").unwrap().0, "160");
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::MoveSheet {
                name: "Calc".into(),
                index: 2,
            }],
        )
        .unwrap();
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Calc", &[("B1", None, Some("=Inputs!B1-80-5"))])],
        )
        .unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Calc", "B1").unwrap().0, "65");
        assert_eq!(
            sheet_cell_row(&model_id, "Summary", "B1").unwrap().0,
            "155",
            "a moved sheet's edited formula must refresh its downstream projection"
        );
        let margin: f64 = sheet_cell_row(&model_id, "Calc", "C1")
            .unwrap()
            .0
            .parse()
            .unwrap();
        // The public projection stores General's displayed decimal precision.
        assert!((margin - 65.0 / 150.0).abs() < 1e-8, "margin: {margin}");
        assert_eq!(sheet_cell_row(&model_id, "Inputs", "B3").unwrap().0, "777");
        assert_eq!(sheet_cell_row(&model_id, "Summary", "B3").unwrap().0, "999");
        let saved = dir.path().join("moved-formula-edit.xlsx");
        crate::spreadsheet::export_model_xlsx(&model_id, None, &saved, false).unwrap();
        use calamine::{Data, Reader};
        let mut workbook = crate::spreadsheet::open_calamine_workbook(&saved).unwrap();
        assert_eq!(
            workbook
                .worksheet_range("Summary")
                .unwrap()
                .get_value((0, 1)),
            Some(&Data::Float(155.0))
        );
        undo(&model_id).unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Summary", "B1").unwrap().0, "160");
        undo(&model_id).unwrap();
        redo(&model_id).unwrap();
        redo(&model_id).unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Summary", "B1").unwrap().0, "155");
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Inputs", &[("B1", Some(json!(160)), None)])],
        )
        .unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Summary", "B1").unwrap().0, "165");
        evict_session(&model_id);
    }

    #[test]
    fn set_cells_recalculates_dependents_live() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet(
                "Sheet1",
                &["1", "2"],
                &[("B4", "=SUM(B1:B2)")],
            )],
        );

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("B1", Some(json!(10)), None)])],
        )
        .unwrap();
        assert!(!outcome.refetch);
        let sheet = &outcome.sheets[0];
        assert_eq!(sheet.sheet_name, "Sheet1");
        let b4 = sheet
            .cells
            .iter()
            .find(|cell| cell.r == 4 && cell.c == 2)
            .unwrap();
        assert_eq!(b4.v, "12");
        assert_eq!(b4.f.as_deref(), Some("=SUM(B1:B2)"));

        // DuckDB projection updated to the recalculated values.
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "B4").unwrap(),
            ("12".to_string(), Some("=SUM(B1:B2)".to_string()))
        );
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "B1").unwrap().0, "10");

        evict_session(&model_id);
    }

    /// The fill-handle contract: formulas extend with relative references
    /// shifted per row while `$` anchors hold, values and number formats
    /// copy verbatim (no series extrapolation), blank source cells blank
    /// their targets, everything recalculates and lands in the projection,
    /// and one undo restores the exact pre-fill state.
    #[test]
    fn fill_down_extends_formulas_copies_values_and_undoes() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        // B1 = 2 is the absolute anchor the filled formulas keep pointing at.
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["2"], &[])]);

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Sheet1".to_string(),
                cells: vec![
                    SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "A4".to_string(),
                        value: Some(json!(1)),
                        formula: None,
                        number_format: None,
                    },
                    SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "B4".to_string(),
                        value: Some(json!(100)),
                        formula: None,
                        number_format: Some(SpreadsheetNumberFormat::from_engine(Some(
                            "$#,##0.00".to_string(),
                        ))),
                    },
                    SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "C4".to_string(),
                        value: None,
                        formula: Some("=B4*$B$1".to_string()),
                        number_format: None,
                    },
                    SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "D4".to_string(),
                        value: Some(json!("x")),
                        formula: None,
                        number_format: None,
                    },
                ],
            }],
        )
        .unwrap();
        let before = semantic_state(&model_id);

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::FillDown {
                sheet_name: "Sheet1".to_string(),
                // E4 is blank on purpose: blanks must fill as blanks.
                source_ref: "A4:E4".to_string(),
                target_end_row: 6,
            }],
        )
        .unwrap();

        // Formulas: relative row shifted, absolute anchor held, recalculated.
        // The engine inferred C4's currency format from its precedent B4;
        // the fill copies that source format along, hence "$200.00".
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "C5").unwrap(),
            ("$200.00".to_string(), Some("=B5*$B$1".to_string()))
        );
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "C6").unwrap(),
            ("$200.00".to_string(), Some("=B6*$B$1".to_string()))
        );
        // Values copy verbatim — a fill is a copy, not a 1-2-3 series.
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "A5").unwrap().0, "1");
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "A6").unwrap().0, "1");
        // The source's currency format travels with the copied value.
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "B5").unwrap().0,
            "$100.00"
        );
        // Text copies; blank sources leave blank targets.
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "D6").unwrap().0, "x");
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "E5"), None);

        undo(&model_id).unwrap();
        assert_eq!(
            semantic_state(&model_id),
            before,
            "undoing a fill must restore the exact pre-fill state, blanks included"
        );

        evict_session(&model_id);
    }

    #[test]
    fn fill_down_rejects_bad_geometry() {
        // Target on/inside the source block.
        let error = fill_down_rect("A4:H7", 7).unwrap_err();
        assert!(
            error.to_string().contains("must be below"),
            "unexpected error: {error}"
        );
        // Cell-count ceiling.
        let error = fill_down_rect("A1:B1", 60_001).unwrap_err();
        assert!(
            error.to_string().contains("limit"),
            "unexpected error: {error}"
        );
        // Malformed range.
        assert!(fill_down_rect("A4:H", 20).is_err());
    }

    #[test]
    fn warm_static_formula_entry_uses_the_bounded_dirty_island() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["5"], &[("E1", "=D1*2")])],
        );
        let session = session_for(&model_id).unwrap();
        let mut session = session.lock();
        let record = get_model_record(&model_id).unwrap();
        let conn = open_duckdb(&record.duckdb_path).unwrap();
        let conn = conn.lock();

        let plan = calculation_plan_for_batch(
            &mut session,
            &conn,
            &model_id,
            &[set_cells("Sheet1", &[("D1", None, Some("=B1*3"))])],
            &mut Duration::default(),
        )
        .unwrap();

        let CalculationPlan::Dirty(cells) = plan else {
            panic!("static formula entry should not request a full calculation");
        };
        assert_eq!(
            cells,
            vec![
                FormulaCellPosition {
                    sheet_index: 0,
                    row: 1,
                    col: 4,
                },
                FormulaCellPosition {
                    sheet_index: 0,
                    row: 1,
                    col: 5,
                },
            ]
        );
        drop(conn);
        drop(session);
        evict_session(&model_id);
    }

    #[test]
    fn a_volatile_formula_no_longer_forces_a_full_workbook_recalculation() {
        // The regression this fixes: one `TODAY()` anywhere used to end the
        // dependency scan, so every later edit recalculated the whole book.
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet(
                "Sheet1",
                &["5"],
                &[("E1", "=D1*2"), ("G1", "=TODAY()")],
            )],
        );
        let session = session_for(&model_id).unwrap();
        let mut session = session.lock();
        assert!(session.hydrated, "small models hydrate on open");
        let record = get_model_record(&model_id).unwrap();
        let conn = open_duckdb(&record.duckdb_path).unwrap();
        let conn = conn.lock();

        let plan = calculation_plan_for_batch(
            &mut session,
            &conn,
            &model_id,
            &[set_cells("Sheet1", &[("D1", Some(json!(7)), None)])],
            &mut Duration::default(),
        )
        .unwrap();

        let CalculationPlan::Dirty(cells) = plan else {
            panic!("a volatile cell elsewhere must not force a full calculation");
        };
        // E1 is downstream of the edit; G1 is volatile, so it joins every
        // dirty set rather than poisoning the whole index.
        assert!(cells.contains(&FormulaCellPosition {
            sheet_index: 0,
            row: 1,
            col: 5,
        }));
        assert!(cells.contains(&FormulaCellPosition {
            sheet_index: 0,
            row: 1,
            col: 7,
        }));
        drop(conn);
        drop(session);
        evict_session(&model_id);
    }

    #[test]
    fn a_large_model_publishes_its_dependency_projection_at_warm() {
        // Models above the eager-calculation ceiling never reach hydration
        // reconcile on open, so before this the projection stayed empty until
        // someone happened to edit a formula — and dependency_trace answered
        // "nothing" on exactly the workbooks where it matters most.
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["5"], &[("E1", "=D1*2")])],
        );
        let record = get_model_record(&model_id).unwrap();
        let conn = open_duckdb(&record.duckdb_path).unwrap();
        conn.lock().execute("DELETE FROM dependencies", []).unwrap();
        drop(conn);
        evict_session(&model_id);

        let _session = install_lazy_session_for_test(&model_id).unwrap();
        warm_projection_dependencies(&model_id).unwrap();

        let rows = query_model(
            &model_id,
            "SELECT cell_ref, dependency_kind FROM dependencies ORDER BY cell_ref",
            20,
        )
        .unwrap();
        assert_eq!(rows.rows, vec![vec![json!("E1"), json!("cell")]]);
        evict_session(&model_id);
    }

    #[test]
    fn unknowable_precedents_are_projected_as_unknown_not_omitted() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet(
                "Sheet1",
                &["5"],
                &[("E1", "=D1*2"), ("F1", "=INDIRECT(\"A\"&1)")],
            )],
        );
        let _session = session_for(&model_id).unwrap();

        let rows = query_model(
            &model_id,
            "SELECT cell_ref, dependency_kind FROM dependencies ORDER BY cell_ref",
            20,
        )
        .unwrap();
        // F1 is present and honest about being unknowable; E1 keeps its exact
        // edge. Before the split, one INDIRECT hid both.
        assert_eq!(
            rows.rows,
            vec![
                vec![json!("E1"), json!("cell")],
                vec![json!("F1"), json!("unknown")],
            ]
        );

        // The sentinel must never surface as a downstream edge.
        let downstream = query_model_template(
            &model_id,
            "dependency_trace",
            &json!({"cell": "F1", "sheet": "Sheet1"}),
            20,
        )
        .unwrap();
        assert!(
            downstream
                .rows
                .iter()
                .all(|row| row[0] != json!("downstream")),
            "the zero rectangle must not match a range query"
        );
        evict_session(&model_id);
    }

    #[test]
    fn cold_formula_free_session_edits_undo_and_redo_without_hydrating() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        let session = install_lazy_session_for_test(&model_id).unwrap();
        assert!(!session.lock().hydrated);

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells(
                "Sheet1",
                &[
                    ("B1", Some(json!(25)), None),
                    ("C1", Some(json!("10%")), None),
                ],
            )],
        )
        .unwrap();
        assert_eq!(outcome.changed_cell_count, 2);
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "B1").unwrap().0, "25");
        let percent = query_model(
            &model_id,
            "SELECT display_value, value_json, number_format FROM cells WHERE cell_ref = 'C1'",
            1,
        )
        .unwrap();
        assert_eq!(
            percent.rows[0],
            vec![json!("10%"), json!("0.1"), json!("#,##0%")]
        );
        assert!(
            !session.lock().hydrated,
            "a direct value edit must leave the large session cold"
        );

        undo(&model_id).unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "B1").unwrap().0, "1");
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "C1"), None);
        assert!(
            !session.lock().hydrated,
            "direct undo stays projection-only"
        );

        redo(&model_id).unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "B1").unwrap().0, "25");
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "C1").unwrap().0, "10%");
        assert!(
            !session.lock().hydrated,
            "direct redo stays projection-only"
        );

        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("D1", None, Some("=B1*2"))])],
        )
        .unwrap();
        assert!(
            !session.lock().hydrated,
            "an independent formula should evaluate without hydrating unrelated cells"
        );
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "D1").unwrap().0, "50");

        undo(&model_id).unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "D1"), None);
        assert!(!session.lock().hydrated, "formula undo should remain cold");

        redo(&model_id).unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "D1").unwrap().0, "50");
        assert!(!session.lock().hydrated, "formula redo should remain cold");

        evict_session(&model_id);
    }

    #[test]
    fn cold_authored_division_error_recovers_when_its_missing_input_is_filled() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        let session = install_lazy_session_for_test(&model_id).unwrap();

        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("H15", Some(json!(30)), None)])],
        )
        .unwrap();
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("H16", None, Some("=H15/I16"))])],
        )
        .unwrap();
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "H16").unwrap().0,
            "#DIV/0!"
        );

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("I16", Some(json!(3)), None)])],
        )
        .unwrap();
        assert_eq!(outcome.changed_cell_count, 2);
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "I16").unwrap().0, "3");
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "H16").unwrap().0, "10");
        assert!(
            !session.lock().hydrated,
            "filling a helper formula input must calculate its island without hydrating the workbook"
        );

        undo(&model_id).unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "I16"), None);
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "H16").unwrap().0,
            "#DIV/0!"
        );
        assert!(!session.lock().hydrated);

        redo(&model_id).unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "I16").unwrap().0, "3");
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "H16").unwrap().0, "10");
        assert!(!session.lock().hydrated);

        evict_session(&model_id);
    }

    #[test]
    fn cold_imported_formula_chain_recalculates_only_its_downstream_island() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![SpreadsheetModelSheetInput {
                name: "Sheet1".to_string(),
                rows: vec![vec![
                    "row".to_string(),
                    "2".to_string(),
                    "4".to_string(),
                    "8".to_string(),
                ]],
                formulas: BTreeMap::from([
                    ("C1".to_string(), "=B1*2".to_string()),
                    ("D1".to_string(), "=C1*2".to_string()),
                ]),
                number_formats: BTreeMap::new(),
                start_row: Some(1),
                start_column: Some(1),
            }],
        );
        let session = install_lazy_session_for_test(&model_id).unwrap();

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("B1", Some(json!(3)), None)])],
        )
        .unwrap();

        assert_eq!(outcome.changed_cell_count, 3);
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "B1").unwrap().0, "3");
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "C1").unwrap().0, "6");
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "D1").unwrap().0, "12");
        assert!(
            !session.lock().hydrated,
            "an imported static dependency chain should remain projection-backed"
        );

        evict_session(&model_id);
    }

    #[test]
    fn cold_session_recalculates_a_bounded_sum_dependency_without_hydrating() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet(
                "Sheet1",
                &["1", "2"],
                &[("B4", "=SUM(B1:B2)")],
            )],
        );
        let session = install_lazy_session_for_test(&model_id).unwrap();
        assert!(!session.lock().hydrated);

        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("B1", Some(json!(10)), None)])],
        )
        .unwrap();
        assert!(!session.lock().hydrated);
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "B4").unwrap().0, "12");

        evict_session(&model_id);
    }

    #[test]
    fn cold_formula_workbook_keeps_unreferenced_constant_edit_projection_only() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet(
                "Sheet1",
                &["1", "2"],
                &[("B4", "=SUM(B1:B2)")],
            )],
        );
        let session = install_lazy_session_for_test(&model_id).unwrap();

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("H20", Some(json!(42)), None)])],
        )
        .unwrap();

        assert!(!session.lock().hydrated);
        assert_eq!(outcome.changed_cell_count, 1);
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "H20").unwrap().0, "42");
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "B4")
                .unwrap()
                .1
                .as_deref(),
            Some("=SUM(B1:B2)")
        );

        evict_session(&model_id);
    }

    #[test]
    fn cold_independent_cross_sheet_formula_evaluates_from_projection() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Data", &["5"], &[]),
                simple_sheet("Calc", &[], &[]),
            ],
        );
        let session = install_lazy_session_for_test(&model_id).unwrap();

        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Calc", &[("A1", None, Some("=Data!B1*2"))])],
        )
        .unwrap();

        assert!(!session.lock().hydrated);
        assert_eq!(
            sheet_cell_row(&model_id, "Calc", "A1").unwrap(),
            ("10".to_string(), Some("=Data!B1*2".to_string()))
        );

        evict_session(&model_id);
    }

    #[test]
    fn quoted_operator_sheet_name_evaluates_and_stays_quoted() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("SG&A", &["125"], &[]),
                simple_sheet("Calc", &[], &[]),
            ],
        );

        apply_operations(
            &model_id,
            "user",
            vec![set_cells(
                "Calc",
                &[("A1", None, Some("=SUM('SG&A'!B1:B1)"))],
            )],
        )
        .unwrap();

        assert_eq!(
            sheet_cell_row(&model_id, "Calc", "A1").unwrap(),
            ("125".to_string(), Some("=SUM('SG&A'!B1:B1)".to_string()))
        );
        evict_session(&model_id);
    }

    #[test]
    fn cold_formula_target_with_dependents_recalculates_bounded_island() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["5"], &[("E1", "=D1*2")])],
        );
        let session = install_lazy_session_for_test(&model_id).unwrap();

        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("D1", None, Some("=B1*3"))])],
        )
        .unwrap();

        assert!(
            !session.lock().hydrated,
            "a static downstream formula must not promote a large workbook"
        );
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "D1").unwrap().0, "15");
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "E1").unwrap().0, "30");

        evict_session(&model_id);
    }

    #[test]
    fn cold_formula_batch_reads_plugged_former_formula_cells_from_the_projection() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet(
                "tlog",
                &["2"],
                &[("C1", "=B1*2"), ("D1", "=C1+1")],
            )],
        );
        let session = install_lazy_session_for_test(&model_id).unwrap();

        // Build the cold dependency index (retains C1's B1 edge), then plug
        // C1 with a constant — the stale edge survives by design.
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("tlog", &[("H9", Some(json!(1)), None)])],
        )
        .unwrap();
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("tlog", &[("C1", Some(json!(100)), None)])],
        )
        .unwrap();
        assert_eq!(sheet_cell_row(&model_id, "tlog", "D1").unwrap().0, "101");

        // A cold formula edit to B1 marks C1 and D1 affected via the stale
        // edges. C1 holds no formula, so its value exists only in the
        // projection — D1 must recompute against 100 there, not Empty.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("tlog", &[("B1", None, Some("=1+1"))])],
        )
        .unwrap();
        assert_eq!(
            outcome.changed_cell_count, 1,
            "only B1 changes; D1 must not commit a recompute against Empty"
        );
        assert_eq!(
            sheet_cell_row(&model_id, "tlog", "D1").unwrap(),
            ("101".to_string(), Some("=C1+1".to_string()))
        );
        assert_eq!(sheet_cell_row(&model_id, "tlog", "C1").unwrap().0, "100");
        assert!(!session.lock().hydrated);
        evict_session(&model_id);
    }

    /// Every row of `cells`, `updated_at` and the generated ids aside.
    /// `query_model` stops at 5,000 rows, so this reads the file.
    fn stored_cells(model_id: &str) -> Vec<[Option<String>; 9]> {
        let record = get_model_record(model_id).unwrap();
        let conn = open_duckdb(&record.duckdb_path).unwrap();
        let conn = conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT sheet_name, cell_ref, display_value, value_json, value_type, formula,
                        number_format, row_index::TEXT, column_index::TEXT
                 FROM cells ORDER BY sheet_name, row_index, column_index",
            )
            .unwrap();
        let mut rows = stmt.query([]).unwrap();
        let mut cells = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            cells.push(std::array::from_fn(|column| row.get(column).unwrap()));
        }
        cells
    }

    /// The same edits with the primary-key reads and with the lookup by sheet
    /// and reference they replaced: one cell at a time and as a batch, for
    /// values and for formulas, through undo and redo.
    #[test]
    fn cold_batches_read_by_primary_key_as_they_did_by_reference() {
        const ROWS: usize = 2_100;
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let sheet = |name: &str, rows: usize| {
            let mut formulas = BTreeMap::new();
            for row in 1..=rows {
                formulas.insert(format!("C{row}"), format!("=B{row}*2"));
                if row <= 100 {
                    formulas.insert(format!("D{row}"), format!("=C{row}+1"));
                }
            }
            SpreadsheetModelSheetInput {
                name: name.to_string(),
                rows: (1..=rows)
                    .map(|row| vec![format!("r{row}"), row.to_string()])
                    .collect(),
                formulas,
                number_formats: BTreeMap::from([("B3".to_string(), "0.00".to_string())]),
                start_row: Some(1),
                start_column: Some(1),
            }
        };
        let run = |canonical: bool| {
            let model_id = model_with(dir.path(), vec![sheet("Data", ROWS), sheet("Other", 8)]);
            let record = get_model_record(&model_id).unwrap();
            {
                let conn = open_duckdb(&record.duckdb_path).unwrap();
                // A stored formula that is blank reads as no formula.
                conn.lock()
                    .execute("UPDATE cells SET formula = ' ' WHERE cell_ref = 'C5'", [])
                    .unwrap();
            }
            let session = install_lazy_session_for_test(&model_id).unwrap();
            assert!(session.lock().canonical_cell_ids);
            session.lock().canonical_cell_ids = canonical;
            warm_projection_dependencies(&model_id).unwrap();

            let batch =
                |first: usize, count: usize, formula: bool| SpreadsheetModelOperation::SetCells {
                    sheet_name: "Data".to_string(),
                    cells: (first..first + count)
                        .map(|row| SpreadsheetCellEdit {
                            cached_value_type: None,
                            cell_ref: format!("B{row}"),
                            value: (!formula).then(|| json!(row * 10)),
                            formula: formula.then(|| format!("=E{row}+{row}")),
                            number_format: None,
                        })
                        .collect(),
                };
            let mut states = Vec::new();
            let mut apply = |operation| {
                let outcome = apply_operations(&model_id, "user", vec![operation]).unwrap();
                states.push((outcome.changed_cell_count, stored_cells(&model_id)));
                // The largest batches skip their history: it repeats these
                // reads and an unoptimized DuckDB takes a minute to write it.
                if outcome.changed_cell_count > 2_000 {
                    return;
                }
                for step in [undo, redo] {
                    let outcome = step(&model_id).unwrap();
                    states.push((outcome.changed_cell_count, stored_cells(&model_id)));
                }
            };
            // A former formula cell that now holds a constant.
            apply(set_cells("Data", &[("C7", Some(json!(100)), None)]));
            // Batches apart: an undo that restores values and formulas
            // together takes the full engine.
            for (first, count) in [(1, 1), (2, 20), (22, 2_000)] {
                apply(batch(first, count, false));
            }
            for (first, count) in [(1, 1), (2, 20), (22, 2_000)] {
                apply(batch(first, count, true));
            }
            // Cells the file does not hold yet, then cells it no longer does.
            let blank = |value: Option<Value>| SpreadsheetModelOperation::SetCells {
                sheet_name: "Other".to_string(),
                cells: (1..=20)
                    .map(|row| SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: format!("H{row}"),
                        value: value.clone(),
                        formula: None,
                        number_format: None,
                    })
                    .collect(),
            };
            apply(blank(Some(json!("new"))));
            apply(blank(None));
            assert!(!session.lock().hydrated);
            evict_session(&model_id);
            states
        };
        let (by_key, by_reference) = (run(true), run(false));
        assert_eq!(by_key.len(), by_reference.len());
        for (step, (by_key, by_reference)) in by_key.iter().zip(&by_reference).enumerate() {
            assert!(by_key == by_reference, "step {step} differs");
        }
        let display = |step: usize, cell_ref: &str| {
            by_key[step]
                .1
                .iter()
                .find(|cell| {
                    cell[0].as_deref() == Some("Data") && cell[1].as_deref() == Some(cell_ref)
                })
                .and_then(|cell| cell[2].as_deref())
        };
        assert_eq!(display(9, "C2000"), Some("40000"));
        assert_eq!(display(9, "D7"), Some("101"));
        assert_eq!(display(16, "C2000"), Some("4000"));
    }

    /// A file from a build that spelled its cell ids otherwise keeps the
    /// lookup by reference: read by key, each of its cells would look empty.
    #[test]
    fn a_file_with_other_cell_ids_keeps_the_lookup_by_reference() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let values = (1..=20).map(|row| row.to_string()).collect::<Vec<_>>();
        let values = values.iter().map(String::as_str).collect::<Vec<_>>();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &values, &[("C1", "=B1*2")])],
        );
        let record = get_model_record(&model_id).unwrap();
        {
            let conn = open_duckdb(&record.duckdb_path).unwrap();
            conn.lock()
                .execute(
                    "UPDATE cells SET id = 'old_' || id WHERE cell_ref = 'B20'",
                    [],
                )
                .unwrap();
        }
        let session = install_lazy_session_for_test(&model_id).unwrap();
        assert!(!session.lock().canonical_cell_ids);
        let sheet_id = session.lock().sheets[0].id.clone();
        let refs = (1..=20).map(|row| format!("B{row}")).collect::<Vec<_>>();
        let keys = refs
            .iter()
            .map(|cell_ref| (sheet_id.as_str(), cell_ref.as_str()))
            .collect::<Vec<_>>();
        let conn = open_duckdb(&record.duckdb_path).unwrap();
        let conn = conn.lock();
        let cells = projected_cells_from_duckdb(&conn, &model_id, false, &keys).unwrap();
        assert_eq!(
            cells
                .iter()
                .map(|cell| cell.as_ref().unwrap().display.as_str())
                .collect::<Vec<_>>(),
            values
        );
        let by_key = projected_cells_from_duckdb(&conn, &model_id, true, &keys).unwrap();
        assert_eq!(by_key[19], None, "the check is what keeps this cell");
        drop(conn);
        evict_session(&model_id);
    }

    #[test]
    fn cold_formula_fill_batch_evaluates_without_hydrating() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["2", "3", "4"], &[])],
        );
        let session = install_lazy_session_for_test(&model_id).unwrap();

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells(
                "Sheet1",
                &[
                    ("C1", None, Some("=B1*2")),
                    ("C2", None, Some("=B2*2")),
                    ("C3", None, Some("=B3*2")),
                ],
            )],
        )
        .unwrap();

        assert_eq!(outcome.changed_cell_count, 3);
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "C1").unwrap().0, "4");
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "C2").unwrap().0, "6");
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "C3").unwrap().0, "8");
        assert!(
            !session.lock().hydrated,
            "formula fill should remain projection-backed"
        );

        undo(&model_id).unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "C1"), None);
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "C2"), None);
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "C3"), None);
        assert!(!session.lock().hydrated);

        redo(&model_id).unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "C3").unwrap().0, "8");
        assert!(!session.lock().hydrated);

        evict_session(&model_id);
    }

    #[test]
    fn cold_large_formula_fill_compacts_precedent_reads_and_index_updates() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let row_count = 512usize;
        let model_id = model_with(
            dir.path(),
            vec![SpreadsheetModelSheetInput {
                name: "Sheet1".to_string(),
                rows: (1..=row_count)
                    .map(|row| vec![format!("r{row}"), row.to_string()])
                    .collect(),
                formulas: BTreeMap::new(),
                number_formats: BTreeMap::new(),
                start_row: Some(1),
                start_column: Some(1),
            }],
        );
        let session = install_lazy_session_for_test(&model_id).unwrap();
        warm_projection_dependencies(&model_id).unwrap();
        let cells = (1..=row_count)
            .map(|row| SpreadsheetCellEdit {
                cached_value_type: None,
                cell_ref: format!("C{row}"),
                value: None,
                formula: Some(format!("=B{row}*2")),
                number_format: None,
            })
            .collect();

        let started = std::time::Instant::now();
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Sheet1".to_string(),
                cells,
            }],
        )
        .unwrap();
        let elapsed = started.elapsed();

        assert_eq!(outcome.changed_cell_count, row_count);
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "C512").unwrap().0,
            "1024"
        );
        assert!(!session.lock().hydrated);
        println!("[bench 512-formula fill] apply={elapsed:?}");

        evict_session(&model_id);
    }

    #[test]
    fn agent_batch_with_annotation_recalculates_and_materializes() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["5"], &[("B3", "=B1*3")])],
        );

        let outcome = apply_operations(
            &model_id,
            "agent",
            vec![
                set_cells("Sheet1", &[("B1", Some(json!(7)), None)]),
                SpreadsheetModelOperation::AddComment {
                    sheet: "Sheet1".to_string(),
                    cell: "B1".to_string(),
                    body: "checked".to_string(),
                    author: None,
                },
            ],
        )
        .unwrap();
        assert_eq!(outcome.actor, "agent");
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "B3").unwrap().0, "21");
        let comments = query_model(model_id.as_str(), "SELECT body FROM comments", 10).unwrap();
        assert_eq!(comments.row_count, 1);

        evict_session(&model_id);
    }

    #[test]
    fn insert_rows_above_sum_range_shifts_formula_and_recomputes() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet(
                "Sheet1",
                &["1", "2", "3"],
                &[("B5", "=SUM(B1:B3)")],
            )],
        );
        // Warm the session and normalize the projection representation.
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("D1", Some(json!(0)), None)])],
        )
        .unwrap();

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: "Sheet1".to_string(),
                row: 1,
                count: 1,
            }],
        )
        .unwrap();

        // The engine rewrote the range and the projection follows it.
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "B6").unwrap(),
            ("6".to_string(), Some("=SUM(B2:B4)".to_string()))
        );
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "B5"), None);

        evict_session(&model_id);
    }

    #[test]
    fn delete_referenced_row_yields_ref_error_and_undo_repairs_it() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["10"], &[("B3", "=B1*2")])],
        );
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("D1", Some(json!(0)), None)])],
        )
        .unwrap();
        let before = semantic_state(&model_id);

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Sheet1".to_string(),
                row: 1,
                count: 1,
            }],
        )
        .unwrap();
        let (display, formula) = sheet_cell_row(&model_id, "Sheet1", "B2").unwrap();
        assert_eq!(display, "#REF!");
        assert_eq!(formula.as_deref(), Some("=#REF!*2"));

        undo(&model_id).unwrap();
        assert_eq!(semantic_state(&model_id), before);
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "B3").unwrap().0, "20");

        evict_session(&model_id);
    }

    /// The inverse lands in the ledger, then its projection write fails.
    /// Recovery replays it, so the undo happened: a second undo must not
    /// apply the inverse again.
    #[test]
    fn a_failed_undo_the_ledger_recorded_is_not_undoable_twice() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["10", "20", "30"], &[])],
        );
        let before = semantic_state(&model_id);
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: "Sheet1".to_string(),
                row: 1,
                count: 1,
            }],
        )
        .unwrap();
        let inserted = semantic_state(&model_id);
        assert_ne!(inserted, before);

        crate::storage::spreadsheet_model::FAIL_PROJECTION_WRITES.with(|left| left.set(1));
        assert!(undo(&model_id).is_err());
        assert_eq!(
            semantic_state(&model_id),
            before,
            "recovery replayed the undo"
        );
        assert_eq!(
            undo(&model_id).unwrap_err().to_string(),
            "Nothing to undo for this model.",
            "the committed undo must not stay on the undo stack"
        );
        assert_eq!(semantic_state(&model_id), before);

        // The same fault on the redo: it happened, and one undo reverses it.
        crate::storage::spreadsheet_model::FAIL_PROJECTION_WRITES.with(|left| left.set(1));
        assert!(redo(&model_id).is_err());
        assert_eq!(semantic_state(&model_id), inserted);
        assert!(redo(&model_id).is_err(), "nothing is left to redo");
        undo(&model_id).unwrap();
        assert_eq!(semantic_state(&model_id), before);

        // Refuse the inverse before its append, then lose access to the
        // ledger head while deciding which shortcut can safely be offered.
        redo(&model_id).unwrap();
        crate::storage::db::with_db(|conn| {
            conn.execute_batch(&format!("CREATE TEMP TRIGGER reject_undo BEFORE INSERT ON spreadsheet_model_events
                WHEN NEW.model_id = '{model_id}' BEGIN SELECT RAISE(ABORT, 'injected append failure'); END"))?;
            Ok(())
        }).unwrap();
        FAIL_SETTLEMENT_READ.with(|fault| fault.set(true));
        assert!(undo(&model_id).is_err());
        crate::storage::db::with_db(|conn| {
            conn.execute_batch("DROP TRIGGER reject_undo")?;
            Ok(())
        })
        .unwrap();
        assert!(undo(&model_id).is_err());
        assert!(redo(&model_id).is_err());
        assert_eq!(semantic_state(&model_id), inserted);

        evict_session(&model_id);
    }

    fn insert_row_at_top() -> Vec<SpreadsheetModelOperation> {
        vec![SpreadsheetModelOperation::InsertRows {
            sheet_name: "Sheet1".to_string(),
            row: 1,
            count: 1,
        }]
    }

    /// The inspector's Revert takes the same fault as the shortcut undo:
    /// once the ledger holds the inverse, Cmd+Z must not apply it again.
    #[test]
    fn a_failed_revert_the_ledger_recorded_is_not_undoable_again() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["10", "20", "30"], &[])],
        );
        let before = semantic_state(&model_id);
        let inserted = apply_operations(&model_id, "user", insert_row_at_top()).unwrap();

        crate::storage::spreadsheet_model::FAIL_PROJECTION_WRITES.with(|left| left.set(1));
        assert!(revert_batch(&model_id, inserted.sequence, "user").is_err());
        assert_eq!(
            semantic_state(&model_id),
            before,
            "recovery replayed the revert"
        );
        assert_eq!(
            undo(&model_id).unwrap_err().to_string(),
            "Nothing to undo for this model."
        );
        redo(&model_id).unwrap();
        assert_ne!(semantic_state(&model_id), before);

        evict_session(&model_id);
    }

    /// An apply that fails after its append happened, with no inverse in
    /// hand. The older entries were recorded against rows that have since
    /// moved, so neither shortcut may replay them.
    #[test]
    fn a_failed_apply_the_ledger_recorded_drops_the_shortcut_history() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["10", "20", "30"], &[])],
        );
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("A1", Some(json!(7)), None)])],
        )
        .unwrap();
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("A2", Some(json!(8)), None)])],
        )
        .unwrap();
        undo(&model_id).unwrap();

        crate::storage::spreadsheet_model::FAIL_PROJECTION_WRITES.with(|left| left.set(1));
        assert!(apply_operations(&model_id, "user", insert_row_at_top()).is_err());
        let recovered = semantic_state(&model_id);
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "A2").unwrap().0,
            "7",
            "recovery replayed the insert"
        );

        assert!(undo(&model_id).is_err(), "A1's pre-image now names A2");
        assert!(
            redo(&model_id).is_err(),
            "the redo was recorded before the insert"
        );
        assert_eq!(semantic_state(&model_id), recovered);

        evict_session(&model_id);
    }

    /// Recovery re-hydrates, and a volatile formula makes every hydration
    /// append a reconcile event. That advance is not the undo: an inverse
    /// the ledger refused leaves the entry undoable.
    #[test]
    fn a_refused_undo_stays_undoable_when_recovery_reconciles_a_volatile_formula() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet(
                "Sheet1",
                &["10", "20", "30"],
                &[("D1", "=RAND()")],
            )],
        );
        apply_operations(&model_id, "user", insert_row_at_top()).unwrap();
        let ledger_before = latest_event_sequence(&model_id).unwrap();

        crate::storage::db::with_db(|conn| {
            conn.execute_batch(&format!(
                "CREATE TEMP TRIGGER reject_batch BEFORE INSERT ON spreadsheet_model_events
                 WHEN NEW.model_id = '{model_id}'
                  AND NEW.event_type = 'spreadsheet_model.operations_applied'
                 BEGIN SELECT RAISE(ABORT, 'injected append failure'); END"
            ))?;
            Ok(())
        })
        .unwrap();
        assert!(undo(&model_id).is_err());
        crate::storage::db::with_db(|conn| {
            conn.execute_batch("DROP TRIGGER reject_batch")?;
            Ok(())
        })
        .unwrap();
        assert!(
            latest_event_sequence(&model_id).unwrap() > ledger_before,
            "the scenario needs recovery to append a reconcile event"
        );

        undo(&model_id).unwrap();
        redo(&model_id).unwrap();
        undo(&model_id).unwrap();

        evict_session(&model_id);
    }

    #[test]
    fn undo_delete_sheet_restores_cross_sheet_references_and_order() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Data", &["5"], &[]),
                simple_sheet("Calc", &[], &[("A1", "=Data!B1*2")]),
            ],
        );
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Calc", &[("D9", Some(json!(0)), None)])],
        )
        .unwrap();
        let before = semantic_state(&model_id);

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteSheet {
                name: "Data".to_string(),
            }],
        )
        .unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Calc", "A1").unwrap().0, "#REF!");

        undo(&model_id).unwrap();
        assert_eq!(semantic_state(&model_id), before);
        assert_eq!(sheet_cell_row(&model_id, "Calc", "A1").unwrap().0, "10");

        evict_session(&model_id);
    }

    /// Regression for a real imported workbook whose `cells` table contained
    /// ~18k rows and, then, indexes over its coordinates. Deleting an otherwise-empty referenced sheet
    /// recalculates the surviving formula; committing that one-cell upsert
    /// must not rewrite its unchanged coordinates (DuckDB could reject
    /// that as an inconsistent index delete in the same structural batch).
    #[test]
    fn deleting_referenced_empty_sheet_is_safe_in_an_indexed_large_model() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let rows = (1..=2_500)
            .map(|row| {
                vec![
                    format!("customer-{row}"),
                    row.to_string(),
                    (row * 2).to_string(),
                    "web".to_string(),
                    "2026 Q1".to_string(),
                    "1".to_string(),
                    "2026 Q1".to_string(),
                ]
            })
            .collect();
        let model_id = model_with(
            dir.path(),
            vec![
                SpreadsheetModelSheetInput {
                    name: "Transactions".to_string(),
                    rows,
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                },
                simple_sheet("Calc", &[], &[("A2", "=Sheet1!B3")]),
                simple_sheet("Sheet1", &[], &[]),
            ],
        );

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteSheet {
                name: "Sheet1".to_string(),
            }],
        )
        .unwrap();

        assert_eq!(sheet_cell_row(&model_id, "Calc", "A2").unwrap().0, "#REF!");
        assert_eq!(
            query_model(
                &model_id,
                "SELECT name FROM sheets WHERE name = 'Sheet1'",
                10
            )
            .unwrap()
            .row_count,
            0
        );
        evict_session(&model_id);
    }

    #[test]
    fn freeze_panes_are_stored_copied_undone_and_replayed() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("A", &["7"], &[]),
                simple_sheet("B", &["9"], &[]),
            ],
        );
        let freeze = |rows, columns| SpreadsheetModelOperation::SetFreezePanes {
            sheet_name: "A".to_string(),
            rows,
            columns,
        };
        let panes = |outcome: &SpreadsheetApplyOutcome, sheet: &str| {
            outcome
                .sheet_freeze_panes
                .iter()
                .find(|panes| panes.sheet_name == sheet)
                .map(|panes| (panes.rows, panes.columns))
        };
        let stored = || {
            let sheet = project_model(&model_id, None).unwrap().sheets.remove(0);
            (sheet.frozen_rows, sheet.frozen_columns)
        };

        let frozen = apply_operations(&model_id, "user", vec![freeze(2, 1)]).unwrap();
        assert_eq!(panes(&frozen, "A"), Some((2, 1)));
        assert_eq!(panes(&frozen, "B"), Some((0, 0)));
        assert_eq!(stored(), (2, 1));

        let copied = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::CopySheet {
                source: "A".to_string(),
                name: "A (2)".to_string(),
                index: 2,
            }],
        )
        .unwrap();
        assert_eq!(panes(&copied, "A (2)"), Some((2, 1)));
        undo(&model_id).unwrap();

        // A deleted sheet comes back with its panes.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteSheet {
                name: "A".to_string(),
            }],
        )
        .unwrap();
        assert_eq!(panes(&undo(&model_id).unwrap(), "A"), Some((2, 1)));

        apply_operations(&model_id, "user", vec![freeze(0, 0)]).unwrap();
        assert_eq!(stored(), (0, 0));
        assert_eq!(panes(&undo(&model_id).unwrap(), "A"), Some((2, 1)));

        // Freezing every row leaves nothing to scroll.
        assert!(apply_operations(&model_id, "user", vec![freeze(1_048_576, 0)]).is_err());
        assert_eq!(stored(), (2, 1));

        crate::storage::spreadsheet_model::restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(stored(), (2, 1));
        evict_session(&model_id);
    }

    #[test]
    fn move_copy_and_tab_color_are_reversible_sheet_operations() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("A", &["7"], &[]),
                simple_sheet("B", &["9"], &[]),
            ],
        );

        let moved = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::MoveSheet {
                name: "B".to_string(),
                index: 0,
            }],
        )
        .unwrap();
        assert_eq!(moved.sheet_names, vec!["B", "A"]);

        let copied = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::CopySheet {
                source: "A".to_string(),
                name: "A (2)".to_string(),
                index: 1,
            }],
        )
        .unwrap();
        assert_eq!(copied.sheet_names, vec!["B", "A (2)", "A"]);
        assert_eq!(sheet_cell_row(&model_id, "A (2)", "B1").unwrap().0, "7");

        let colored = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetSheetTabColor {
                name: "A (2)".to_string(),
                color: Some("#0000FF".to_string()),
            }],
        )
        .unwrap();
        assert_eq!(
            colored
                .sheet_tab_colors
                .iter()
                .find(|entry| entry.sheet_name == "A (2)")
                .and_then(|entry| entry.color.as_deref()),
            Some("#0000FF")
        );

        undo(&model_id).unwrap();
        assert!(project_model(&model_id, None).unwrap().sheets[1]
            .tab_color
            .is_none());
        undo(&model_id).unwrap();
        assert_eq!(
            project_model(&model_id, None)
                .unwrap()
                .sheets
                .iter()
                .map(|sheet| sheet.name.as_str())
                .collect::<Vec<_>>(),
            vec!["B", "A"]
        );
        undo(&model_id).unwrap();
        assert_eq!(
            project_model(&model_id, None)
                .unwrap()
                .sheets
                .iter()
                .map(|sheet| sheet.name.as_str())
                .collect::<Vec<_>>(),
            vec!["A", "B"]
        );

        evict_session(&model_id);
    }

    #[test]
    fn add_next_sheet_repairs_engine_ghosts_and_reuses_deleted_names() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("tlog", &["7"], &[]),
                simple_sheet("CAC", &["9"], &[]),
            ],
        );

        // Reproduce the historical failure shape: an aborted structural
        // batch left a sheet in IronCalc that never reached DuckDB/session
        // identity. The public insert must recover committed truth first.
        let session = session_for(&model_id).unwrap();
        session.lock().engine.add_sheet("Sheet1").unwrap();
        let inserted = add_next_sheet(&model_id, "user").unwrap();
        assert_eq!(inserted.sheet_name, "Sheet1");
        assert_eq!(inserted.apply.sheet_names, vec!["tlog", "CAC", "Sheet1"]);

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteSheet {
                name: "Sheet1".to_string(),
            }],
        )
        .unwrap();
        let reinserted = add_next_sheet(&model_id, "user").unwrap();
        assert_eq!(reinserted.sheet_name, "Sheet1");
        assert_eq!(reinserted.apply.sheet_names, vec!["tlog", "CAC", "Sheet1"]);

        evict_session(&model_id);
    }

    /// SL2 residual gap (recorded on the a5999cd reconcile fix): the
    /// structural full-diff path took raw engine read-back, so a row
    /// insert on a workbook holding an IronCalc-unparseable formula
    /// overwrote the untouched cell's committed state with #ERROR!
    /// markers at its SHIFTED address — which surgery then exported as
    /// literal shared-string text. Committed pre-images must resolve
    /// through the batch's shift map; directly-written cells still take
    /// engine truth.
    #[test]
    fn structural_diff_preserves_shifted_unparseable_formula_cells() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet(
                    "Alpha",
                    &["3", "8", "16"],
                    &[
                        // Mixed-quote cross-sheet range endpoints: the
                        // donated-corpus class IronCalc cannot parse.
                        ("B2", "=SUM('Alpha'!A1:Beta!A1)"),
                        // Parseable dependent, poisoned to #ERROR! by B2.
                        ("B3", "=B2*2"),
                    ],
                ),
                simple_sheet("Beta", &["4"], &[]),
            ],
        );

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: "Alpha".to_string(),
                row: 1,
                count: 2,
            }],
        )
        .unwrap();
        // The unparseable formula keeps its committed cached display and
        // raw text at the shifted address...
        assert_eq!(
            sheet_cell_row(&model_id, "Alpha", "B4").unwrap(),
            (
                "8".to_string(),
                Some("=SUM('Alpha'!A1:Beta!A1)".to_string())
            )
        );
        // ...and the poisoned dependent keeps its committed cache under
        // the engine's legitimately rewritten reference.
        assert_eq!(
            sheet_cell_row(&model_id, "Alpha", "B5").unwrap(),
            ("16".to_string(), Some("=B4*2".to_string()))
        );

        // A direct write in a mixed structural batch is a deliberate edit:
        // engine truth wholesale, even when the new formula fails to parse
        // (masking it with the stale cache would hide the failure).
        apply_operations(
            &model_id,
            "user",
            vec![
                SpreadsheetModelOperation::InsertRows {
                    sheet_name: "Alpha".to_string(),
                    row: 1,
                    count: 1,
                },
                set_cells("Alpha", &[("B5", None, Some("=NOPE(("))]),
            ],
        )
        .unwrap();
        assert_eq!(
            sheet_cell_row(&model_id, "Alpha", "B5").unwrap(),
            ("#ERROR!".to_string(), Some("=NOPE((".to_string()))
        );
        assert_eq!(
            sheet_cell_row(&model_id, "Alpha", "B6").unwrap(),
            ("16".to_string(), Some("=B5*2".to_string()))
        );

        evict_session(&model_id);
    }

    /// An empty-string formula result is a typed value on every read-back
    /// path — a direct write, a recalculated dependent, and a structural
    /// shift — because the calculation adapter owns the distinction.
    #[test]
    fn empty_string_formula_results_stay_typed_values_across_read_backs() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![SpreadsheetModelSheetInput {
                name: "Data".to_string(),
                rows: vec![vec!["1".to_string()]],
                formulas: BTreeMap::new(),
                number_formats: BTreeMap::new(),
                start_row: Some(1),
                start_column: Some(1),
            }],
        );
        let value_json = |cell: &str| {
            query_model(
                &model_id,
                &format!(
                    "SELECT value_json FROM cells WHERE sheet_name = 'Data' AND cell_ref = '{cell}'"
                ),
                1,
            )
            .unwrap()
            .rows
            .first()
            .map(|row| row[0].clone())
        };
        apply_operations(
            &model_id,
            "user",
            vec![set_cells(
                "Data",
                &[("B1", None, Some("=IF(A1=1,\"\",A1)"))],
            )],
        )
        .unwrap();
        assert_eq!(value_json("B1"), Some(json!("\"\"")));
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Data", &[("A1", Some(json!(2)), None)])],
        )
        .unwrap();
        assert_eq!(value_json("B1"), Some(json!("2")));
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Data", &[("A1", Some(json!(1)), None)])],
        )
        .unwrap();
        assert_eq!(value_json("B1"), Some(json!("\"\"")));
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: "Data".to_string(),
                row: 1,
                count: 1,
            }],
        )
        .unwrap();
        assert_eq!(value_json("B2"), Some(json!("\"\"")));
        evict_session(&model_id);
    }

    /// Sibling of the shift-aware pre-image fix above: committed cells the
    /// engine cannot represent (empty-string text cells never hydrate, so
    /// they exist only in the projection mirror) must ride a structural
    /// batch's shifts to their post addresses. Pre-fix, the full diff
    /// treated their missing read-back as a deletion and a single row
    /// insert silently dropped them from the projection and the export.
    /// Structural deletes must still destroy them, and a direct write to
    /// the shifted address still takes engine truth.
    #[test]
    fn structural_diff_retains_shifted_engine_unrepresentable_cells() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        // A2 holds an empty-string text cell with a number format — the
        // donated-corpus shape import materializes but hydration cannot
        // feed to IronCalc.
        let model_id = model_with(
            dir.path(),
            vec![SpreadsheetModelSheetInput {
                name: "Data".to_string(),
                rows: vec![
                    vec!["Header".to_string(), "x".to_string()],
                    vec![String::new(), "keep".to_string()],
                    vec!["5".to_string(), "y".to_string()],
                ],
                formulas: BTreeMap::new(),
                number_formats: BTreeMap::from([("A2".to_string(), "@".to_string())]),
                start_row: Some(1),
                start_column: Some(1),
            }],
        );
        assert_eq!(
            sheet_cell_row(&model_id, "Data", "A2").unwrap(),
            (String::new(), None),
            "the empty-string cell must materialize into the projection"
        );

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: "Data".to_string(),
                row: 2,
                count: 2,
            }],
        )
        .unwrap();
        assert_eq!(
            sheet_cell_row(&model_id, "Data", "A4").unwrap(),
            (String::new(), None),
            "the unrepresentable cell must survive at its shifted address"
        );
        assert!(
            sheet_cell_row(&model_id, "Data", "A2").is_none(),
            "the pre-shift address must be vacated"
        );
        // Representable neighbours took the ordinary read-back path.
        assert_eq!(
            sheet_cell_row(&model_id, "Data", "A5").unwrap(),
            ("5".to_string(), None)
        );

        // A direct write to the shifted address is a deliberate edit:
        // engine truth wins, even when the write clears the cell.
        apply_operations(
            &model_id,
            "user",
            vec![
                SpreadsheetModelOperation::InsertRows {
                    sheet_name: "Data".to_string(),
                    row: 1,
                    count: 1,
                },
                set_cells("Data", &[("B5", None, None)]),
            ],
        )
        .unwrap();
        assert_eq!(
            sheet_cell_row(&model_id, "Data", "A5").unwrap(),
            (String::new(), None),
            "the untouched unrepresentable cell keeps riding shifts"
        );
        assert!(
            sheet_cell_row(&model_id, "Data", "B5").is_none(),
            "a direct clear of the shifted neighbour must not be masked"
        );

        // A structural delete of the band destroys the cell for real: the
        // row below shifts up into its place and no empty-string cell
        // survives anywhere in the projection.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Data".to_string(),
                row: 5,
                count: 1,
            }],
        )
        .unwrap();
        assert_eq!(
            sheet_cell_row(&model_id, "Data", "A5").unwrap(),
            ("5".to_string(), None)
        );
        let empties = query_model(
            &model_id,
            "SELECT cell_ref FROM cells WHERE display_value = ''",
            10,
        )
        .unwrap();
        assert!(
            empties.rows.is_empty(),
            "a deleted band must take the unrepresentable cell with it: {:?}",
            empties.rows
        );

        evict_session(&model_id);
    }

    /// Undo sibling of the structural-diff gap above: a structural delete
    /// destroys the unparseable-formula cell, so undo restores it via
    /// inverse `SetCells` pre-images — DIRECT writes, which both diff
    /// paths read back raw from the engine. The engine evaluates the
    /// faithfully restored text to its private #ERROR! marker, the
    /// projection recorded the marker over the committed cache, and
    /// surgery exports such a cell as literal shared-string text even
    /// though the ledger round-tripped the formula bytes exactly. The
    /// restore op carries the committed cache (value alongside formula);
    /// the diff must keep it when the engine cannot evaluate restored
    /// formula text it did not rewrite.
    #[test]
    fn undo_of_structural_delete_restores_committed_unparseable_formula_caches() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet(
                    "Alpha",
                    &["3", "8", "16"],
                    &[("B2", "=SUM('Alpha'!A1:Beta!A1)"), ("B3", "=B2*2")],
                ),
                simple_sheet("Beta", &["4"], &[]),
            ],
        );

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Alpha".to_string(),
                row: 2,
                count: 1,
            }],
        )
        .unwrap();
        assert!(sheet_cell_row(&model_id, "Alpha", "B3").is_none());

        undo(&model_id).unwrap();
        // The destroyed cell returns with its committed cached display and
        // raw formula text — not the engine's private failure marker.
        assert_eq!(
            sheet_cell_row(&model_id, "Alpha", "B2").unwrap(),
            (
                "8".to_string(),
                Some("=SUM('Alpha'!A1:Beta!A1)".to_string())
            )
        );
        // The poisoned dependent's formula pre-image restores its
        // committed cache too (its engine value is the same marker).
        assert_eq!(
            sheet_cell_row(&model_id, "Alpha", "B3").unwrap(),
            ("16".to_string(), Some("=B2*2".to_string()))
        );

        // Same corruption class through the cell-batch diff path:
        // overwrite the unparseable formula with a plain value, then undo
        // the overwrite.
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Alpha", &[("B2", Some(json!(5)), None)])],
        )
        .unwrap();
        assert_eq!(
            sheet_cell_row(&model_id, "Alpha", "B2").unwrap(),
            ("5".to_string(), None)
        );
        undo(&model_id).unwrap();
        assert_eq!(
            sheet_cell_row(&model_id, "Alpha", "B2").unwrap(),
            (
                "8".to_string(),
                Some("=SUM('Alpha'!A1:Beta!A1)".to_string())
            )
        );

        evict_session(&model_id);
    }

    #[test]
    fn cross_model_sheet_transfer_preserves_cells_formulas_and_move_semantics() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let source_model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Data", &["7"], &[("C1", "=B1*2")]),
                simple_sheet("Keep", &["9"], &[]),
            ],
        );
        let target_model_id = model_with(dir.path(), vec![simple_sheet("Existing", &["1"], &[])]);

        let copied = transfer_sheet(
            &source_model_id,
            &target_model_id,
            "Data",
            None,
            false,
            "user",
        )
        .unwrap();
        assert_eq!(copied.target_sheet_name, "Data");
        assert!(copied.source.is_none());
        assert_eq!(copied.target.sheet_names, vec!["Existing", "Data"]);
        assert_eq!(
            sheet_cell_row(&target_model_id, "Data", "C1").unwrap(),
            ("14".to_string(), Some("=B1*2".to_string()))
        );
        assert!(sheet_cell_row(&source_model_id, "Data", "B1").is_some());

        let moved = transfer_sheet(
            &source_model_id,
            &target_model_id,
            "Data",
            Some(0),
            true,
            "user",
        )
        .unwrap();
        // Existing target name is preserved; the incoming sheet receives a
        // deterministic collision-free name.
        assert_eq!(moved.target_sheet_name, "Data (2)");
        assert_eq!(moved.target.sheet_names[0], "Data (2)");
        assert_eq!(moved.source.unwrap().sheet_names, vec!["Keep".to_string()]);
        assert_eq!(
            sheet_cell_row(&target_model_id, "Data (2)", "C1")
                .unwrap()
                .0,
            "14"
        );
        assert!(sheet_cell_row(&source_model_id, "Data", "B1").is_none());

        evict_session(&source_model_id);
        evict_session(&target_model_id);
    }

    #[test]
    fn oversized_batches_signal_refetch_instead_of_cell_lists() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);

        let edits: Vec<(String, Value)> = (1..=REFETCH_CELL_LIMIT + 1)
            .map(|index| (format!("A{index}"), json!(index)))
            .collect();
        let operation = SpreadsheetModelOperation::SetCells {
            sheet_name: "Sheet1".to_string(),
            cells: edits
                .iter()
                .map(|(cell_ref, value)| SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: cell_ref.clone(),
                    value: Some(value.clone()),
                    formula: None,
                    number_format: None,
                })
                .collect(),
        };
        let outcome = apply_operations(&model_id, "user", vec![operation]).unwrap();
        assert!(outcome.refetch);
        assert!(outcome.sheets.is_empty());
        assert!(outcome.changed_cell_count > REFETCH_CELL_LIMIT);
        let payload = crate::spreadsheet::cells_updated_payload(&outcome);
        assert_eq!(payload["refetch"], json!(true));
        assert_eq!(payload["sheets"], json!([]));
        // Canonical sheet order rides along even when cells are elided.
        assert_eq!(payload["sheetNames"], json!(["Sheet1"]));

        evict_session(&model_id);
    }

    fn triage_cell(
        sheet: &str,
        cell: &str,
        error: &str,
    ) -> error_triage::SpreadsheetErrorTriageCell {
        error_triage::SpreadsheetErrorTriageCell {
            sheet_name: sheet.to_string(),
            cell: cell.to_string(),
            error: error.to_string(),
        }
    }

    #[test]
    fn typed_unsupported_formula_caches_survive_delete_undo() {
        use crate::storage::spreadsheet_model::{
            create_model_streaming, SpreadsheetModelStreamCell, SpreadsheetModelStreamInput,
            SpreadsheetModelStreamSheet,
        };
        use calamine::{Data, Reader};
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let context = SpreadsheetOperationContext::default();
        let created = create_model_streaming(
            dir.path(),
            SpreadsheetModelStreamInput {
                project_id: None,
                session_id: None,
                title: "Unsupported caches".into(),
                source_path: None,
                format: "xlsx".into(),
                sheets: vec![SpreadsheetModelStreamSheet {
                    name: "Sheet1".into(),
                    start_row: 1,
                    start_column: 1,
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
            &context,
            |sink| {
                for (column, kind) in [(1, "e"), (2, "s")] {
                    sink(SpreadsheetModelStreamCell {
                        sheet_index: 0,
                        row: 1,
                        column,
                        display_value: Some("#DIV/0!".into()),
                        value_json: Some(json!("#DIV/0!")),
                        value_type: Some(kind.into()),
                        formula: Some("=nope(1)".into()),
                        number_format: None,
                        style: None,
                    })?;
                }
                Ok(())
            },
        )
        .unwrap();
        let model_id = created.model_id;
        session_for(&model_id).unwrap();
        let before = query_model(
            &model_id,
            "SELECT cell_ref, value_json, value_type, formula FROM cells ORDER BY cell_ref",
            20,
        )
        .unwrap()
        .rows;
        assert_eq!(before[0][2], json!("e"));
        assert_eq!(before[1][2], json!("s"));
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Sheet1".into(),
                row: 1,
                count: 1,
            }],
        )
        .unwrap();
        undo(&model_id).unwrap();
        assert_eq!(
            query_model(
                &model_id,
                "SELECT cell_ref, value_json, value_type, formula FROM cells ORDER BY cell_ref",
                20
            )
            .unwrap()
            .rows,
            before
        );
        evict_session(&model_id);
        session_for(&model_id).unwrap();
        assert_eq!(
            query_model(
                &model_id,
                "SELECT cell_ref, value_json, value_type, formula FROM cells ORDER BY cell_ref",
                20
            )
            .unwrap()
            .rows,
            before
        );
        let path = dir.path().join("unsupported-cache-types.xlsx");
        crate::spreadsheet::export_model_xlsx(&model_id, None, &path, false).unwrap();
        let mut workbook = crate::spreadsheet::open_calamine_workbook(&path).unwrap();
        let values = workbook.worksheet_range("Sheet1").unwrap();
        assert_eq!(
            values.get_value((0, 0)),
            Some(&Data::Error(calamine::CellErrorType::Div0))
        );
        assert_eq!(
            values.get_value((0, 1)),
            Some(&Data::String("#DIV/0!".into()))
        );
        evict_session(&model_id);
    }

    #[test]
    fn typed_formula_text_private_markers_recalculate_and_export() {
        use calamine::{Data, Reader};
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let formula = r##"=IF(B1=1,"#ERROR!","okay")"##;
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["2"], &[("D1", formula)])],
        );
        session_for(&model_id).unwrap();
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("B1", Some(json!(1)), None)])],
        )
        .unwrap();
        assert!(outcome.error_triage.is_none());
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "D1").unwrap().0,
            "#ERROR!"
        );
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: "Sheet1".into(),
                row: 1,
                count: 1,
            }],
        )
        .unwrap();
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "D2").unwrap().0,
            "#ERROR!"
        );
        undo(&model_id).unwrap();
        apply_operations(
            &model_id,
            "user",
            vec![set_cells(
                "Sheet1",
                &[("D1", Some(json!("stale")), Some(formula))],
            )],
        )
        .unwrap();
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "D1").unwrap().0,
            "#ERROR!"
        );
        let path = dir.path().join("private-marker-text.xlsx");
        crate::spreadsheet::export_model_xlsx(&model_id, None, &path, false).unwrap();
        let mut workbook = crate::spreadsheet::open_calamine_workbook(&path).unwrap();
        assert_eq!(
            workbook
                .worksheet_range("Sheet1")
                .unwrap()
                .get_value((0, 3)),
            Some(&Data::String("#ERROR!".into()))
        );
        assert!(workbook
            .worksheet_formula("Sheet1")
            .unwrap()
            .get_value((0, 3))
            .unwrap()
            .contains("IF("));
        evict_session(&model_id);
    }

    #[test]
    fn typed_errors_and_same_spelling_text_survive_undo_hydration_and_export() {
        use crate::storage::spreadsheet_grid::fetch_range;
        use calamine::{Data, Reader};
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        for cold in [false, true] {
            let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
            let outcome = apply_operations(
                &model_id,
                "user",
                vec![set_cells(
                    "Sheet1",
                    &[
                        ("D1", Some(json!("'#VALUE!")), None),
                        ("D2", None, Some("=\"#VALUE!\"")),
                        ("D3", Some(json!("#VALUE!")), None),
                        ("D4", None, Some("=1/0")),
                        ("E1", None, Some("=ISERROR(D1)")),
                        ("E2", None, Some("=ISERROR(D2)")),
                        ("E3", None, Some("=ISERROR(D3)")),
                    ],
                )],
            )
            .unwrap();
            let triage = outcome.error_triage.unwrap();
            assert_eq!(triage.new.len(), 2, "only the constant and formula errors");
            let assert_types = |id: &str| {
                let grid = fetch_range(id, 0, 1, 4, 4, 5).unwrap();
                for (row, kind) in [(1, "s"), (2, "s"), (3, "e"), (4, "e")] {
                    assert_eq!(
                        grid.cells
                            .iter()
                            .find(|cell| cell.r == row && cell.c == 4)
                            .unwrap()
                            .t,
                        Some(kind)
                    );
                }
                for (row, expected) in [(1, "FALSE"), (2, "FALSE"), (3, "TRUE")] {
                    assert_eq!(
                        grid.cells
                            .iter()
                            .find(|cell| cell.r == row && cell.c == 5)
                            .unwrap()
                            .v,
                        expected
                    );
                }
                let diagnostics = query_model(id, "SELECT cell_ref FROM diagnostics WHERE diagnostic_kind = 'formula_error' ORDER BY cell_ref", 20).unwrap();
                assert_eq!(diagnostics.rows, vec![vec![json!("D4")]]);
            };
            assert_types(&model_id);
            if cold {
                install_lazy_session_for_test(&model_id).unwrap();
            }
            let changed = apply_operations(
                &model_id,
                "user",
                vec![set_cells(
                    "Sheet1",
                    &[("D3", Some(json!("'#VALUE!")), None)],
                )],
            )
            .unwrap();
            assert!(
                changed.changed_cell_count >= 1,
                "same JSON value but a different type must be recorded"
            );
            assert_eq!(
                changed.error_triage.unwrap().resolved,
                vec![triage_cell("Sheet1", "D3", "#VALUE!")]
            );
            assert_eq!(
                fetch_range(&model_id, 0, 3, 3, 4, 4).unwrap().cells[0].t,
                Some("s")
            );
            undo(&model_id).unwrap();
            assert_types(&model_id);
            redo(&model_id).unwrap();
            assert_eq!(
                fetch_range(&model_id, 0, 3, 3, 4, 4).unwrap().cells[0].t,
                Some("s")
            );
            undo(&model_id).unwrap();
            let before = full_state(&model_id);
            restore_model_from_events(&model_id, None).unwrap();
            assert_eq!(full_state(&model_id), before);
            evict_session(&model_id);
            session_for(&model_id).unwrap();
            assert_types(&model_id);

            let rebuilt = dir.path().join(format!("typed-{cold}.xlsx"));
            crate::spreadsheet::export_model_xlsx(&model_id, None, &rebuilt, false).unwrap();
            let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
                crate::spreadsheet::SpreadsheetFileImportRequest {
                    model_root: &dir.path().join("imported"),
                    path: &rebuilt,
                    project_id: None,
                    session_id: None,
                    title: "Typed values".into(),
                },
                &SpreadsheetOperationContext::default(),
            )
            .unwrap()
            .unwrap();
            session_for(&imported.model_id).unwrap();
            assert_types(&imported.model_id);
            let retained = dir.path().join(format!("retained-{cold}.xlsx"));
            crate::spreadsheet::export_model_xlsx(&imported.model_id, None, &retained, false)
                .unwrap();
            for path in [&rebuilt, &retained] {
                let mut workbook = crate::spreadsheet::open_calamine_workbook(path).unwrap();
                let values = workbook.worksheet_range("Sheet1").unwrap();
                assert_eq!(
                    values.get_value((0, 3)),
                    Some(&Data::String("#VALUE!".into()))
                );
                assert_eq!(
                    values.get_value((1, 3)),
                    Some(&Data::String("#VALUE!".into()))
                );
                assert_eq!(
                    values.get_value((2, 3)),
                    Some(&Data::Error(calamine::CellErrorType::Value))
                );
                assert_eq!(
                    values.get_value((3, 3)),
                    Some(&Data::Error(calamine::CellErrorType::Div0))
                );
                let formulas = workbook.worksheet_formula("Sheet1").unwrap();
                assert_eq!(
                    formulas.get_value((1, 3)).map(String::as_str),
                    Some("\"#VALUE!\"")
                );
                assert_eq!(
                    formulas.get_value((2, 3)).map(String::as_str),
                    Some(""),
                    "constant error must remain a constant"
                );
            }
            evict_session(&model_id);
            evict_session(&imported.model_id);
        }
    }

    /// SL5 (a): a batch that introduces an error value reports it `new` in
    /// the outcome's structured triage AND in the one-line summary, with
    /// empty buckets elided from the wire.
    #[test]
    fn introduced_errors_are_triaged_new() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1", "2"], &[])]);

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("B4", None, Some("=1/0"))])],
        )
        .unwrap();
        let triage = outcome.error_triage.as_ref().expect("triage present");
        assert_eq!(triage.new, vec![triage_cell("Sheet1", "B4", "#DIV/0!")]);
        assert!(triage.resolved.is_empty());
        assert!(triage.preexisting.is_empty());
        assert!(
            triage.summary.contains("1 new (Sheet1!B4 #DIV/0!)"),
            "{}",
            triage.summary
        );

        // Wire shape: camelCase field, empty buckets and zero counts absent.
        let json = serde_json::to_value(&outcome).unwrap();
        assert_eq!(json["errorTriage"]["new"][0]["cell"], json!("B4"));
        assert_eq!(json["errorTriage"]["new"][0]["error"], json!("#DIV/0!"));
        assert!(json["errorTriage"].get("resolved").is_none());
        assert!(json["errorTriage"].get("newOmitted").is_none());

        evict_session(&model_id);
    }

    /// SL5 (b): a batch that fixes an existing error reports it `resolved`
    /// (the pre-batch mirror holds the reconciled `#DIV/0!` by the time the
    /// fix batch diffs).
    #[test]
    fn fixing_an_existing_error_is_triaged_resolved() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["1"], &[("B3", "=1/0")])],
        );

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("B3", Some(json!(5)), None)])],
        )
        .unwrap();
        let triage = outcome.error_triage.as_ref().expect("triage present");
        assert_eq!(
            triage.resolved,
            vec![triage_cell("Sheet1", "B3", "#DIV/0!")]
        );
        assert!(triage.new.is_empty());
        assert!(triage.preexisting.is_empty());
        assert!(
            triage.summary.contains("1 resolved (Sheet1!B3 #DIV/0!)"),
            "{}",
            triage.summary
        );

        evict_session(&model_id);
    }

    /// SL5 (c): an untouched preexisting error elsewhere never enters the
    /// triage (empty triage means NO field, zero noise), while a dirtied
    /// cell that stays an error is `preexisting` — never `new`.
    #[test]
    fn untouched_errors_stay_out_and_dirtied_ones_are_preexisting() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["1", "2"], &[("D9", "=1/0")])],
        );

        // B1 has no dependents; D9's error is untouched and unreported.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("B1", Some(json!(10)), None)])],
        )
        .unwrap();
        assert!(outcome.error_triage.is_none(), "clean batch adds no noise");
        assert!(serde_json::to_value(&outcome)
            .unwrap()
            .get("errorTriage")
            .is_none());
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "D9").unwrap().0,
            "#DIV/0!"
        );

        // Rewriting the erroring formula dirties the cell; still an error,
        // so it is preexisting, not new + resolved.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("D9", None, Some("=2/0"))])],
        )
        .unwrap();
        let triage = outcome.error_triage.as_ref().expect("triage present");
        assert_eq!(
            triage.preexisting,
            vec![triage_cell("Sheet1", "D9", "#DIV/0!")]
        );
        assert!(triage.new.is_empty());
        assert!(triage.resolved.is_empty());

        evict_session(&model_id);
    }

    /// SL5 (d): a row insert SHIFTS an existing error cell; the triage must
    /// follow the shift and report it `preexisting` at its new address —
    /// never new + resolved (spreadsheet-mcp's blind spot).
    #[test]
    fn row_insert_shifts_keep_a_moved_error_preexisting() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet(
                "Sheet1",
                &["1", "2", "3", "4"],
                &[("B5", "=1/0")],
            )],
        );

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: "Sheet1".to_string(),
                row: 1,
                count: 1,
            }],
        )
        .unwrap();
        let triage = outcome.error_triage.as_ref().expect("triage present");
        assert_eq!(
            triage.preexisting,
            vec![triage_cell("Sheet1", "B6", "#DIV/0!")],
            "the moved error is preexisting at its shifted address"
        );
        assert!(triage.new.is_empty(), "a moved error is not new");
        assert!(triage.resolved.is_empty(), "a moved error is not resolved");

        evict_session(&model_id);
    }

    /// SL5 (d) continued: deleting the rows that HOLD an error resolves it.
    /// The destroyed cell shifts to no post address, so this pins the
    /// deleted-band mirror scan (invisible in the address-keyed diff).
    #[test]
    fn deleting_an_error_cells_row_resolves_it() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet(
                "Sheet1",
                &["1", "2", "3", "4"],
                &[("B5", "=1/0")],
            )],
        );

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Sheet1".to_string(),
                row: 5,
                count: 1,
            }],
        )
        .unwrap();
        let triage = outcome.error_triage.as_ref().expect("triage present");
        assert_eq!(
            triage.resolved,
            vec![triage_cell("Sheet1", "B5", "#DIV/0!")],
            "an error destroyed with its row is resolved, reported at its pre-batch address"
        );
        assert!(triage.new.is_empty());
        assert!(triage.preexisting.is_empty());

        evict_session(&model_id);
    }

    /// SL5 (e): the refetch path. `refetch: true` elides the outcome's cell
    /// list, but the post-state is already in hand, so the scan still runs;
    /// the buckets cap with an explicit omitted count (no silent caps).
    #[test]
    fn refetch_sized_batches_still_scan_and_cap_the_triage() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);

        let total = REFETCH_CELL_LIMIT + 1;
        let operation = SpreadsheetModelOperation::SetCells {
            sheet_name: "Sheet1".to_string(),
            cells: (1..=total)
                .map(|index| SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: format!("A{index}"),
                    value: None,
                    formula: Some("=1/0".to_string()),
                    number_format: None,
                })
                .collect(),
        };
        let outcome = apply_operations(&model_id, "user", vec![operation]).unwrap();
        assert!(outcome.refetch);
        assert!(outcome.sheets.is_empty());

        let triage = outcome.error_triage.as_ref().expect("scan ran anyway");
        assert_eq!(triage.new.len(), error_triage::ERROR_TRIAGE_LIST_LIMIT);
        assert_eq!(
            triage.new_omitted,
            total - error_triage::ERROR_TRIAGE_LIST_LIMIT,
            "the cap must be explicit, never silent"
        );
        assert_eq!(triage.new[0], triage_cell("Sheet1", "A1", "#DIV/0!"));
        assert!(
            triage.summary.contains(&format!("{total} new")),
            "{}",
            triage.summary
        );
        assert!(triage.summary.contains("more"), "{}", triage.summary);

        evict_session(&model_id);
    }

    /// SL5 on the cold projection-island path: error triage works without
    /// hydrating a large model — new on introduction, resolved on fix —
    /// and the session stays cold throughout.
    #[test]
    fn cold_island_batches_triage_errors_without_hydrating() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1", "2"], &[])]);
        let session = install_lazy_session_for_test(&model_id).unwrap();

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("E1", None, Some("=1/0"))])],
        )
        .unwrap();
        assert!(!session.lock().hydrated, "must stay on the cold path");
        let triage = outcome.error_triage.as_ref().expect("triage present");
        assert_eq!(triage.new, vec![triage_cell("Sheet1", "E1", "#DIV/0!")]);

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("E1", None, Some("=42"))])],
        )
        .unwrap();
        assert!(!session.lock().hydrated, "must stay on the cold path");
        let triage = outcome.error_triage.as_ref().expect("triage present");
        assert_eq!(
            triage.resolved,
            vec![triage_cell("Sheet1", "E1", "#DIV/0!")]
        );
        assert!(triage.new.is_empty());

        evict_session(&model_id);
    }

    /// Finding 1: a mid-batch engine failure must not leave un-ledgered
    /// engine state behind. The session recovers to the last committed
    /// projection, no event is appended for the failed batch, and the next
    /// batch's outcome/event carries ONLY its own cells.
    #[test]
    fn failed_batch_recovers_session_and_scopes_next_event() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1", "2"], &[])]);
        // Warm the session and normalize the projection representation.
        let warm = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("D1", Some(json!(0)), None)])],
        )
        .unwrap();
        let before = semantic_state(&model_id);

        // Op 1 mutates the live engine, op 2 fails (unknown sheet).
        let error = apply_operations(
            &model_id,
            "user",
            vec![
                set_cells("Sheet1", &[("B1", Some(json!(50)), None)]),
                set_cells("Missing", &[("B1", Some(json!(1)), None)]),
            ],
        )
        .unwrap_err();
        assert!(error.to_string().contains("Missing"));

        // Committed state is untouched and the failed batch is not undoable.
        assert_eq!(semantic_state(&model_id), before);
        assert_eq!(undo_state(&model_id), (true, false));

        // The next batch must not inherit the orphaned B1=50: its outcome
        // (and therefore its ledger event post-state) lists only C1, and its
        // sequence proves the failed batch appended no event.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("C1", Some(json!(7)), None)])],
        )
        .unwrap();
        assert_eq!(outcome.sequence, warm.sequence + 1);
        let changed: Vec<(u32, u32)> = outcome
            .sheets
            .iter()
            .flat_map(|sheet| sheet.cells.iter().map(|cell| (cell.r, cell.c)))
            .collect();
        assert_eq!(changed, vec![(1, 3)]);
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "B1").unwrap().0, "1");

        evict_session(&model_id);
    }

    /// Finding 2a: deleting a sheet drops its comments from the projection;
    /// the recorded inverse must restore them on undo.
    #[test]
    fn undo_delete_sheet_restores_comments() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Data", &["5"], &[]),
                simple_sheet("Calc", &["1"], &[]),
            ],
        );
        apply_operations(
            &model_id,
            "agent",
            vec![SpreadsheetModelOperation::AddComment {
                sheet: "Data".to_string(),
                cell: "B1".to_string(),
                body: "checked against filing".to_string(),
                author: Some("reviewer".to_string()),
            }],
        )
        .unwrap();

        let deleted = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteSheet {
                name: "Data".to_string(),
            }],
        )
        .unwrap();
        assert_eq!(deleted.sheet_names, vec!["Calc".to_string()]);
        let comments =
            query_model(&model_id, "SELECT cell_ref, author, body FROM comments", 10).unwrap();
        assert_eq!(comments.row_count, 0);

        let outcome = undo(&model_id).unwrap();
        assert_eq!(
            outcome.sheet_names,
            vec!["Data".to_string(), "Calc".to_string()]
        );
        let comments =
            query_model(&model_id, "SELECT cell_ref, author, body FROM comments", 10).unwrap();
        assert_eq!(
            comments.rows,
            vec![vec![
                json!("B1"),
                json!("reviewer"),
                json!("checked against filing"),
            ]]
        );

        evict_session(&model_id);
    }

    /// Finding 2b: structural edits move cells, so comment anchors move with
    /// them — and comments in a deleted band come back on undo.
    #[test]
    fn structural_edits_shift_comment_anchors_and_undo_restores() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1", "2"], &[])]);
        let comment_ref = |model_id: &str| {
            query_model(model_id, "SELECT cell_ref FROM comments", 10)
                .unwrap()
                .rows
                .first()
                .map(|row| row[0].as_str().unwrap().to_string())
        };
        apply_operations(
            &model_id,
            "agent",
            vec![SpreadsheetModelOperation::AddComment {
                sheet: "Sheet1".to_string(),
                cell: "B5".to_string(),
                body: "anchor".to_string(),
                author: None,
            }],
        )
        .unwrap();

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: "Sheet1".to_string(),
                row: 1,
                count: 2,
            }],
        )
        .unwrap();
        assert_eq!(comment_ref(&model_id).as_deref(), Some("B7"));

        undo(&model_id).unwrap();
        assert_eq!(comment_ref(&model_id).as_deref(), Some("B5"));

        // Deleting the anchored row removes the comment; undo restores it.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Sheet1".to_string(),
                row: 5,
                count: 1,
            }],
        )
        .unwrap();
        assert_eq!(comment_ref(&model_id), None);
        undo(&model_id).unwrap();
        assert_eq!(comment_ref(&model_id).as_deref(), Some("B5"));

        // Column axis uses the same mapping.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertCols {
                sheet_name: "Sheet1".to_string(),
                col: 1,
                count: 1,
            }],
        )
        .unwrap();
        assert_eq!(comment_ref(&model_id).as_deref(), Some("C5"));

        evict_session(&model_id);
    }

    /// Finding 2c: an engine upsert of a cell must not sever its provenance
    /// columns — source/assumption links change through their own operations.
    #[test]
    fn engine_upsert_preserves_cell_provenance() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        apply_operations(
            &model_id,
            "agent",
            vec![SpreadsheetModelOperation::AttachSource {
                sheet: "Sheet1".to_string(),
                cell: "B1".to_string(),
                title: "10-K".to_string(),
                uri: Some("https://example.com/10k".to_string()),
                source_type: Some("web".to_string()),
                anchor: None,
                excerpt: None,
            }],
        )
        .unwrap();
        let source_id = |model_id: &str| {
            query_model(
                model_id,
                "SELECT source_id FROM cells WHERE cell_ref = 'B1'",
                10,
            )
            .unwrap()
            .rows[0][0]
                .clone()
        };
        let attached = source_id(&model_id);
        assert!(attached.is_string());

        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("B1", Some(json!(5)), None)])],
        )
        .unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "B1").unwrap().0, "5");
        assert_eq!(source_id(&model_id), attached);

        evict_session(&model_id);
    }

    #[test]
    fn value_and_source_batch_undoes_and_redoes_atomically() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        let outcome = apply_operations(
            &model_id,
            "agent:run-1",
            vec![
                set_cells("Sheet1", &[("B1", Some(json!(42)), None)]),
                SpreadsheetModelOperation::AttachSource {
                    sheet: "Sheet1".to_string(),
                    cell: "B1".to_string(),
                    title: "Consensus estimate".to_string(),
                    uri: Some("https://example.com/estimate".to_string()),
                    source_type: Some("web".to_string()),
                    anchor: Some(json!({ "table": "FY27 estimates", "row": "Revenue" })),
                    excerpt: Some("Median analyst estimate".to_string()),
                },
            ],
        )
        .unwrap();
        assert!(
            outcome.refetch,
            "source changes must refresh viewport chips"
        );
        let fetched =
            crate::storage::spreadsheet_grid::fetch_range(&model_id, 0, 1, 2, 1, 2).unwrap();
        let b1 = fetched
            .cells
            .iter()
            .find(|cell| cell.r == 1 && cell.c == 2)
            .unwrap();
        assert_eq!(b1.v, "42");
        assert_eq!(
            b1.src.as_ref().map(|source| source.title.as_str()),
            Some("Consensus estimate")
        );
        assert!(
            b1.src
                .as_ref()
                .is_some_and(|source| !source.retrieved_at.is_empty()),
            "viewport provenance must carry its persisted retrieval timestamp"
        );

        let undone = undo(&model_id).unwrap();
        assert!(undone.refetch);
        let fetched =
            crate::storage::spreadsheet_grid::fetch_range(&model_id, 0, 1, 2, 1, 2).unwrap();
        let b1 = fetched
            .cells
            .iter()
            .find(|cell| cell.r == 1 && cell.c == 2)
            .unwrap();
        assert_eq!(b1.v, "1");
        assert!(b1.src.is_none());
        assert_eq!(
            query_model(&model_id, "SELECT COUNT(*) FROM sources", 10)
                .unwrap()
                .rows[0][0],
            json!(0)
        );

        let redone = redo(&model_id).unwrap();
        assert!(redone.refetch);
        let fetched =
            crate::storage::spreadsheet_grid::fetch_range(&model_id, 0, 1, 2, 1, 2).unwrap();
        let b1 = fetched
            .cells
            .iter()
            .find(|cell| cell.r == 1 && cell.c == 2)
            .unwrap();
        assert_eq!(b1.v, "42");
        assert!(b1.src.is_some());

        // The inspector addresses the stable original batch after redo,
        // but must use the redo event's newly materialized source id.
        evict_session(&model_id);
        revert_batch(&model_id, outcome.sequence, "user").unwrap();
        let fetched =
            crate::storage::spreadsheet_grid::fetch_range(&model_id, 0, 1, 2, 1, 2).unwrap();
        let b1 = fetched
            .cells
            .iter()
            .find(|cell| cell.r == 1 && cell.c == 2)
            .unwrap();
        assert_eq!(b1.v, "1");
        assert!(b1.src.is_none());
        evict_session(&model_id);
    }

    #[test]
    fn clearing_a_sourced_cell_and_removing_its_source_keeps_replay_usable() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        for rename in [false, true] {
            let dir = tempdir().unwrap();
            let final_sheet = if rename { "Renamed" } else { "Sheet1" };
            let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
            apply_operations(
                &model_id,
                "user",
                vec![SpreadsheetModelOperation::AttachSource {
                    sheet: "Sheet1".into(),
                    cell: "B1".into(),
                    title: "Original source".into(),
                    uri: Some("https://example.com/source".into()),
                    source_type: None,
                    anchor: None,
                    excerpt: Some("Supporting source text".into()),
                }],
            )
            .unwrap();
            crate::spreadsheet::warm_session(&model_id).unwrap();
            let before = semantic_state(&model_id);
            let remove = || SpreadsheetModelOperation::RemoveSource {
                sheet: "Sheet1".into(),
                cell: "B1".into(),
            };
            for conflicting in [
                vec![remove(), remove()],
                vec![
                    SpreadsheetModelOperation::AttachSource {
                        sheet: "Sheet1".into(),
                        cell: "B1".into(),
                        title: "Replacement".into(),
                        uri: None,
                        source_type: None,
                        anchor: None,
                        excerpt: None,
                    },
                    remove(),
                ],
            ] {
                let previous_batches = list_change_batches(&model_id).unwrap().len();
                assert!(apply_operations(&model_id, "user", conflicting)
                    .unwrap_err()
                    .to_string()
                    .contains("earlier in this batch"));
                assert_eq!(
                    list_change_batches(&model_id).unwrap().len(),
                    previous_batches
                );
                assert_eq!(
                    query_model(&model_id, "SELECT title FROM sources", 10)
                        .unwrap()
                        .rows,
                    vec![vec![json!("Original source")]]
                );
            }
            // Real QA failure: this valid cleanup batch used to append, then fail
            // RemoveSource because the engine's post-state had already removed B1.
            let mut cleanup = vec![set_cells("Sheet1", &[("B1", Some(json!("")), None)])];
            if rename {
                cleanup.push(SpreadsheetModelOperation::RenameSheet {
                    old: "Sheet1".into(),
                    new: final_sheet.into(),
                });
            }
            cleanup.push(SpreadsheetModelOperation::RemoveSource {
                sheet: final_sheet.into(),
                cell: "B1".into(),
            });
            apply_operations(&model_id, "user", cleanup)
                .expect("a cleared source cell must not poison the durable ledger");
            assert_eq!(
                query_model(&model_id, "SELECT COUNT(*) FROM sources", 10)
                    .unwrap()
                    .rows[0][0],
                json!(0)
            );
            undo(&model_id).unwrap();
            assert_eq!(semantic_state(&model_id), before);
            assert_eq!(query_model(&model_id, "SELECT s.title FROM cells c JOIN sources s ON s.id = c.source_id WHERE c.cell_ref = 'B1'", 10).unwrap().rows, vec![vec![json!("Original source")]]);
            redo(&model_id).unwrap();
            assert_eq!(
                query_model(&model_id, "SELECT COUNT(*) FROM sources", 10)
                    .unwrap()
                    .rows[0][0],
                json!(0)
            );
            let committed = full_state(&model_id);
            restore_model_from_events(&model_id, None).unwrap();
            evict_session(&model_id);
            assert_eq!(full_state(&model_id), committed);
            let before_invalid = list_change_batches(&model_id).unwrap().len();
            let error = apply_operations(
                &model_id,
                "user",
                vec![SpreadsheetModelOperation::RemoveSource {
                    sheet: final_sheet.into(),
                    cell: "B1".into(),
                }],
            )
            .unwrap_err();
            assert!(error.to_string().contains("No source is attached"));
            assert_eq!(
                list_change_batches(&model_id).unwrap().len(),
                before_invalid
            );
            // Later independent formatting failed on the same poisoned replay.
            apply_operations(
                &model_id,
                "user",
                vec![SpreadsheetModelOperation::SetColumnWidth {
                    sheet_name: final_sheet.into(),
                    col: 1,
                    width: 42.0,
                }],
            )
            .unwrap();
            evict_session(&model_id);
        }
    }

    #[test]
    fn removing_a_cleared_source_keeps_a_copied_sheets_provenance() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::AttachSource {
                sheet: "Sheet1".into(),
                cell: "B1".into(),
                title: "Shared source".into(),
                uri: None,
                source_type: None,
                anchor: None,
                excerpt: None,
            }],
        )
        .unwrap();
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::CopySheet {
                source: "Sheet1".into(),
                name: "Copy".into(),
                index: 1,
            }],
        )
        .unwrap();
        let copied_source = || {
            query_model(&model_id,
            "SELECT s.id, s.title FROM cells c JOIN sources s ON s.model_id = c.model_id AND s.id = c.source_id WHERE c.sheet_name = 'Copy' AND c.cell_ref = 'B1'", 10).unwrap().rows
        };
        let retained = copied_source();
        assert_eq!(retained.len(), 1);
        apply_operations(
            &model_id,
            "user",
            vec![
                set_cells("Sheet1", &[("B1", Some(json!("")), None)]),
                SpreadsheetModelOperation::RemoveSource {
                    sheet: "Sheet1".into(),
                    cell: "B1".into(),
                },
            ],
        )
        .unwrap();
        assert_eq!(copied_source(), retained);
        undo(&model_id).unwrap();
        assert_eq!(copied_source(), retained);
        redo(&model_id).unwrap();
        assert_eq!(copied_source(), retained);
        restore_model_from_events(&model_id, None).unwrap();
        evict_session(&model_id);
        assert_eq!(copied_source(), retained);
    }

    #[test]
    fn remove_source_is_undoable_and_redo_resolves_the_restored_source() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::AttachSource {
                sheet: "Sheet1".to_string(),
                cell: "B1".to_string(),
                title: "Original source".to_string(),
                uri: None,
                source_type: Some("note".to_string()),
                anchor: Some(json!({ "kind": "manual_cell_source" })),
                excerpt: Some("Supporting quote".to_string()),
            }],
        )
        .unwrap();

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::RemoveSource {
                sheet: "Sheet1".to_string(),
                cell: "B1".to_string(),
            }],
        )
        .unwrap();
        let fetched =
            crate::storage::spreadsheet_grid::fetch_range(&model_id, 0, 1, 2, 1, 2).unwrap();
        assert!(fetched
            .cells
            .iter()
            .find(|cell| cell.r == 1 && cell.c == 2)
            .unwrap()
            .src
            .is_none());

        undo(&model_id).unwrap();
        let restored =
            crate::storage::spreadsheet_grid::fetch_range(&model_id, 0, 1, 2, 1, 2).unwrap();
        assert_eq!(
            restored
                .cells
                .iter()
                .find(|cell| cell.r == 1 && cell.c == 2)
                .unwrap()
                .src
                .as_ref()
                .map(|source| source.title.as_str()),
            Some("Original source")
        );

        redo(&model_id).unwrap();
        let fetched =
            crate::storage::spreadsheet_grid::fetch_range(&model_id, 0, 1, 2, 1, 2).unwrap();
        assert!(fetched
            .cells
            .iter()
            .find(|cell| cell.r == 1 && cell.c == 2)
            .unwrap()
            .src
            .is_none());
        evict_session(&model_id);
    }

    #[test]
    fn change_inspector_history_is_restart_safe_and_reverts_only_the_latest_batch() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        let first = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("B1", Some(json!(2)), None)])],
        )
        .unwrap();
        let second = apply_operations(
            &model_id,
            "agent:run-2",
            vec![set_cells("Sheet1", &[("B1", Some(json!(3)), None)])],
        )
        .unwrap();
        let history = list_change_batches(&model_id).unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].previous_cell_values[&0][0].as_f64(), Some(1.0));
        assert_eq!(history[1].previous_cell_values[&0][0].as_f64(), Some(2.0));
        assert!(!history[0].can_revert);
        assert!(history[1].can_revert);
        assert_eq!(history[1].actor, "agent:run-2");

        evict_session(&model_id);
        let error = revert_batch(&model_id, first.sequence, "user").unwrap_err();
        assert!(error.to_string().contains("latest active"));
        revert_batch(&model_id, second.sequence, "user").unwrap();
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "B1").unwrap().0, "2");
        let history = list_change_batches(&model_id).unwrap();
        assert!(history[0].can_revert);
        assert!(!history[1].active);
        assert_eq!(history[1].previous_cell_values[&0][0].as_f64(), Some(2.0));
        evict_session(&model_id);
    }

    #[test]
    fn change_inspector_cold_edits_keep_previous_inputs_in_authored_order() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let amounts: Vec<_> = (1..=20).map(|row| (row * 10).to_string()).collect();
        let amounts: Vec<_> = amounts.iter().map(String::as_str).collect();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Data", &amounts, &[("C1", "=B1*2")]),
                simple_sheet("Other", &["29"], &[]),
            ],
        );
        let session = install_lazy_session_for_test(&model_id).unwrap();
        let single = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCell {
                sheet: "Other".into(),
                cell: "B1".into(),
                value: Some(json!(23)),
                formula: None,
            }],
        )
        .unwrap();
        assert_eq!(single.metrics.strategy, "cold-value-island");
        let first = list_change_batches(&model_id).unwrap();
        assert_eq!(first[0].previous_cell_values[&0][0].as_f64(), Some(29.0));

        // One join reads >16 cells. The three authored operations and their cells
        // deliberately use a different order from the projection's sheet/row order.
        let descending: Vec<_> = (1..=20).rev().map(|row| format!("B{row}")).collect();
        let batch: Vec<_> = descending
            .iter()
            .map(|address| (address.as_str(), Some(json!(7)), None))
            .collect();
        let edit = apply_operations(
            &model_id,
            "user",
            vec![
                set_cells(
                    "Other",
                    &[("D1", Some(json!(1)), None), ("B1", Some(json!(30)), None)],
                ),
                set_cells("Data", &batch),
                set_cells("Data", &[("A1", Some(json!("new label")), None)]),
            ],
        )
        .unwrap();
        assert_eq!(edit.metrics.strategy, "cold-value-island");

        let formula = apply_operations(
            &model_id,
            "user",
            vec![set_cells(
                "Data",
                &[("D2", None, Some("=B2+1")), ("C1", None, Some("=B1+3"))],
            )],
        )
        .unwrap();
        assert_eq!(formula.metrics.strategy, "cold-formula-island");
        assert!(!session.lock().hydrated);
        evict_session(&model_id);
        let history = list_change_batches(&model_id).unwrap();
        let prior = &history[1].previous_cell_values;
        assert_eq!(prior[&0][0], Value::Null);
        assert_eq!(prior[&0][1].as_f64(), Some(23.0));
        assert_eq!(prior[&1].len(), 12);
        for (index, value) in prior[&1].iter().enumerate() {
            assert_eq!(value.as_f64(), Some(((20 - index) * 10) as f64));
        }
        assert_eq!(prior[&2], vec![json!("r1")]);
        assert_eq!(
            history[2].previous_cell_values[&0],
            vec![Value::Null, json!("=B1*2")]
        );
    }

    #[test]
    fn change_inspector_keeps_pre_images_for_cell_edits_in_mixed_batches() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet(
                "Margin Review",
                &["29", "7"],
                &[("D1", "=B1*2")],
            )],
        );
        crate::spreadsheet::warm_session(&model_id).unwrap();
        apply_operations(
            &model_id,
            "user",
            vec![
                SpreadsheetModelOperation::SetCell {
                    sheet: "Margin Review".into(),
                    cell: "B1".into(),
                    value: Some(json!(23)),
                    formula: None,
                },
                SpreadsheetModelOperation::DeleteRows {
                    sheet_name: "Margin Review".into(),
                    row: 2,
                    count: 1,
                },
                set_cells(
                    "Margin Review",
                    &[
                        ("B1", Some(json!(25)), None),
                        ("C1", None, Some("=B1*2")),
                        ("A1", Some(json!("updated")), None),
                        ("D1", None, None),
                    ],
                ),
            ],
        )
        .unwrap();
        evict_session(&model_id);
        let history = list_change_batches(&model_id).unwrap();
        let prior = &history[0].previous_cell_values;
        assert_eq!(prior[&0][0].as_f64(), Some(29.0));
        assert!(!prior.contains_key(&1));
        assert_eq!(prior[&2][0].as_f64(), Some(23.0));
        assert_eq!(prior[&2][1], Value::Null);
        assert_eq!(prior[&2][2], json!("r1"));
        assert_eq!(prior[&2][3], json!("=B1*2"));

        // Prior releases kept only the flat inverses. The deleted row has its own
        // SetCells inverse, so an old mixed batch must not guess at the pairing.
        crate::storage::db::with_db(|conn| {
            conn.execute(
                "UPDATE spreadsheet_model_events SET payload_json = json_remove(payload_json, '$.inverseGroupSizes')
                 WHERE model_id = ?1 AND sequence = ?2",
                rusqlite::params![model_id, history[0].sequence],
            )?;
            Ok(())
        }).unwrap();
        assert!(list_change_batches(&model_id).unwrap()[0]
            .previous_cell_values
            .is_empty());
    }

    #[test]
    fn undoing_a_replaced_cell_source_restores_the_previous_source() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        let source = |title: &str, uri: &str| SpreadsheetModelOperation::AttachSource {
            sheet: "Sheet1".to_string(),
            cell: "B1".to_string(),
            title: title.to_string(),
            uri: Some(uri.to_string()),
            source_type: Some("web".to_string()),
            anchor: None,
            excerpt: None,
        };
        apply_operations(
            &model_id,
            "agent:run-old",
            vec![source("Original filing", "https://example.com/original")],
        )
        .unwrap();
        apply_operations(
            &model_id,
            "agent:run-new",
            vec![source("Updated filing", "https://example.com/updated")],
        )
        .unwrap();
        undo(&model_id).unwrap();
        let fetched =
            crate::storage::spreadsheet_grid::fetch_range(&model_id, 0, 1, 1, 2, 2).unwrap();
        assert_eq!(
            fetched.cells[0]
                .src
                .as_ref()
                .map(|source| source.title.as_str()),
            Some("Original filing")
        );
        assert_eq!(
            query_model(&model_id, "SELECT COUNT(*) FROM sources", 10)
                .unwrap()
                .rows[0][0],
            json!(1)
        );
        evict_session(&model_id);
    }

    /// FINDING regression (CONFIRMED probe): undoing one batch that mixed
    /// rename_sheet with set_cell_styles used to poison the ledger. The
    /// style inverse names the sheet by its op-time (post-rename) name,
    /// but the undo batch's projection write applies its own rename-back
    /// FIRST (post-state precedes the per-op writes), so the name no
    /// longer resolved — the projection write failed AFTER the ledger
    /// append, and every restore failed forever at that event. Annotation
    /// ops now resolve through the same two-era fallback as the shift
    /// functions.
    #[test]
    fn undo_of_rename_plus_styles_batch_keeps_the_ledger_replayable() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        // Warm first so the hydration reconcile (imported "1" -> number 1)
        // lands before the pre-batch state is captured.
        crate::spreadsheet::warm_session(&model_id).unwrap();
        let before = semantic_state(&model_id);

        apply_operations(
            &model_id,
            "user",
            vec![
                SpreadsheetModelOperation::RenameSheet {
                    old: "Sheet1".to_string(),
                    new: "Renamed".to_string(),
                },
                SpreadsheetModelOperation::SetCellStyles {
                    sheet_name: "Renamed".to_string(),
                    styles: vec![SpreadsheetCellStyleEdit {
                        cell: "B1".to_string(),
                        bold: Some(Some(true)),
                        ..Default::default()
                    }],
                },
            ],
        )
        .unwrap();

        undo(&model_id).expect("undo must not fail its projection write");
        assert_eq!(
            semantic_state(&model_id),
            before,
            "undo restores the pre-batch state"
        );

        // The whole ledger — the batch AND its undo event — must replay.
        let committed = full_state(&model_id);
        restore_model_from_events(&model_id, None).expect("ledger must stay replayable");
        evict_session(&model_id);
        assert_eq!(
            full_state(&model_id),
            committed,
            "replay reproduces the committed state exactly"
        );
    }

    #[test]
    fn repeated_style_edits_keep_the_indexed_projection_and_export_usable() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        let style = |bold: bool, font_color: &str| SpreadsheetModelOperation::SetCellStyles {
            sheet_name: "Sheet1".to_string(),
            styles: vec![SpreadsheetCellStyleEdit {
                cell: "B1".to_string(),
                bold: Some(Some(bold)),
                font_color: Some(Some(font_color.to_string())),
                ..Default::default()
            }],
        };

        apply_operations(&model_id, "user", vec![style(true, "#112233")]).unwrap();
        apply_operations(&model_id, "user", vec![style(false, "#445566")])
            .expect("updating an existing indexed style row must not invalidate DuckDB");

        let rows = query_model(
            &model_id,
            "SELECT bold, font_color FROM cell_styles WHERE cell_ref = 'B1'",
            10,
        )
        .unwrap()
        .rows;
        assert_eq!(rows, vec![vec![json!(false), json!("#445566")]]);

        // A later write and export prove the shared database instance was
        // not poisoned by the style update.
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("B1", Some(json!(2)), None)])],
        )
        .unwrap();
        crate::spreadsheet::export_model_xlsx(
            &model_id,
            None,
            &dir.path().join("styled.xlsx"),
            false,
        )
        .expect("export remains available after repeated style edits");
        evict_session(&model_id);
    }

    /// FINDING regression (same trap, forward direction, all three
    /// annotation families): styles, comments, and chart updates batched
    /// BEFORE a rename of their sheet must land — and replay — through the
    /// pre-batch name. The post-state write applies the rename first, so
    /// the op-time name only resolves via the two-era fallback; failing
    /// there would poison the ledger on the LIVE apply already.
    #[test]
    fn styles_comments_and_charts_batched_before_a_rename_land_and_replay() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1", "2"], &[])]);
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![add_chart("Sheet1!$B$1:$B$2", "Sheet1!$A$1:$A$2", "H2")],
        )
        .unwrap();
        let chart_id = outcome.charts.expect("chart list")[0].id.clone();

        apply_operations(
            &model_id,
            "user",
            vec![
                SpreadsheetModelOperation::SetCellStyles {
                    sheet_name: "Sheet1".to_string(),
                    styles: vec![SpreadsheetCellStyleEdit {
                        cell: "B1".to_string(),
                        font_color: Some(Some("#0000FF".to_string())),
                        ..Default::default()
                    }],
                },
                SpreadsheetModelOperation::AddComment {
                    sheet: "Sheet1".to_string(),
                    cell: "B1".to_string(),
                    body: "checked".to_string(),
                    author: None,
                },
                SpreadsheetModelOperation::UpdateChart {
                    chart_id: chart_id.clone(),
                    sheet_name: Some("Sheet1".to_string()),
                    anchor_cell: Some("J5".to_string()),
                    width: None,
                    height: None,
                    spec: None,
                },
                SpreadsheetModelOperation::RenameSheet {
                    old: "Sheet1".to_string(),
                    new: "Renamed".to_string(),
                },
            ],
        )
        .expect("annotation ops before a same-batch rename must apply");

        // Every annotation landed under the renamed sheet.
        let styled = query_model(
            &model_id,
            "SELECT s.name, c.cell_ref FROM cell_styles c
             JOIN sheets s ON s.id = c.sheet_id AND s.model_id = c.model_id",
            10,
        )
        .unwrap()
        .rows;
        assert_eq!(styled, vec![vec![json!("Renamed"), json!("B1")]]);
        let comments = query_model(
            &model_id,
            "SELECT s.name, c.cell_ref FROM comments c
             JOIN sheets s ON s.id = c.sheet_id AND s.model_id = c.model_id",
            10,
        )
        .unwrap()
        .rows;
        assert_eq!(comments, vec![vec![json!("Renamed"), json!("B1")]]);
        let charts = query_model(&model_id, "SELECT sheet_name, anchor_cell FROM charts", 10)
            .unwrap()
            .rows;
        assert_eq!(charts, vec![vec![json!("Renamed"), json!("J5")]]);

        let committed = full_state(&model_id);
        restore_model_from_events(&model_id, None).expect("ledger must stay replayable");
        evict_session(&model_id);
        assert_eq!(full_state(&model_id), committed);
    }

    /// FINDING regression (delete mix): annotation ops on a sheet deleted
    /// LATER in the same batch — and a chart delete whose row the sheet
    /// drop already removed — are recorded no-ops at projection time,
    /// never replay failures.
    #[test]
    fn annotation_ops_with_a_same_batch_sheet_delete_stay_replayable() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Sheet1", &["1"], &[]),
                simple_sheet("Doomed", &["9", "8"], &[]),
            ],
        );
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::AddChart {
                sheet_name: "Doomed".to_string(),
                anchor_cell: "H2".to_string(),
                width: None,
                height: None,
                spec: chart_spec("Doomed!$B$1:$B$2", "Doomed!$A$1:$A$2"),
                chart_id: None,
            }],
        )
        .unwrap();
        let chart_id = outcome.charts.expect("chart list")[0].id.clone();

        apply_operations(
            &model_id,
            "user",
            vec![
                SpreadsheetModelOperation::SetCellStyles {
                    sheet_name: "Doomed".to_string(),
                    styles: vec![SpreadsheetCellStyleEdit {
                        cell: "B1".to_string(),
                        bold: Some(Some(true)),
                        ..Default::default()
                    }],
                },
                SpreadsheetModelOperation::AddComment {
                    sheet: "Doomed".to_string(),
                    cell: "B1".to_string(),
                    body: "doomed".to_string(),
                    author: None,
                },
                SpreadsheetModelOperation::DeleteSheet {
                    name: "Doomed".to_string(),
                },
                SpreadsheetModelOperation::DeleteChart {
                    chart_id: chart_id.clone(),
                },
            ],
        )
        .expect("annotation ops with a same-batch sheet delete must apply");

        // The sheet and everything anchored on it are gone; nothing leaked.
        let sheets = query_model(&model_id, "SELECT name FROM sheets", 10)
            .unwrap()
            .rows;
        assert_eq!(sheets, vec![vec![json!("Sheet1")]]);
        for table in ["cell_styles", "comments", "charts"] {
            let rows = query_model(&model_id, &format!("SELECT id FROM {table}"), 10)
                .unwrap()
                .rows;
            assert!(
                rows.is_empty(),
                "{table} must hold no leaked rows: {rows:?}"
            );
        }

        let committed = full_state(&model_id);
        restore_model_from_events(&model_id, None).expect("ledger must stay replayable");
        evict_session(&model_id);
        assert_eq!(full_state(&model_id), committed);
    }

    /// Undo history is bounded: the oldest entry falls off past the cap.
    #[test]
    fn undo_stack_caps_at_limit() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        for index in 0..(super::UNDO_STACK_LIMIT + 5) {
            apply_operations(
                &model_id,
                "user",
                vec![set_cells(
                    "Sheet1",
                    &[("A1", Some(json!(index as i64)), None)],
                )],
            )
            .unwrap();
        }
        let session = peek_session(&model_id).unwrap();
        assert_eq!(session.lock().undo_stack.len(), super::UNDO_STACK_LIMIT);
        drop(session);

        evict_session(&model_id);
    }

    /// Style-model milestone: typed number formats ("10%" -> 0.1 + percent
    /// format) enter the projection through the batch event's post-state,
    /// and ledger replay reproduces them exactly.
    #[test]
    fn number_formats_enter_projection_and_survive_replay() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);

        apply_operations(
            &model_id,
            "user",
            vec![set_cells(
                "Sheet1",
                &[
                    ("C1", Some(json!("10%")), None),
                    ("C2", Some(json!("7")), None),
                ],
            )],
        )
        .unwrap();

        let format_row = |cell_ref: &str| {
            query_model(
                &model_id,
                &format!(
                    "SELECT display_value, number_format FROM cells
                     WHERE cell_ref = '{cell_ref}'"
                ),
                10,
            )
            .unwrap()
            .rows[0]
                .clone()
        };
        assert_eq!(format_row("C1"), vec![json!("10%"), json!("#,##0%")]);
        // Unformatted cells persist NULL, not a fabricated General code.
        assert_eq!(format_row("C2"), vec![json!("7"), Value::Null]);

        // Ledger replay (which rebuilds from recorded post-states, no
        // engine involved) reproduces the same projection, format included.
        let before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(full_state(&model_id), before);
        assert_eq!(format_row("C1"), vec![json!("10%"), json!("#,##0%")]);

        evict_session(&model_id);
    }

    #[test]
    fn authored_excel_format_categories_share_one_verbatim_contract() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        let codes = [
            "#,##0.00;[Red](#,##0.00)",
            "[$£-809]#,##0.00;[Red]([$£-809]#,##0.00)",
            "_([$$-409]* #,##0.00_);_([$$-409]* (#,##0.00);_([$$-409]* \"-\"??_);_(@_)",
            "dddd, mmmm d, yyyy",
            "h:mm:ss AM/PM",
            "0.00%",
            "# ??/??",
            "0.00E+00",
            "@",
            "000-00-0000",
        ];
        let cells = codes
            .iter()
            .enumerate()
            .map(|(index, code)| SpreadsheetCellEdit {
                cached_value_type: None,
                cell_ref: format!("C{}", index + 1),
                value: Some(json!(1234.5)),
                formula: None,
                number_format: Some(SpreadsheetNumberFormat::Code((*code).to_string())),
            })
            .collect();

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Sheet1".to_string(),
                cells,
            }],
        )
        .unwrap();

        let rows = query_model(
            &model_id,
            "SELECT number_format FROM cells WHERE column_index = 3 ORDER BY row_index",
            20,
        )
        .unwrap()
        .rows;
        assert_eq!(
            rows,
            codes
                .iter()
                .map(|code| vec![json!(code)])
                .collect::<Vec<_>>()
        );

        evict_session(&model_id);
    }

    /// Finding 2: pre-images capture number formats, so undo restores the
    /// format the new input overwrote — typing "$5,000" over a "10%" cell
    /// and undoing must render "10%" again (not "$0"), and redo must bring
    /// the currency rendering back. Overwriting an unformatted cell must
    /// undo back to the General default, not keep the new format.
    #[test]
    fn undo_restores_number_formats() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["7"], &[])]);

        let display_and_format = |cell_ref: &str| {
            query_model(
                &model_id,
                &format!(
                    "SELECT display_value, number_format FROM cells
                     WHERE cell_ref = '{cell_ref}'"
                ),
                10,
            )
            .unwrap()
            .rows
            .first()
            .cloned()
            .unwrap_or_else(|| vec![json!(""), Value::Null])
        };

        // C1 becomes a percent cell; B1 stays a plain (General) number.
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("C1", Some(json!("10%")), None)])],
        )
        .unwrap();
        assert_eq!(
            display_and_format("C1"),
            vec![json!("10%"), json!("#,##0%")]
        );

        // Overwrite both with currency inputs.
        apply_operations(
            &model_id,
            "user",
            vec![set_cells(
                "Sheet1",
                &[
                    ("C1", Some(json!("$5,000")), None),
                    ("B1", Some(json!("$9")), None),
                ],
            )],
        )
        .unwrap();
        let after = display_and_format("C1");
        assert_eq!(after[0], json!("$5,000"));

        // Undo restores the percent rendering on C1 and General on B1.
        undo(&model_id).unwrap();
        assert_eq!(
            display_and_format("C1"),
            vec![json!("10%"), json!("#,##0%")]
        );
        assert_eq!(display_and_format("B1"), vec![json!("7"), Value::Null]);

        // Redo brings the currency rendering back.
        redo(&model_id).unwrap();
        assert_eq!(display_and_format("C1"), after);

        // The format round trip survives ledger replay bit-for-bit.
        undo(&model_id).unwrap();
        let before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(full_state(&model_id), before);

        evict_session(&model_id);
    }

    /// A resize changes no cell, so a workbook too large to load eagerly is
    /// resized as it is: the widths and heights the session read when it
    /// opened answer for the pre-image, and loading every cell into the
    /// engine for one took 839 ms at 120,000 cells and 8.6 s at 1,100,000
    /// (2026-12-04). Loading it later reads the same sizes back.
    #[test]
    fn cold_session_resizes_undo_and_redo_without_hydrating() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        let sizes = |table: &str, axis: &str, size: &str| {
            query_model(
                &model_id,
                &format!("SELECT {axis}, {size} FROM {table} ORDER BY {axis}"),
                100,
            )
            .unwrap()
            .rows
        };
        let width = |col, width| SpreadsheetModelOperation::SetColumnWidth {
            sheet_name: "Sheet1".to_string(),
            col,
            width,
        };
        let height = |row, height| SpreadsheetModelOperation::SetRowHeight {
            sheet_name: "Sheet1".to_string(),
            row,
            height,
        };
        // A custom width from before the session went cold.
        apply_operations(&model_id, "user", vec![width(3, 150.0)]).unwrap();
        let session = install_lazy_session_for_test(&model_id).unwrap();

        let outcome = apply_operations(&model_id, "user", vec![width(2, 200.0)]).unwrap();
        assert_eq!(outcome.metrics.strategy, "cold-dimension");
        assert_eq!(outcome.column_widths.len(), 1);
        apply_operations(&model_id, "user", vec![width(3, 120.0), height(4, 64.0)]).unwrap();
        assert_eq!(
            sizes("column_widths", "col", "width"),
            vec![vec![json!(2), json!(200.0)], vec![json!(3), json!(120.0)]]
        );
        assert_eq!(
            sizes("row_heights", "row", "height"),
            vec![vec![json!(4), json!(64.0)]]
        );
        // Undo restores the width the cold session never set itself.
        undo(&model_id).unwrap();
        assert_eq!(
            sizes("column_widths", "col", "width"),
            vec![vec![json!(2), json!(200.0)], vec![json!(3), json!(150.0)]]
        );
        assert!(sizes("row_heights", "row", "height").is_empty());
        redo(&model_id).unwrap();
        assert_eq!(
            sizes("row_heights", "row", "height"),
            vec![vec![json!(4), json!(64.0)]]
        );
        assert!(!session.lock().hydrated, "a resize loaded the workbook");

        // Loaded in full afterwards, the engine holds the same sizes.
        {
            let mut session = session.lock();
            ensure_hydrated(&mut session, &model_id).unwrap();
            assert_eq!(
                session.engine.column_widths(0).unwrap(),
                vec![(2, 200.0), (3, 120.0)]
            );
            assert_eq!(session.engine.row_heights(0).unwrap(), vec![(4, 64.0)]);
        }
        let before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(full_state(&model_id), before);
        evict_session(&model_id);
    }

    /// Style-model continuation: column widths flow through the op ledger —
    /// projection rows, live outcome payload, undo/redo (back to the default
    /// = row removed), and ledger replay identity.
    #[test]
    fn column_widths_apply_undo_redo_and_replay() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);

        let widths = |model_id: &str| {
            query_model(
                model_id,
                "SELECT col, width FROM column_widths ORDER BY col",
                100,
            )
            .unwrap()
            .rows
        };

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetColumnWidth {
                sheet_name: "Sheet1".to_string(),
                col: 2,
                width: 200.0,
            }],
        )
        .unwrap();
        // The outcome (and therefore the cells_updated event) carries the
        // width delta with camelCase keys.
        assert_eq!(outcome.column_widths.len(), 1);
        let payload = crate::spreadsheet::cells_updated_payload(&outcome);
        assert_eq!(
            payload["columnWidths"],
            json!([{ "sheetName": "Sheet1", "col": 2, "width": 200.0 }])
        );
        assert_eq!(widths(&model_id), vec![vec![json!(2), json!(200.0)]]);

        // Undo removes the projection row (back to the default width) and
        // announces it with width: null.
        let undone = undo(&model_id).unwrap();
        assert_eq!(widths(&model_id), Vec::<Vec<Value>>::new());
        assert_eq!(
            crate::spreadsheet::cells_updated_payload(&undone)["columnWidths"],
            json!([{ "sheetName": "Sheet1", "col": 2, "width": Value::Null }])
        );
        redo(&model_id).unwrap();
        assert_eq!(widths(&model_id), vec![vec![json!(2), json!(200.0)]]);

        // Ledger replay reproduces the materialized widths exactly.
        let before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(full_state(&model_id), before);
        assert_eq!(widths(&model_id), vec![vec![json!(2), json!(200.0)]]);

        // Rejections: 0 column, non-finite width.
        assert!(apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetColumnWidth {
                sheet_name: "Sheet1".to_string(),
                col: 0,
                width: 50.0,
            }],
        )
        .is_err());
        assert!(apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetColumnWidth {
                sheet_name: "Sheet1".to_string(),
                col: 1,
                width: f64::NAN,
            }],
        )
        .is_err());

        evict_session(&model_id);
    }

    /// Row axis of the width milestone: row heights flow through the op
    /// ledger — projection rows, live outcome payload, undo/redo (back to
    /// the default = row removed), and ledger replay identity.
    #[test]
    fn row_heights_apply_undo_redo_and_replay() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);

        let heights = |model_id: &str| {
            query_model(
                model_id,
                "SELECT row, height FROM row_heights ORDER BY row",
                100,
            )
            .unwrap()
            .rows
        };

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetRowHeight {
                sheet_name: "Sheet1".to_string(),
                row: 2,
                height: 48.0,
            }],
        )
        .unwrap();
        // The outcome (and therefore the cells_updated event) carries the
        // height delta with camelCase keys.
        assert_eq!(outcome.row_heights.len(), 1);
        let payload = crate::spreadsheet::cells_updated_payload(&outcome);
        assert_eq!(
            payload["rowHeights"],
            json!([{ "sheetName": "Sheet1", "row": 2, "height": 48.0 }])
        );
        assert_eq!(heights(&model_id), vec![vec![json!(2), json!(48.0)]]);

        // Undo removes the projection row (back to the default height) and
        // announces it with height: null.
        let undone = undo(&model_id).unwrap();
        assert_eq!(heights(&model_id), Vec::<Vec<Value>>::new());
        assert_eq!(
            crate::spreadsheet::cells_updated_payload(&undone)["rowHeights"],
            json!([{ "sheetName": "Sheet1", "row": 2, "height": Value::Null }])
        );
        redo(&model_id).unwrap();
        assert_eq!(heights(&model_id), vec![vec![json!(2), json!(48.0)]]);

        // Ledger replay reproduces the materialized heights exactly.
        let before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(full_state(&model_id), before);
        assert_eq!(heights(&model_id), vec![vec![json!(2), json!(48.0)]]);

        // Rejections: 0 row, non-finite height.
        assert!(apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetRowHeight {
                sheet_name: "Sheet1".to_string(),
                row: 0,
                height: 30.0,
            }],
        )
        .is_err());
        assert!(apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetRowHeight {
                sheet_name: "Sheet1".to_string(),
                row: 1,
                height: f64::NAN,
            }],
        )
        .is_err());

        evict_session(&model_id);
    }

    /// Structural row edits move heights with their rows, deleting a
    /// custom-height row drops its height, and undo restores both the
    /// shifted and the deleted heights.
    #[test]
    fn structural_edits_shift_row_heights_and_undo_restores() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1", "2"], &[])]);

        let heights = |model_id: &str| {
            query_model(
                model_id,
                "SELECT row, height FROM row_heights ORDER BY row",
                100,
            )
            .unwrap()
            .rows
        };
        apply_operations(
            &model_id,
            "user",
            vec![
                SpreadsheetModelOperation::SetRowHeight {
                    sheet_name: "Sheet1".to_string(),
                    row: 2,
                    height: 48.0,
                },
                SpreadsheetModelOperation::SetRowHeight {
                    sheet_name: "Sheet1".to_string(),
                    row: 4,
                    height: 20.0,
                },
            ],
        )
        .unwrap();
        let before = semantic_state(&model_id);

        // Deleting row 2 drops its height; row 4's height shifts to 3.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Sheet1".to_string(),
                row: 2,
                count: 1,
            }],
        )
        .unwrap();
        assert_eq!(heights(&model_id), vec![vec![json!(3), json!(20.0)]]);

        // Undo restores the deleted band's height and shifts the rest back.
        undo(&model_id).unwrap();
        assert_eq!(
            heights(&model_id),
            vec![vec![json!(2), json!(48.0)], vec![json!(4), json!(20.0)],]
        );
        assert_eq!(semantic_state(&model_id), before);

        // Inserting a row shifts heights down.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: "Sheet1".to_string(),
                row: 1,
                count: 1,
            }],
        )
        .unwrap();
        assert_eq!(
            heights(&model_id),
            vec![vec![json!(3), json!(48.0)], vec![json!(5), json!(20.0)],]
        );

        evict_session(&model_id);
    }

    /// Structural column edits move widths with their columns, deleting a
    /// custom-width column drops its width, and undo restores both the
    /// shifted and the deleted widths.
    #[test]
    fn structural_edits_shift_column_widths_and_undo_restores() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1", "2"], &[])]);

        let widths = |model_id: &str| {
            query_model(
                model_id,
                "SELECT col, width FROM column_widths ORDER BY col",
                100,
            )
            .unwrap()
            .rows
        };
        apply_operations(
            &model_id,
            "user",
            vec![
                SpreadsheetModelOperation::SetColumnWidth {
                    sheet_name: "Sheet1".to_string(),
                    col: 2,
                    width: 200.0,
                },
                SpreadsheetModelOperation::SetColumnWidth {
                    sheet_name: "Sheet1".to_string(),
                    col: 4,
                    width: 80.0,
                },
            ],
        )
        .unwrap();
        let before = semantic_state(&model_id);

        // Deleting column 2 drops its width; column 4's width shifts to 3.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteCols {
                sheet_name: "Sheet1".to_string(),
                col: 2,
                count: 1,
            }],
        )
        .unwrap();
        assert_eq!(widths(&model_id), vec![vec![json!(3), json!(80.0)]]);

        // Undo restores the deleted band's width and shifts the rest back.
        undo(&model_id).unwrap();
        assert_eq!(
            widths(&model_id),
            vec![vec![json!(2), json!(200.0)], vec![json!(4), json!(80.0)],]
        );
        assert_eq!(semantic_state(&model_id), before);

        // Inserting a column shifts widths right.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertCols {
                sheet_name: "Sheet1".to_string(),
                col: 1,
                count: 1,
            }],
        )
        .unwrap();
        assert_eq!(
            widths(&model_id),
            vec![vec![json!(3), json!(200.0)], vec![json!(5), json!(80.0)],]
        );

        evict_session(&model_id);
    }

    /// The cell_styles projection rows of a model, name-joined and ordered.
    fn styles(model_id: &str) -> Vec<Vec<Value>> {
        query_model(
            model_id,
            "SELECT s.name, c.cell_ref, c.font_color, c.bold, c.fill_color FROM cell_styles c
             JOIN sheets s ON s.id = c.sheet_id AND s.model_id = c.model_id
             ORDER BY s.name, c.cell_ref",
            100,
        )
        .unwrap()
        .rows
    }

    fn style_edit(
        cell: &str,
        font_color: Option<Option<&str>>,
        bold: Option<Option<bool>>,
        fill_color: Option<Option<&str>>,
    ) -> SpreadsheetCellStyleEdit {
        SpreadsheetCellStyleEdit {
            cell: cell.to_string(),
            font_color: font_color.map(|directive| directive.map(str::to_string)),
            bold,
            fill_color: fill_color.map(|directive| directive.map(str::to_string)),
            ..Default::default()
        }
    }

    fn set_styles(sheet: &str, edits: Vec<SpreadsheetCellStyleEdit>) -> SpreadsheetModelOperation {
        SpreadsheetModelOperation::SetCellStyles {
            sheet_name: sheet.to_string(),
            styles: edits,
        }
    }

    /// The Track D style contract: per-aspect merge (absent = unchanged,
    /// null = clear), a fully cleared cell drops its projection row, the
    /// outcome (and thus the cells_updated payload) carries full-state `st`
    /// entries — including for cells the engine diff cannot see — and
    /// styles never touch engine values.
    #[test]
    fn cell_styles_apply_merge_clear_and_ride_along() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["1", "2"], &[("B4", "=B1+B2")])],
        );
        // Exercise the above-eager-ceiling path without constructing a huge
        // fixture: annotation work must stay projection-only when a model is
        // already represented by a lightweight session.
        install_lazy_session_for_test(&model_id).unwrap();

        // Style a populated cell and an EMPTY cell (D9) in one batch. The
        // color normalizes to uppercase.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![
                    style_edit("B1", Some(Some("#0000ff")), Some(Some(true)), None),
                    style_edit("D9", None, None, Some(Some("#FFF2CC"))),
                ],
            )],
        )
        .unwrap();
        assert!(
            !peek_session(&model_id)
                .expect("style apply installs a session")
                .lock()
                .hydrated,
            "a projection-only style click must not hydrate the calculation engine"
        );
        assert_eq!(
            styles(&model_id),
            vec![
                vec![
                    json!("Sheet1"),
                    json!("B1"),
                    json!("#0000FF"),
                    json!(true),
                    Value::Null
                ],
                vec![
                    json!("Sheet1"),
                    json!("D9"),
                    Value::Null,
                    Value::Null,
                    json!("#FFF2CC")
                ],
            ]
        );
        // Style-only cells ride the outcome as full-state entries: B1 keeps
        // its value, D9 is empty, both carry `st`; refetch stays off and
        // the count covers both cells.
        assert!(!outcome.refetch);
        assert_eq!(outcome.changed_cell_count, 2);
        let payload = crate::spreadsheet::cells_updated_payload(&outcome);
        assert_eq!(
            payload["sheets"][0]["cells"],
            json!([
                { "r": 1, "c": 2, "v": "1", "raw": "1", "t": "n", "st": { "fc": "#0000FF", "b": true } },
                { "r": 9, "c": 4, "v": "", "st": { "bg": "#FFF2CC" } },
            ])
        );
        // Styles are not engine state: the fast path leaves calculation
        // cold. Warming later computes formulas without losing the style.
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "B4").map(|(_, formula)| formula),
            Some(Some("=B1+B2".to_string()))
        );
        crate::spreadsheet::warm_session(&model_id).unwrap();
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "B4"),
            Some(("3".to_string(), Some("=B1+B2".to_string())))
        );

        // Merge: adding a fill to B1 keeps its font aspects (absent =
        // unchanged); clearing the font color with an explicit null keeps
        // bold.
        apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![style_edit("B1", None, None, Some(Some("#DDEBF7")))],
            )],
        )
        .unwrap();
        apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![style_edit("B1", Some(None), None, None)],
            )],
        )
        .unwrap();
        assert_eq!(
            styles(&model_id)[0],
            vec![
                json!("Sheet1"),
                json!("B1"),
                Value::Null,
                json!(true),
                json!("#DDEBF7")
            ]
        );

        // Clearing every aspect deletes the projection row, and the outcome
        // announces the cell WITHOUT `st` (full-state contract).
        let cleared = apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![style_edit("B1", Some(None), Some(None), Some(None))],
            )],
        )
        .unwrap();
        assert_eq!(styles(&model_id).len(), 1, "only D9 remains styled");
        let payload = crate::spreadsheet::cells_updated_payload(&cleared);
        assert_eq!(
            payload["sheets"][0]["cells"],
            json!([{ "r": 1, "c": 2, "v": "1", "raw": "1", "t": "n" }])
        );

        // A value edit to a styled cell carries the style along (entries
        // are full-state, so the grid must not drop the fill).
        let edited = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("D9", Some(json!(7)), None)])],
        )
        .unwrap();
        let payload = crate::spreadsheet::cells_updated_payload(&edited);
        assert_eq!(
            payload["sheets"][0]["cells"][0]["st"],
            json!({ "bg": "#FFF2CC" })
        );

        evict_session(&model_id);
    }

    /// Undo/redo exactness and ledger-replay determinism for style batches,
    /// mirroring `column_widths_apply_undo_redo_and_replay`.
    #[test]
    fn cell_styles_undo_redo_and_replay() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1", "2"], &[])]);

        apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![style_edit(
                    "B2",
                    Some(Some("#0000FF")),
                    Some(Some(true)),
                    None,
                )],
            )],
        )
        .unwrap();
        let after_first = semantic_state(&model_id);

        // Second batch overwrites one aspect and adds a cell.
        apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![
                    style_edit("B2", Some(Some("#008000")), Some(None), None),
                    style_edit("C3", None, None, Some(Some("#FFF2CC"))),
                ],
            )],
        )
        .unwrap();
        let after_second = semantic_state(&model_id);

        // Undo restores the first batch's exact style (blue + bold), not
        // just "some style"; a second undo restores the unstyled model.
        undo(&model_id).unwrap();
        assert_eq!(semantic_state(&model_id), after_first);
        undo(&model_id).unwrap();
        assert_eq!(styles(&model_id), Vec::<Vec<Value>>::new());

        // Redo lands back on each recorded state.
        redo(&model_id).unwrap();
        assert_eq!(semantic_state(&model_id), after_first);
        redo(&model_id).unwrap();
        assert_eq!(semantic_state(&model_id), after_second);

        // Ledger replay reproduces the materialization exactly, ids
        // included (deterministic style ids).
        let before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(full_state(&model_id), before);

        evict_session(&model_id);
    }

    /// Structural edits shift styles with their cells (rows and columns),
    /// deleting a styled band drops its styles, and undo restores both the
    /// shifted and the deleted styles exactly.
    #[test]
    fn structural_edits_shift_cell_styles_and_undo_restores() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1", "2"], &[])]);

        apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![
                    style_edit("B2", Some(Some("#0000FF")), None, None),
                    style_edit("B4", None, Some(Some(true)), Some(Some("#FFF2CC"))),
                ],
            )],
        )
        .unwrap();
        let before = semantic_state(&model_id);

        // Deleting row 2 drops B2's style; B4's style shifts to B3.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Sheet1".to_string(),
                row: 2,
                count: 1,
            }],
        )
        .unwrap();
        assert_eq!(
            styles(&model_id),
            vec![vec![
                json!("Sheet1"),
                json!("B3"),
                Value::Null,
                json!(true),
                json!("#FFF2CC")
            ]]
        );

        // Undo restores the deleted band's style and shifts the rest back.
        undo(&model_id).unwrap();
        assert_eq!(semantic_state(&model_id), before);

        // Column edits shift the column axis: inserting a column at B moves
        // both styles to C.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertCols {
                sheet_name: "Sheet1".to_string(),
                col: 2,
                count: 1,
            }],
        )
        .unwrap();
        assert_eq!(
            styles(&model_id)
                .iter()
                .map(|row| row[1].as_str().unwrap().to_string())
                .collect::<Vec<_>>(),
            vec!["C2".to_string(), "C4".to_string()]
        );
        undo(&model_id).unwrap();
        assert_eq!(semantic_state(&model_id), before);

        // Renames leave styles attached (keyed by sheet id, resolved by
        // name at op time): style through the NEW name still merges.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::RenameSheet {
                old: "Sheet1".to_string(),
                new: "Model".to_string(),
            }],
        )
        .unwrap();
        apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Model",
                vec![style_edit("B2", None, Some(Some(true)), None)],
            )],
        )
        .unwrap();
        assert_eq!(
            styles(&model_id)[0],
            vec![
                json!("Model"),
                json!("B2"),
                json!("#0000FF"),
                json!(true),
                Value::Null
            ]
        );

        evict_session(&model_id);
    }

    /// Deleting a sheet drops its styles with it; undo re-adds the sheet
    /// and restores the styles on it (resolved by name — the re-added
    /// sheet has a fresh id).
    #[test]
    fn deleting_a_sheet_drops_its_styles_and_undo_restores_them() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Sheet1", &["1"], &[]),
                simple_sheet("Scratch", &["9"], &[]),
            ],
        );

        apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Scratch",
                vec![style_edit(
                    "A1",
                    Some(Some("#7030A0")),
                    None,
                    Some(Some("#FFF2CC")),
                )],
            )],
        )
        .unwrap();
        let before = semantic_state(&model_id);

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteSheet {
                name: "Scratch".to_string(),
            }],
        )
        .unwrap();
        assert_eq!(styles(&model_id), Vec::<Vec<Value>>::new());

        undo(&model_id).unwrap();
        assert_eq!(semantic_state(&model_id), before);

        evict_session(&model_id);
    }

    /// Bad style operations fail BEFORE the ledger append: an invalid
    /// color or cell ref must never become a forever-replaying event.
    #[test]
    fn set_cell_styles_validates_before_append() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        let events_before = count_events(&model_id, "spreadsheet_model.operations_applied");

        let bad_color = apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![style_edit("B1", Some(Some("blue")), None, None)],
            )],
        );
        assert!(bad_color.unwrap_err().to_string().contains("#RRGGBB"));
        assert!(apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![style_edit("not a ref", None, Some(Some(true)), None)],
            )],
        )
        .is_err());
        assert!(
            apply_operations(&model_id, "user", vec![set_styles("Sheet1", vec![])]).is_err(),
            "an empty styles batch is a caller bug, not a ledger event"
        );
        assert!(apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Ghost",
                vec![style_edit("B1", None, Some(Some(true)), None)],
            )],
        )
        .is_err());

        assert_eq!(
            count_events(&model_id, "spreadsheet_model.operations_applied"),
            events_before,
            "failed style batches must not append events"
        );
        evict_session(&model_id);
    }

    /// Border edge-set directive `{edges, style, color?}` wrapped for a
    /// style edit's three-state `border` field.
    fn border_edges(
        edges: &str,
        style: &str,
        color: Option<&str>,
    ) -> Option<Option<SpreadsheetBorderDirective>> {
        Some(Some(SpreadsheetBorderDirective {
            edges: Some(edges.to_string()),
            style: Some(style.to_string()),
            color: color.map(str::to_string),
            ..Default::default()
        }))
    }

    /// A style edit carrying only border/align directives.
    fn border_align_edit(
        cell: &str,
        border: Option<Option<SpreadsheetBorderDirective>>,
        align: Option<Option<SpreadsheetAlignDirective>>,
    ) -> SpreadsheetCellStyleEdit {
        SpreadsheetCellStyleEdit {
            cell: cell.to_string(),
            border,
            align,
            ..Default::default()
        }
    }

    /// The slice-2 cell_styles projection columns, name-joined and ordered.
    fn borders_and_align(model_id: &str) -> Vec<Vec<Value>> {
        query_model(
            model_id,
            "SELECT s.name, c.cell_ref, c.border_json, c.align_h, c.align_v FROM cell_styles c
             JOIN sheets s ON s.id = c.sheet_id AND s.model_id = c.model_id
             ORDER BY s.name, c.cell_ref",
            100,
        )
        .unwrap()
        .rows
    }

    /// The slice-2 border/alignment contract: multiple border directives on
    /// one cell in ONE batch merge edge-wise (not last-wins), per-edge
    /// state lands canonically in border_json, alignment axes set and clear
    /// independently, the outcome carries `st.bd`/`st.al`, and a row
    /// holding ONLY borders survives clearing its other aspects.
    #[test]
    fn cell_borders_and_alignment_merge_and_ride_along() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1", "2"], &[])]);

        // One batch, two entries on B2: the bottom-double-red directive
        // merges over the top-thin one (color defaults to #000000 and the
        // lowercase input color canonicalizes to uppercase).
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![
                    SpreadsheetCellStyleEdit {
                        cell: "B2".to_string(),
                        bold: Some(Some(true)),
                        border: border_edges("top", "thin", None),
                        align: Some(Some(SpreadsheetAlignDirective {
                            h: Some(Some("center".to_string())),
                            v: Some(Some("middle".to_string())),
                        })),
                        ..Default::default()
                    },
                    border_align_edit(
                        "B2",
                        border_edges("bottom", "double", Some("#ff0000")),
                        None,
                    ),
                ],
            )],
        )
        .unwrap();
        assert_eq!(
            borders_and_align(&model_id),
            vec![vec![
                json!("Sheet1"),
                json!("B2"),
                json!(
                    r##"{"top":{"style":"thin","color":"#000000"},"bottom":{"style":"double","color":"#FF0000"}}"##
                ),
                json!("center"),
                json!("middle"),
            ]]
        );
        let payload = crate::spreadsheet::cells_updated_payload(&outcome);
        assert_eq!(
            payload["sheets"][0]["cells"][0]["st"],
            json!({
                "b": true,
                "bd": {
                    "t": { "s": "thin", "c": "#000000" },
                    "b": { "s": "double", "c": "#FF0000" },
                },
                "al": { "h": "center", "v": "middle" },
            })
        );

        // "outline" on a CELL covers all four edges, merging over the
        // committed state; clearing bold keeps the row (a row with only
        // borders/alignment survives), and clearing ONE alignment axis
        // leaves the other.
        apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![SpreadsheetCellStyleEdit {
                    cell: "B2".to_string(),
                    bold: Some(None),
                    border: border_edges("outline", "medium", None),
                    align: Some(Some(SpreadsheetAlignDirective {
                        h: None,
                        v: Some(None),
                    })),
                    ..Default::default()
                }],
            )],
        )
        .unwrap();
        let medium = r##"{"style":"medium","color":"#000000"}"##;
        assert_eq!(
            borders_and_align(&model_id),
            vec![vec![
                json!("Sheet1"),
                json!("B2"),
                json!(format!(
                    r##"{{"top":{medium},"right":{medium},"bottom":{medium},"left":{medium}}}"##
                )),
                json!("center"),
                Value::Null,
            ]],
            "outline covers all four edges; clearing v leaves h"
        );
        assert_eq!(
            styles(&model_id),
            vec![vec![
                json!("Sheet1"),
                json!("B2"),
                Value::Null,
                Value::Null,
                Value::Null
            ]],
            "a row with only borders/alignment survives clearing bold"
        );

        // border: null clears every edge; with alignment cleared too the
        // fully-unstyled row is deleted and the outcome drops `st`.
        let cleared = apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![SpreadsheetCellStyleEdit {
                    cell: "B2".to_string(),
                    border: Some(None),
                    align: Some(None),
                    ..Default::default()
                }],
            )],
        )
        .unwrap();
        assert_eq!(styles(&model_id), Vec::<Vec<Value>>::new());
        let payload = crate::spreadsheet::cells_updated_payload(&cleared);
        assert!(payload["sheets"][0]["cells"][0].get("st").is_none());

        evict_session(&model_id);
    }

    /// Undo of a partial edge merge restores the EXACT prior edge set (the
    /// pre-image carries the whole per-edge map in one entry), undo of the
    /// first border batch restores "no borders at all", and ledger replay
    /// reproduces the materialization byte-for-byte, border_json included.
    #[test]
    fn border_partial_merge_undo_restores_exact_prior_edges() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1", "2"], &[])]);

        apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![border_align_edit(
                    "B2",
                    border_edges("left", "thin", None),
                    Some(Some(SpreadsheetAlignDirective {
                        h: Some(Some("left".to_string())),
                        v: None,
                    })),
                )],
            )],
        )
        .unwrap();
        let after_first = semantic_state(&model_id);

        // Merge a red top edge over the committed left edge.
        apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![border_align_edit(
                    "B2",
                    border_edges("top", "medium", Some("#FF0000")),
                    None,
                )],
            )],
        )
        .unwrap();
        assert_eq!(
            borders_and_align(&model_id)[0][2],
            json!(
                r##"{"top":{"style":"medium","color":"#FF0000"},"left":{"style":"thin","color":"#000000"}}"##
            )
        );
        let after_second = semantic_state(&model_id);

        // Undo the merge: EXACTLY the prior single-edge set returns — not
        // "top removed, left re-derived", the recorded pre-image map.
        undo(&model_id).unwrap();
        assert_eq!(semantic_state(&model_id), after_first);
        assert_eq!(
            borders_and_align(&model_id)[0][2],
            json!(r##"{"left":{"style":"thin","color":"#000000"}}"##)
        );
        undo(&model_id).unwrap();
        assert_eq!(styles(&model_id), Vec::<Vec<Value>>::new());

        redo(&model_id).unwrap();
        assert_eq!(semantic_state(&model_id), after_first);
        redo(&model_id).unwrap();
        assert_eq!(semantic_state(&model_id), after_second);

        // Ledger replay reproduces the exact materialization.
        let before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(full_state(&model_id), before);

        evict_session(&model_id);
    }

    /// Borders and alignment live in the same cell_styles row as
    /// color/bold, so structural edits move them with their cells and undo
    /// of a band delete restores them exactly (slice-2 extension of
    /// `structural_edits_shift_cell_styles_and_undo_restores`).
    #[test]
    fn structural_edits_shift_borders_and_alignment_along() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1", "2"], &[])]);

        apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![
                    border_align_edit(
                        "B2",
                        border_edges("outline", "thin", None),
                        Some(Some(SpreadsheetAlignDirective {
                            h: Some(Some("center".to_string())),
                            v: None,
                        })),
                    ),
                    border_align_edit(
                        "D4",
                        border_edges("bottom", "thick", Some("#FF0000")),
                        Some(Some(SpreadsheetAlignDirective {
                            h: None,
                            v: Some(Some("bottom".to_string())),
                        })),
                    ),
                ],
            )],
        )
        .unwrap();
        let before = semantic_state(&model_id);
        let committed = borders_and_align(&model_id);

        // Inserting a row above shifts both styled cells down one row with
        // their border_json/align intact.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: "Sheet1".to_string(),
                row: 2,
                count: 1,
            }],
        )
        .unwrap();
        let shifted = borders_and_align(&model_id);
        assert_eq!(
            shifted
                .iter()
                .map(|row| row[1].as_str().unwrap().to_string())
                .collect::<Vec<_>>(),
            vec!["B3".to_string(), "D5".to_string()]
        );
        for (shifted_row, committed_row) in shifted.iter().zip(&committed) {
            assert_eq!(
                shifted_row[2..],
                committed_row[2..],
                "border_json and alignment ride the shift unchanged"
            );
        }
        undo(&model_id).unwrap();
        assert_eq!(semantic_state(&model_id), before);

        // Deleting the band that holds D4 drops its borders; undo restores
        // the exact row (per-edge pre-image through style_pre_images).
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Sheet1".to_string(),
                row: 4,
                count: 1,
            }],
        )
        .unwrap();
        assert_eq!(
            borders_and_align(&model_id)
                .iter()
                .map(|row| row[1].as_str().unwrap().to_string())
                .collect::<Vec<_>>(),
            vec!["B2".to_string()]
        );
        undo(&model_id).unwrap();
        assert_eq!(semantic_state(&model_id), before);

        evict_session(&model_id);
    }

    /// Bad border/alignment directives fail BEFORE the ledger append with
    /// teaching errors that name the accepted vocabulary.
    #[test]
    fn border_and_align_validate_before_append() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        let events_before = count_events(&model_id, "spreadsheet_model.operations_applied");
        let apply_one = |edit: SpreadsheetCellStyleEdit| {
            apply_operations(&model_id, "user", vec![set_styles("Sheet1", vec![edit])])
                .unwrap_err()
                .to_string()
        };

        let error = apply_one(border_align_edit(
            "B1",
            border_edges("diagonal", "thin", None),
            None,
        ));
        assert!(error.contains("\"all\""), "names the edge vocab: {error}");
        let error = apply_one(border_align_edit(
            "B1",
            border_edges("top", "dashed", None),
            None,
        ));
        assert!(error.contains("\"thin\""), "names the style vocab: {error}");
        let error = apply_one(border_align_edit(
            "B1",
            Some(Some(SpreadsheetBorderDirective {
                edges: Some("top".to_string()),
                ..Default::default()
            })),
            None,
        ));
        assert!(error.contains("needs a \"style\""), "{error}");
        let error = apply_one(border_align_edit(
            "B1",
            Some(Some(SpreadsheetBorderDirective::default())),
            None,
        ));
        assert!(error.contains("needs \"edges\""), "{error}");
        let error = apply_one(border_align_edit(
            "B1",
            Some(Some(SpreadsheetBorderDirective {
                edges: Some("top".to_string()),
                style: Some("thin".to_string()),
                left: Some(crate::spreadsheet::ops::SpreadsheetBorderEdge {
                    style: "thin".to_string(),
                    color: "#000000".to_string(),
                }),
                ..Default::default()
            })),
            None,
        ));
        assert!(error.contains("cannot mix"), "{error}");
        let error = apply_one(border_align_edit(
            "B1",
            Some(Some(SpreadsheetBorderDirective {
                left: Some(crate::spreadsheet::ops::SpreadsheetBorderEdge {
                    style: "thin".to_string(),
                    color: "red".to_string(),
                }),
                ..Default::default()
            })),
            None,
        ));
        assert!(error.contains("#RRGGBB"), "{error}");
        let error = apply_one(border_align_edit(
            "B1",
            border_edges("top", "thin", Some("black")),
            None,
        ));
        assert!(error.contains("#RRGGBB"), "{error}");
        let error = apply_one(border_align_edit(
            "B1",
            None,
            Some(Some(SpreadsheetAlignDirective {
                h: Some(Some("centre".to_string())),
                v: None,
            })),
        ));
        assert!(error.contains("\"center\""), "names the h vocab: {error}");
        // Vertical "center" is spelled "middle" in this vocabulary.
        let error = apply_one(border_align_edit(
            "B1",
            None,
            Some(Some(SpreadsheetAlignDirective {
                h: None,
                v: Some(Some("center".to_string())),
            })),
        ));
        assert!(error.contains("\"middle\""), "names the v vocab: {error}");

        assert_eq!(
            count_events(&model_id, "spreadsheet_model.operations_applied"),
            events_before,
            "failed border/align batches must not append events"
        );
        evict_session(&model_id);
    }

    /// Styles are not engine state: hydration reconcile must neither see
    /// them as divergence nor drop them, and a fresh session must not
    /// reconcile at all for a style-only model.
    #[test]
    fn styles_survive_hydration_without_reconcile_diffs() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1", "2"], &[])]);

        apply_operations(
            &model_id,
            "user",
            vec![set_styles(
                "Sheet1",
                vec![
                    style_edit("B1", Some(Some("#0000FF")), None, None),
                    // A styled EMPTY cell: no cells row exists for it.
                    style_edit("E7", None, None, Some(Some("#FFF2CC"))),
                ],
            )],
        )
        .unwrap();
        let before = styles(&model_id);
        let reconciles_before = count_events(&model_id, "spreadsheet_model.reconciled");

        evict_session(&model_id);
        let reconcile = crate::spreadsheet::warm_session(&model_id).unwrap();
        assert!(
            reconcile.is_none(),
            "styles alone must not make hydration reconcile"
        );
        assert_eq!(
            count_events(&model_id, "spreadsheet_model.reconciled"),
            reconciles_before
        );
        assert_eq!(styles(&model_id), before);

        evict_session(&model_id);
    }

    /// Events of one type in the model's SQLite ledger.
    fn count_events(model_id: &str, event_type: &str) -> i64 {
        crate::storage::db::with_db(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM spreadsheet_model_events
                 WHERE model_id = ?1 AND event_type = ?2",
                rusqlite::params![model_id, event_type],
                |row| row.get(0),
            )?)
        })
        .unwrap()
    }

    /// (snapshot row count, active_snapshot_id, updated_at) — the model
    /// metadata a reconcile must NOT touch.
    fn model_snapshot_state(model_id: &str) -> (i64, Option<String>, String) {
        crate::storage::db::with_db(|conn| {
            let snapshots: i64 = conn.query_row(
                "SELECT COUNT(*) FROM spreadsheet_snapshots WHERE model_id = ?1",
                rusqlite::params![model_id],
                |row| row.get(0),
            )?;
            let (active, updated) = conn.query_row(
                "SELECT active_snapshot_id, updated_at FROM spreadsheet_models WHERE id = ?1",
                rusqlite::params![model_id],
                |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?)),
            )?;
            Ok((snapshots, active, updated))
        })
        .unwrap()
    }

    /// An untyped cache showing the engine's own parse-failure marker takes
    /// the engine's error kind; any other untyped cache under an
    /// engine-private failure stays committed and unknown.
    #[test]
    fn engine_failure_types_only_its_own_untyped_marker() {
        let cell = |display: &str, value_type: Option<&str>| ProjectedCell {
            display: display.to_string(),
            value_json: Some(json!(display)),
            value_type: value_type.map(str::to_string),
            formula: Some("=NOPE((".to_string()),
            number_format: None,
        };
        let engine = cell("#ERROR!", Some("e"));
        assert_eq!(
            preserve_committed_cell(&cell("#ERROR!", None), engine.clone()),
            cell("#ERROR!", Some("e"))
        );
        assert_eq!(
            preserve_committed_cell(&cell("12", None), engine.clone()),
            cell("12", None)
        );
        assert_eq!(
            preserve_committed_cell(&cell("#ERROR!", Some("s")), engine),
            cell("#ERROR!", Some("s"))
        );
    }

    /// A workbook whose saved results the engine cannot recalculate: A1 and
    /// E1 refer to themselves (Excel iterates them; the engine refuses), B1
    /// and C1 trap A1 behind ISNUMBER and IFERROR. Imported through the
    /// app's streaming path and warmed, as opening it in the app does.
    fn import_circular_workbook(dir: &std::path::Path) -> String {
        use rust_xlsxwriter::{Format, Formula, Workbook};
        let source = dir.join("circular.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        let percent = Format::new().set_num_format("0.0%");
        for (col, formula, saved, format) in [
            (0, "=A1*0.5+0.1168", "0.2335751812980944", Some(&percent)),
            (
                1,
                "=IF(ISNUMBER(A1*2),A1*2,\"NM\")",
                "0.4671503625961888",
                Some(&percent),
            ),
            (2, "=IFERROR(A1*2,0)", "0.4671503625961888", None),
            (4, "=E1*0", "-3.7580113514795288E-2", None),
        ] {
            let formula = Formula::new(formula).set_result(saved);
            match format {
                Some(format) => sheet.write_formula_with_format(0, col, formula, format),
                None => sheet.write_formula(0, col, formula),
            }
            .unwrap();
        }
        workbook.save(&source).unwrap();
        let model_id = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: &dir.join("models"),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Circular".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap()
        .model_id;
        crate::spreadsheet::warm_session(&model_id).unwrap();
        model_id
    }

    fn row_one(model_id: &str) -> Vec<(String, String, String)> {
        query_model(
            model_id,
            "SELECT cell_ref, display_value, CAST(value_json AS VARCHAR) FROM cells \
             WHERE row_index = 1 ORDER BY column_index",
            10,
        )
        .unwrap()
        .rows
        .into_iter()
        .map(|row| {
            let text = |index: usize| row[index].as_str().unwrap_or_default().to_string();
            (text(0), text(1), text(2))
        })
        .collect()
    }

    /// A saved result the engine cannot recalculate keeps its value, and its
    /// display_value is formatted the way a calculated one is: the import's
    /// raw `<v>` text ("0.2335751812980944" where the user sees 23.4%) was
    /// what the agent read in SQL.
    #[test]
    fn kept_saved_results_display_formatted_text() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = import_circular_workbook(dir.path());
        let cells = row_one(&model_id);
        let cell = |reference: &str| {
            cells
                .iter()
                .find(|(cell, _, _)| cell == reference)
                .unwrap_or_else(|| panic!("{reference} in {cells:?}"))
        };
        assert_eq!(cell("A1").1, "23.4%", "{cells:?}");
        assert_eq!(cell("A1").2, "0.2335751812980944");
        assert_eq!(cell("E1").1, "-0.037580114", "{cells:?}");
        evict_session(&model_id);
    }

    /// KNOWN ISSUE (owner decision, vendored-engine patch): a formula that
    /// traps a cell the engine cannot calculate replaces Excel's saved
    /// result with a confident wrong one. ISNUMBER and IFERROR see the
    /// engine's #CIRC! behind A1 (whose saved value is kept), so B1 shows
    /// "NM" and C1 shows 0 where Excel saved 46.7%. Artifact verify flags
    /// B1 (a number that became text) but not C1. When the engine marks
    /// such dependents uncalculable, this test must flip to expect the
    /// saved results.
    #[test]
    fn known_issue_formulas_trapping_an_uncalculable_cell_replace_its_saved_result() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = import_circular_workbook(dir.path());
        let cells = row_one(&model_id);
        let display = |reference: &str| {
            cells
                .iter()
                .find(|(cell, _, _)| cell == reference)
                .map(|(_, display, _)| display.as_str())
        };
        assert_eq!(display("B1"), Some("NM"), "{cells:?}");
        assert_eq!(display("C1"), Some("0"), "{cells:?}");
        evict_session(&model_id);
    }

    /// FIX A: session hydration reconciles a stale projection. Imports
    /// store the FILE'S cached display for formula cells (no engine runs at
    /// import); corrupt one, hydrate, and the projection must show the
    /// evaluated value. The correction is announced through a stashed
    /// reconcile outcome (actor "system"), appends NO operations event and
    /// no undo entry, and the next batch must not re-report the reconciled
    /// cells (attribution is no longer absorbed). Ledger replay reproduces
    /// the reconciled projection exactly.
    #[test]
    fn hydration_reconciles_stale_formula_displays() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet(
                "Sheet1",
                &["1", "2"],
                &[("B4", "=SUM(B1:B2)")],
            )],
        );

        // Corrupt the stored display like a stale import cache would.
        {
            let record = crate::storage::spreadsheet_model::get_model_record(&model_id).unwrap();
            let conn = open_duckdb(&record.duckdb_path).unwrap();
            let conn = conn.lock();
            conn.execute(
                "UPDATE cells SET display_value = '999' WHERE model_id = ?1 AND cell_ref = 'B4'",
                duckdb::params![model_id.as_str()],
            )
            .unwrap();
        }

        let meta_before = model_snapshot_state(&model_id);

        // Hydration (first session touch) reconciles: projection corrected,
        // outcome stashed on the session for the caller to emit.
        let session = session_for(&model_id).unwrap();
        let reconcile = session
            .lock()
            .pending_reconcile
            .take()
            .expect("hydration must stash a reconcile outcome");
        assert_eq!(reconcile.actor, "system");
        assert!(!reconcile.refetch);
        // Event-only append: no snapshot row, no active_snapshot_id bump,
        // no updated_at churn — a volatile model (=TODAY()) reconciles on
        // every open and must not mutate the model metadata each time.
        assert_eq!(reconcile.snapshot_id, None);
        assert_eq!(model_snapshot_state(&model_id), meta_before);
        let reconcile_snapshot: Option<String> = crate::storage::db::with_db(|conn| {
            Ok(conn.query_row(
                "SELECT snapshot_id FROM spreadsheet_model_events
                 WHERE model_id = ?1 AND event_type = ?2",
                rusqlite::params![
                    model_id,
                    crate::storage::spreadsheet_model::RECONCILED_EVENT_TYPE
                ],
                |row| row.get(0),
            )?)
        })
        .unwrap();
        assert!(reconcile_snapshot.is_none());
        let b4 = reconcile
            .sheets
            .iter()
            .flat_map(|sheet| sheet.cells.iter())
            .find(|cell| cell.r == 4 && cell.c == 2)
            .expect("reconcile outcome must list the corrected cell");
        assert_eq!(b4.v, "3");
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "B4").unwrap(),
            ("3".to_string(), Some("=SUM(B1:B2)".to_string()))
        );

        // No operations event, no undo entry — only a reconcile event.
        assert_eq!(undo_state(&model_id), (false, false));
        assert_eq!(
            count_events(
                &model_id,
                crate::storage::spreadsheet_model::OPERATIONS_APPLIED_EVENT_TYPE
            ),
            0
        );
        assert_eq!(
            count_events(
                &model_id,
                crate::storage::spreadsheet_model::RECONCILED_EVENT_TYPE
            ),
            1
        );

        // The next batch reports only its own cells.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("D1", Some(json!(7)), None)])],
        )
        .unwrap();
        let changed: Vec<(u32, u32)> = outcome
            .sheets
            .iter()
            .flat_map(|sheet| sheet.cells.iter().map(|cell| (cell.r, cell.c)))
            .collect();
        assert_eq!(changed, vec![(1, 4)]);
        // Hydration happened before this batch; nothing new to reconcile.
        assert!(take_pending_reconcile(&model_id).is_none());

        // Replay determinism holds: the reconcile event carries its
        // post-state (and no snapshot row), so replaying all events —
        // including a snapshot-less reconcile — reproduces the projection.
        let before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(full_state(&model_id), before);

        evict_session(&model_id);
    }

    #[test]
    fn hydration_projects_range_dependencies_and_formula_errors() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                SpreadsheetModelSheetInput {
                    name: "Data".to_string(),
                    rows: (1..=10).map(|row| vec![row.to_string()]).collect(),
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                },
                SpreadsheetModelSheetInput {
                    name: "Calc".to_string(),
                    rows: vec![vec!["".to_string(), "".to_string()]],
                    formulas: BTreeMap::from([
                        ("B1".to_string(), "=SUM(Data!A1:A10)".to_string()),
                        ("B3".to_string(), "=1/0".to_string()),
                    ]),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                },
            ],
        );

        let _session = session_for(&model_id).unwrap();
        let dependencies = query_model(
            &model_id,
            "SELECT cell_ref, depends_on_cell_ref, depends_on_cell_end, dependency_kind
             FROM dependencies ORDER BY cell_ref, depends_on_cell_ref",
            20,
        )
        .unwrap();
        // Every formula cell owns a row. B3 (`=1/0`) references nothing, and
        // says so with kind 'none' rather than being omitted — the coverage
        // invariant Model Check's circularity rule tests against.
        assert_eq!(
            dependencies.rows,
            vec![
                vec![json!("B1"), json!("A1"), json!("A10"), json!("range")],
                vec![json!("B3"), json!("B3"), json!("B3"), json!("none")],
            ]
        );

        let downstream = query_model_template(
            &model_id,
            "dependency_trace",
            &json!({"cell": "A5", "sheet": "Data"}),
            20,
        )
        .unwrap();
        assert_eq!(downstream.row_count, 1);
        assert_eq!(downstream.rows[0][0], json!("downstream"));
        assert_eq!(downstream.rows[0][4], json!("B1"));
        // Sheets by name, not by internal id.
        assert_eq!(downstream.rows[0][1], json!("Data"));
        assert_eq!(downstream.rows[0][3], json!("Calc"));

        let diagnostics = query_model_template(&model_id, "diagnostics", &json!({}), 20).unwrap();
        assert_eq!(diagnostics.row_count, 1);
        assert_eq!(diagnostics.rows[0][0], json!("formula_error"));
        assert_eq!(diagnostics.rows[0][1], json!("error"));
        assert_eq!(diagnostics.rows[0][3], json!("B3"));
        assert_eq!(diagnostics.columns[2], "sheet_name");
        assert_eq!(diagnostics.rows[0][2], json!("Calc"));
        assert!(diagnostics.rows[0][4]
            .as_str()
            .is_some_and(|message| message.contains("#DIV/0!")));

        let dependency_state_sql = "SELECT id, model_id, sheet_id, cell_ref, depends_on_sheet_id,
                    depends_on_cell_ref, depends_on_cell_end, depends_on_first_row,
                    depends_on_last_row, depends_on_first_col, depends_on_last_col,
                    dependency_kind
             FROM dependencies ORDER BY id";
        let before = query_model(&model_id, dependency_state_sql, 20)
            .unwrap()
            .rows;
        restore_model_from_events(&model_id, None).unwrap();
        let after = query_model(&model_id, dependency_state_sql, 20)
            .unwrap()
            .rows;
        assert_eq!(after, before);
        evict_session(&model_id);
    }

    /// Projection-performance bench note (not a golden): times the hot
    /// paths on a ~20k-cell model — import materialization, first batch
    /// (hydration + warm-up), a structural shift that rewrites every cell,
    /// and a grid window fetch. Prints timings for before/after comparison.
    /// A wall-clock budget is opt-in because shared CI runners vary enough to
    /// make latency thresholds noisy.
    #[test]
    fn structural_shift_latency_on_large_model() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        // 400 rows x 50 cols = 20_000 cells.
        let rows: Vec<Vec<String>> = (0..400)
            .map(|row| (0..50).map(|col| format!("{}", row * 50 + col)).collect())
            .collect();
        let import_started = std::time::Instant::now();
        let model_id = model_with(
            dir.path(),
            vec![SpreadsheetModelSheetInput {
                name: "Sheet1".to_string(),
                rows,
                formulas: BTreeMap::new(),
                number_formats: BTreeMap::new(),
                start_row: Some(1),
                start_column: Some(1),
            }],
        );
        let import_elapsed = import_started.elapsed();

        // First batch pays hydration plus the projection warm-up flush.
        let warm_started = std::time::Instant::now();
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("BZ1", Some(json!(0)), None)])],
        )
        .unwrap();
        let warm_elapsed = warm_started.elapsed();

        // The structural shift rewrites all ~20k cells in the projection.
        let insert_started = std::time::Instant::now();
        let structural = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: "Sheet1".to_string(),
                row: 1,
                count: 1,
            }],
        )
        .unwrap();
        let insert_elapsed = insert_started.elapsed();
        assert!(structural.metrics.full_workbook_scan);
        assert!(structural.metrics.engine_cells_read >= 20_000);
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "A2").unwrap().0, "0");
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "AX401").unwrap().0,
            "19999"
        );

        // A single-cell edit models keystroke latency on a warm session. Its
        // complexity evidence must stay independent of the 20k unrelated
        // occupied cells.
        let keystroke_started = std::time::Instant::now();
        let edit = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("A1", Some(json!(42)), None)])],
        )
        .unwrap();
        let keystroke_elapsed = keystroke_started.elapsed();
        assert!(!edit.metrics.full_workbook_scan);
        assert_eq!(edit.metrics.engine_cells_read, 1);
        assert_eq!(sheet_cell_row(&model_id, "Sheet1", "A1").unwrap().0, "42");

        let fetch_started = std::time::Instant::now();
        crate::storage::spreadsheet_grid::fetch_range(&model_id, 0, 1, 60, 1, 20).unwrap();
        let fetch_elapsed = fetch_started.elapsed();

        println!(
            "[bench 20k cells] import={import_elapsed:?} first_batch={warm_elapsed:?} \
             insert_rows_shift={insert_elapsed:?} single_cell_edit={keystroke_elapsed:?} \
             fetch_range={fetch_elapsed:?}"
        );
        if let Ok(seconds) = std::env::var("GLASSWORK_SPREADSHEET_PERF_BUDGET_SECS") {
            let seconds = seconds
                .parse::<u64>()
                .expect("GLASSWORK_SPREADSHEET_PERF_BUDGET_SECS must be an integer");
            assert!(
                insert_elapsed < std::time::Duration::from_secs(seconds),
                "structural shift on a 20k-cell model took {insert_elapsed:?}"
            );
        }

        evict_session(&model_id);
    }

    /// Opt-in workload measurements and independently readable artifacts.
    /// Run alone: a concurrent test suite is a different load condition.
    #[test]
    #[ignore = "manual cold/warm structural matrix with saved synthetic artifacts"]
    fn structural_performance_matrix() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let repeats = std::env::var("GLASSWORK_PERF_REPEATS")
            .ok()
            .map(|n| n.parse::<usize>().unwrap())
            .unwrap_or(3);
        assert!((1..=3).contains(&repeats));
        for repeat in 1..=repeats {
            for (rows, cols, mixed) in [
                (100, 10, false),
                (400, 50, false),
                (1_000, 50, false),
                (400, 50, true),
            ] {
                for warm in [false, true] {
                    let dir = tempfile::Builder::new()
                        .prefix("glasswork-structural-performance-")
                        .tempdir()
                        .unwrap();
                    let root = dir.path();
                    let mut values = (0..rows)
                        .map(|row| {
                            (0..cols)
                                .map(|col| (row * cols + col).to_string())
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>();
                    let mut formulas = BTreeMap::new();
                    let mut formats = BTreeMap::new();
                    if mixed {
                        for (row, values) in values.iter_mut().enumerate() {
                            let r = row + 1;
                            values[cols - 1] = (row * cols * 2 + 1).to_string();
                            formulas.insert(
                                format!("{}{r}", column_label_one_based(cols)),
                                format!("=A{r}+B{r}"),
                            );
                            formats.insert(format!("B{r}"), "0.00".into());
                        }
                    }
                    let started = std::time::Instant::now();
                    let model_id = model_with(
                        root,
                        vec![SpreadsheetModelSheetInput {
                            name: "Sheet1".into(),
                            rows: values,
                            formulas,
                            number_formats: formats,
                            start_row: Some(1),
                            start_column: Some(1),
                        }],
                    );
                    let import_ms = started.elapsed().as_secs_f64() * 1000.0;
                    if mixed {
                        let mut styles = (1..=cols)
                            .map(|col| crate::spreadsheet::ops::SpreadsheetCellStyleEdit {
                                cell: format!("{}1", column_label_one_based(col)),
                                bold: Some(Some(true)),
                                fill_color: Some(Some("#DDEEFF".into())),
                                ..Default::default()
                            })
                            .collect::<Vec<_>>();
                        styles.extend((1..=rows).map(|r| {
                            crate::spreadsheet::ops::SpreadsheetCellStyleEdit {
                                cell: format!("A{r}"),
                                font_color: Some(Some("#112233".into())),
                                ..Default::default()
                            }
                        }));
                        apply_operations(
                            &model_id,
                            "user",
                            vec![SpreadsheetModelOperation::SetCellStyles {
                                sheet_name: "Sheet1".into(),
                                styles,
                            }],
                        )
                        .unwrap();
                    }
                    // Style setup may hydrate. Cold means an evicted engine
                    // session, not cold OS/file caches or a fresh app process.
                    if !warm {
                        evict_session(&model_id);
                    }
                    let started = std::time::Instant::now();
                    if warm {
                        let session = session_for(&model_id).unwrap();
                        ensure_hydrated(&mut session.lock(), &model_id).unwrap();
                    }
                    let warm_ms = started.elapsed().as_secs_f64() * 1000.0;
                    let was_hydrated = super::super::session::peek_session(&model_id)
                        .is_some_and(|session| session.lock().hydrated);
                    assert_eq!(
                        was_hydrated, warm,
                        "cold and forced-warm fixtures must remain distinct"
                    );
                    let observed =
                        crate::storage::spreadsheet_model::model_ledger_identity(&model_id)
                            .unwrap();
                    let started = std::time::Instant::now();
                    let applied = crate::storage::spreadsheet_access::at_snapshot(
                        &model_id,
                        observed.0.as_deref().unwrap(),
                        observed.1,
                        || {
                            apply_operations(
                                &model_id,
                                "user",
                                vec![SpreadsheetModelOperation::InsertRows {
                                    sheet_name: "Sheet1".into(),
                                    row: 1,
                                    count: 1,
                                }],
                            )
                        },
                    )
                    .unwrap();
                    let insert_ms = started.elapsed().as_secs_f64() * 1000.0;
                    assert!(applied.metrics.full_workbook_scan);
                    assert!(applied.metrics.engine_cells_read >= rows * cols);
                    let stale = crate::storage::spreadsheet_access::at_snapshot(
                        &model_id,
                        observed.0.as_deref().unwrap(),
                        observed.1,
                        || {
                            apply_operations(
                                &model_id,
                                "agent:synthetic-stale",
                                vec![set_cells("Sheet1", &[("A1", Some(json!(999)), None)])],
                            )
                        },
                    )
                    .unwrap_err()
                    .to_string();
                    assert!(stale.contains("SPREADSHEET_REVISION_CONFLICT"));
                    crate::spreadsheet::export_model_xlsx(
                        &model_id,
                        None,
                        &root.join("inserted.xlsx"),
                        false,
                    )
                    .unwrap();
                    let revision =
                        crate::storage::spreadsheet_model::model_ledger_identity(&model_id)
                            .unwrap();
                    let started = std::time::Instant::now();
                    crate::storage::spreadsheet_access::at_snapshot(
                        &model_id,
                        revision.0.as_deref().unwrap(),
                        revision.1,
                        || undo(&model_id),
                    )
                    .unwrap();
                    let undo_ms = started.elapsed().as_secs_f64() * 1000.0;
                    crate::spreadsheet::export_model_xlsx(
                        &model_id,
                        None,
                        &root.join("undone.xlsx"),
                        false,
                    )
                    .unwrap();
                    let revision =
                        crate::storage::spreadsheet_model::model_ledger_identity(&model_id)
                            .unwrap();
                    let started = std::time::Instant::now();
                    crate::storage::spreadsheet_access::at_snapshot(
                        &model_id,
                        revision.0.as_deref().unwrap(),
                        revision.1,
                        || redo(&model_id),
                    )
                    .unwrap();
                    let redo_ms = started.elapsed().as_secs_f64() * 1000.0;
                    crate::spreadsheet::export_model_xlsx(
                        &model_id,
                        None,
                        &root.join("redone.xlsx"),
                        false,
                    )
                    .unwrap();
                    let started = std::time::Instant::now();
                    let typed = apply_operations(
                        &model_id,
                        "user",
                        vec![set_cells("Sheet1", &[("A1", Some(json!(42)), None)])],
                    )
                    .unwrap();
                    let type_ms = started.elapsed().as_secs_f64() * 1000.0;
                    assert!(!typed.metrics.full_workbook_scan);
                    crate::spreadsheet::export_model_xlsx(
                        &model_id,
                        None,
                        &root.join("typed.xlsx"),
                        false,
                    )
                    .unwrap();
                    let record = json!({"rows":rows,"cols":cols,"mixed":mixed,"warm":warm,"beforeHydrated":was_hydrated,"repeat":repeat,"modelId":model_id,"importMs":import_ms,"warmMs":warm_ms,"insertMs":insert_ms,"undoMs":undo_ms,"redoMs":redo_ms,"typeMs":type_ms,"staleError":stale,"insertSnapshotId":applied.snapshot_id,"insertSequence":applied.sequence});
                    std::fs::write(
                        root.join("measurements.json"),
                        serde_json::to_vec_pretty(&record).unwrap(),
                    )
                    .unwrap();
                    eprintln!("[structural matrix] {record}");
                    evict_session(&model_id);
                    if std::env::var_os("GW_RELIABILITY_KEEP").is_some() {
                        println!("STRUCTURAL_PERFORMANCE_EVIDENCE {}", root.display());
                        let _ = dir.keep();
                    }
                }
            }
        }
    }

    /// Deterministic pseudo-random generator (64-bit LCG, Knuth constants).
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

    struct OpGenerator {
        rng: Lcg,
        sheet_names: Vec<String>,
        unique: usize,
        include_annotations: bool,
    }

    impl OpGenerator {
        fn new(seed: u64, include_annotations: bool) -> Self {
            Self {
                rng: Lcg(seed),
                sheet_names: vec!["Sheet1".to_string()],
                unique: 0,
                include_annotations,
            }
        }

        fn random_sheet(&mut self) -> String {
            let index = self.rng.below(self.sheet_names.len() as u64) as usize;
            self.sheet_names[index].clone()
        }

        fn random_edit(&mut self, index: usize) -> SpreadsheetCellEdit {
            let cell_ref = format!(
                "{}{}",
                column_label_one_based((self.rng.below(6) + 1) as usize),
                self.rng.below(10) + 1
            );
            match self.rng.below(6) {
                0 => SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref,
                    value: Some(json!(self.rng.below(1000) as f64)),
                    formula: None,
                    number_format: None,
                },
                1 => SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref,
                    value: Some(json!(format!("text {index}"))),
                    formula: None,
                    number_format: None,
                },
                2 => SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref,
                    value: Some(json!("'10%")),
                    formula: None,
                    number_format: None,
                },
                3 => SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref,
                    value: None,
                    formula: Some(format!("=SUM(A1:A{})", self.rng.below(10) + 1)),
                    number_format: None,
                },
                // Formatted numeric input — exercises number-format capture
                // and restore through the undo/redo and replay properties.
                4 => SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref,
                    value: Some(json!(format!("{}%", self.rng.below(90) + 1))),
                    formula: None,
                    number_format: None,
                },
                _ => SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref,
                    value: None,
                    formula: None,
                    number_format: None,
                },
            }
        }

        /// A random style directive: set / clear / leave-alone per aspect.
        fn random_style_edit(&mut self) -> SpreadsheetCellStyleEdit {
            let cell = format!(
                "{}{}",
                column_label_one_based((self.rng.below(6) + 1) as usize),
                self.rng.below(10) + 1
            );
            let palette = ["#0000FF", "#008000", "#7030A0", "#FFF2CC"];
            let color = |rng: &mut Lcg| match rng.below(3) {
                0 => None,
                1 => Some(None),
                _ => Some(Some(palette[rng.below(4) as usize].to_string())),
            };
            let font_color = color(&mut self.rng);
            let fill_color = color(&mut self.rng);
            let bold = match self.rng.below(3) {
                0 => None,
                1 => Some(None),
                _ => Some(Some(true)),
            };
            let border = match self.rng.below(4) {
                0 | 1 => None,
                2 => Some(None),
                _ => {
                    let edges = ["all", "outline", "top", "bottom", "left", "right", "none"]
                        [self.rng.below(7) as usize];
                    let style = ["thin", "medium", "thick", "double"][self.rng.below(4) as usize];
                    Some(Some(SpreadsheetBorderDirective {
                        edges: Some(edges.to_string()),
                        style: Some(style.to_string()),
                        color: (self.rng.below(2) == 0)
                            .then(|| palette[self.rng.below(4) as usize].to_string()),
                        ..Default::default()
                    }))
                }
            };
            let align = match self.rng.below(4) {
                0 | 1 => None,
                2 => Some(None),
                _ => {
                    let axis = |rng: &mut Lcg, values: [&str; 3]| match rng.below(3) {
                        0 => None,
                        1 => Some(None),
                        _ => Some(Some(values[rng.below(3) as usize].to_string())),
                    };
                    Some(Some(SpreadsheetAlignDirective {
                        h: axis(&mut self.rng, ["left", "center", "right"]),
                        v: axis(&mut self.rng, ["top", "middle", "bottom"]),
                    }))
                }
            };
            SpreadsheetCellStyleEdit {
                cell,
                font_color,
                bold,
                italic: match self.rng.below(3) {
                    0 => None,
                    1 => Some(None),
                    _ => Some(Some(self.rng.below(2) == 0)),
                },
                underline: match self.rng.below(3) {
                    0 => None,
                    1 => Some(None),
                    _ => Some(Some(self.rng.below(2) == 0)),
                },
                fill_color,
                border,
                align,
            }
        }

        fn next_op(&mut self, index: usize) -> SpreadsheetModelOperation {
            let annotation_slots = if self.include_annotations { 3 } else { 0 };
            match self.rng.below(14 + annotation_slots) {
                0..=4 => {
                    let sheet_name = self.random_sheet();
                    let count = self.rng.below(3) + 1;
                    SpreadsheetModelOperation::SetCells {
                        sheet_name,
                        cells: (0..count).map(|_| self.random_edit(index)).collect(),
                    }
                }
                5 => SpreadsheetModelOperation::InsertRows {
                    sheet_name: self.random_sheet(),
                    row: (self.rng.below(6) + 1) as u32,
                    count: (self.rng.below(2) + 1) as u32,
                },
                6 => SpreadsheetModelOperation::DeleteRows {
                    sheet_name: self.random_sheet(),
                    row: (self.rng.below(6) + 1) as u32,
                    count: 1,
                },
                7 => SpreadsheetModelOperation::InsertCols {
                    sheet_name: self.random_sheet(),
                    col: (self.rng.below(4) + 1) as u32,
                    count: 1,
                },
                8 => SpreadsheetModelOperation::DeleteCols {
                    sheet_name: self.random_sheet(),
                    col: (self.rng.below(4) + 1) as u32,
                    count: 1,
                },
                9 => {
                    if self.sheet_names.len() < 4 {
                        self.unique += 1;
                        let name = format!("Extra{}", self.unique);
                        self.sheet_names.push(name.clone());
                        SpreadsheetModelOperation::AddSheet { name, index: None }
                    } else {
                        SpreadsheetModelOperation::SetCells {
                            sheet_name: self.random_sheet(),
                            cells: vec![self.random_edit(index)],
                        }
                    }
                }
                10 => {
                    let position = self.rng.below(self.sheet_names.len() as u64) as usize;
                    self.unique += 1;
                    let new = format!("Renamed{}", self.unique);
                    let old = std::mem::replace(&mut self.sheet_names[position], new.clone());
                    SpreadsheetModelOperation::RenameSheet { old, new }
                }
                11 => {
                    if self.sheet_names.len() > 1 {
                        let position =
                            (self.rng.below((self.sheet_names.len() - 1) as u64) + 1) as usize;
                        let name = self.sheet_names.remove(position);
                        SpreadsheetModelOperation::DeleteSheet { name }
                    } else {
                        SpreadsheetModelOperation::SetCells {
                            sheet_name: self.random_sheet(),
                            cells: vec![self.random_edit(index)],
                        }
                    }
                }
                12 => SpreadsheetModelOperation::SetColumnWidth {
                    sheet_name: self.random_sheet(),
                    col: (self.rng.below(6) + 1) as u32,
                    width: ((self.rng.below(30) + 4) * 10) as f64,
                },
                13 => SpreadsheetModelOperation::SetRowHeight {
                    sheet_name: self.random_sheet(),
                    row: (self.rng.below(8) + 1) as u32,
                    height: ((self.rng.below(20) + 2) * 4) as f64,
                },
                14 => SpreadsheetModelOperation::AddComment {
                    sheet: self.random_sheet(),
                    cell: "B2".to_string(),
                    body: format!("comment {index}"),
                    author: Some("reviewer".to_string()),
                },
                15 => {
                    let sheet_name = self.random_sheet();
                    let count = self.rng.below(2) + 1;
                    SpreadsheetModelOperation::SetCellStyles {
                        sheet_name,
                        styles: (0..count).map(|_| self.random_style_edit()).collect(),
                    }
                }
                _ => SpreadsheetModelOperation::AttachSource {
                    sheet: self.random_sheet(),
                    cell: "B3".to_string(),
                    title: format!("source {index}"),
                    uri: Some(format!("https://example.com/{index}")),
                    source_type: Some("web".to_string()),
                    anchor: None,
                    excerpt: None,
                },
            }
        }
    }

    /// Ledger replay determinism over the full operation vocabulary:
    /// engine batches (cell edits, inserts, deletes, sheet ops) and
    /// annotations replayed from the append-only ledger must rebuild the
    /// exact materialized state, ids included.
    #[test]
    fn ledger_replay_reproduces_engine_batches_exactly() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet(
                "Sheet1",
                &["1", "2"],
                &[("B4", "=SUM(B1:B2)")],
            )],
        );

        let mut generator = OpGenerator::new(0xC0FF_EE00_5EED_1234, true);
        for index in 0..60 {
            let operation = generator.next_op(index);
            apply_operations(&model_id, "replay-test", vec![operation]).unwrap();
        }

        let before = full_state(&model_id);
        assert!(before.len() > 30, "expected substantial state to compare");

        let restored = restore_model_from_events(&model_id, None).unwrap();
        // 62 = import + hydration reconcile (the imported formula cell's
        // display is computed on first session touch) + 60 batches.
        assert_eq!(restored.replayed_event_count, 62);
        assert_eq!(full_state(&model_id), before);

        evict_session(&model_id);
    }

    /// Undo/redo property: apply random batch -> undo -> state identical to
    /// before (values, formulas, sheet list); redo -> identical to after.
    #[test]
    fn undo_redo_round_trips_random_batches() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet(
                "Sheet1",
                &["1", "2", "3"],
                &[("B5", "=SUM(B1:B3)")],
            )],
        );
        // Warm-up batch: normalizes the imported projection representation
        // so state snapshots compare engine-authored rows on both sides.
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("F9", Some(json!(0)), None)])],
        )
        .unwrap();

        let mut generator = OpGenerator::new(0x5EED_CAFE_F00D_D00D, false);
        for round in 0..25 {
            let batch_len = generator.rng.below(3) + 1;
            // Snapshot the generator's sheet mirror so a failed assumption in
            // one round doesn't corrupt later rounds.
            let batch: Vec<SpreadsheetModelOperation> = (0..batch_len)
                .map(|offset| generator.next_op(round * 10 + offset as usize))
                .collect();

            let before = semantic_state(&model_id);
            apply_operations(&model_id, "property-test", batch.clone()).unwrap();
            let after = semantic_state(&model_id);

            let (can_undo, _) = undo_state(&model_id);
            assert!(can_undo);

            undo(&model_id).unwrap_or_else(|error| {
                panic!("undo failed in round {round} for {batch:?}: {error}")
            });
            assert_eq!(
                semantic_state(&model_id),
                before,
                "undo must restore pre-batch state (round {round})"
            );

            let (_, can_redo) = undo_state(&model_id);
            assert!(can_redo);
            redo(&model_id).unwrap();
            assert_eq!(
                semantic_state(&model_id),
                after,
                "redo must restore post-batch state (round {round})"
            );
        }

        evict_session(&model_id);
    }

    /// The required chart undo/redo gate: add -> update -> delete, then
    /// undo x3 and redo x3, with the chart table identical at every step
    /// (ids included — redo must reuse the pre-assigned chart id), and
    /// ledger replay reproducing the final materialization.
    #[test]
    fn chart_ops_round_trip_through_undo_redo_and_replay() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["10", "20", "30"], &[])],
        );

        let state0 = chart_table(&model_id);
        assert!(state0.is_empty());

        // Add.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![add_chart("Sheet1!$B$1:$B$3", "Sheet1!$A$1:$A$3", "H2")],
        )
        .unwrap();
        let charts = outcome.charts.expect("add batch must carry charts");
        assert_eq!(charts.len(), 1);
        assert_eq!(charts[0].width_px, 480.0, "default width applies");
        assert_eq!(charts[0].height_px, 300.0, "default height applies");
        let chart_id = charts[0].id.clone();
        let state1 = chart_table(&model_id);

        // Update (whole-spec replacement + move + resize).
        let mut new_spec = chart_spec("Sheet1!$B$2:$B$3", "Sheet1!$A$2:$A$3");
        new_spec.kind = SpreadsheetChartKind::Line;
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::UpdateChart {
                chart_id: chart_id.clone(),
                sheet_name: None,
                anchor_cell: Some("D8".to_string()),
                width: Some(600.0),
                height: None,
                spec: Some(new_spec),
            }],
        )
        .unwrap();
        assert!(outcome.charts.is_some(), "update batch must carry charts");
        let state2 = chart_table(&model_id);
        assert_ne!(state1, state2);

        // Delete.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteChart {
                chart_id: chart_id.clone(),
            }],
        )
        .unwrap();
        assert_eq!(
            outcome.charts.as_deref(),
            Some(&[] as &[_]),
            "delete batch carries the (now empty) chart list"
        );
        let state3 = chart_table(&model_id);
        assert!(state3.is_empty());

        // Undo x3 walks back through every state, ids preserved.
        undo(&model_id).unwrap();
        assert_eq!(chart_table(&model_id), state2, "undo delete");
        undo(&model_id).unwrap();
        assert_eq!(chart_table(&model_id), state1, "undo update");
        undo(&model_id).unwrap();
        assert_eq!(chart_table(&model_id), state0, "undo add");

        // Redo x3 walks forward again — the redo of add must reuse the
        // original chart id or the following update/delete would orphan.
        redo(&model_id).unwrap();
        assert_eq!(chart_table(&model_id), state1, "redo add");
        redo(&model_id).unwrap();
        assert_eq!(chart_table(&model_id), state2, "redo update");
        redo(&model_id).unwrap();
        assert_eq!(chart_table(&model_id), state3, "redo delete");

        // Ledger replay reproduces the exact materialization.
        let before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(before, full_state(&model_id), "replay determinism");
        evict_session(&model_id);
    }

    /// Structural edits move chart anchors and every A1 range inside the
    /// spec; unrelated cell edits do NOT attach charts to the outcome.
    #[test]
    fn structural_edits_remap_chart_anchor_and_ranges() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["1", "2", "3"], &[])],
        );
        apply_operations(
            &model_id,
            "user",
            vec![add_chart("Sheet1!$B$2:$E$2", "Sheet1!$B$1:$E$1", "H2")],
        )
        .unwrap();

        // Insert two rows above everything: anchor and both ranges shift.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertRows {
                sheet_name: "Sheet1".to_string(),
                row: 1,
                count: 2,
            }],
        )
        .unwrap();
        assert!(
            outcome.charts.is_some(),
            "a structural op that moved a chart must attach charts"
        );
        let (anchor, categories, values) = single_chart_refs(&model_id);
        assert_eq!(anchor, "H4");
        assert_eq!(categories, "Sheet1!$B$3:$E$3");
        assert_eq!(values, "Sheet1!$B$4:$E$4");

        // Insert a column inside the ranges: they grow; the anchor shifts.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::InsertCols {
                sheet_name: "Sheet1".to_string(),
                col: 3,
                count: 1,
            }],
        )
        .unwrap();
        let (anchor, categories, values) = single_chart_refs(&model_id);
        assert_eq!(anchor, "I4");
        assert_eq!(categories, "Sheet1!$B$3:$F$3");
        assert_eq!(values, "Sheet1!$B$4:$F$4");

        // An unrelated cell batch must not attach charts.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("A9", Some(json!(1)), None)])],
        )
        .unwrap();
        assert!(
            outcome.charts.is_none(),
            "unrelated cell batches must not attach charts"
        );

        // Rename rewrites the sheet name AND the qualified references.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::RenameSheet {
                old: "Sheet1".to_string(),
                new: "Model".to_string(),
            }],
        )
        .unwrap();
        let charts = outcome.charts.expect("rename must attach charts");
        assert_eq!(charts[0].sheet_name, "Model");
        let (_, categories, values) = single_chart_refs(&model_id);
        assert_eq!(categories, "Model!$B$3:$F$3");
        assert_eq!(values, "Model!$B$4:$F$4");

        // Undo of the rename restores names and references exactly.
        undo(&model_id).unwrap();
        let (_, categories, values) = single_chart_refs(&model_id);
        assert_eq!(categories, "Sheet1!$B$3:$F$3");
        assert_eq!(values, "Sheet1!$B$4:$F$4");

        // Replay determinism holds across the structural/rename remaps —
        // the live path and replay run the same shift code on the same
        // recorded events.
        let before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(before, full_state(&model_id), "replay determinism");
        evict_session(&model_id);
    }

    /// A destructive delete shrinks ranges Excel-style; undo restores the
    /// exact pre-delete chart (the inverse carries full chart pre-images —
    /// shifting alone could not recover a shrunk range).
    #[test]
    fn delete_rows_shrinks_chart_ranges_and_undo_restores_exactly() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["1", "2", "3", "4", "5"], &[])],
        );
        apply_operations(
            &model_id,
            "user",
            vec![add_chart("Sheet1!$B$2:$B$5", "Sheet1!$A$2:$A$5", "H3")],
        )
        .unwrap();
        let before = chart_table(&model_id);

        // Delete rows 4-5: the range loses its tail.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Sheet1".to_string(),
                row: 4,
                count: 2,
            }],
        )
        .unwrap();
        let (anchor, _, values) = single_chart_refs(&model_id);
        assert_eq!(anchor, "H3", "anchor above the band stays");
        assert_eq!(values, "Sheet1!$B$2:$B$3");

        undo(&model_id).unwrap();
        assert_eq!(
            chart_table(&model_id),
            before,
            "undo must restore the exact pre-delete chart"
        );
        let full_before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(full_before, full_state(&model_id), "replay determinism");
        evict_session(&model_id);
    }

    /// Deleting a sheet drops its charts; undo restores them (same chart
    /// id) on the re-added sheet, sheet_id re-linked by name.
    #[test]
    fn deleting_a_sheet_drops_its_charts_and_undo_restores_them() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Sheet1", &["1"], &[]),
                simple_sheet("Charts", &["1", "2"], &[]),
            ],
        );
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::AddChart {
                sheet_name: "Charts".to_string(),
                anchor_cell: "D2".to_string(),
                width: None,
                height: None,
                spec: chart_spec("Charts!$B$1:$B$2", "Charts!$A$1:$A$2"),
                chart_id: None,
            }],
        )
        .unwrap();
        let before = chart_table(&model_id);
        assert_eq!(before.len(), 1);

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteSheet {
                name: "Charts".to_string(),
            }],
        )
        .unwrap();
        assert_eq!(
            outcome.charts.as_deref(),
            Some(&[] as &[_]),
            "sheet delete that dropped a chart attaches the empty list"
        );
        assert!(chart_table(&model_id).is_empty());

        undo(&model_id).unwrap();
        assert_eq!(chart_table(&model_id), before, "chart restored with its id");
        // The restored chart must point at the RE-MINTED sheet id.
        let orphans = query_model(
            &model_id,
            "SELECT c.id FROM charts c LEFT JOIN sheets s
             ON s.id = c.sheet_id AND s.model_id = c.model_id
             WHERE s.id IS NULL",
            10,
        )
        .unwrap();
        assert_eq!(orphans.row_count, 0, "chart re-links to the new sheet id");
        evict_session(&model_id);
    }

    /// FINDING regression: two `add_chart` ops with the SAME explicit
    /// chart_id in one batch passed validation (the check only consulted
    /// the projection, which lags the batch), the event appended, the
    /// DuckDB write failed on PRIMARY KEY — and the ledger held a
    /// permanently unreplayable event. Duplicates must fail BEFORE the
    /// append, whether against the projection or the same batch.
    #[test]
    fn duplicate_chart_ids_fail_before_the_ledger_append() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["10", "20", "30"], &[])],
        );
        let explicit = |anchor: &str| SpreadsheetModelOperation::AddChart {
            sheet_name: "Sheet1".to_string(),
            anchor_cell: anchor.to_string(),
            width: None,
            height: None,
            spec: chart_spec("Sheet1!$B$1:$B$3", "Sheet1!$A$1:$A$3"),
            chart_id: Some("chart_dup".to_string()),
        };

        // Same-batch duplicate: rejected pre-append, nothing lands.
        let error = apply_operations(&model_id, "user", vec![explicit("H2"), explicit("H20")])
            .expect_err("same-batch duplicate chart ids must be rejected");
        assert!(
            error.to_string().contains("already exists"),
            "names the conflict: {error}"
        );
        assert!(chart_table(&model_id).is_empty(), "nothing was added");

        // Cross-batch duplicate against the projection still fails too.
        apply_operations(&model_id, "user", vec![explicit("H2")]).unwrap();
        let error = apply_operations(&model_id, "user", vec![explicit("H20")])
            .expect_err("projection duplicate chart ids must be rejected");
        assert!(error.to_string().contains("already exists"), "{error}");
        assert_eq!(chart_table(&model_id).len(), 1);

        // The failed batches never reached the ledger: replay still works.
        let before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(before, full_state(&model_id), "ledger replays cleanly");
        evict_session(&model_id);
    }

    /// FINDING regression: a batch with two `delete_chart` of the same id
    /// passed validation twice (the existence check only consulted the
    /// projection, which lags the batch) and appended an event whose
    /// recorded inverse was [add_chart X, add_chart X] — undo then failed
    /// forever on the duplicate-id gate. The double delete must fail
    /// BEFORE the append, like duplicate `remove_assertion`.
    #[test]
    fn duplicate_chart_deletes_fail_before_the_ledger_append() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["10", "20", "30"], &[])],
        );
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![add_chart("Sheet1!$B$1:$B$3", "Sheet1!$A$1:$A$3", "H2")],
        )
        .unwrap();
        let chart_id = outcome.charts.expect("add batch carries charts")[0]
            .id
            .clone();
        let sequence_before = latest_event_sequence(&model_id).unwrap();

        let delete = || SpreadsheetModelOperation::DeleteChart {
            chart_id: chart_id.clone(),
        };
        let error = apply_operations(&model_id, "user", vec![delete(), delete()])
            .expect_err("same-batch duplicate chart deletes must be rejected");
        assert!(
            error.to_string().contains("earlier in this batch"),
            "duplicate delete must fail pre-append: {error}"
        );
        assert_eq!(
            latest_event_sequence(&model_id).unwrap(),
            sequence_before,
            "the failed batch never reached the ledger"
        );
        assert_eq!(chart_table(&model_id).len(), 1, "the chart survives");

        // A single delete still works, and undo restores the chart —
        // exactly what the poisoned inverse used to break.
        apply_operations(&model_id, "user", vec![delete()]).unwrap();
        assert!(chart_table(&model_id).is_empty());
        undo(&model_id).unwrap();
        assert_eq!(chart_table(&model_id).len(), 1, "undo replays the inverse");
        evict_session(&model_id);
    }

    /// FINDING regression: an unexportable chart spec (empty series, CSS
    /// color name) was accepted into the ledger; from then on EVERY export
    /// permanently fell back to the lossy rebuild. Exportability is now
    /// validated pre-append with a teaching error.
    #[test]
    fn unexportable_chart_specs_fail_before_the_ledger_append() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["10", "20", "30"], &[])],
        );

        let mut empty_series = chart_spec("Sheet1!$B$1:$B$3", "Sheet1!$A$1:$A$3");
        empty_series.series.clear();
        let error = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::AddChart {
                sheet_name: "Sheet1".to_string(),
                anchor_cell: "H2".to_string(),
                width: None,
                height: None,
                spec: empty_series,
                chart_id: None,
            }],
        )
        .expect_err("an empty-series spec must be rejected");
        assert!(
            error.to_string().contains("no series"),
            "teaches the fix: {error}"
        );

        let mut css_color = chart_spec("Sheet1!$B$1:$B$3", "Sheet1!$A$1:$A$3");
        css_color.series[0].color = Some("blue".to_string());
        let error = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::AddChart {
                sheet_name: "Sheet1".to_string(),
                anchor_cell: "H2".to_string(),
                width: None,
                height: None,
                spec: css_color.clone(),
                chart_id: None,
            }],
        )
        .expect_err("a CSS color name must be rejected");
        assert!(
            error.to_string().contains("blue") && error.to_string().contains("#RRGGBB"),
            "teaches the fix: {error}"
        );
        assert!(chart_table(&model_id).is_empty());

        // update_chart gets the same gate.
        apply_operations(
            &model_id,
            "user",
            vec![add_chart("Sheet1!$B$1:$B$3", "Sheet1!$A$1:$A$3", "H2")],
        )
        .unwrap();
        let chart_id = chart_table(&model_id)[0][0].as_str().unwrap().to_string();
        let before = chart_table(&model_id);
        let error = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::UpdateChart {
                chart_id,
                sheet_name: None,
                anchor_cell: None,
                width: None,
                height: None,
                spec: Some(css_color),
            }],
        )
        .expect_err("update to an unexportable spec must be rejected");
        assert!(error.to_string().contains("blue"), "{error}");
        assert_eq!(chart_table(&model_id), before, "chart unchanged");

        // Nothing poisoned the ledger: replay reproduces the state.
        let full_before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(full_before, full_state(&model_id), "ledger replays cleanly");
        evict_session(&model_id);
    }

    /// FINDING regression: the shift functions resolved a structural op's
    /// sheet name AFTER the batch's renames applied, so one batch
    /// [insert_rows on S, rename S->T] silently skipped the chart AND
    /// comment remaps. Both must land, live and on replay.
    #[test]
    fn same_batch_structural_edit_and_rename_still_remap_charts_and_comments() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["1", "2", "3"], &[])],
        );
        apply_operations(
            &model_id,
            "user",
            vec![
                add_chart("Sheet1!$B$2:$E$2", "Sheet1!$B$1:$E$1", "H2"),
                SpreadsheetModelOperation::AddComment {
                    sheet: "Sheet1".to_string(),
                    cell: "B3".to_string(),
                    body: "note".to_string(),
                    author: None,
                },
            ],
        )
        .unwrap();
        let charts_before = chart_table(&model_id);

        // The probe batch: structural edit FIRST, rename SECOND.
        apply_operations(
            &model_id,
            "user",
            vec![
                SpreadsheetModelOperation::InsertRows {
                    sheet_name: "Sheet1".to_string(),
                    row: 1,
                    count: 2,
                },
                SpreadsheetModelOperation::RenameSheet {
                    old: "Sheet1".to_string(),
                    new: "Model".to_string(),
                },
            ],
        )
        .unwrap();

        let (anchor, categories, values) = single_chart_refs(&model_id);
        assert_eq!(anchor, "H4", "chart anchor shifted despite the rename");
        assert_eq!(categories, "Model!$B$3:$E$3", "range shifted AND renamed");
        assert_eq!(values, "Model!$B$4:$E$4", "range shifted AND renamed");
        let comments = query_model(&model_id, "SELECT cell_ref FROM comments", 10).unwrap();
        assert_eq!(
            comments.rows[0][0].as_str(),
            Some("B5"),
            "comment anchor shifted despite the rename"
        );

        // Undo restores the exact pre-batch chart and comment.
        undo(&model_id).unwrap();
        assert_eq!(chart_table(&model_id), charts_before, "undo exactness");
        let comments = query_model(&model_id, "SELECT cell_ref FROM comments", 10).unwrap();
        assert_eq!(comments.rows[0][0].as_str(), Some("B3"));
        redo(&model_id).unwrap();

        // Live and replay share the shift path: replay stays deterministic.
        let before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(before, full_state(&model_id), "replay determinism");
        evict_session(&model_id);
    }

    /// FINDING regression (shared with the frontend): anchors like "$H$2"
    /// were stored verbatim — the Rust parser skips '$' but the frontend
    /// rejects it and never rendered the card. Anchors now store in
    /// canonical bare-uppercase form.
    #[test]
    fn chart_anchors_normalize_dollars_and_case() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Sheet1", &["10", "20", "30"], &[])],
        );

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![add_chart("Sheet1!$B$1:$B$3", "Sheet1!$A$1:$A$3", "$h$2")],
        )
        .unwrap();
        let charts = outcome.charts.expect("add batch carries charts");
        assert_eq!(charts[0].anchor_cell, "H2", "anchor stored canonically");
        let (anchor, _, _) = single_chart_refs(&model_id);
        assert_eq!(anchor, "H2");

        let chart_id = charts[0].id.clone();
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::UpdateChart {
                chart_id,
                sheet_name: None,
                anchor_cell: Some("$D$8".to_string()),
                width: None,
                height: None,
                spec: None,
            }],
        )
        .unwrap();
        let (anchor, _, _) = single_chart_refs(&model_id);
        assert_eq!(anchor, "D8", "update normalizes too");

        let before = full_state(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(before, full_state(&model_id), "replay determinism");
        evict_session(&model_id);
    }

    /// INVESTIGATION (Cmd+Y "Nothing to redo"): the exact command-layer flow
    /// the grid drives. Grid bind fires `spreadsheet_session_warm` (cold
    /// hydration + reconcile drain), the user commits "=D7" into E7 as ONE
    /// set_cells batch (actor "user"), then undo/redo through the same
    /// functions `spreadsheet_undo`/`spreadsheet_redo` call.
    #[test]
    fn user_flow_warm_edit_undo_redo_command_semantics() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        // Data in D7 so =D7 shows a value.
        let model_id = model_with(
            dir.path(),
            vec![SpreadsheetModelSheetInput {
                name: "Sheet1".to_string(),
                rows: (1..=7)
                    .map(|row| {
                        vec![
                            String::new(),
                            String::new(),
                            String::new(),
                            format!("{}", row * 10),
                        ]
                    })
                    .collect(),
                formulas: BTreeMap::new(),
                number_formats: BTreeMap::new(),
                start_row: Some(1),
                start_column: Some(1),
            }],
        );
        // Grid bind: useSpreadsheetModelGrid's warm effect on a cold session.
        evict_session(&model_id);
        let _reconcile = crate::spreadsheet::warm_session(&model_id).unwrap();
        assert_eq!(undo_state(&model_id), (false, false), "fresh session");

        // User enters "=D7" into E7 (commitModelCellEdit -> one batch).
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("E7", None, Some("=D7"))])],
        )
        .unwrap();
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "E7"),
            Some(("70".to_string(), Some("=D7".to_string())))
        );

        // The user's literal repro: Cmd+Y straight after the edit, no Cmd+Z.
        let premature = redo(&model_id);
        assert_eq!(
            premature.unwrap_err().to_string(),
            "Nothing to redo for this model.",
            "empty redo stack right after an edit is correct backend state"
        );
        assert_eq!(undo_state(&model_id), (true, false));

        // Cmd+Z: the undo must PUSH the entry onto the redo stack.
        undo(&model_id).unwrap();
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "E7"),
            None,
            "undo cleared the cell"
        );
        assert_eq!(
            undo_state(&model_id),
            (false, true),
            "after undo the redo stack must hold the entry"
        );

        // A second warm between Cmd+Z and Cmd+Y (grid rebind / another
        // component mounting the same model) must not clobber the stacks.
        let _ = crate::spreadsheet::warm_session(&model_id).unwrap();
        assert_eq!(undo_state(&model_id), (false, true), "warm keeps stacks");

        // Cmd+Y: redo restores formula and display.
        redo(&model_id).unwrap();
        assert_eq!(
            sheet_cell_row(&model_id, "Sheet1", "E7"),
            Some(("70".to_string(), Some("=D7".to_string()))),
            "redo restored the formula cell"
        );
        assert_eq!(undo_state(&model_id), (true, false));
        evict_session(&model_id);
    }

    /// A NEW edit after an undo empties the redo stack (Excel semantics):
    /// redo then correctly reports nothing.
    #[test]
    fn new_edit_after_undo_clears_redo() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Sheet1", &["1"], &[])]);
        evict_session(&model_id);
        let _ = crate::spreadsheet::warm_session(&model_id).unwrap();

        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("E7", None, Some("=D7"))])],
        )
        .unwrap();
        undo(&model_id).unwrap();
        assert_eq!(undo_state(&model_id), (false, true));
        // Another user edit while the redo stack holds the E7 entry.
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Sheet1", &[("F1", Some(json!("x")), None)])],
        )
        .unwrap();
        assert_eq!(
            undo_state(&model_id),
            (true, false),
            "a fresh edit clears the redo stack"
        );
        assert_eq!(
            redo(&model_id).unwrap_err().to_string(),
            "Nothing to redo for this model."
        );
        evict_session(&model_id);
    }

    // ── Assertions (§12 slice 3) ──────────────────────────────────

    fn add_assertion_op(
        label: &str,
        formula: &str,
        sheet: Option<&str>,
        tolerance: Option<f64>,
    ) -> SpreadsheetModelOperation {
        SpreadsheetModelOperation::AddAssertion {
            label: label.to_string(),
            formula: formula.to_string(),
            tolerance,
            sheet_name: sheet.map(ToOwned::to_owned),
            severity: None,
            assertion_id: None,
        }
    }

    /// (diagnostics id, kind, severity, message) of every assertion result
    /// row, ordered by id.
    fn assertion_diag_rows(model_id: &str) -> Vec<(String, String, String, String)> {
        let result = query_model(
            model_id,
            "SELECT id, diagnostic_kind, severity, message FROM diagnostics
             WHERE diagnostic_kind LIKE 'assertion%' ORDER BY id",
            50,
        )
        .unwrap();
        result
            .rows
            .iter()
            .map(|row| {
                (
                    row[0].as_str().unwrap().to_string(),
                    row[1].as_str().unwrap().to_string(),
                    row[2].as_str().unwrap().to_string(),
                    row[3].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    /// (id, label, formula) of every stored assertion definition.
    fn assertion_table_rows(model_id: &str) -> Vec<(String, String, String)> {
        let result = query_model(
            model_id,
            "SELECT id, label, formula FROM assertions ORDER BY id",
            50,
        )
        .unwrap();
        result
            .rows
            .iter()
            .map(|row| {
                (
                    row[0].as_str().unwrap().to_string(),
                    row[1].as_str().unwrap().to_string(),
                    row[2].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn assertions_re_evaluate_across_actors_and_round_trip_through_undo_redo() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Model", &["3", "4"], &[("B3", "=B1+B2")])],
        );

        // Declared by one actor...
        let outcome = apply_operations(
            &model_id,
            "agent:run1",
            vec![add_assertion_op(
                "B3 is seven",
                "=B3=7",
                Some("Model"),
                None,
            )],
        )
        .unwrap();
        assert!(
            outcome.assertions.is_empty(),
            "a passing assertion must not fill the outcome: {:?}",
            outcome.assertions
        );
        let rows = assertion_diag_rows(&model_id);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1, "assertion_pass");
        let assertion_diag_id = rows[0].0.clone();
        let assertion_id = assertion_table_rows(&model_id)[0].0.clone();

        // ...broken by another actor's ordinary cell edit.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Model", &[("B1", Some(json!(10)), None)])],
        )
        .unwrap();
        assert_eq!(outcome.assertions.len(), 1);
        assert_eq!(outcome.assertions[0].status, "fail");
        assert_eq!(outcome.assertions[0].label, "B3 is seven");
        assert_eq!(outcome.assertions[0].severity, "error");
        let rows = assertion_diag_rows(&model_id);
        assert_eq!(
            rows.len(),
            1,
            "exactly one current diagnostics row per assertion, not one per batch"
        );
        assert_eq!(rows[0].0, assertion_diag_id);
        assert_eq!(rows[0].1, "assertion_failed");

        // Undo of the breaking batch flips the row back to pass.
        let outcome = undo(&model_id).unwrap();
        assert!(outcome.assertions.is_empty());
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_pass");

        // Undo of the add removes both the result row and the definition.
        undo(&model_id).unwrap();
        assert!(assertion_diag_rows(&model_id).is_empty());
        assert!(assertion_table_rows(&model_id).is_empty());

        // Redo restores BOTH with the same assertion id.
        redo(&model_id).unwrap();
        assert_eq!(assertion_table_rows(&model_id)[0].0, assertion_id);
        let rows = assertion_diag_rows(&model_id);
        assert_eq!(rows[0].0, assertion_diag_id);
        assert_eq!(rows[0].1, "assertion_pass");
        evict_session(&model_id);
    }

    #[test]
    fn non_intersecting_batches_do_not_re_evaluate() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Model", &["3", "4"], &[("B3", "=B1+B2")])],
        );
        apply_operations(
            &model_id,
            "agent:run1",
            vec![add_assertion_op(
                "B3 is seven",
                "=B3=7",
                Some("Model"),
                None,
            )],
        )
        .unwrap();
        let created_at_before = query_model(
            &model_id,
            "SELECT created_at FROM diagnostics WHERE diagnostic_kind LIKE 'assertion%'",
            10,
        )
        .unwrap()
        .rows[0][0]
            .clone();

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Model", &[("H9", Some(json!("note")), None)])],
        )
        .unwrap();
        assert!(outcome.assertions.is_empty());
        let created_at_after = query_model(
            &model_id,
            "SELECT created_at FROM diagnostics WHERE diagnostic_kind LIKE 'assertion%'",
            10,
        )
        .unwrap()
        .rows[0][0]
            .clone();
        assert_eq!(
            created_at_before, created_at_after,
            "a non-intersecting batch must not rewrite the assertion row"
        );
        evict_session(&model_id);
    }

    #[test]
    fn cold_sessions_check_assertions_without_hydrating() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("tlog", &["5", "6"], &[("D1", "=B1+1")])],
        );
        let session = install_lazy_session_for_test(&model_id).unwrap();

        // Declaring on a cold session evaluates through a bounded island,
        // never hydration.
        let outcome = apply_operations(
            &model_id,
            "agent:run1",
            vec![add_assertion_op("B1 positive", "=B1>0", Some("tlog"), None)],
        )
        .unwrap();
        assert!(outcome.assertions.is_empty());
        assert!(!session.lock().hydrated, "declare must not hydrate");
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_pass");

        // A cold value edit that breaks it (projection-only strategy).
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("tlog", &[("B1", Some(json!(-2)), None)])],
        )
        .unwrap();
        assert_eq!(outcome.assertions.len(), 1);
        assert_eq!(outcome.assertions[0].status, "fail");
        assert!(!session.lock().hydrated, "value edit must stay cold");
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_failed");

        // A cold formula edit that fixes it (cold-formula-island strategy).
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("tlog", &[("B1", None, Some("=1+1"))])],
        )
        .unwrap();
        assert!(outcome.assertions.is_empty());
        assert!(!session.lock().hydrated, "formula edit must stay cold");
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_pass");
        evict_session(&model_id);
    }

    #[test]
    fn unboundable_cold_assertions_go_stale_never_pass() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("tlog", &["5", "6"], &[])]);
        let session = install_lazy_session_for_test(&model_id).unwrap();

        // 200k precedent cells exceed the 100k island budget.
        let outcome = apply_operations(
            &model_id,
            "agent:run1",
            vec![add_assertion_op(
                "Huge sum non-negative",
                "=SUM(B1:B200000)>=0",
                Some("tlog"),
                None,
            )],
        )
        .unwrap();
        assert_eq!(outcome.assertions.len(), 1);
        assert_eq!(outcome.assertions[0].status, "stale");
        assert!(!session.lock().hydrated, "budget overflow must not hydrate");
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_stale");

        // An intersecting later batch reports stale again — never a pass it
        // did not compute, and never a silent absence.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("tlog", &[("B5", Some(json!(1)), None)])],
        )
        .unwrap();
        assert_eq!(outcome.assertions.len(), 1);
        assert_eq!(outcome.assertions[0].status, "stale");
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_stale");
        assert!(!session.lock().hydrated);
        evict_session(&model_id);
    }

    #[test]
    fn assertion_validation_rejects_before_the_ledger_append() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("Model", &["1"], &[])]);
        // Hydrate first so the baseline excludes the hydration-reconcile
        // event a first touch may append.
        let _ = crate::spreadsheet::warm_session(&model_id).unwrap();
        let sequence_before = latest_event_sequence(&model_id).unwrap();

        let error = apply_operations(
            &model_id,
            "agent:run1",
            vec![add_assertion_op(
                "Dynamic",
                "=INDIRECT(\"A1\")>0",
                Some("Model"),
                None,
            )],
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("INDIRECT"),
            "error names the volatile function: {error}"
        );

        for (operation, needle) in [
            (add_assertion_op("", "=A1>0", Some("Model"), None), "label"),
            (
                add_assertion_op("Neg tol", "=A1", Some("Model"), Some(-1.0)),
                "tolerance",
            ),
            (
                add_assertion_op("Scratch", "=XFD1048576>0", Some("Model"), None),
                "XFD1048576",
            ),
            (
                add_assertion_op("Ghost sheet", "=A1>0", Some("Nope"), None),
                "Nope",
            ),
        ] {
            let error = apply_operations(&model_id, "agent:run1", vec![operation])
                .unwrap_err()
                .to_string();
            assert!(error.contains(needle), "expected '{needle}' in: {error}");
        }
        assert_eq!(
            apply_operations(
                &model_id,
                "agent:run1",
                vec![SpreadsheetModelOperation::RemoveAssertion {
                    assertion_id: "assertion_missing".to_string(),
                }],
            )
            .unwrap_err()
            .to_string(),
            "Assertion not found: assertion_missing"
        );

        assert_eq!(
            latest_event_sequence(&model_id).unwrap(),
            sequence_before,
            "a rejected assertion op must append nothing"
        );
        evict_session(&model_id);
    }

    #[test]
    fn deleting_a_referenced_sheet_fails_the_assertion_loudly_and_keeps_it() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Data", &["5"], &[]),
                simple_sheet("Model", &["1"], &[]),
            ],
        );
        apply_operations(
            &model_id,
            "agent:run1",
            vec![add_assertion_op(
                "Data feed present",
                "=Data!B1>0",
                Some("Model"),
                None,
            )],
        )
        .unwrap();
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_pass");

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteSheet {
                name: "Data".to_string(),
            }],
        )
        .unwrap();
        assert_eq!(outcome.assertions.len(), 1);
        assert_eq!(outcome.assertions[0].status, "fail");
        assert!(
            outcome.assertions[0].message.contains("#REF!"),
            "failure carries the error literal: {}",
            outcome.assertions[0].message
        );
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_failed");
        assert_eq!(
            assertion_table_rows(&model_id).len(),
            1,
            "the definition must survive the sheet delete"
        );
        evict_session(&model_id);
    }

    #[test]
    fn renaming_a_referenced_sheet_rewrites_assertion_formulas_and_keeps_them_true() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Data", &["3", "4"], &[]),
                simple_sheet("Model", &["1"], &[]),
            ],
        );
        apply_operations(
            &model_id,
            "agent:run1",
            vec![add_assertion_op(
                "cross-sheet sum",
                "=Data!B1+Data!B2=7",
                Some("Model"),
                None,
            )],
        )
        .unwrap();
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_pass");

        // The rename batch itself must not record a spurious failure: the
        // engine already carries the new name when the assertion re-runs.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::RenameSheet {
                old: "Data".to_string(),
                new: "FY 2026".to_string(),
            }],
        )
        .unwrap();
        assert!(
            outcome.assertions.is_empty(),
            "rename of a referenced sheet must not fail the assertion: {:?}",
            outcome.assertions
        );
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_pass");
        assert_eq!(
            assertion_table_rows(&model_id)[0].2,
            "='FY 2026'!B1+'FY 2026'!B2=7",
            "the stored formula text must follow the rename, quoted as needed"
        );

        // A NEW sheet under the old name must not silently re-target the
        // assertion at its (empty) cells.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::AddSheet {
                name: "Data".to_string(),
                index: None,
            }],
        )
        .unwrap();
        assert!(outcome.assertions.is_empty());
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_pass");

        // The assertion tracks the RENAMED sheet's data...
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("FY 2026", &[("B1", Some(json!(10)), None)])],
        )
        .unwrap();
        assert_eq!(outcome.assertions.len(), 1);
        assert_eq!(outcome.assertions[0].status, "fail");

        // ...and the whole history unwinds: the edit, the added sheet, and
        // the rename (which must restore the original formula text).
        undo(&model_id).unwrap();
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_pass");
        undo(&model_id).unwrap();
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_pass");
        undo(&model_id).unwrap();
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_pass");
        assert_eq!(assertion_table_rows(&model_id)[0].2, "=Data!B1+Data!B2=7");
        evict_session(&model_id);
    }

    #[test]
    fn replay_reproduces_rewritten_assertion_formulas_after_a_rename() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Data", &["3", "4"], &[]),
                simple_sheet("Model", &["1"], &[]),
            ],
        );
        apply_operations(
            &model_id,
            "agent:run1",
            vec![add_assertion_op(
                "cross-sheet sum",
                "=Data!B1+Data!B2=7",
                Some("Model"),
                None,
            )],
        )
        .unwrap();
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::RenameSheet {
                old: "Data".to_string(),
                new: "FY 2026".to_string(),
            }],
        )
        .unwrap();
        let table_before = assertion_table_rows(&model_id);
        let diags_before = assertion_diag_rows(&model_id);
        assert_eq!(table_before[0].2, "='FY 2026'!B1+'FY 2026'!B2=7");

        evict_session(&model_id);
        restore_model_from_events(&model_id, None).unwrap();

        assert_eq!(
            assertion_table_rows(&model_id),
            table_before,
            "replay must land on the same rewritten formula text"
        );
        assert_eq!(assertion_diag_rows(&model_id), diags_before);
        evict_session(&model_id);
    }

    #[test]
    fn ledger_replay_reproduces_assertion_state_without_an_engine() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(dir.path(), vec![simple_sheet("tlog", &["5", "6"], &[])]);
        // Cold end to end: declare, then break, both projection-backed.
        install_lazy_session_for_test(&model_id).unwrap();
        apply_operations(
            &model_id,
            "agent:run1",
            vec![add_assertion_op("B1 positive", "=B1>0", Some("tlog"), None)],
        )
        .unwrap();
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("tlog", &[("B1", Some(json!(-3)), None)])],
        )
        .unwrap();

        let table_before = assertion_table_rows(&model_id);
        let diags_before = assertion_diag_rows(&model_id);
        let rects_before = query_model(
            &model_id,
            "SELECT cell_ref, depends_on_first_row, depends_on_last_row
             FROM dependencies WHERE dependency_kind = 'assertion' ORDER BY cell_ref",
            50,
        )
        .unwrap()
        .rows;
        assert_eq!(diags_before[0].1, "assertion_failed");
        assert_eq!(rects_before.len(), 1);

        evict_session(&model_id);
        restore_model_from_events(&model_id, None).unwrap();

        assert_eq!(assertion_table_rows(&model_id), table_before);
        assert_eq!(assertion_diag_rows(&model_id), diags_before);
        assert_eq!(
            query_model(
                &model_id,
                "SELECT cell_ref, depends_on_first_row, depends_on_last_row
                 FROM dependencies WHERE dependency_kind = 'assertion' ORDER BY cell_ref",
                50,
            )
            .unwrap()
            .rows,
            rects_before
        );
        evict_session(&model_id);
    }

    #[test]
    fn snapshot_restore_to_a_pre_assertion_point_leaves_no_ghost_definitions() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let created = create_model(
            dir.path(),
            crate::storage::spreadsheet_model::SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Restore fixture".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![simple_sheet("Model", &["3"], &[])],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        let model_id = created.model_id.clone();
        apply_operations(
            &model_id,
            "agent:run1",
            vec![add_assertion_op(
                "B1 positive",
                "=B1>0",
                Some("Model"),
                None,
            )],
        )
        .unwrap();
        assert_eq!(assertion_table_rows(&model_id).len(), 1);

        evict_session(&model_id);
        restore_model_from_events(&model_id, Some(&created.snapshot_id)).unwrap();

        assert!(
            assertion_table_rows(&model_id).is_empty(),
            "a restore to a pre-assertion snapshot must not keep ghost definitions"
        );
        assert!(assertion_diag_rows(&model_id).is_empty());
        assert_eq!(
            query_model(
                &model_id,
                "SELECT COUNT(*) FROM dependencies WHERE dependency_kind = 'assertion'",
                1,
            )
            .unwrap()
            .rows[0][0],
            json!(0)
        );
        evict_session(&model_id);
    }

    #[test]
    fn duplicate_remove_assertion_in_one_batch_is_rejected_before_the_append() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Model", &["3", "4"], &[("B3", "=B1+B2")])],
        );
        apply_operations(
            &model_id,
            "agent:run1",
            vec![add_assertion_op(
                "B3 is seven",
                "=B3=7",
                Some("Model"),
                None,
            )],
        )
        .unwrap();
        let assertion_id = assertion_table_rows(&model_id)[0].0.clone();

        let error = apply_operations(
            &model_id,
            "agent:run1",
            vec![
                SpreadsheetModelOperation::RemoveAssertion {
                    assertion_id: assertion_id.clone(),
                },
                SpreadsheetModelOperation::RemoveAssertion {
                    assertion_id: assertion_id.clone(),
                },
            ],
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("earlier in this batch"),
            "duplicate remove must fail pre-append: {error}"
        );
        assert_eq!(assertion_table_rows(&model_id).len(), 1);

        // The cached count survived the rejected batch: a breaking edit
        // still re-evaluates the assertion.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Model", &[("B1", Some(json!(10)), None)])],
        )
        .unwrap();
        assert_eq!(outcome.assertions.len(), 1);
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_failed");
        evict_session(&model_id);
    }

    #[test]
    fn deleting_the_anchor_sheet_reports_stale_never_a_wrong_sheet_verdict() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Summary", &["12"], &[]),
                simple_sheet("Data", &["5"], &[]),
            ],
        );
        // Unqualified formula anchored on Data. Summary!B1 is ALSO positive,
        // so a silent re-anchor to the first sheet would fake a pass.
        apply_operations(
            &model_id,
            "agent:run1",
            vec![SpreadsheetModelOperation::AddAssertion {
                label: "B1 positive".to_string(),
                formula: "=B1>0".to_string(),
                tolerance: None,
                sheet_name: Some("Data".to_string()),
                severity: Some("Warning".to_string()),
                assertion_id: None,
            }],
        )
        .unwrap();
        let rows = assertion_diag_rows(&model_id);
        assert_eq!(rows[0].1, "assertion_pass");

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteSheet {
                name: "Data".to_string(),
            }],
        )
        .unwrap();
        assert_eq!(outcome.assertions.len(), 1);
        assert_eq!(
            outcome.assertions[0].status, "stale",
            "a dead anchor must go stale, not evaluate against another sheet"
        );
        assert_eq!(
            outcome.assertions[0].severity, "warning",
            "severity is normalized once at the write"
        );
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_stale");
        evict_session(&model_id);
    }

    #[test]
    fn delete_undo_orphaned_rects_still_re_evaluate_on_later_edits() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![
                simple_sheet("Model", &["1"], &[]),
                simple_sheet("Data", &["5"], &[]),
            ],
        );
        apply_operations(
            &model_id,
            "agent:run1",
            vec![add_assertion_op(
                "Data feed positive",
                "=Data!B1>0",
                Some("Model"),
                None,
            )],
        )
        .unwrap();
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_pass");

        // Delete restores under a NEW sheet id on undo, orphaning the
        // recorded precedent rectangle.
        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteSheet {
                name: "Data".to_string(),
            }],
        )
        .unwrap();
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_failed");
        undo(&model_id).unwrap();
        assert_eq!(
            assertion_diag_rows(&model_id)[0].1,
            "assertion_pass",
            "the structural undo re-evaluates by sheet NAME"
        );

        // An ordinary cell edit no longer intersects the orphaned rect —
        // the incomplete definition must be re-evaluated anyway, or a stale
        // pass would be presented as current.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Data", &[("B1", Some(json!(-5)), None)])],
        )
        .unwrap();
        assert_eq!(outcome.assertions.len(), 1);
        assert_eq!(outcome.assertions[0].status, "fail");
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_failed");
        evict_session(&model_id);
    }

    #[test]
    fn cold_island_reads_plugged_former_formula_cells_from_the_projection() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("tlog", &["2"], &[("C1", "=B1*2")])],
        );
        let session = install_lazy_session_for_test(&model_id).unwrap();

        // Build the cold dependency index (retains C1's B1 edge), then plug
        // C1 with a constant — the stale edge survives by design.
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("tlog", &[("H9", Some(json!(1)), None)])],
        )
        .unwrap();
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("tlog", &[("C1", Some(json!(100)), None)])],
        )
        .unwrap();
        apply_operations(
            &model_id,
            "agent:run1",
            vec![add_assertion_op("C1 large", "=C1>=50", Some("tlog"), None)],
        )
        .unwrap();
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_pass");

        // A cold formula edit to B1 marks C1 affected via the stale edge;
        // C1 holds no formula, so its current value exists only in the
        // projection — the assertion must read 100 there, not Empty.
        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("tlog", &[("B1", None, Some("=1+1"))])],
        )
        .unwrap();
        assert!(
            outcome.assertions.is_empty(),
            "the plugged cell must not read as Empty: {:?}",
            outcome.assertions
        );
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_pass");
        assert!(!session.lock().hydrated);
        evict_session(&model_id);
    }

    #[test]
    fn tolerance_assertions_pass_within_and_fail_outside_the_band() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with(
            dir.path(),
            vec![simple_sheet("Model", &["100", "101"], &[])],
        );
        apply_operations(
            &model_id,
            "agent:run1",
            vec![add_assertion_op(
                "B1 ties to B2",
                "=ABS(B1-B2)",
                Some("Model"),
                Some(2.0),
            )],
        )
        .unwrap();
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_pass");

        let outcome = apply_operations(
            &model_id,
            "user",
            vec![set_cells("Model", &[("B2", Some(json!(110)), None)])],
        )
        .unwrap();
        assert_eq!(outcome.assertions.len(), 1);
        assert_eq!(outcome.assertions[0].actual, Some(json!(10.0)));
        assert_eq!(outcome.assertions[0].expected, Some(json!(2.0)));
        assert_eq!(assertion_diag_rows(&model_id)[0].1, "assertion_failed");
        evict_session(&model_id);
    }
}
