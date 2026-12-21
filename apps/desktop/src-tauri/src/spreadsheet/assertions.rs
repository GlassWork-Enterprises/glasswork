//! Durable assertion evaluation (§12 slice 3).
//!
//! An assertion is a declared invariant (`add_assertion`) whose formula is
//! re-evaluated after every later batch — by any actor — whose changed
//! cells intersect the assertion's precedent rectangles. Results land in
//! the diagnostics projection as exactly one current row per assertion
//! (`assertion_pass` / `assertion_failed` / `assertion_stale`), riding the
//! recorded batch post-state so ledger replay reproduces them with no
//! engine.
//!
//! The invariant this module is designed around: the system must never
//! report a pass it did not compute. Every path that cannot evaluate an
//! assertion (island budget exceeded, no engine available, scratch cell
//! occupied) writes `assertion_stale` — silently keeping a previous
//! `assertion_pass` row would be a lie.

use std::collections::HashSet;

use serde::Serialize;
use serde_json::{json, Value};

use crate::calc::{CalcEngine, CellScalar, IronCalcEngine};
use crate::spreadsheet::a1::{column_label_one_based, parse_cell_ref};
use crate::spreadsheet::ops::SpreadsheetModelOperation;
use crate::storage::spreadsheet_model::{
    assertion_precedent_rects, assertions_for_model, rename_sheets_in_formula,
    SpreadsheetBatchPostState, SpreadsheetModelOperationMaterialization, SpreadsheetPostDependency,
    SpreadsheetPostDiagnostic,
};
use duckdb::{params as duck_params, Connection as DuckConnection};

use super::apply::formula_precedents_for_cell;
use super::session::{
    hydration_input_with_type, normalize_formula_input, DomainResult, FormulaPrecedentRange,
    ModelSession, SheetInfo,
};

/// Re-evaluation cap per batch; overflow is marked stale rather than
/// blocking the edit. A guess to be tuned from trace_apply_strategy data.
const MAX_ASSERTIONS_PER_BATCH: usize = 200;

/// Cold assertion islands reuse the bounded-island budget of the cold
/// formula path (spreadsheet::apply::COLD_FORMULA_ISLAND_CELL_LIMIT).
pub(super) const ASSERTION_ISLAND_CELL_LIMIT: usize = 100_000;

/// One failed or stale assertion in a batch outcome. Passes are queryable
/// through the diagnostics projection rather than filling the agent's
/// context on every batch.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetAssertionResult {
    pub assertion_id: String,
    pub label: String,
    /// "fail" | "stale".
    pub status: String,
    pub severity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet_name: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual: Option<Value>,
    /// Top-left of the first precedent rectangle, as a bare A1 ref, so a UI
    /// can reveal the cells this assertion actually reads. The diagnostics
    /// row cannot carry it (an assertion spans a range, not one cell), and
    /// without it a failure is reportable but not navigable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cell_ref: Option<String>,
}

/// One assertion definition resolved against the live sheet list.
#[derive(Debug, Clone)]
pub(super) struct AssertionDef {
    pub id: String,
    pub label: String,
    /// Normalized with a leading '='.
    pub formula: String,
    pub tolerance: Option<f64>,
    pub sheet_id: Option<String>,
    pub severity: String,
    /// Precedent rectangles that still resolve to live sheets.
    pub rects: Vec<FormulaPrecedentRange>,
    /// True when a recorded rectangle no longer resolves (its sheet was
    /// deleted, or delete+undo restored the sheet under a NEW id, orphaning
    /// the rect). Such a definition can no longer prove non-intersection,
    /// so it is treated as intersecting EVERY batch: the hydrated engine
    /// re-evaluates it (formula text resolves sheets by name, so a restored
    /// sheet computes correctly), and cold paths mark it stale — never a
    /// pass computed against a hole.
    pub rects_incomplete: bool,
}

/// Everything a batch's assertion pass contributes to the recorded
/// post-state and the apply outcome.
#[derive(Debug, Default)]
pub(super) struct AssertionBatchEffects {
    pub dependencies: Vec<SpreadsheetPostDependency>,
    pub diagnostics: Vec<SpreadsheetPostDiagnostic>,
    pub removed_diagnostics: Vec<String>,
    pub results: Vec<SpreadsheetAssertionResult>,
    /// Net Add/RemoveAssertion delta for the session's cached count.
    pub count_delta: i64,
}

pub(super) fn assertion_diagnostic_id(model_id: &str, assertion_id: &str) -> String {
    format!("diag_{model_id}_assertion_{assertion_id}")
}

/// One declared check with its current verdict and a jump anchor.
///
/// This is the shape the Workbench verification strip renders. It exists so
/// the FRONTEND does not have to: it previously sent a four-table SQL join
/// over `assertions`, `diagnostics`, `dependencies` and `sheets`, and
/// re-composed the diagnostic-id rule above as a string concatenation. A
/// column rename broke the UI silently, with neither a Rust nor a
/// TypeScript error to catch it.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetCheckRow {
    pub assertion_id: String,
    pub label: String,
    pub formula: String,
    /// "pass", "fail" or "stale".
    pub status: String,
    pub message: String,
    pub tolerance: Option<f64>,
    pub sheet_name: Option<String>,
    pub cell_ref: Option<String>,
}

/// Every declared check for a model, ordered as authored.
pub fn checks_for_model(
    conn: &DuckConnection,
    model_id: &str,
) -> DomainResult<Vec<SpreadsheetCheckRow>> {
    let mut statement = conn.prepare(
        "SELECT a.id, a.label, a.formula, a.tolerance,
                COALESCE(d.diagnostic_kind, 'assertion_stale') AS kind,
                COALESCE(d.message, 'Not evaluated yet') AS message,
                dep.depends_on_cell_ref AS anchor_cell,
                s.name AS anchor_sheet
         FROM assertions a
         LEFT JOIN diagnostics d
           ON d.id = 'diag_' || a.model_id || '_assertion_' || a.id
         LEFT JOIN dependencies dep
           ON dep.dependency_kind = 'assertion' AND dep.cell_ref = a.id
         LEFT JOIN sheets s ON s.id = dep.depends_on_sheet_id
         WHERE a.model_id = ?1
         ORDER BY a.created_at, a.id",
    )?;
    let mut rows = statement.query(duck_params![model_id])?;

    let mut checks: Vec<SpreadsheetCheckRow> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    while let Some(row) = rows.next()? {
        let assertion_id: String = row.get(0)?;
        // An assertion can have several precedent rectangles; the first is
        // the jump anchor.
        if !seen.insert(assertion_id.clone()) {
            continue;
        }
        let label: Option<String> = row.get(1)?;
        let kind: String = row.get(4)?;
        checks.push(SpreadsheetCheckRow {
            label: label.unwrap_or_else(|| assertion_id.clone()),
            assertion_id,
            formula: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
            status: match kind.as_str() {
                "assertion_pass" => "pass".to_string(),
                "assertion_failed" => "fail".to_string(),
                _ => "stale".to_string(),
            },
            message: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
            tolerance: row.get(3)?,
            cell_ref: row.get(6)?,
            sheet_name: row.get(7)?,
        });
    }
    Ok(checks)
}

/// Load every stored assertion definition with its recorded rectangles,
/// resolved against the session's sheet list.
pub(super) fn load_assertion_defs(
    conn: &DuckConnection,
    model_id: &str,
    sheets: &[SheetInfo],
) -> DomainResult<Vec<AssertionDef>> {
    let rows = assertions_for_model(conn, model_id)?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let rects = assertion_precedent_rects(conn, model_id)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let recorded = rects
                .iter()
                .filter(|(assertion_id, ..)| assertion_id == &row.id)
                .count();
            let rects = rects
                .iter()
                .filter(|(assertion_id, ..)| assertion_id == &row.id)
                .filter_map(|(_, sheet_id, first_row, last_row, first_col, last_col)| {
                    let sheet_index = sheets.iter().position(|sheet| &sheet.id == sheet_id)?;
                    Some(FormulaPrecedentRange {
                        sheet_index,
                        sheet_id: sheet_id.clone(),
                        first_row: *first_row as i32,
                        last_row: *last_row as i32,
                        first_col: *first_col as i32,
                        last_col: *last_col as i32,
                    })
                })
                .collect::<Vec<_>>();
            AssertionDef {
                formula: normalize_formula_input(&row.formula),
                rects_incomplete: rects.len() < recorded,
                id: row.id,
                label: row.label,
                tolerance: row.tolerance,
                sheet_id: row.sheet_id,
                severity: row.severity,
                rects,
            }
        })
        .collect())
}

/// The batch's changed cells as (sheet_id, row, col) — the intersection
/// probe for selecting which assertions to re-evaluate.
pub(super) fn changed_positions(post: &SpreadsheetBatchPostState) -> Vec<(String, i32, i32)> {
    let mut positions = post
        .upserts
        .iter()
        .map(|cell| (cell.sheet_id.clone(), cell.row as i32, cell.column as i32))
        .collect::<Vec<_>>();
    positions.extend(post.removed.iter().filter_map(|cell| {
        let (col, row) = parse_cell_ref(&cell.cell_ref)?;
        Some((cell.sheet_id.clone(), row as i32, col as i32))
    }));
    positions
}

fn intersects(def: &AssertionDef, changed: &[(String, i32, i32)]) -> bool {
    // An orphaned rectangle means non-intersection can no longer be proven:
    // treat the definition as touched by every batch.
    def.rects_incomplete
        || def.rects.iter().any(|rect| {
            changed.iter().any(|(sheet_id, row, col)| {
                sheet_id == &rect.sheet_id
                    && *row >= rect.first_row
                    && *row <= rect.last_row
                    && *col >= rect.first_col
                    && *col <= rect.last_col
            })
        })
}

/// The stored definitions whose precedent rectangles the changed cells
/// intersect.
pub(super) fn intersecting_defs<'a>(
    defs: &'a [AssertionDef],
    changed: &[(String, i32, i32)],
) -> Vec<&'a AssertionDef> {
    defs.iter().filter(|def| intersects(def, changed)).collect()
}

/// Split candidates by the island cell budget, starting from `base_cells`
/// the batch already claimed. The tail is stale, never silently dropped.
pub(super) fn partition_by_island_budget(
    defs: Vec<&AssertionDef>,
    base_cells: usize,
) -> (Vec<&AssertionDef>, Vec<&AssertionDef>) {
    let mut budget = base_cells;
    let mut checkable = Vec::new();
    let mut stale = Vec::new();
    for def in defs {
        // A definition with orphaned rectangles cannot be islanded — its
        // precedents cannot all be loaded — so on a cold session it is
        // stale, never a verdict computed against a hole.
        if def.rects_incomplete {
            stale.push(def);
            continue;
        }
        // Conservative area sum; overlapping rectangles double-count, which
        // can only mark MORE stale, never report an uncomputed pass.
        let area = def
            .rects
            .iter()
            .try_fold(0usize, |total, rect| {
                let rows = usize::try_from(rect.last_row - rect.first_row + 1).ok()?;
                let cols = usize::try_from(rect.last_col - rect.first_col + 1).ok()?;
                total.checked_add(rows.checked_mul(cols)?)
            })
            .unwrap_or(usize::MAX);
        match budget.checked_add(area) {
            Some(total) if total <= ASSERTION_ISLAND_CELL_LIMIT => {
                budget = total;
                checkable.push(def);
            }
            _ => stale.push(def),
        }
    }
    (checkable, stale)
}

/// Evaluate definitions on an engine whose sheets follow the canonical
/// session order (island engines are built that way) and which already
/// holds post-batch values for every cell the definitions reference.
pub(super) fn evaluate_defs_on_engine(
    engine: &mut dyn CalcEngine,
    model_id: &str,
    sheets: &[SheetInfo],
    defs: &[&AssertionDef],
    diagnostics: &mut Vec<SpreadsheetPostDiagnostic>,
    results: &mut Vec<SpreadsheetAssertionResult>,
) {
    for def in defs {
        // A dead anchor must never silently re-anchor unqualified
        // references to another sheet — that could compute a pass against
        // the WRONG cells. Stale is the honest state.
        let sheet_index = match anchor_sheet_position(def, sheets) {
            Ok(index) => index,
            Err(reason) => {
                record(model_id, def, sheets, Err(reason), diagnostics, results);
                continue;
            }
        };
        let verdict = engine
            .evaluate_scratch(sheet_index as u32, &def.formula)
            .map(|scalar| classify(def, &scalar))
            .map_err(|error| error.to_string());
        record(model_id, def, sheets, verdict, diagnostics, results);
    }
}

/// Canonical position of the assertion's anchor sheet. `None` anchors to
/// the first sheet (declared without a sheet_name); a recorded anchor that
/// no longer resolves is an error the caller records as stale.
fn anchor_sheet_position(def: &AssertionDef, sheets: &[SheetInfo]) -> Result<usize, String> {
    match def.sheet_id.as_deref() {
        Some(sheet_id) => sheets
            .iter()
            .position(|sheet| sheet.id == sheet_id)
            .ok_or_else(|| {
                "its anchor sheet was deleted; remove the assertion or declare it again \
                 against a live sheet"
                    .to_string()
            }),
        None => {
            if sheets.is_empty() {
                return Err("model has no sheets".to_string());
            }
            Ok(0)
        }
    }
}

/// Mark a definition stale with the given reason.
pub(super) fn record_stale(
    model_id: &str,
    def: &AssertionDef,
    sheets: &[SheetInfo],
    reason: String,
    diagnostics: &mut Vec<SpreadsheetPostDiagnostic>,
    results: &mut Vec<SpreadsheetAssertionResult>,
) {
    record(model_id, def, sheets, Err(reason), diagnostics, results);
}

/// Build the definition an AddAssertion op declares, deriving its precedent
/// rectangles from the formula text. Returns the def plus the dependency
/// rows to record in the batch post-state.
pub(super) fn def_for_add_operation(
    operation: &SpreadsheetModelOperation,
    materialization: &SpreadsheetModelOperationMaterialization,
    sheets: &[SheetInfo],
) -> Option<(AssertionDef, Vec<SpreadsheetPostDependency>)> {
    let SpreadsheetModelOperation::AddAssertion {
        label,
        formula,
        tolerance,
        sheet_name,
        severity,
        assertion_id,
    } = operation
    else {
        return None;
    };
    let id = materialization
        .assertion_id
        .clone()
        .or_else(|| assertion_id.clone())?;
    // Same name-OR-id resolution contract as canonical_position and the
    // storage arm: validation accepts an id, so the anchor and rectangles
    // must resolve it identically or the recorded precedents point at the
    // wrong sheet forever.
    let resolved_anchor = sheet_name.as_deref().and_then(|key| {
        sheets
            .iter()
            .find(|sheet| sheet.name == key || sheet.id == key)
    });
    let anchor = resolved_anchor.or_else(|| sheets.first());
    // Bind the id of the sheet the precedents were ACTUALLY parsed against —
    // `anchor`, not `resolved_anchor`. Storing None for an omitted
    // `sheet_name` would leave the anchor positional: a later
    // `add_sheet{index:0}` or `move_sheet` would silently re-point unqualified
    // references at a different sheet and could compute a pass against cells
    // nobody checked. With the id bound, a reorder resolves by id, and a
    // delete goes stale — which is the honest outcome.
    let anchor_sheet_id = anchor.map(|sheet| sheet.id.clone());
    let formula = normalize_formula_input(formula);
    // Context (row 1, col 1) is arbitrary but deterministic: assertion
    // formulas are fixed text, so relative/absolute only affects nothing
    // here (there is no fill/copy of an assertion).
    let index = formula_precedents_for_cell(
        &formula,
        anchor.map(|sheet| sheet.name.as_str()).unwrap_or(""),
        1,
        1,
        sheets,
    );
    let rects = if index.blocks_projection_edits() {
        // Validated before the ledger append; a legacy or hand-crafted
        // event still replays — it just loses cheap intersection and is
        // re-evaluated on rebuild batches only.
        Vec::new()
    } else {
        index.precedents
    };
    let dependencies = rects
        .iter()
        .map(|rect| SpreadsheetPostDependency {
            sheet_id: anchor_sheet_id.clone().unwrap_or_default(),
            cell_ref: id.clone(),
            depends_on_sheet_id: rect.sheet_id.clone(),
            depends_on_cell_ref: format!(
                "{}{}",
                column_label_one_based(rect.first_col as usize),
                rect.first_row
            ),
            depends_on_cell_end: format!(
                "{}{}",
                column_label_one_based(rect.last_col as usize),
                rect.last_row
            ),
            first_row: rect.first_row as i64,
            last_row: rect.last_row as i64,
            first_col: rect.first_col as i64,
            last_col: rect.last_col as i64,
            dependency_kind: "assertion".to_string(),
        })
        .collect();
    Some((
        AssertionDef {
            id,
            label: label.clone(),
            formula,
            tolerance: *tolerance,
            sheet_id: anchor_sheet_id,
            severity: severity
                .as_deref()
                .map(str::to_ascii_lowercase)
                .unwrap_or_else(|| "error".to_string()),
            rects,
            // Freshly derived against the live sheet list; nothing can be
            // orphaned yet.
            rects_incomplete: false,
        },
        dependencies,
    ))
}

enum Verdict {
    Pass,
    Fail {
        message: String,
        expected: Option<Value>,
        actual: Option<Value>,
    },
}

fn classify(def: &AssertionDef, scalar: &CellScalar) -> Verdict {
    match scalar {
        CellScalar::Bool(true) => Verdict::Pass,
        CellScalar::Bool(false) => Verdict::Fail {
            message: format!(
                "Assertion '{}' failed: {} evaluated to FALSE",
                def.label, def.formula
            ),
            expected: Some(json!(true)),
            actual: Some(json!(false)),
        },
        CellScalar::Number(value) => match def.tolerance {
            Some(tolerance) if value.abs() <= tolerance => Verdict::Pass,
            Some(tolerance) => Verdict::Fail {
                message: format!(
                    "Assertion '{}' failed: {} evaluated to {} (tolerance {})",
                    def.label, def.formula, value, tolerance
                ),
                expected: Some(json!(tolerance)),
                actual: Some(json!(value)),
            },
            None => Verdict::Fail {
                message: format!(
                    "Assertion '{}' failed: {} evaluated to the number {} with no tolerance \
                     set — declare a boolean check (e.g. =ABS(a-b)<0.01) or set tolerance",
                    def.label, def.formula, value
                ),
                expected: Some(json!(true)),
                actual: Some(json!(value)),
            },
        },
        CellScalar::Error(literal) => Verdict::Fail {
            message: format!(
                "Assertion '{}' failed: {} evaluated to {}",
                def.label, def.formula, literal
            ),
            expected: Some(json!(true)),
            actual: Some(json!(literal)),
        },
        CellScalar::Text(text) => Verdict::Fail {
            message: format!(
                "Assertion '{}' failed: {} evaluated to text '{}' — an assertion must \
                 evaluate to TRUE/FALSE or a number within tolerance",
                def.label, def.formula, text
            ),
            expected: Some(json!(true)),
            actual: Some(json!(text)),
        },
        CellScalar::Empty => Verdict::Fail {
            message: format!(
                "Assertion '{}' failed: {} evaluated to an empty value",
                def.label, def.formula
            ),
            expected: Some(json!(true)),
            actual: None,
        },
    }
}

fn sheet_name_for(def: &AssertionDef, sheets: &[SheetInfo]) -> Option<String> {
    def.sheet_id.as_deref().and_then(|sheet_id| {
        sheets
            .iter()
            .find(|sheet| sheet.id == sheet_id)
            .map(|sheet| sheet.name.clone())
    })
}

/// Record one evaluated (or stale) assertion into diagnostics rows and,
/// for failures and stales, the outcome list.
fn record(
    model_id: &str,
    def: &AssertionDef,
    sheets: &[SheetInfo],
    verdict: Result<Verdict, String>,
    diagnostics: &mut Vec<SpreadsheetPostDiagnostic>,
    results: &mut Vec<SpreadsheetAssertionResult>,
) {
    let (kind, severity, message, expected, actual, status) = match verdict {
        Ok(Verdict::Pass) => (
            "assertion_pass",
            "info".to_string(),
            format!("Assertion '{}' passed: {}", def.label, def.formula),
            None,
            None,
            None,
        ),
        Ok(Verdict::Fail {
            message,
            expected,
            actual,
        }) => (
            "assertion_failed",
            def.severity.clone(),
            message,
            expected,
            actual,
            Some("fail"),
        ),
        Err(reason) => (
            "assertion_stale",
            def.severity.clone(),
            format!(
                "Assertion '{}' could not be evaluated this batch ({reason}); its last \
                 recorded result is stale",
                def.label
            ),
            None,
            None,
            Some("stale"),
        ),
    };
    diagnostics.push(SpreadsheetPostDiagnostic {
        sheet_id: def.sheet_id.clone().unwrap_or_default(),
        cell_ref: String::new(),
        message: message.clone(),
        id: Some(assertion_diagnostic_id(model_id, &def.id)),
        kind: Some(kind.to_string()),
        severity: Some(severity.clone()),
    });
    if let Some(status) = status {
        results.push(SpreadsheetAssertionResult {
            assertion_id: def.id.clone(),
            label: def.label.clone(),
            status: status.to_string(),
            severity: def.severity.clone(),
            sheet_name: sheet_name_for(def, sheets),
            message,
            expected,
            actual,
            cell_ref: anchor_cell_ref(def),
        });
    }
}

/// Top-left of the first recorded precedent rectangle, as a bare A1 ref.
///
/// `None` when the rectangles could not be recorded (an unboundable formula)
/// — the result is still reported, just not navigable, which is the honest
/// outcome rather than pointing at an arbitrary cell.
fn anchor_cell_ref(def: &AssertionDef) -> Option<String> {
    let rect = def.rects.first()?;
    Some(format!(
        "{}{}",
        crate::spreadsheet::a1::column_label_one_based(rect.first_col as usize),
        rect.first_row
    ))
}

/// Split a candidate list at the per-batch cap: the tail is stale, never
/// silently dropped.
/// Split definitions into (still evaluable, shifted-and-therefore-stale).
///
/// A row/column insert or delete shifts the cells an assertion's fixed
/// formula text names. Because neither the text nor the recorded rectangles
/// are rewritten, evaluating afterwards would silently check the wrong
/// addresses. Anything on a sheet this batch shifted is stale until reference
/// rewriting exists. Batches with no shift op pay one `iter().any(..)` over a
/// short operation list and nothing else.
///
/// Shift operations carry the sheet's display NAME while recorded rects carry
/// the internal sheet ID, so the name must be resolved through `sheets`
/// before matching. A shift op whose sheet cannot be resolved (e.g. the batch
/// renamed the sheet after shifting it) marks every candidate stale rather
/// than guessing which rects it moved.
fn partition_by_reference_shift<'a>(
    candidates: Vec<&'a AssertionDef>,
    operations: &[SpreadsheetModelOperation],
    sheets: &[SheetInfo],
) -> (Vec<&'a AssertionDef>, Vec<&'a AssertionDef>) {
    let shifted_names = operations
        .iter()
        .filter_map(|operation| match operation {
            SpreadsheetModelOperation::InsertRows { sheet_name, .. }
            | SpreadsheetModelOperation::DeleteRows { sheet_name, .. }
            | SpreadsheetModelOperation::InsertCols { sheet_name, .. }
            | SpreadsheetModelOperation::DeleteCols { sheet_name, .. } => Some(sheet_name.as_str()),
            _ => None,
        })
        .collect::<HashSet<_>>();
    if shifted_names.is_empty() {
        return (candidates, Vec::new());
    }
    // `sheets` is the POST-batch list, but each shift op resolved its name
    // at its own application time. A batch that also changes the name→sheet
    // mapping (rename/add/delete/copy) can therefore reassign a shifted
    // sheet's name to a different sheet before this partition runs — the
    // truly shifted sheet's assertions would escape the stale bucket and
    // evaluate against moved addresses. Attribution is unprovable in that
    // batch shape, so everything goes stale: loud beats wrong.
    let names_reassigned = operations.iter().any(|operation| {
        matches!(
            operation,
            SpreadsheetModelOperation::RenameSheet { .. }
                | SpreadsheetModelOperation::AddSheet { .. }
                | SpreadsheetModelOperation::DeleteSheet { .. }
                | SpreadsheetModelOperation::CopySheet { .. }
        )
    });
    if names_reassigned {
        return (Vec::new(), candidates);
    }
    let mut shifted_sheet_ids = HashSet::new();
    for name in shifted_names {
        match sheets
            .iter()
            .find(|sheet| sheet.name == name || sheet.id == name)
        {
            Some(sheet) => {
                shifted_sheet_ids.insert(sheet.id.as_str());
            }
            None => return (Vec::new(), candidates),
        }
    }
    candidates.into_iter().partition(|def| {
        // A rect on a shifted sheet, or an unprovable rect set, means the
        // assertion can no longer be trusted to name the cells it meant.
        !def.rects_incomplete
            && !def
                .rects
                .iter()
                .any(|rect| shifted_sheet_ids.contains(rect.sheet_id.as_str()))
    })
}

fn apply_batch_cap<'a>(
    model_id: &str,
    candidates: Vec<&'a AssertionDef>,
) -> (Vec<&'a AssertionDef>, Vec<&'a AssertionDef>) {
    if candidates.len() <= MAX_ASSERTIONS_PER_BATCH {
        return (candidates, Vec::new());
    }
    tracing::warn!(
        target: "spreadsheet",
        "assertion re-evaluation cap hit model={model_id}: {} candidates, cap {}",
        candidates.len(),
        MAX_ASSERTIONS_PER_BATCH
    );
    let mut candidates = candidates;
    let overflow = candidates.split_off(MAX_ASSERTIONS_PER_BATCH);
    (candidates, overflow)
}

/// Evaluate assertions for a batch at the derived-projection choke point.
///
/// Hydrated sessions evaluate through the live engine's scratch cell; a
/// cold session (pure annotation batches — dispatch hydrates for engine
/// work) evaluates through a bounded island built from the assertions' own
/// precedent rectangles, and marks anything it cannot bound as stale.
/// Returns immediately with zero DuckDB reads when the model declares no
/// assertions and the batch adds none.
pub(super) fn evaluate_for_batch(
    session: &mut ModelSession,
    conn: &DuckConnection,
    model_id: &str,
    post: &SpreadsheetBatchPostState,
    operations: &[SpreadsheetModelOperation],
    materializations: &[SpreadsheetModelOperationMaterialization],
) -> DomainResult<AssertionBatchEffects> {
    let mut effects = AssertionBatchEffects::default();
    let mut added = Vec::new();
    let mut removed_ids = HashSet::new();
    for (index, operation) in operations.iter().enumerate() {
        match operation {
            SpreadsheetModelOperation::AddAssertion { .. } => {
                let materialization = materializations.get(index).cloned().unwrap_or_default();
                if let Some((def, dependencies)) =
                    def_for_add_operation(operation, &materialization, &session.sheets)
                {
                    effects.dependencies.extend(dependencies);
                    effects.count_delta += 1;
                    added.push(def);
                }
            }
            // Deduplicated via the guard: the pre-append gate rejects a
            // same-batch duplicate remove, but a legacy event must not drive
            // the cached count below truth.
            SpreadsheetModelOperation::RemoveAssertion { assertion_id }
                if removed_ids.insert(assertion_id.clone()) =>
            {
                effects
                    .removed_diagnostics
                    .push(assertion_diagnostic_id(model_id, assertion_id));
                effects.count_delta -= 1;
            }
            _ => {}
        }
    }
    if session.assertion_count == 0 && added.is_empty() && removed_ids.is_empty() {
        return Ok(effects);
    }

    let mut stored = if session.assertion_count > 0 {
        load_assertion_defs(conn, model_id, &session.sheets)?
    } else {
        Vec::new()
    };
    // A rename in this batch already updated the engine and the session
    // sheet list, but the projection these defs were read from still holds
    // the OLD formula text (the post-state write runs later). Rewrite in
    // memory with the same mapping `apply_batch_post_state` persists, so
    // the rename batch itself evaluates against live names instead of
    // recording a spurious #REF! failure.
    if !stored.is_empty() {
        let renames = batch_sheet_renames(conn, model_id, operations, &session.sheets)?;
        if !renames.is_empty() {
            for def in &mut stored {
                if let Some(formula) = rename_sheets_in_formula(&def.formula, &renames) {
                    def.formula = formula;
                }
            }
        }
    }
    let changed = changed_positions(post);
    // Structural edits (and full hydration rebuilds) can move or delete
    // what an assertion's fixed formula text points at without touching a
    // cell inside its recorded rectangles — a deleted sheet's cells never
    // appear in the post delta at all. Re-evaluate everything on those.
    let evaluate_all = post.rebuild_derived_projection
        || operations.iter().any(super::apply::is_structural_operation);
    let added_ids = added
        .iter()
        .map(|def| def.id.clone())
        .collect::<HashSet<_>>();
    let candidates = added
        .iter()
        .chain(stored.iter().filter(|def| {
            !removed_ids.contains(&def.id)
                && !added_ids.contains(&def.id)
                && (evaluate_all || intersects(def, &changed))
        }))
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return Ok(effects);
    }
    let (to_evaluate, capped) = apply_batch_cap(model_id, candidates);

    // A row/column shift rewrites the GRID's formulas, but an assertion's
    // formula is fixed text and its recorded rectangles are fixed
    // coordinates — neither is rewritten. Evaluating it now would read
    // whatever moved into the old addresses and could report a pass against
    // cells nobody checked (the shipped `=ABS(BS!B40-BS!B75)` example, with
    // five rows inserted above row 40, reads two empty cells and passes).
    // Until reference rewriting exists, shifted assertions go stale: loud
    // beats wrong.
    let (to_evaluate, shifted) =
        partition_by_reference_shift(to_evaluate, operations, &session.sheets);
    for def in shifted {
        record(
            model_id,
            def,
            &session.sheets,
            Err(
                "a row/column insert or delete moved cells this assertion references; \
                 re-declare it against the new addresses"
                    .to_string(),
            ),
            &mut effects.diagnostics,
            &mut effects.results,
        );
    }

    if session.hydrated {
        for def in to_evaluate {
            let engine_sheet = engine_sheet_for(session, def);
            let verdict = match engine_sheet {
                Ok(sheet) => session
                    .engine
                    .evaluate_scratch(sheet, &def.formula)
                    .map(|scalar| classify(def, &scalar))
                    .map_err(|error| error.to_string()),
                Err(reason) => Err(reason),
            };
            record(
                model_id,
                def,
                &session.sheets,
                verdict,
                &mut effects.diagnostics,
                &mut effects.results,
            );
        }
    } else {
        let (rows, results) =
            evaluate_defs_cold(conn, model_id, &session.sheets, &to_evaluate, post)?;
        effects.diagnostics.extend(rows);
        effects.results.extend(results);
    }
    for def in capped {
        record(
            model_id,
            def,
            &session.sheets,
            Err(format!(
                "more than {MAX_ASSERTIONS_PER_BATCH} assertions matched this batch"
            )),
            &mut effects.diagnostics,
            &mut effects.results,
        );
    }
    Ok(effects)
}

/// Sheet renames this batch performed, as (old, new) name pairs: the
/// projection's name (still pre-batch at the choke point) against the
/// session's live name, keyed by sheet id — the same mapping
/// `apply_batch_post_state` derives when it persists the rewrite. Empty
/// without a RenameSheet op, so ordinary batches never pay the read.
fn batch_sheet_renames(
    conn: &DuckConnection,
    model_id: &str,
    operations: &[SpreadsheetModelOperation],
    sheets: &[SheetInfo],
) -> DomainResult<Vec<(String, String)>> {
    if !operations
        .iter()
        .any(|operation| matches!(operation, SpreadsheetModelOperation::RenameSheet { .. }))
    {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare("SELECT id, name FROM sheets WHERE model_id = ?1")?;
    let mut rows = stmt.query(duck_params![model_id])?;
    let mut renames = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let old_name: String = row.get(1)?;
        if let Some(sheet) = sheets.iter().find(|sheet| sheet.id == id) {
            if sheet.name != old_name {
                renames.push((old_name, sheet.name.clone()));
            }
        }
    }
    Ok(renames)
}

/// Engine sheet index for the assertion's anchor. A dead anchor is an
/// error (recorded as stale), never a silent re-anchor to another sheet.
fn engine_sheet_for(session: &ModelSession, def: &AssertionDef) -> Result<u32, String> {
    let position = anchor_sheet_position(def, &session.sheets)?;
    let name = session.sheets[position].name.as_str();
    session
        .engine
        .sheet_names()
        .iter()
        .position(|candidate| candidate == name)
        .map(|index| index as u32)
        .ok_or_else(|| format!("sheet '{name}' is missing from the calculation engine"))
}

/// Evaluate a set of assertion definitions on a cold session: one bounded
/// island engine per batch, loaded from the committed projection with the
/// batch's own changes overlaid. Definitions whose rectangles do not fit
/// the island budget are stale, never silently passed.
pub(super) fn evaluate_defs_cold(
    conn: &DuckConnection,
    model_id: &str,
    sheets: &[SheetInfo],
    defs: &[&AssertionDef],
    post: &SpreadsheetBatchPostState,
) -> DomainResult<(
    Vec<SpreadsheetPostDiagnostic>,
    Vec<SpreadsheetAssertionResult>,
)> {
    let mut diagnostics = Vec::new();
    let mut results = Vec::new();
    if defs.is_empty() {
        return Ok((diagnostics, results));
    }

    let (checkable, stale) = partition_by_island_budget(defs.to_vec(), 0);

    if !checkable.is_empty() {
        let mut engine = IronCalcEngine::new_empty()?;
        if sheets[0].name != "Sheet1" {
            engine.rename_sheet("Sheet1", &sheets[0].name)?;
        }
        for sheet in sheets.iter().skip(1) {
            engine.add_sheet(&sheet.name)?;
        }
        let changed: HashSet<(String, i32, i32)> = changed_positions(post).into_iter().collect();
        let mut loaded = HashSet::new();
        for def in &checkable {
            load_rects_as_constants(
                &mut engine,
                conn,
                model_id,
                &def.rects,
                &changed,
                &mut loaded,
            )?;
        }
        // Overlay the batch's own changes: the projection still holds
        // pre-batch state at the choke point, but the recorded post-state
        // already knows every new computed value.
        for cell in &post.upserts {
            let position = (cell.sheet_id.clone(), cell.row as i32, cell.column as i32);
            let inside = checkable.iter().any(|def| {
                def.rects.iter().any(|rect| {
                    rect.sheet_id == position.0
                        && position.1 >= rect.first_row
                        && position.1 <= rect.last_row
                        && position.2 >= rect.first_col
                        && position.2 <= rect.last_col
                })
            });
            if !inside {
                continue;
            }
            let Some(sheet_index) = sheets.iter().position(|sheet| sheet.id == cell.sheet_id)
            else {
                continue;
            };
            let value = cell
                .calculated_value_json
                .as_ref()
                .or(cell.value_json.as_ref());
            if let Some(input) =
                constant_input(value, &cell.display_value, cell.value_type.as_deref())
            {
                engine.set_input(
                    sheet_index as u32,
                    cell.row as i32,
                    cell.column as i32,
                    &input,
                )?;
            }
        }
        evaluate_defs_on_engine(
            &mut engine,
            model_id,
            sheets,
            &checkable,
            &mut diagnostics,
            &mut results,
        );
    }
    for def in stale {
        record_stale(
            model_id,
            def,
            sheets,
            format!(
                "precedents exceed the {ASSERTION_ISLAND_CELL_LIMIT}-cell island budget on a \
                 cold session"
            ),
            &mut diagnostics,
            &mut results,
        );
    }
    Ok((diagnostics, results))
}

/// Load cached values using their retained type. Formula results can be
/// literal error-looking text, and non-formula cells can be true errors.
fn constant_input(
    value_json: Option<&Value>,
    display: &str,
    value_type: Option<&str>,
) -> Option<String> {
    hydration_input_with_type(value_json, display, None, value_type)
}

/// Load every cell inside the rectangles as a constant, leniently: cached
/// error literals load as typed errors instead of aborting the fast path
/// (an assertion must be able to SEE an error to fail on it), and cells the
/// caller marks as skipped (the batch's own edits, cells already live in
/// the engine) are left alone.
pub(super) fn load_rects_as_constants(
    engine: &mut dyn CalcEngine,
    conn: &DuckConnection,
    model_id: &str,
    rects: &[FormulaPrecedentRange],
    skip: &HashSet<(String, i32, i32)>,
    loaded: &mut HashSet<(usize, i32, i32)>,
) -> DomainResult<()> {
    for rect in rects {
        let mut stmt = conn.prepare_cached(
            "SELECT row_index, column_index, COALESCE(display_value, ''), value_json, value_type
             FROM cells
             WHERE model_id = ?1 AND sheet_id = ?2
               AND row_index BETWEEN ?3 AND ?4
               AND column_index BETWEEN ?5 AND ?6
             ORDER BY row_index, column_index",
        )?;
        let mut rows = stmt.query(duck_params![
            model_id,
            rect.sheet_id.as_str(),
            rect.first_row as i64,
            rect.last_row as i64,
            rect.first_col as i64,
            rect.last_col as i64,
        ])?;
        while let Some(row) = rows.next()? {
            let cell_row = row.get::<_, i64>(0)? as i32;
            let cell_col = row.get::<_, i64>(1)? as i32;
            if skip.contains(&(rect.sheet_id.clone(), cell_row, cell_col))
                || !loaded.insert((rect.sheet_index, cell_row, cell_col))
            {
                continue;
            }
            let display: String = row.get(2)?;
            let value_json = row
                .get::<_, Option<String>>(3)?
                .as_deref()
                .map(serde_json::from_str::<Value>)
                .transpose()?;
            let value_type: Option<String> = row.get(4)?;
            if let Some(input) =
                constant_input(value_json.as_ref(), &display, value_type.as_deref())
            {
                engine.set_input(rect.sheet_index as u32, cell_row, cell_col, &input)?;
            }
        }
    }
    Ok(())
}

/// Cold fast-path entry (value-only and formula-island batches): select the
/// stored assertions the batch's changed cells intersect and evaluate them
/// on a dedicated bounded island. The caller has already checked the
/// session's cached assertion count.
pub(super) fn evaluate_intersecting_cold(
    conn: &DuckConnection,
    model_id: &str,
    sheets: &[SheetInfo],
    post: &SpreadsheetBatchPostState,
) -> DomainResult<(
    Vec<SpreadsheetPostDiagnostic>,
    Vec<SpreadsheetAssertionResult>,
)> {
    let defs = load_assertion_defs(conn, model_id, sheets)?;
    let changed = changed_positions(post);
    let candidates = defs
        .iter()
        .filter(|def| intersects(def, &changed))
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let (to_evaluate, capped) = apply_batch_cap(model_id, candidates);
    let (mut diagnostics, mut results) =
        evaluate_defs_cold(conn, model_id, sheets, &to_evaluate, post)?;
    for def in capped {
        record(
            model_id,
            def,
            sheets,
            Err(format!(
                "more than {MAX_ASSERTIONS_PER_BATCH} assertions matched this batch"
            )),
            &mut diagnostics,
            &mut results,
        );
    }
    Ok((diagnostics, results))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cold islands and the fully hydrated engine must reach the same
    /// verdicts: retained errors load as errors, while literal or formula
    /// text with the same spelling stays text.
    #[test]
    fn constant_input_converges_with_hydration_on_error_looking_text() {
        assert_eq!(
            constant_input(Some(&json!("#REF!")), "#REF!", Some("e")).as_deref(),
            Some("#REF!")
        );
        assert_eq!(
            constant_input(Some(&json!("#REF!")), "#REF!", Some("s")).as_deref(),
            Some("'#REF!")
        );
        assert_eq!(
            constant_input(Some(&json!(5)), "5", Some("n")).as_deref(),
            Some("5")
        );
    }

    fn sheet(id: &str, name: &str) -> SheetInfo {
        SheetInfo {
            id: id.to_string(),
            name: name.to_string(),
            start_row: 1,
            start_column: 1,
        }
    }

    /// An assertion declared without an explicit `sheet_name` must bind the
    /// id of the sheet its precedents were parsed against.
    ///
    /// Storing `None` left the anchor POSITIONAL: `anchor_sheet_position`
    /// resolves None to index 0, so inserting a sheet at the front silently
    /// re-pointed unqualified references at a different sheet. With a
    /// one-sheet model and `=ABS(B50-B80)<0.01`, the new empty sheet made
    /// `ABS(0-0)<0.01` TRUE — a pass recorded against cells nobody checked.
    #[test]
    fn unanchored_assertion_binds_the_sheet_id_it_was_parsed_against() {
        let sheets = vec![sheet("sheet_first", "Model"), sheet("sheet_other", "Notes")];
        let operation = SpreadsheetModelOperation::AddAssertion {
            label: "balance".to_string(),
            formula: "=ABS(B50-B80)<0.01".to_string(),
            tolerance: None,
            sheet_name: None,
            severity: None,
            assertion_id: None,
        };
        let mut materialization = SpreadsheetModelOperationMaterialization::default();
        materialization.assertion_id = Some("assertion_1".to_string());

        let (def, _) = def_for_add_operation(&operation, &materialization, &sheets)
            .expect("an AddAssertion yields a definition");

        assert_eq!(
            def.sheet_id.as_deref(),
            Some("sheet_first"),
            "an omitted sheet_name must bind the first sheet's ID, not stay positional"
        );
    }

    /// A row/column shift moves the cells an assertion's fixed formula text
    /// names, and neither the text nor the recorded rects are rewritten —
    /// so the assertion must go stale rather than silently checking whatever
    /// moved into the old addresses.
    ///
    /// The op names the sheet by display name ("BS") while the rect records
    /// the internal id ("sheet_bs") — the production shape. A fixture that
    /// reuses one string for both hides a name/id namespace mismatch.
    #[test]
    fn row_shift_marks_intersecting_assertions_stale_instead_of_evaluating() {
        let sheets = vec![sheet("sheet_bs", "BS"), sheet("sheet_other", "Notes")];
        let def = AssertionDef {
            id: "assertion_1".to_string(),
            label: "balance".to_string(),
            formula: "=ABS(BS!B40-BS!B75)".to_string(),
            tolerance: Some(0.01),
            sheet_id: Some("sheet_bs".to_string()),
            severity: "error".to_string(),
            rects: vec![FormulaPrecedentRange {
                sheet_index: 0,
                sheet_id: "sheet_bs".to_string(),
                first_row: 40,
                last_row: 75,
                first_col: 2,
                last_col: 2,
            }],
            rects_incomplete: false,
        };
        let insert = SpreadsheetModelOperation::InsertRows {
            sheet_name: "BS".to_string(),
            row: 40,
            count: 5,
        };

        let (evaluable, shifted) = partition_by_reference_shift(vec![&def], &[insert], &sheets);
        assert!(evaluable.is_empty(), "a shifted assertion is not evaluable");
        assert_eq!(shifted.len(), 1, "it must be reported stale");

        // An unrelated sheet's shift leaves it evaluable.
        let elsewhere = SpreadsheetModelOperation::InsertRows {
            sheet_name: "Notes".to_string(),
            row: 1,
            count: 1,
        };
        let (evaluable, shifted) = partition_by_reference_shift(vec![&def], &[elsewhere], &sheets);
        assert_eq!(evaluable.len(), 1);
        assert!(shifted.is_empty());
    }

    /// A batch that shifts rows AND reassigns sheet names (the
    /// insert-then-rename-swap maneuver) cannot attribute the shift to a
    /// sheet id from the post-batch sheet list — the shifted sheet's name
    /// may now belong to a different sheet. Every candidate goes stale.
    #[test]
    fn shift_plus_rename_in_one_batch_marks_all_candidates_stale() {
        // Post-batch state: the original "BS" (sheet_bs, which the insert
        // actually shifted) was renamed away, and another sheet usurped the
        // name "BS".
        let sheets = vec![sheet("sheet_bs", "BS old"), sheet("sheet_bs_new", "BS")];
        let def = AssertionDef {
            id: "assertion_1".to_string(),
            label: "balance".to_string(),
            formula: "=ABS(BS!B40-BS!B75)".to_string(),
            tolerance: Some(0.01),
            sheet_id: Some("sheet_bs".to_string()),
            severity: "error".to_string(),
            rects: vec![FormulaPrecedentRange {
                sheet_index: 0,
                sheet_id: "sheet_bs".to_string(),
                first_row: 40,
                last_row: 75,
                first_col: 2,
                last_col: 2,
            }],
            rects_incomplete: false,
        };
        let batch = vec![
            SpreadsheetModelOperation::InsertRows {
                sheet_name: "BS".to_string(),
                row: 40,
                count: 5,
            },
            SpreadsheetModelOperation::RenameSheet {
                old: "BS".to_string(),
                new: "BS old".to_string(),
            },
            SpreadsheetModelOperation::RenameSheet {
                old: "BS new".to_string(),
                new: "BS".to_string(),
            },
        ];

        let (evaluable, shifted) = partition_by_reference_shift(vec![&def], &batch, &sheets);
        assert!(
            evaluable.is_empty(),
            "shift attribution is unprovable across same-batch renames"
        );
        assert_eq!(shifted.len(), 1);
    }

    /// A shift op whose sheet name no longer resolves (renamed later in the
    /// same batch) cannot prove which rects it moved — every candidate goes
    /// stale instead of evaluating against unknown addresses.
    #[test]
    fn unresolvable_shift_sheet_marks_all_candidates_stale() {
        let sheets = vec![sheet("sheet_bs", "BS")];
        let def = AssertionDef {
            id: "assertion_1".to_string(),
            label: "balance".to_string(),
            formula: "=ABS(BS!B40-BS!B75)".to_string(),
            tolerance: Some(0.01),
            sheet_id: Some("sheet_bs".to_string()),
            severity: "error".to_string(),
            rects: vec![FormulaPrecedentRange {
                sheet_index: 0,
                sheet_id: "sheet_bs".to_string(),
                first_row: 40,
                last_row: 75,
                first_col: 2,
                last_col: 2,
            }],
            rects_incomplete: false,
        };
        let insert = SpreadsheetModelOperation::InsertRows {
            sheet_name: "Old Name".to_string(),
            row: 1,
            count: 1,
        };

        let (evaluable, shifted) = partition_by_reference_shift(vec![&def], &[insert], &sheets);
        assert!(evaluable.is_empty());
        assert_eq!(shifted.len(), 1);
    }
}
