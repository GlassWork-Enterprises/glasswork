//! Model Check (§12 slice 4): the workbook-wide structural audit.
//!
//! Seven rules over one pass of the projection: cached error values,
//! circular references, hardcoded constants inside formula bands,
//! inconsistent formulas across a contiguous band (R1C1-normalized), plug
//! constants embedded in formula text, lightweight semantic number-format
//! warnings, and formulas that refer to an empty cell. A mistake that is
//! copied along a row, or one format used all over a sheet, is one finding
//! that lists its cells, so that it cannot bury the others. Findings are
//! written as
//! `check_*` diagnostics rows through a reconcile-class ledger event
//! (`apply_post_state_in_tx`) — no operations, no inverse, never in undo —
//! so a snapshot restore cannot resurrect stale audit rows and replay
//! needs no engine.
//!
//! The audit is TOTAL OR LOUD: it either covers everything asked of it or
//! says exactly what it did not cover (`complete: false` with a cursor,
//! plus `truncatedRuleIds` for rules whose scan budget was exceeded). An
//! audit that can silently miss rows contradicts its own purpose.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::{json, Value};

use crate::calc::normalized_formula_shape;
use crate::spreadsheet::a1::{column_label_one_based, parse_cell_ref};
use crate::spreadsheet::operation::{SpreadsheetOperationContext, SpreadsheetOperationPhase};
use crate::storage::spreadsheet_grid::is_plain_number;
use crate::storage::spreadsheet_model::{
    append_reconcile_event, apply_post_state_in_tx, get_model_record, open_duckdb,
    SpreadsheetBatchPostState, SpreadsheetPostDiagnostic, SpreadsheetReconcileEventPayload,
};
use duckdb::{params as duck_params, Connection as DuckConnection};

use super::session::{projection_session_for, DomainResult};

/// Canonical rule order; the ordinal is part of the pagination sort key.
pub const MODEL_CHECK_RULES: &[&str] = &[
    "error_value",
    "circular_reference",
    "hardcoded_constant_in_formula_band",
    "inconsistent_formula_in_band",
    "plug_constant_in_formula",
    "semantic_number_format",
    "reference_to_empty_cell",
];

/// Rules that read what the engine projected, not the sheet's cells.
const PROJECTION_RULES: [&str; 3] = [
    "error_value",
    "circular_reference",
    "reference_to_empty_cell",
];

/// diagnostic_kind per rule — namespaced `check_*` so audit rows can never
/// collide with `formula_error` or `assertion_*` rows in the shared
/// diagnostics table.
fn kind_for_rule(rule: &str) -> &'static str {
    match rule {
        "error_value" => "check_error_value",
        "circular_reference" => "check_circular_reference",
        "hardcoded_constant_in_formula_band" => "check_hardcoded_constant",
        "inconsistent_formula_in_band" => "check_inconsistent_formula",
        "plug_constant_in_formula" => "check_plug",
        "semantic_number_format" => "check_semantic_number_format",
        "reference_to_empty_cell" => "check_empty_reference",
        other => unreachable!("unknown model-check rule {other}"),
    }
}

/// Per-sheet populated-cell budget for the three scanning rules. A sheet
/// beyond it marks those rules truncated instead of making a 1M-cell model
/// feel slow — the audit reports the gap rather than lying about coverage.
const DEFAULT_SHEET_SCAN_BUDGET: usize = 200_000;

/// Edge cap for the circular-reference walk over the dependencies table.
const CIRCULAR_WALK_EDGE_CAP: usize = 100_000;

/// Depth cap for the cycle walk: financial-model chains deeper than this
/// are pathological, and an uncapped walk on a corrupt graph must not hang.
const CIRCULAR_WALK_DEPTH_CAP: usize = 64;

/// Minimum band length before a minority formula shape is flagged — below
/// this the "majority" is statistically meaningless and false positives
/// annoy more than a missed finding helps.
const BAND_MINIMUM_MEMBERS: usize = 5;

/// Sentinel cursor for "every finding was returned but a rule was scan-
/// budget truncated": paging further cannot recover those rules, so the
/// cursor stops advancing here instead of pretending more pages exist.
const CURSOR_END: &str = "end";

#[derive(Debug, Clone)]
pub struct ModelCheckOptions {
    /// Restrict the audit to one sheet by name.
    pub sheet: Option<String>,
    /// Restrict to a subset of `MODEL_CHECK_RULES`; `None` runs them all.
    pub rules: Option<Vec<String>>,
    /// Opaque continuation cursor from a previous page.
    pub cursor: Option<String>,
    /// Page size for the returned findings list.
    pub max_findings: usize,
    /// Per-sheet populated-cell budget (tests shrink it to force loud
    /// truncation without building 200k-cell fixtures).
    pub sheet_scan_budget: usize,
}

impl Default for ModelCheckOptions {
    fn default() -> Self {
        Self {
            sheet: None,
            rules: None,
            cursor: None,
            max_findings: 100,
            sheet_scan_budget: DEFAULT_SHEET_SCAN_BUDGET,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCheckFinding {
    pub rule_id: String,
    pub severity: String,
    pub sheet_name: String,
    pub cell_ref: String,
    /// Sheet-qualified anchor ("Model!C10") for direct navigation.
    pub anchor: String,
    pub message: String,
    pub suggested_fix: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Value>,
    #[serde(skip)]
    sort_key: (usize, i32, i32, usize),
    #[serde(skip)]
    sheet_id: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCheckReport {
    /// A clean result applies only to these rules, never omitted rules.
    pub checked_rules: Vec<String>,
    /// Which model version this audit ran against (C3 envelope identity).
    /// The emitted cursor binds to `ledger_seq`; presenting it after an
    /// edit fails with a typed cursor_stale error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    pub ledger_seq: i64,
    pub model_id: String,
    /// TOTAL finding count across the whole audit, even when the returned
    /// page is shorter.
    pub finding_count: usize,
    /// True only when every finding has been returned AND no rule was
    /// scan-budget truncated. There is no path to a short list with
    /// complete=true.
    pub complete: bool,
    /// Non-null whenever `complete` is false. The sentinel "end" means the
    /// remaining incompleteness is scan budget, not pagination — paging
    /// further returns nothing new; report `truncatedRuleIds` as unaudited.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Rules that exceeded their scan budget somewhere in scope. Never
    /// silently degraded to "clean".
    pub truncated_rule_ids: Vec<String>,
    pub findings: Vec<ModelCheckFinding>,
}

struct SheetScope {
    id: String,
    name: String,
    /// Position in the ordered sheet list (pagination sort key).
    index: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum CellKind {
    Formula,
    NumericConstant,
    Other,
}

struct SheetCells {
    /// (row, col) -> kind, for band adjacency checks.
    kinds: HashMap<(i32, i32), CellKind>,
    /// Formula cells in reading order: (row, col, cell_ref, formula).
    formulas: Vec<(i32, i32, String, String)>,
    /// Numeric constants in reading order: (row, col, cell_ref, display).
    constants: Vec<(i32, i32, String, String)>,
    /// Non-numeric text cells used as nearby row/column labels.
    labels: HashMap<(i32, i32), String>,
    /// Numeric or formula cells that can carry a semantic number format.
    semantic_cells: Vec<SemanticCell>,
}

struct SemanticCell {
    row: i32,
    col: i32,
    cell_ref: String,
    number_format: Option<String>,
    /// Numeric value: value_json, or a plain-number display when value_json
    /// is NULL (as is_numeric_constant); never a formatted display such as
    /// "$225.00".
    value: Option<f64>,
    /// Row of the nearest label above this cell in its column, however far
    /// up, found in load_sheet_cells' one ordered pass.
    header_row: Option<i32>,
}

/// Run the audit and persist its findings. Takes the model's session lock
/// for the duration so the read + diagnostics write cannot interleave with
/// a concurrent apply batch (the session lock is the de-facto apply mutex).
pub fn run_model_check(
    model_id: &str,
    options: ModelCheckOptions,
) -> DomainResult<ModelCheckReport> {
    run_model_check_with_context(model_id, options, &SpreadsheetOperationContext::default())
}

pub fn run_model_check_with_context(
    model_id: &str,
    options: ModelCheckOptions,
    context: &SpreadsheetOperationContext,
) -> DomainResult<ModelCheckReport> {
    context.report(
        SpreadsheetOperationPhase::Checking,
        Some(0),
        None,
        "Checking workbook",
    )?;
    let selected_rules = resolve_rules(options.rules.as_deref())?;
    let max_findings = options.max_findings.clamp(1, 500);

    let session = projection_session_for(model_id)?;
    let session_guard = session.lock();
    // Ledger identity read INSIDE the session lock (the de-facto apply
    // mutex): no apply can interleave between validating the cursor's
    // bound sequence and computing the findings it pages over.
    //
    // ONE owner for "which version was this computed against":
    // `model_ledger_identity` serves min(ledger, projection), and the
    // findings below are read from that same projection. Stamping the raw
    // ledger head here would give model_check a different notion of
    // "current" from every other bounded-result envelope, so a cursor and
    // a result handle minted moments apart could disagree about staleness.
    let ledger_seq = crate::storage::spreadsheet_model::model_ledger_identity(model_id)
        .map(|(_, sequence)| sequence)
        .unwrap_or(0);
    let cursor_key = parse_cursor(options.cursor.as_deref(), ledger_seq)?;
    // `PROJECTION_RULES` read the diagnostics and dependencies projections,
    // which only the engine populates. A model too large for eager
    // calculation opens lazily, so those rows do not exist yet — and
    // reporting "no errors found, complete" for a workbook full of #REF!
    // would be the loudest possible lie from an audit whose contract is
    // total-or-loud. Mark them truncated instead.
    let projection_unpopulated = !session_guard.hydrated;
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();

    let sheets = sheet_scope(&conn, &record.model_id, options.sheet.as_deref())?;
    let mut truncated_rules: HashSet<&'static str> = HashSet::new();
    let mut findings: Vec<ModelCheckFinding> = Vec::new();

    // The projection-read rules are near-free and run regardless of the
    // per-sheet scan budget.
    if projection_unpopulated {
        for rule in PROJECTION_RULES {
            if selected_rules.contains(&rule) {
                truncated_rules.insert(rule);
            }
        }
    }
    if !projection_unpopulated && selected_rules.contains(&"reference_to_empty_cell") {
        empty_reference_findings(&conn, &record.model_id, &sheets, &mut findings)?;
        if !dependencies_cover_every_formula(&conn, &record.model_id)? {
            truncated_rules.insert("reference_to_empty_cell");
        }
    }
    if !projection_unpopulated
        && (selected_rules.contains(&"error_value")
            || selected_rules.contains(&"circular_reference"))
    {
        error_and_circular_findings(
            &conn,
            &record.model_id,
            &sheets,
            &selected_rules,
            &mut truncated_rules,
            &mut findings,
        )?;
    }

    let scan_rules: Vec<&'static str> = selected_rules
        .iter()
        .copied()
        .filter(|rule| {
            matches!(
                *rule,
                "hardcoded_constant_in_formula_band"
                    | "inconsistent_formula_in_band"
                    | "plug_constant_in_formula"
                    | "semantic_number_format"
            )
        })
        .collect();
    // (rule, sheet_id) units that completed their scan — the only units
    // whose stale rows may be removed below.
    let mut scanned_units: HashSet<(&'static str, String)> = HashSet::new();
    for (sheet_index, sheet) in sheets.iter().enumerate() {
        context.report(
            SpreadsheetOperationPhase::Checking,
            Some(sheet_index as u64),
            Some(sheets.len() as u64),
            format!("Checking sheet '{}'", sheet.name),
        )?;
        if scan_rules.is_empty() {
            break;
        }
        let populated: i64 = conn.query_row(
            "SELECT COUNT(*) FROM cells WHERE model_id = ?1 AND sheet_id = ?2",
            duck_params![record.model_id.as_str(), sheet.id.as_str()],
            |row| row.get(0),
        )?;
        if populated.max(0) as usize > options.sheet_scan_budget {
            truncated_rules.extend(scan_rules.iter().copied());
            continue;
        }
        let cells = load_sheet_cells(&conn, &record.model_id, sheet)?;
        for rule in &scan_rules {
            scanned_units.insert((rule, sheet.id.clone()));
        }
        if scan_rules.contains(&"hardcoded_constant_in_formula_band") {
            hardcoded_constant_findings(sheet, &cells, &mut findings);
        }
        if scan_rules.contains(&"inconsistent_formula_in_band") {
            inconsistent_band_findings(sheet, &cells, &mut findings);
        }
        if scan_rules.contains(&"plug_constant_in_formula") {
            plug_findings(sheet, &cells, &mut findings);
        }
        if scan_rules.contains(&"semantic_number_format") {
            semantic_number_format_findings(sheet, &cells, &mut findings);
        }
    }
    // Projection units are scanned whenever selected (no cell budget).
    for sheet in &sheets {
        for rule in PROJECTION_RULES {
            if selected_rules.contains(&rule) && !truncated_rules.contains(rule) {
                scanned_units.insert((kind_to_static(rule), sheet.id.clone()));
            }
        }
    }

    findings.sort_by_key(|finding| finding.sort_key);

    context.checkpoint()?;
    persist_findings(&conn, &record.model_id, &sheets, &findings, &scanned_units)?;

    // Pagination over the deterministic, fully-computed findings list. A
    // later page recomputes and rewrites identical rows (idempotent), so
    // page boundaries can never split the persisted state.
    let start = match cursor_key {
        Cursor::Start => 0,
        Cursor::After(key) => findings.partition_point(|finding| finding.sort_key <= key),
        Cursor::End => findings.len(),
    };
    let finding_count = findings.len();
    let page: Vec<ModelCheckFinding> = findings
        .into_iter()
        .skip(start)
        .take(max_findings)
        .collect();
    let remaining = finding_count.saturating_sub(start + page.len());
    let mut truncated_rule_ids: Vec<String> = truncated_rules
        .iter()
        .map(|rule| rule.to_string())
        .collect();
    truncated_rule_ids.sort();
    let complete = remaining == 0 && truncated_rule_ids.is_empty();
    let cursor = if remaining > 0 {
        page.last()
            .map(|finding| encode_cursor(finding.sort_key, ledger_seq))
    } else if !complete {
        Some(CURSOR_END.to_string())
    } else {
        None
    };
    let report = ModelCheckReport {
        checked_rules: selected_rules.iter().map(|rule| rule.to_string()).collect(),
        snapshot_id: record.active_snapshot_id.clone(),
        ledger_seq,
        model_id: record.model_id,
        finding_count,
        complete,
        cursor,
        truncated_rule_ids,
        findings: page,
    };
    context.report_committed(
        Some(sheets.len() as u64),
        Some(sheets.len() as u64),
        "Workbook check complete",
    );
    Ok(report)
}

fn kind_to_static(rule: &str) -> &'static str {
    MODEL_CHECK_RULES
        .iter()
        .find(|candidate| **candidate == rule)
        .copied()
        .expect("known rule")
}

fn resolve_rules(requested: Option<&[String]>) -> DomainResult<Vec<&'static str>> {
    match requested {
        None => Ok(MODEL_CHECK_RULES.to_vec()),
        Some(rules) => {
            if rules.is_empty() {
                return Err(format!(
                    "'rules' must not be empty; omit it to run every rule. Known rules: {}",
                    MODEL_CHECK_RULES.join(", ")
                )
                .into());
            }
            let mut resolved = Vec::new();
            for rule in rules {
                let Some(known) = MODEL_CHECK_RULES
                    .iter()
                    .find(|candidate| **candidate == rule.as_str())
                else {
                    return Err(format!(
                        "Unknown model-check rule '{rule}'. Known rules: {}",
                        MODEL_CHECK_RULES.join(", ")
                    )
                    .into());
                };
                if !resolved.contains(known) {
                    resolved.push(*known);
                }
            }
            Ok(resolved)
        }
    }
}

enum Cursor {
    Start,
    After((usize, i32, i32, usize)),
    End,
}

/// Cursors are LEDGER-BOUND (C3): the positional key is deterministic only
/// over an unchanged model, so a cursor minted at ledger sequence N and
/// presented at M≠N fails with a typed stale error naming both sequences —
/// never a silent resume that skips or repeats findings. Legacy unbound
/// cursors (pre-binding sessions) still parse and resume positionally.
fn parse_cursor(cursor: Option<&str>, current_ledger_seq: i64) -> DomainResult<Cursor> {
    let Some(cursor) = cursor.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(Cursor::Start);
    };
    if cursor == CURSOR_END {
        return Ok(Cursor::End);
    }
    let (positional, bound_seq) = match cursor.split_once('@') {
        Some((seq, rest)) => {
            let Ok(seq) = seq.parse::<i64>() else {
                return Err(invalid_cursor(cursor));
            };
            (rest, Some(seq))
        }
        None => (cursor, None),
    };
    if let Some(bound_seq) = bound_seq {
        if bound_seq != current_ledger_seq {
            return Err(format!(
                "cursor_stale: the model changed since this cursor was issued \
                 (cursor ledgerSeq {bound_seq}, current ledgerSeq {current_ledger_seq}). \
                 Findings may have moved — re-run the check without a cursor."
            )
            .into());
        }
    }
    let parts: Vec<&str> = positional.split(':').collect();
    let parsed = (parts.len() == 4)
        .then(|| {
            Some((
                parts[0].parse::<usize>().ok()?,
                parts[1].parse::<i32>().ok()?,
                parts[2].parse::<i32>().ok()?,
                parts[3].parse::<usize>().ok()?,
            ))
        })
        .flatten();
    match parsed {
        Some(key) => Ok(Cursor::After(key)),
        None => Err(invalid_cursor(cursor)),
    }
}

fn invalid_cursor(cursor: &str) -> Box<dyn std::error::Error + Send + Sync> {
    format!(
        "Invalid cursor '{cursor}': pass the cursor string returned by the previous \
         spreadsheet_model_check call, unmodified."
    )
    .into()
}

fn encode_cursor(key: (usize, i32, i32, usize), ledger_seq: i64) -> String {
    format!("{ledger_seq}@{}:{}:{}:{}", key.0, key.1, key.2, key.3)
}

fn sheet_scope(
    conn: &DuckConnection,
    model_id: &str,
    sheet: Option<&str>,
) -> DomainResult<Vec<SheetScope>> {
    let mut stmt =
        conn.prepare("SELECT id, name FROM sheets WHERE model_id = ?1 ORDER BY sheet_index")?;
    let mut rows = stmt.query(duck_params![model_id])?;
    let mut sheets = Vec::new();
    let mut index = 0usize;
    while let Some(row) = rows.next()? {
        sheets.push(SheetScope {
            id: row.get(0)?,
            name: row.get(1)?,
            index,
        });
        index += 1;
    }
    match sheet {
        None => Ok(sheets),
        Some(name) => {
            let scoped: Vec<SheetScope> = sheets
                .into_iter()
                .filter(|item| item.name == name)
                .collect();
            if scoped.is_empty() {
                return Err(format!("Sheet '{name}' was not found in this model.").into());
            }
            Ok(scoped)
        }
    }
}

fn load_sheet_cells(
    conn: &DuckConnection,
    model_id: &str,
    sheet: &SheetScope,
) -> DomainResult<SheetCells> {
    let mut stmt = conn.prepare_cached(
        "SELECT row_index, column_index, cell_ref, COALESCE(display_value, ''), value_json,
                formula, number_format
         FROM cells WHERE model_id = ?1 AND sheet_id = ?2
         ORDER BY row_index, column_index",
    )?;
    let mut rows = stmt.query(duck_params![model_id, sheet.id.as_str()])?;
    let mut cells = SheetCells {
        kinds: HashMap::new(),
        formulas: Vec::new(),
        constants: Vec::new(),
        labels: HashMap::new(),
        semantic_cells: Vec::new(),
    };
    // Rows arrive in (row, col) order, so every label above a cell in its
    // column has been seen by the time the cell is pushed.
    let mut last_label_row: HashMap<i32, i32> = HashMap::new();
    while let Some(row) = rows.next()? {
        let cell_row = row.get::<_, i64>(0)? as i32;
        let cell_col = row.get::<_, i64>(1)? as i32;
        let cell_ref: String = row.get(2)?;
        let display: String = row.get(3)?;
        let value_json: Option<String> = row.get(4)?;
        // Mirrors is_numeric_constant, display fallback included.
        let value = match value_json.as_deref().map(serde_json::from_str::<Value>) {
            Some(Ok(Value::Number(number))) => number.as_f64(),
            Some(Ok(Value::String(text))) if is_plain_number(&text) => text.trim().parse().ok(),
            Some(_) => None,
            None => is_plain_number(&display)
                .then(|| display.trim().parse().ok())
                .flatten(),
        };
        let formula: Option<String> = row
            .get::<_, Option<String>>(5)?
            .filter(|formula| !formula.trim().is_empty());
        let number_format: Option<String> = row
            .get::<_, Option<String>>(6)?
            .filter(|format| !format.trim().is_empty());
        let is_formula = formula.is_some();
        let kind = if let Some(formula) = formula {
            cells
                .formulas
                .push((cell_row, cell_col, cell_ref.clone(), formula));
            CellKind::Formula
        } else if is_numeric_constant(value_json.as_deref(), &display) {
            cells
                .constants
                .push((cell_row, cell_col, cell_ref.clone(), display.clone()));
            CellKind::NumericConstant
        } else {
            CellKind::Other
        };
        if is_formula || kind == CellKind::NumericConstant {
            cells.semantic_cells.push(SemanticCell {
                row: cell_row,
                col: cell_col,
                cell_ref: cell_ref.clone(),
                number_format,
                value,
                header_row: last_label_row.get(&cell_col).copied(),
            });
        } else if !display.trim().is_empty() {
            cells
                .labels
                .insert((cell_row, cell_col), display.trim().to_string());
            last_label_row.insert(cell_col, cell_row);
        }
        cells.kinds.insert((cell_row, cell_col), kind);
    }
    Ok(cells)
}

#[derive(Clone, Copy, PartialEq)]
enum ExpectedNumberSemantic {
    Percentage,
    Currency,
    Count,
}

/// Warn on obvious label/format mismatches without pretending to infer a
/// workbook's full business schema. Nearby row and column labels provide
/// context; ambiguous or unlabeled cells are deliberately left alone. A sheet
/// that shows amounts as plain numbers does so in every row, so each kind of
/// mismatch is one finding for the sheet.
fn semantic_number_format_findings(
    sheet: &SheetScope,
    cells: &SheetCells,
    findings: &mut Vec<ModelCheckFinding>,
) {
    let mut mismatches: Vec<(ExpectedNumberSemantic, Vec<FormatMismatch>)> = Vec::new();
    for cell in &cells.semantic_cells {
        let context = semantic_context(cells, cell);
        let Some(expected) = expected_context_semantic(&context) else {
            continue;
        };
        let actual = cell.number_format.as_deref().unwrap_or("General");
        let mismatch = match expected {
            // Only a fraction reads as an unformatted percentage: an
            // "Hourly rate" of 150 is a price.
            ExpectedNumberSemantic::Percentage => {
                !actual.contains('%') && cell.value.is_some_and(|value| value.abs() <= 1.0)
            }
            ExpectedNumberSemantic::Currency => !is_currency_format(actual),
            ExpectedNumberSemantic::Count => actual.contains('%') || is_currency_format(actual),
        };
        if !mismatch {
            continue;
        }
        let entry = FormatMismatch {
            cell,
            actual,
            context,
        };
        match mismatches.iter_mut().find(|(kind, _)| *kind == expected) {
            Some((_, group)) => group.push(entry),
            None => mismatches.push((expected, vec![entry])),
        }
    }
    for (expected, group) in mismatches {
        let FormatMismatch {
            cell,
            actual,
            context,
        } = &group[0];
        let (expected_label, suggested) = match expected {
            ExpectedNumberSemantic::Percentage => (
                "percentage",
                "Apply a percentage number format, or relabel the cell if it is not a rate.",
            ),
            ExpectedNumberSemantic::Currency => (
                "currency",
                "Apply the appropriate currency number format, or relabel the cell if it is not monetary.",
            ),
            ExpectedNumberSemantic::Count => (
                "numeric count",
                "Apply a plain numeric/count format, or relabel the cell if it is not a quantity.",
            ),
        };
        let ranges = cell_ranges(group.iter().map(|entry| (entry.cell.row, entry.cell.col)));
        let mut formats: Vec<&str> = Vec::new();
        for entry in &group {
            if !formats.contains(&entry.actual) {
                formats.push(entry.actual);
            }
        }
        push_finding(
            findings,
            sheet,
            "semantic_number_format",
            "warning",
            cell.row,
            cell.col,
            &cell.cell_ref,
            if group.len() == 1 {
                format!(
                    "{} is labeled like a {expected_label} but uses number format {:?}",
                    cell.cell_ref, actual
                )
            } else {
                format!(
                    "{} cells are labeled like a {expected_label} but use another number \
                     format, such as {:?}: {}",
                    group.len(),
                    actual,
                    listed_ranges(&ranges)
                )
            },
            suggested,
            Some(json!({
                "labelContext": context.iter().flatten().cloned().collect::<Vec<_>>().join(" | "),
                "numberFormat": actual,
                "numberFormats": formats,
                "expectedSemantic": expected_label,
                "cells": ranges,
                "cellCount": group.len(),
            })),
        );
    }
}

struct FormatMismatch<'a> {
    cell: &'a SemanticCell,
    actual: &'a str,
    context: [Option<String>; 3],
}

/// Joins cells, given in reading order, into as few ranges as a reader needs:
/// runs along a row, then equal runs in rows that follow each other.
fn cell_ranges(cells: impl IntoIterator<Item = (i32, i32)>) -> Vec<String> {
    // (first row, first column, last row, last column)
    let mut runs: Vec<(i32, i32, i32, i32)> = Vec::new();
    for (row, col) in cells {
        match runs.last_mut() {
            Some(run) if run.0 == row && run.3 + 1 == col => run.3 = col,
            _ => runs.push((row, col, row, col)),
        }
    }
    let mut blocks: Vec<(i32, i32, i32, i32)> = Vec::new();
    // The newest block for each pair of columns: the one a next row can join.
    let mut open: HashMap<(i32, i32), usize> = HashMap::new();
    for run in runs {
        let columns = (run.1, run.3);
        match open.get(&columns) {
            Some(&index) if blocks[index].2 + 1 == run.0 => blocks[index].2 = run.0,
            _ => {
                open.insert(columns, blocks.len());
                blocks.push(run);
            }
        }
    }
    let name = |row: i32, col: i32| format!("{}{row}", column_label_one_based(col as usize));
    blocks
        .into_iter()
        .map(|(row, col, last_row, last_col)| {
            if (row, col) == (last_row, last_col) {
                name(row, col)
            } else {
                format!("{}:{}", name(row, col), name(last_row, last_col))
            }
        })
        .collect()
}

/// The ranges for a message; the finding's evidence holds the full list.
fn listed_ranges(ranges: &[String]) -> String {
    const SHOWN: usize = 6;
    if ranges.len() <= SHOWN {
        return ranges.join(", ");
    }
    format!(
        "{} and {} more",
        ranges[..SHOWN].join(", "),
        ranges.len() - SHOWN
    )
}

fn semantic_context(cells: &SheetCells, cell: &SemanticCell) -> [Option<String>; 3] {
    let (row, col) = (cell.row, cell.col);
    let nearest = |positions: Box<dyn Iterator<Item = (i32, i32)>>| {
        positions
            .filter_map(|position| cells.labels.get(&position))
            .next()
            .cloned()
    };
    [
        nearest(Box::new((1..=8).map(|offset| (row, col - offset)))),
        cell.header_row
            .and_then(|header_row| cells.labels.get(&(header_row, col)))
            .cloned(),
        nearest(Box::new((1..=4).map(|offset| (row, col + offset)))),
    ]
}

fn expected_context_semantic(context: &[Option<String>; 3]) -> Option<ExpectedNumberSemantic> {
    if context.iter().flatten().any(|label| {
        let label = label.trim().to_ascii_lowercase();
        label == "x"
            || label
                .split_whitespace()
                .any(|word| matches!(word, "ratio" | "multiple"))
            || (label.contains('/') && label.contains("ebitda"))
    }) {
        // Explicit dimensionless units outrank incidental monetary words.
        return None;
    }
    // A concise column unit (Days, Cost share, Growth %) describes the
    // numeric value more precisely than a scenario's prose row label.
    // Monetary keywords alone are weaker: a Revenue column must not turn
    // a row labeled Revenue share into currency.
    if let Some(header) = context[1]
        .as_deref()
        .filter(|label| label.split_whitespace().count() <= 4)
    {
        // Identifier columns are not amounts, even beside a label such as
        // "Income". Keep this narrow: "Account balance" is still monetary.
        if matches!(
            header.trim().to_ascii_lowercase().as_str(),
            "account"
                | "account id"
                | "account number"
                | "account code"
                | "account #"
                | "id"
                | "identifier"
        ) {
            return None;
        }
        if let Some(unit @ (ExpectedNumberSemantic::Percentage | ExpectedNumberSemantic::Count)) =
            expected_number_semantic(header)
        {
            return Some(unit);
        }
    }
    context
        .iter()
        .flatten()
        .find_map(|label| expected_number_semantic(label))
}

fn expected_number_semantic(context: &str) -> Option<ExpectedNumberSemantic> {
    let context = context.to_ascii_lowercase();
    // Substrings such as "rate" in "corporate" or "cost" in "costume"
    // are not evidence of a number's unit.
    let words = context
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    let contains_any = |terms: &[&str]| terms.iter().any(|term| words.contains(term));
    if contains_any(&["ratio"]) && !context.contains('%') {
        // A ratio may be displayed as a percentage, multiple, or decimal.
        // Its label alone cannot choose among those valid conventions.
        return None;
    }
    let allocation_share = contains_any(&["share"])
        && contains_any(&["cost", "revenue", "profit", "market", "allocation"])
        && !contains_any(&["per", "price"]);
    if context.contains('%')
        || contains_any(&[
            "margin",
            "rate",
            "percentage",
            "percent",
            "growth",
            "yield",
            "return",
        ])
        || allocation_share
    {
        Some(ExpectedNumberSemantic::Percentage)
    } else if contains_any(&[
        "revenue", "cogs", "cost", "profit", "price", "expense", "income", "ebitda", "cash",
    ]) {
        Some(ExpectedNumberSemantic::Currency)
    } else if contains_any(&[
        "units",
        "count",
        "quantity",
        "volume",
        "headcount",
        "customers",
        "items",
        "days",
        "hours",
        "minutes",
        "months",
        "years",
    ]) {
        Some(ExpectedNumberSemantic::Count)
    } else {
        None
    }
}

fn is_currency_format(format: &str) -> bool {
    let lowered = format.to_ascii_lowercase();
    format.contains('$')
        || format.contains('\u{20ac}')
        || format.contains('\u{00a3}')
        || format.contains('\u{00a5}')
        || ["usd", "eur", "gbp", "jpy"]
            .iter()
            .any(|currency| lowered.contains(currency))
}

fn is_numeric_constant(value_json: Option<&str>, display: &str) -> bool {
    match value_json.map(serde_json::from_str::<Value>) {
        Some(Ok(Value::Number(_))) => true,
        Some(Ok(Value::String(text))) => is_plain_number(&text),
        Some(_) => false,
        None => !display.is_empty() && is_plain_number(display),
    }
}

#[allow(clippy::too_many_arguments)]
fn push_finding(
    findings: &mut Vec<ModelCheckFinding>,
    sheet: &SheetScope,
    rule: &'static str,
    severity: &str,
    row: i32,
    col: i32,
    cell_ref: &str,
    message: String,
    suggested_fix: &str,
    evidence: Option<Value>,
) {
    let rule_ordinal = MODEL_CHECK_RULES
        .iter()
        .position(|candidate| *candidate == rule)
        .expect("known rule");
    findings.push(ModelCheckFinding {
        rule_id: rule.to_string(),
        severity: severity.to_string(),
        sheet_name: sheet.name.clone(),
        cell_ref: cell_ref.to_string(),
        anchor: format!("{}!{}", sheet.name, cell_ref),
        message,
        suggested_fix: suggested_fix.to_string(),
        evidence,
        sort_key: (sheet.index, row, col, rule_ordinal),
        sheet_id: sheet.id.clone(),
    });
}

/// Rules 1+2: cached error values (already diagnostics rows) and circular
/// references (#CIRC! displays plus a depth-capped walk over single-cell
/// dependency edges).
fn error_and_circular_findings(
    conn: &DuckConnection,
    model_id: &str,
    sheets: &[SheetScope],
    selected: &[&'static str],
    truncated: &mut HashSet<&'static str>,
    findings: &mut Vec<ModelCheckFinding>,
) -> DomainResult<()> {
    let by_id: HashMap<&str, &SheetScope> = sheets
        .iter()
        .map(|sheet| (sheet.id.as_str(), sheet))
        .collect();
    let want_errors = selected.contains(&"error_value");
    let want_circular = selected.contains(&"circular_reference");

    let mut circular_cells: HashSet<(String, String)> = HashSet::new();
    let mut stmt = conn.prepare(
        "SELECT sheet_id, cell_ref, message FROM diagnostics
         WHERE model_id = ?1 AND diagnostic_kind = 'formula_error'
         ORDER BY sheet_id, cell_ref",
    )?;
    let mut rows = stmt.query(duck_params![model_id])?;
    while let Some(row) = rows.next()? {
        let sheet_id: Option<String> = row.get(0)?;
        let cell_ref: Option<String> = row.get(1)?;
        let message: String = row.get(2)?;
        let (Some(sheet_id), Some(cell_ref)) = (sheet_id, cell_ref) else {
            continue;
        };
        let Some(sheet) = by_id.get(sheet_id.as_str()) else {
            continue;
        };
        let Some((col, cell_row)) = parse_cell_ref(&cell_ref) else {
            continue;
        };
        if message.contains("#CIRC!") {
            if want_circular && circular_cells.insert((sheet_id.clone(), cell_ref.clone())) {
                push_finding(
                    findings,
                    sheet,
                    "circular_reference",
                    "error",
                    cell_row as i32,
                    col as i32,
                    &cell_ref,
                    format!("{cell_ref} evaluates to #CIRC!: it participates in a circular reference and iterative calculation is not enabled"),
                    "Break the loop by restructuring the calculation; a circular chain evaluates to #CIRC! everywhere it touches.",
                    None,
                );
            }
        } else if want_errors {
            push_finding(
                findings,
                sheet,
                "error_value",
                "error",
                cell_row as i32,
                col as i32,
                &cell_ref,
                message,
                "Trace the cell's precedents (dependency_trace) and fix the source; guard with IFERROR only where a missing value is legitimate.",
                None,
            );
        }
    }

    if want_circular {
        let projection_incomplete = !dependencies_cover_every_formula(conn, model_id)?;

        // Depth-capped walk over single-cell edges finds loops the engine
        // has not yet surfaced (e.g. cached imported displays).
        let mut edges: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
        let mut edge_count = 0usize;
        let mut stmt = conn.prepare(
            "SELECT sheet_id, cell_ref, depends_on_sheet_id, depends_on_cell_ref
             FROM dependencies WHERE model_id = ?1 AND dependency_kind = 'cell'
             ORDER BY sheet_id, cell_ref",
        )?;
        let mut rows = stmt.query(duck_params![model_id])?;
        while let Some(row) = rows.next()? {
            edge_count += 1;
            if edge_count > CIRCULAR_WALK_EDGE_CAP {
                truncated.insert("circular_reference");
                break;
            }
            edges
                .entry((row.get(0)?, row.get(1)?))
                .or_default()
                .push((row.get(2)?, row.get(3)?));
        }
        if !truncated.contains("circular_reference") {
            let (members, depth_capped) = cycle_members(&edges);
            if depth_capped {
                // A capped walk may have unexplored graph behind it; the
                // rule must say so rather than read as clean.
                truncated.insert("circular_reference");
            }
            for node in members {
                if !circular_cells.insert(node.clone()) {
                    continue;
                }
                let (sheet_id, cell_ref) = &node;
                let Some(sheet) = by_id.get(sheet_id.as_str()) else {
                    continue;
                };
                let Some((col, cell_row)) = parse_cell_ref(cell_ref) else {
                    continue;
                };
                push_finding(
                    findings,
                    sheet,
                    "circular_reference",
                    "error",
                    cell_row as i32,
                    col as i32,
                    cell_ref,
                    format!("{cell_ref} participates in a circular reference chain"),
                    "Break the loop by restructuring the calculation; a circular chain evaluates to #CIRC! everywhere it touches.",
                    None,
                );
            }
        }
        // Reported last so a partial projection still surfaces the cycles it
        // can prove — those edges are real. What it must never do is let the
        // rule read as clean.
        if projection_incomplete {
            truncated.insert("circular_reference");
        }
    }
    Ok(())
}

/// A rule over the dependency graph can only see cells the derived projection
/// covers. A model imported but never opened, or one above the
/// eager-calculation ceiling, has no rows — and a clean result there is a
/// lie, not a pass. After a full projection every formula cell owns at least
/// one row (kind 'none' when it references nothing). Stale rows for other cells
/// must never mask a missing formula.
fn dependencies_cover_every_formula(conn: &DuckConnection, model_id: &str) -> DomainResult<bool> {
    Ok(conn.query_row(
        "SELECT NOT EXISTS (
             SELECT 1 FROM cells c
             WHERE c.model_id = ?1 AND c.formula IS NOT NULL AND TRIM(c.formula) <> ''
               AND NOT EXISTS (
                   SELECT 1 FROM dependencies d
                   WHERE d.model_id = c.model_id AND d.sheet_id = c.sheet_id
                     AND d.cell_ref = c.cell_ref AND d.dependency_kind <> 'assertion'
               )
         )",
        duck_params![model_id],
        |row| row.get(0),
    )?)
}

/// One reference from a formula to a cell that holds nothing.
struct EmptyReference {
    sheet_id: String,
    row: i32,
    col: i32,
    cell_ref: String,
    formula: String,
    target_sheet_id: String,
    target_sheet: String,
    target_ref: String,
    target_row: i32,
    target_col: i32,
    right_formula: Option<String>,
    below_formula: Option<String>,
}

/// Rule 7: a formula that names one empty cell, which Excel counts as 0. The
/// usual causes are an input that was never filled in and a reference that
/// points a row or a column too far. Ranges are left alone: a SUM over blank
/// rows is ordinary. So is a formula that tests for blanks itself.
fn empty_reference_findings(
    conn: &DuckConnection,
    model_id: &str,
    sheets: &[SheetScope],
    findings: &mut Vec<ModelCheckFinding>,
) -> DomainResult<()> {
    let mut stmt = conn.prepare(
        "SELECT d.sheet_id, c.row_index, c.column_index, c.cell_ref, c.formula,
                d.depends_on_sheet_id, s.name, d.depends_on_cell_ref,
                d.depends_on_first_row, d.depends_on_first_col, r.formula, b.formula
         FROM dependencies d
         JOIN cells c ON c.model_id = d.model_id AND c.sheet_id = d.sheet_id
          AND c.cell_ref = d.cell_ref
         JOIN sheets s ON s.model_id = d.model_id AND s.id = d.depends_on_sheet_id
         LEFT JOIN cells t ON t.model_id = d.model_id AND t.sheet_id = d.depends_on_sheet_id
          AND t.cell_ref = d.depends_on_cell_ref
         LEFT JOIN cells r ON r.model_id = c.model_id AND r.sheet_id = c.sheet_id
          AND r.row_index = c.row_index AND r.column_index = c.column_index + 1
         LEFT JOIN cells b ON b.model_id = c.model_id AND b.sheet_id = c.sheet_id
          AND b.row_index = c.row_index + 1 AND b.column_index = c.column_index
         WHERE d.model_id = ?1 AND d.dependency_kind = 'cell'
           AND COALESCE(t.display_value, '') = ''
           AND COALESCE(TRIM(t.formula), '') = ''
           AND COALESCE(CAST(t.value_json AS VARCHAR), 'null') IN ('null', '\"\"')
         ORDER BY c.sheet_id, c.row_index, c.column_index,
                  d.depends_on_first_row, d.depends_on_first_col",
    )?;
    let mut rows = stmt.query(duck_params![model_id])?;
    let mut references = Vec::new();
    while let Some(row) = rows.next()? {
        references.push(EmptyReference {
            sheet_id: row.get(0)?,
            row: row.get::<_, i64>(1)? as i32,
            col: row.get::<_, i64>(2)? as i32,
            cell_ref: row.get(3)?,
            formula: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
            target_sheet_id: row.get(5)?,
            target_sheet: row.get(6)?,
            target_ref: row.get(7)?,
            target_row: row.get::<_, i64>(8)? as i32,
            target_col: row.get::<_, i64>(9)? as i32,
            right_formula: row.get(10)?,
            below_formula: row.get(11)?,
        });
    }

    let by_id: HashMap<&str, &SheetScope> = sheets
        .iter()
        .map(|sheet| (sheet.id.as_str(), sheet))
        .collect();
    let empty: HashSet<(&str, i32, i32, i32, i32)> = references
        .iter()
        .map(|item| {
            (
                item.sheet_id.as_str(),
                item.row,
                item.col,
                item.target_row,
                item.target_col,
            )
        })
        .collect();
    // Copies of one formula share a finding: a template with blank inputs
    // says one thing, not one thing per row.
    let mut groups: Vec<Vec<&EmptyReference>> = Vec::new();
    let mut group_of: HashMap<(&str, String), usize> = HashMap::new();
    for item in &references {
        let Some(sheet) = by_id.get(item.sheet_id.as_str()) else {
            continue;
        };
        if tests_for_blanks(&item.formula) {
            continue;
        }
        let shape =
            |formula: &str, row, col| normalized_formula_shape(formula, &sheet.name, row, col);
        let own_shape = shape(&item.formula, item.row, item.col);
        // `=C4-B4` in the first period looks back at a column that has no
        // period yet, while the copies beside it all have one.
        let first_of_its_copies = |next: &Option<String>, down: i32, right: i32| {
            next.as_deref().is_some_and(|formula| {
                shape(formula, item.row + down, item.col + right) == own_shape
            }) && ![(down, right), (0, 0)].iter().any(|(down_by, right_by)| {
                // The copy uses an empty cell too: its own neighbor, or this
                // very one when the reference is absolute.
                empty.contains(&(
                    item.sheet_id.as_str(),
                    item.row + down,
                    item.col + right,
                    item.target_row + down_by,
                    item.target_col + right_by,
                ))
            })
        };
        let looks_back = item.target_sheet_id == item.sheet_id
            && ((item.target_col < item.col && first_of_its_copies(&item.right_formula, 0, 1))
                || (item.target_row < item.row && first_of_its_copies(&item.below_formula, 1, 0)));
        if looks_back {
            continue;
        }
        let index = *group_of
            .entry((item.sheet_id.as_str(), own_shape))
            .or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
        groups[index].push(item);
    }

    for group in groups {
        let first = group[0];
        let sheet = by_id[first.sheet_id.as_str()];
        let target = |item: &EmptyReference| {
            if item.target_sheet_id == item.sheet_id {
                item.target_ref.clone()
            } else {
                format!("{}!{}", item.target_sheet, item.target_ref)
            }
        };
        let mut positions: Vec<(i32, i32)> =
            group.iter().map(|item| (item.row, item.col)).collect();
        positions.sort_unstable();
        positions.dedup();
        let mut targets: Vec<String> = Vec::new();
        for item in &group {
            let name = target(item);
            if !targets.contains(&name) {
                targets.push(name);
            }
        }
        let ranges = cell_ranges(positions.iter().copied());
        push_finding(
            findings,
            sheet,
            "reference_to_empty_cell",
            "warning",
            first.row,
            first.col,
            &first.cell_ref,
            if positions.len() == 1 {
                format!(
                    "{} uses {}, which {} empty and counts as 0 ({})",
                    first.cell_ref,
                    listed_ranges(&targets),
                    if targets.len() == 1 { "is" } else { "are" },
                    first.formula
                )
            } else {
                format!(
                    "{} copies of one formula use empty cells, which count as 0: {} \
                     ({} uses {})",
                    positions.len(),
                    listed_ranges(&ranges),
                    first.cell_ref,
                    target(first)
                )
            },
            "Fill in the empty cell, or point the formula at the cell it was meant to use. If a blank is expected there, say so beside it.",
            Some(json!({
                "formula": first.formula,
                "emptyCells": targets,
                "cells": ranges,
                "cellCount": positions.len(),
            })),
        );
    }
    Ok(())
}

/// `=IF(A2="","",B2*C2)` and its like expect the blank.
fn tests_for_blanks(formula: &str) -> bool {
    formula.contains("\"\"") || formula.to_ascii_uppercase().contains("ISBLANK(")
}

/// Nodes that sit on a dependency cycle, found by a depth-capped DFS.
/// The second return is true when the cap fired anywhere: nodes may then
/// have been marked done with unexplored graph behind them, so the caller
/// must report the rule truncated instead of clean.
fn cycle_members(
    edges: &HashMap<(String, String), Vec<(String, String)>>,
) -> (Vec<(String, String)>, bool) {
    let mut members: HashSet<(String, String)> = HashSet::new();
    let mut done: HashSet<(String, String)> = HashSet::new();
    let mut depth_capped = false;
    let mut roots: Vec<&(String, String)> = edges.keys().collect();
    roots.sort();
    for root in roots {
        if done.contains(root) {
            continue;
        }
        // Iterative DFS with an explicit path so cycle membership can be
        // read off the stack when a back edge appears.
        let mut path: Vec<((String, String), usize)> = vec![(root.clone(), 0)];
        let mut on_path: HashSet<(String, String)> = [root.clone()].into();
        while let Some((node, next_edge)) = path.last().cloned() {
            let successors = edges.get(&node).map(Vec::as_slice).unwrap_or(&[]);
            let over_depth = path.len() > CIRCULAR_WALK_DEPTH_CAP;
            if over_depth {
                depth_capped = true;
            }
            if next_edge >= successors.len() || over_depth {
                path.pop();
                on_path.remove(&node);
                done.insert(node);
                continue;
            }
            path.last_mut().expect("non-empty").1 += 1;
            let successor = successors[next_edge].clone();
            if on_path.contains(&successor) {
                // Everything from the successor to the top of the path is
                // on the cycle.
                let start = path
                    .iter()
                    .position(|(candidate, _)| candidate == &successor)
                    .expect("on_path member is on the path");
                members.extend(path[start..].iter().map(|(node, _)| node.clone()));
                continue;
            }
            if done.contains(&successor) {
                continue;
            }
            on_path.insert(successor.clone());
            path.push((successor, 0));
        }
    }
    let mut members: Vec<(String, String)> = members.into_iter().collect();
    members.sort();
    (members, depth_capped)
}

/// Rule 3: a numeric constant whose immediate horizontal (or vertical)
/// neighbours are both formulas — the classic overwritten band cell.
fn hardcoded_constant_findings(
    sheet: &SheetScope,
    cells: &SheetCells,
    findings: &mut Vec<ModelCheckFinding>,
) {
    for (row, col, cell_ref, display) in &cells.constants {
        let formula_at =
            |row: i32, col: i32| cells.kinds.get(&(row, col)) == Some(&CellKind::Formula);
        let (in_row_band, in_col_band) = (
            formula_at(*row, col - 1) && formula_at(*row, col + 1),
            formula_at(row - 1, *col) && formula_at(row + 1, *col),
        );
        if !in_row_band && !in_col_band {
            continue;
        }
        let (before, after) = if in_row_band {
            (
                format!("{}{row}", column_label_one_based(*col as usize - 1)),
                format!("{}{row}", column_label_one_based(*col as usize + 1)),
            )
        } else {
            (
                format!("{}{}", column_label_one_based(*col as usize), row - 1),
                format!("{}{}", column_label_one_based(*col as usize), row + 1),
            )
        };
        push_finding(
            findings,
            sheet,
            "hardcoded_constant_in_formula_band",
            "warning",
            *row,
            *col,
            cell_ref,
            format!(
                "{cell_ref} is a hardcoded constant ({display}) inside a formula band \
                 ({before} and {after} are formulas)"
            ),
            "Restore the band's formula, or move the override to a labeled assumption cell the formula references.",
            Some(json!({ "value": display, "neighbors": [before, after] })),
        );
    }
}

/// Rule 4: within a contiguous run of >= 5 formulas (per row and per
/// column), members whose R1C1-normalized shape deviates from the
/// majority. Shipped at severity warning: a false positive here annoys
/// more than a missed finding costs.
fn inconsistent_band_findings(
    sheet: &SheetScope,
    cells: &SheetCells,
    findings: &mut Vec<ModelCheckFinding>,
) {
    let mut flagged: HashSet<(i32, i32)> = HashSet::new();
    let by_position: HashMap<(i32, i32), (&str, &str)> = cells
        .formulas
        .iter()
        .map(|(row, col, cell_ref, formula)| ((*row, *col), (cell_ref.as_str(), formula.as_str())))
        .collect();

    // Horizontal runs then vertical runs; a cell is flagged once.
    // Line coordinate (row or column) -> [(along-axis coordinate, grid position)].
    type BandRuns = HashMap<i32, Vec<(i32, (i32, i32))>>;
    for horizontal in [true, false] {
        let mut runs: BandRuns = HashMap::new();
        for (row, col, ..) in &cells.formulas {
            let (line, along) = if horizontal {
                (*row, *col)
            } else {
                (*col, *row)
            };
            runs.entry(line).or_default().push((along, (*row, *col)));
        }
        let mut lines: Vec<i32> = runs.keys().copied().collect();
        lines.sort_unstable();
        for line in lines {
            let mut members = runs.remove(&line).expect("keyed above");
            members.sort_unstable();
            let mut start = 0usize;
            for end in 1..=members.len() {
                let contiguous = end < members.len() && members[end].0 == members[end - 1].0 + 1;
                if contiguous {
                    continue;
                }
                let band = &members[start..end];
                start = end;
                if band.len() < BAND_MINIMUM_MEMBERS {
                    continue;
                }
                flag_band_minority(
                    sheet,
                    &by_position,
                    band,
                    horizontal,
                    &mut flagged,
                    findings,
                );
            }
        }
    }
}

fn flag_band_minority(
    sheet: &SheetScope,
    by_position: &HashMap<(i32, i32), (&str, &str)>,
    band: &[(i32, (i32, i32))],
    horizontal: bool,
    flagged: &mut HashSet<(i32, i32)>,
    findings: &mut Vec<ModelCheckFinding>,
) {
    let shapes: Vec<String> = band
        .iter()
        .map(|(_, position)| {
            let (_, formula) = by_position[position];
            normalized_formula_shape(formula, &sheet.name, position.0, position.1)
        })
        .collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for shape in &shapes {
        *counts.entry(shape.as_str()).or_default() += 1;
    }
    let Some((majority_shape, majority_count)) = counts
        .iter()
        .max_by_key(|(shape, count)| (**count, std::cmp::Reverse(**shape)))
        .map(|(shape, count)| ((*shape).to_string(), *count))
    else {
        return;
    };
    // Only flag when the band has a clear dominant shape; a 50/50 split is
    // two conventions, not one mistake.
    if majority_count * 2 <= band.len() {
        return;
    }
    let band_start = by_position[&band[0].1].0;
    let band_end = by_position[&band[band.len() - 1].1].0;
    for ((_, position), shape) in band.iter().zip(&shapes) {
        if shape == &majority_shape {
            continue;
        }
        let (cell_ref, formula) = by_position[position];
        if is_total_along(formula, *position, horizontal) || !flagged.insert(*position) {
            continue;
        }
        push_finding(
            findings,
            sheet,
            "inconsistent_formula_in_band",
            "warning",
            position.0,
            position.1,
            cell_ref,
            format!(
                "{cell_ref} breaks the formula pattern of {band_start}:{band_end} \
                 ({majority_count} of {} cells share one shape; this one is {formula})",
                band.len()
            ),
            "Review this difference before editing: a first-period initialization, subtotal, or boundary formula may intentionally differ. If unintended, restore the band's formula; otherwise explain the exception. This pattern warning alone does not prove a calculation error.",
            Some(json!({
                "band": format!("{band_start}:{band_end}"),
                "majorityCount": majority_count,
                "bandSize": band.len(),
                "formula": formula,
                "atBandBoundary": position == &band[0].1 || position == &band[band.len() - 1].1,
            })),
        );
    }
}

/// A total at the end of a column of formulas, or a subtotal inside it, is
/// meant to differ from its neighbours: `=SUM(D2:D9)` in D10, or `=D5+D9`.
/// Only a plain total counts, and only over the line it stands in, so a SUM
/// that misses a row is still compared with the SUMs beside it.
fn is_total_along(formula: &str, (row, col): (i32, i32), horizontal: bool) -> bool {
    let compact: String = formula
        .trim_start_matches('=')
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '$')
        .collect::<String>()
        .to_ascii_uppercase();
    let in_line = |reference: &str| {
        parse_cell_ref(reference).is_some_and(|(ref_col, ref_row)| {
            let (ref_row, ref_col) = (ref_row as i32, ref_col as i32);
            if horizontal {
                ref_row == row && ref_col != col
            } else {
                ref_col == col && ref_row != row
            }
        })
    };
    if let Some((function, arguments)) = compact
        .strip_suffix(')')
        .and_then(|call| call.split_once('('))
    {
        let mut arguments = arguments.split(',');
        match function {
            "SUM" | "AVERAGE" | "MIN" | "MAX" | "COUNT" => {}
            // The first argument says which total: 9 or 109 is a sum.
            "SUBTOTAL" => {
                if !arguments
                    .next()
                    .is_some_and(|code| code.bytes().all(|b| b.is_ascii_digit()))
                {
                    return false;
                }
            }
            _ => return false,
        }
        let mut ranges = 0;
        return arguments.all(|argument| match argument.split_once(':') {
            Some((from, to)) => {
                ranges += 1;
                from != to && in_line(from) && in_line(to)
            }
            None => in_line(argument),
        }) && (ranges > 0 || compact.contains(','));
    }
    let terms: Vec<&str> = compact.split('+').collect();
    terms.len() > 1 && terms.into_iter().all(in_line)
}

/// Rule 5: bare numeric literals embedded in formula text (=B12*1.15). A
/// constant copied along a row is one finding for the formula and its copies.
fn plug_findings(sheet: &SheetScope, cells: &SheetCells, findings: &mut Vec<ModelCheckFinding>) {
    let mut groups: Vec<PlugGroup> = Vec::new();
    let mut group_of: HashMap<String, usize> = HashMap::new();
    for (index, (row, col, _, formula)) in cells.formulas.iter().enumerate() {
        let literals = plug_literals(formula);
        if literals.is_empty() {
            continue;
        }
        let group = *group_of
            .entry(normalized_formula_shape(formula, &sheet.name, *row, *col))
            .or_insert_with(|| {
                groups.push(PlugGroup {
                    literals,
                    members: Vec::new(),
                });
                groups.len() - 1
            });
        groups[group].members.push(index);
    }
    for PlugGroup { literals, members } in groups {
        let (row, col, cell_ref, formula) = &cells.formulas[members[0]];
        let ranges = cell_ranges(
            members
                .iter()
                .map(|index| (cells.formulas[*index].0, cells.formulas[*index].1)),
        );
        let copies = if members.len() == 1 {
            String::new()
        } else {
            format!(
                "; {} cells share this formula: {}",
                members.len(),
                listed_ranges(&ranges)
            )
        };
        let listed = literals.join(", ");
        push_finding(
            findings,
            sheet,
            "plug_constant_in_formula",
            "warning",
            *row,
            *col,
            cell_ref,
            format!("{cell_ref} embeds the constant{} {listed} in its formula ({formula}){copies}",
                if literals.len() == 1 { "" } else { "s" }),
            "Move the constant to a labeled assumption cell and reference it; register it with add_assumption so the assumption book lists it.",
            Some(json!({
                "literals": literals,
                "formula": formula,
                "cells": ranges,
                "cellCount": members.len(),
            })),
        );
    }
}

struct PlugGroup {
    literals: Vec<String>,
    /// Positions in `SheetCells::formulas`, in reading order.
    members: Vec<usize>,
}

/// Numeric literals in a formula that look like plugs: skips string
/// literals, quoted sheet names, cell references (B12, $B$12), exponents
/// (^2), and the conventional constants 0, 1, 12, 60, 100, 360, 365 and 1000.
///
/// A plug is a number doing ARITHMETIC on a computed value (`=B12*1.15`).
/// A number in an argument position is structure, not a plug — `ROUND(B2,2)`,
/// `VLOOKUP(...,3,FALSE)`, `INDEX(...,3)` and `EDATE(A1,3)` all say *which*
/// column or *how many* digits, and flagging them made the audit's loudest
/// rule mostly false positives. So a literal counts only when an arithmetic
/// operator immediately precedes it — never after `,` or `(`.
fn plug_literals(formula: &str) -> Vec<String> {
    const ALLOWED: [f64; 8] = [0.0, 1.0, 12.0, 60.0, 100.0, 360.0, 365.0, 1000.0];
    // Operators after which a number is operating on something rather than
    // naming an argument. `^` is excluded: an exponent is structural and is
    // already handled by `exponent_context`.
    const ARITHMETIC: &[u8; 5] = b"*/+-=";
    let bytes = formula.as_bytes();
    let mut literals = Vec::new();
    let mut index = 0usize;
    // Last non-whitespace byte seen, collapsed to a sentinel for multi-byte
    // tokens: `A` for an identifier/reference, `0` for a number.
    let mut last_significant: Option<u8> = None;
    // True between a '^' and its exponent operand: survives '(', unary
    // sign, and whitespace so ^2, ^(2) and ^-2 all read as structural
    // exponents, and clears once the operand (or anything else) is seen.
    let mut exponent_context = false;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b'"' => {
                // Excel string literal; "" escapes a quote.
                index += 1;
                while index < bytes.len() {
                    if bytes[index] == b'"' {
                        if bytes.get(index + 1) == Some(&b'"') {
                            index += 2;
                            continue;
                        }
                        index += 1;
                        break;
                    }
                    index += 1;
                }
                exponent_context = false;
                last_significant = Some(b'"');
            }
            b'\'' => {
                // Quoted sheet name ('FY 2026'!A1).
                index += 1;
                while index < bytes.len() && bytes[index] != b'\'' {
                    index += 1;
                }
                index += 1;
                exponent_context = false;
                last_significant = Some(b'A');
            }
            _ if byte.is_ascii_alphabetic() || byte == b'_' => {
                // Identifier / function name / A1 column: consume the whole
                // alphanumeric run so B12's digits never read as a literal.
                while index < bytes.len()
                    && (bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'_' | b'.'))
                {
                    index += 1;
                }
                exponent_context = false;
                last_significant = Some(b'A');
            }
            b'$' => {
                // Absolute reference marker: swallow the row/column digits.
                index += 1;
                while index < bytes.len() && bytes[index].is_ascii_alphanumeric() {
                    index += 1;
                }
                exponent_context = false;
                last_significant = Some(b'A');
            }
            _ if byte.is_ascii_digit() || byte == b'.' => {
                let start = index;
                while index < bytes.len() && (bytes[index].is_ascii_digit() || bytes[index] == b'.')
                {
                    index += 1;
                }
                // Scientific notation tail.
                if index < bytes.len() && matches!(bytes[index], b'e' | b'E') {
                    let mut lookahead = index + 1;
                    if lookahead < bytes.len() && matches!(bytes[lookahead], b'+' | b'-') {
                        lookahead += 1;
                    }
                    if lookahead < bytes.len() && bytes[lookahead].is_ascii_digit() {
                        index = lookahead;
                        while index < bytes.len() && bytes[index].is_ascii_digit() {
                            index += 1;
                        }
                    }
                }
                let literal = &formula[start..index];
                let is_exponent = exponent_context;
                exponent_context = false;
                let operating = last_significant.is_some_and(|b| ARITHMETIC.contains(&b));
                last_significant = Some(b'0');
                let allowed = literal
                    .parse::<f64>()
                    .map(|value| ALLOWED.contains(&value))
                    .unwrap_or(true);
                if operating && !is_exponent && !allowed {
                    literals.push(literal.to_string());
                }
            }
            _ => {
                if !byte.is_ascii_whitespace() {
                    if byte == b'^' {
                        exponent_context = true;
                    } else if !matches!(byte, b'(' | b'+' | b'-') {
                        exponent_context = false;
                    }
                    last_significant = Some(byte);
                }
                index += 1;
            }
        }
    }
    literals
}

/// Persist findings as check_* diagnostics rows through the reconcile-class
/// write path: the event carries no operations and no inverse, never enters
/// undo, and a snapshot restore replays it — so stale audit rows cannot be
/// resurrected. Stale rows for fully-scanned (rule, sheet) units are
/// removed; truncated units keep their previous rows untouched.
fn persist_findings(
    conn: &DuckConnection,
    model_id: &str,
    sheets: &[SheetScope],
    findings: &[ModelCheckFinding],
    scanned_units: &HashSet<(&'static str, String)>,
) -> DomainResult<()> {
    let mut diagnostics = Vec::with_capacity(findings.len());
    let mut new_ids = HashSet::with_capacity(findings.len());
    for finding in findings {
        let kind = kind_for_rule(&finding.rule_id);
        let id = format!(
            "diag_{model_id}_{kind}_{}_{}",
            finding.sheet_id, finding.cell_ref
        );
        new_ids.insert(id.clone());
        diagnostics.push(SpreadsheetPostDiagnostic {
            sheet_id: finding.sheet_id.clone(),
            cell_ref: finding.cell_ref.clone(),
            message: finding.message.clone(),
            id: Some(id),
            kind: Some(kind.to_string()),
            severity: Some(finding.severity.clone()),
        });
    }

    let in_scope: HashSet<&str> = sheets.iter().map(|sheet| sheet.id.as_str()).collect();
    let mut removed = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT id, diagnostic_kind, COALESCE(sheet_id, ''), severity, COALESCE(cell_ref, ''), message
         FROM diagnostics
         WHERE model_id = ?1 AND diagnostic_kind LIKE 'check_%' ORDER BY id",
    )?;
    let mut existing: HashMap<String, (String, String, String, String)> = HashMap::new();
    let mut rows = stmt.query(duck_params![model_id])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let kind: String = row.get(1)?;
        let sheet_id: String = row.get(2)?;
        existing.insert(
            id.clone(),
            (kind.clone(), row.get(3)?, row.get(4)?, row.get(5)?),
        );
        if new_ids.contains(&id) || !in_scope.contains(sheet_id.as_str()) {
            continue;
        }
        let Some(rule) = MODEL_CHECK_RULES
            .iter()
            .find(|rule| kind_for_rule(rule) == kind)
        else {
            continue;
        };
        if scanned_units.contains(&(*rule, sheet_id)) {
            removed.push(id);
        }
    }

    // Re-runs (and later pages of the same run) recompute identical rows;
    // appending a ledger event per page would grow the ledger without
    // changing state. Skip the write when it would change nothing.
    let unchanged = removed.is_empty()
        && diagnostics.iter().all(|diagnostic| {
            let Some(id) = diagnostic.id.as_deref() else {
                return false;
            };
            existing
                .get(id)
                .is_some_and(|(kind, severity, cell_ref, message)| {
                    Some(kind.as_str()) == diagnostic.kind.as_deref()
                        && Some(severity.as_str()) == diagnostic.severity.as_deref()
                        && cell_ref == &diagnostic.cell_ref
                        && message == &diagnostic.message
                })
        });
    if unchanged || (diagnostics.is_empty() && removed.is_empty()) {
        return Ok(());
    }
    let payload = SpreadsheetReconcileEventPayload {
        post: SpreadsheetBatchPostState {
            diagnostics,
            removed_diagnostics: removed,
            ..Default::default()
        },
        // Diagnostics only: no cell changes.
        value_changed_sheets: Some(Vec::new()),
    };
    // Ordering invariant as everywhere on the write path: ledger event
    // first, projection second — replay self-heals a crash between them.
    let now = chrono::Utc::now().to_rfc3339();
    let sequence = append_reconcile_event(model_id, &payload)?;
    apply_post_state_in_tx(conn, model_id, &payload.post, &now, sequence)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn explicit_multiples_do_not_inherit_currency_from_metric_names() {
        for label in [
            "Entry EV / adjusted EBITDA",
            "Senior debt / LTM adjusted EBITDA",
            "Exit adjusted EBITDA multiple",
        ] {
            assert!(super::expected_context_semantic(&[Some(label.into()), None, None]).is_none());
        }
        assert!(matches!(
            super::expected_context_semantic(&[Some("Revenue".into()), None, None]),
            Some(super::ExpectedNumberSemantic::Currency)
        ));
    }
    use super::*;
    use crate::spreadsheet::apply_operations;
    use crate::spreadsheet::ops::{SpreadsheetCellEdit, SpreadsheetModelOperation};
    use crate::storage::db::init_with_connection;
    use crate::storage::spreadsheet_model::{
        create_model, query_model, restore_model_from_events, SpreadsheetModelCreateInput,
        SpreadsheetModelSheetInput,
    };
    use rusqlite::Connection;
    use std::collections::BTreeMap;
    use tempfile::tempdir;

    #[test]
    fn semantic_formats_do_not_treat_account_identifiers_as_income() {
        let context = |header: &str| {
            [
                Some("Padel Income".to_string()),
                Some(header.to_string()),
                None,
            ]
        };
        assert!(expected_context_semantic(&context("ACCOUNT")).is_none());
        assert!(expected_context_semantic(&context("Account ID")).is_none());
        assert!(matches!(
            expected_context_semantic(&context("Amount")),
            Some(ExpectedNumberSemantic::Currency)
        ));
        assert!(matches!(
            expected_context_semantic(&context("Account balance")),
            Some(ExpectedNumberSemantic::Currency)
        ));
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

    /// One instance of each of the five defects:
    /// B1 error value, A5 circular, C10 hardcoded constant inside a formula
    /// band, D12 inconsistent band member, H2 plug constant.
    fn defect_fixture(dir: &std::path::Path) -> String {
        let model_id = create_model(
            dir,
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Model check fixture".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Model".to_string(),
                    rows: vec![vec!["seed".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id;
        apply_operations(
            &model_id,
            "user",
            vec![set_cells(
                "Model",
                &[
                    ("B2", Some(json!(2)), None),
                    ("C2", Some(json!(3)), None),
                    ("E2", Some(json!(5)), None),
                    ("F2", Some(json!(6)), None),
                    ("B8", Some(json!(1)), None),
                    ("B9", Some(json!(1)), None),
                    ("D8", Some(json!(1)), None),
                    ("D9", Some(json!(1)), None),
                    ("B1", None, Some("=1/0")),
                    ("A5", None, Some("=A5")),
                    ("B10", None, Some("=B9+B8")),
                    ("C10", Some(json!(5)), None),
                    ("D10", None, Some("=D9+D8")),
                    ("B12", None, Some("=B2+1")),
                    ("C12", None, Some("=C2+1")),
                    ("D12", None, Some("=$B$2+1")),
                    ("E12", None, Some("=E2+1")),
                    ("F12", None, Some("=F2+1")),
                    ("H2", None, Some("=B2*1.15")),
                ],
            )],
        )
        .unwrap();
        model_id
    }

    #[test]
    fn cancelled_check_does_not_persist_partial_findings() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = defect_fixture(dir.path());
        let token = crate::spreadsheet::operation::SpreadsheetCancellationToken::default();
        token.cancel();
        let context = SpreadsheetOperationContext::new(
            token,
            crate::spreadsheet::operation::SpreadsheetOperationLimits::default(),
        );
        let error = run_model_check_with_context(&model_id, ModelCheckOptions::default(), &context)
            .unwrap_err()
            .to_string();
        assert!(error.contains("spreadsheet_operation_cancelled"));
        assert!(check_rows(&model_id).is_empty());
    }

    /// (id, kind, severity, sheet_id, cell_ref, message) of the check rows.
    fn check_rows(model_id: &str) -> Vec<Vec<Value>> {
        query_model(
            model_id,
            "SELECT id, diagnostic_kind, severity, sheet_id, cell_ref, message
             FROM diagnostics WHERE diagnostic_kind LIKE 'check_%' ORDER BY id",
            100,
        )
        .unwrap()
        .rows
    }

    #[test]
    fn a_stale_dependency_cannot_cover_a_missing_formula() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = defect_fixture(dir.path());
        let record = get_model_record(&model_id).unwrap();
        let conn = open_duckdb(&record.duckdb_path).unwrap();
        let conn = conn.lock();
        assert!(dependencies_cover_every_formula(&conn, &model_id).unwrap());
        let changed = conn
            .execute(
                "UPDATE dependencies SET cell_ref = 'XFD1048576'
            WHERE dependency_kind <> 'assertion' AND cell_ref =
            (SELECT MIN(cell_ref) FROM dependencies WHERE dependency_kind <> 'assertion')",
                [],
            )
            .unwrap();
        assert!(changed > 0);
        assert!(!dependencies_cover_every_formula(&conn, &model_id).unwrap());
    }

    #[test]
    fn an_unprojected_model_reports_circularity_truncated_not_clean() {
        // A model imported but never opened, or one above the eager-calculation
        // ceiling, has no dependency rows. Reporting "no circular references"
        // from a graph that was never built is the failure mode this guards:
        // a false clean is worse than an error.
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = defect_fixture(dir.path());

        let report = run_model_check(&model_id, ModelCheckOptions::default()).unwrap();
        assert!(
            !report
                .truncated_rule_ids
                .iter()
                .any(|id| id == "circular_reference"),
            "a fully projected model audits its dependency graph: {report:?}"
        );

        let record = crate::storage::spreadsheet_model::get_model_record(&model_id).unwrap();
        let conn = crate::storage::spreadsheet_model::open_duckdb(&record.duckdb_path).unwrap();
        conn.lock()
            .execute(
                "DELETE FROM dependencies WHERE dependency_kind <> 'assertion'",
                [],
            )
            .unwrap();

        let report = run_model_check(&model_id, ModelCheckOptions::default()).unwrap();
        assert!(
            report
                .truncated_rule_ids
                .iter()
                .any(|id| id == "circular_reference"),
            "an empty projection must read as unaudited: {report:?}"
        );
        assert!(!report.complete);
    }

    #[test]
    fn finds_exactly_one_instance_of_each_defect_with_correct_anchors() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = defect_fixture(dir.path());

        let report = run_model_check(&model_id, ModelCheckOptions::default()).unwrap();
        assert!(report.complete, "nothing was truncated: {report:?}");
        assert!(report.cursor.is_none());
        assert!(report.truncated_rule_ids.is_empty());
        assert_eq!(report.finding_count, 5);
        let got: Vec<(&str, &str)> = report
            .findings
            .iter()
            .map(|finding| (finding.rule_id.as_str(), finding.anchor.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("error_value", "Model!B1"),
                ("plug_constant_in_formula", "Model!H2"),
                ("circular_reference", "Model!A5"),
                ("hardcoded_constant_in_formula_band", "Model!C10"),
                ("inconsistent_formula_in_band", "Model!D12"),
            ],
            "one finding per defect, ordered by (sheet, row, col, rule)"
        );
        for finding in &report.findings {
            assert!(!finding.suggested_fix.is_empty());
            assert!(!finding.message.is_empty());
        }
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn pagination_is_total_and_order_preserving() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = defect_fixture(dir.path());

        let unpaged = run_model_check(&model_id, ModelCheckOptions::default()).unwrap();
        let page1 = run_model_check(
            &model_id,
            ModelCheckOptions {
                max_findings: 2,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(page1.findings.len(), 2);
        assert!(!page1.complete);
        assert_eq!(
            page1.finding_count, 5,
            "findingCount is the TOTAL even on a short page"
        );
        let cursor = page1
            .cursor
            .clone()
            .expect("complete:false pairs with a cursor");
        let page2 = run_model_check(
            &model_id,
            ModelCheckOptions {
                cursor: Some(cursor),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(page2.findings.len(), 3);
        assert!(page2.complete);
        assert!(page2.cursor.is_none());

        // The cursor is ledger-bound: presenting it against a MOVED ledger
        // fails with a typed stale error naming both sequences instead of
        // silently skipping or repeating findings (C3).
        let bound_cursor = page1.cursor.clone().unwrap();
        assert!(
            bound_cursor.contains('@'),
            "cursor carries its ledger binding: {bound_cursor}"
        );
        let (seq, positional) = bound_cursor.split_once('@').unwrap();
        let moved_cursor = format!("{}@{positional}", seq.parse::<i64>().unwrap() + 7);
        let stale = run_model_check(
            &model_id,
            ModelCheckOptions {
                cursor: Some(moved_cursor),
                ..Default::default()
            },
        )
        .expect_err("a moved ledger must refuse the cursor");
        let stale_text = stale.to_string();
        assert!(stale_text.contains("cursor_stale"), "{stale_text}");
        assert!(stale_text.contains("current ledgerSeq"), "{stale_text}");
        // Legacy unbound cursors (pre-binding sessions) still resume.
        let legacy = run_model_check(
            &model_id,
            ModelCheckOptions {
                cursor: Some(positional.to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(legacy.findings.len(), 3);
        // The report names the identity its cursor binds to.
        assert_eq!(page1.ledger_seq, seq.parse::<i64>().unwrap());

        let union: Vec<String> = page1
            .findings
            .iter()
            .chain(page2.findings.iter())
            .map(|finding| format!("{}@{}", finding.rule_id, finding.anchor))
            .collect();
        let full: Vec<String> = unpaged
            .findings
            .iter()
            .map(|finding| format!("{}@{}", finding.rule_id, finding.anchor))
            .collect();
        assert_eq!(
            union, full,
            "union of pages equals the unpaged run, in order"
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn runs_are_idempotent_remove_resolved_findings_and_replay_without_an_engine() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = defect_fixture(dir.path());

        run_model_check(&model_id, ModelCheckOptions::default()).unwrap();
        let first = check_rows(&model_id);
        assert_eq!(first.len(), 5);
        run_model_check(&model_id, ModelCheckOptions::default()).unwrap();
        assert_eq!(
            check_rows(&model_id),
            first,
            "a repeat run must produce identical rows (deterministic ids)"
        );

        // Fix the plug; the next run removes exactly that row.
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Model", &[("H2", None, Some("=B2*1"))])],
        )
        .unwrap();
        let report = run_model_check(&model_id, ModelCheckOptions::default()).unwrap();
        assert_eq!(report.finding_count, 4);
        let after_fix = check_rows(&model_id);
        assert_eq!(after_fix.len(), 4);
        assert!(
            !after_fix
                .iter()
                .any(|row| row[1].as_str() == Some("check_plug")),
            "the resolved plug row must be removed: {after_fix:?}"
        );

        // The findings ride reconcile-class events: a full ledger replay
        // (no engine) reproduces the final audit rows exactly.
        crate::spreadsheet::evict_session(&model_id);
        restore_model_from_events(&model_id, None).unwrap();
        assert_eq!(check_rows(&model_id), after_fix);
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn scan_budget_truncation_is_loud_never_silent() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = defect_fixture(dir.path());

        let report = run_model_check(
            &model_id,
            ModelCheckOptions {
                sheet_scan_budget: 1,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!report.complete, "a truncated rule forces complete:false");
        assert_eq!(
            report.truncated_rule_ids,
            vec![
                "hardcoded_constant_in_formula_band",
                "inconsistent_formula_in_band",
                "plug_constant_in_formula",
                "semantic_number_format",
            ],
            "every budget-blown rule is named"
        );
        // The cheap projection-read rules still ran.
        assert_eq!(report.finding_count, 2);
        let cursor = report
            .cursor
            .clone()
            .expect("complete:false pairs with a cursor");
        // The sentinel cursor is a fixed point: paging returns nothing new
        // and the same truncation truth, so a paging loop terminates.
        let next = run_model_check(
            &model_id,
            ModelCheckOptions {
                sheet_scan_budget: 1,
                cursor: Some(cursor.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!next.complete);
        assert_eq!(next.cursor, Some(cursor));
        assert!(next.findings.is_empty());

        // Truncated units keep their previously recorded rows: the earlier
        // full-budget history does not exist here, but the two cheap rules'
        // rows were written and survive.
        assert_eq!(check_rows(&model_id).len(), 2);
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn invalid_inputs_teach_instead_of_guessing() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = defect_fixture(dir.path());

        let error = run_model_check(
            &model_id,
            ModelCheckOptions {
                rules: Some(vec!["broken_links".to_string()]),
                ..Default::default()
            },
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("broken_links") && error.contains("plug_constant_in_formula"));

        let error = run_model_check(
            &model_id,
            ModelCheckOptions {
                sheet: Some("Nope".to_string()),
                ..Default::default()
            },
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("Nope"));

        let error = run_model_check(
            &model_id,
            ModelCheckOptions {
                cursor: Some("garbage".to_string()),
                ..Default::default()
            },
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("cursor"));
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn semantic_format_rule_warns_only_on_clear_label_mismatches() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Semantic formats".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "P&L".to_string(),
                    rows: vec![
                        vec!["Revenue".to_string(), "1905".to_string()],
                        vec!["Gross margin".to_string(), "0.5667".to_string()],
                        vec!["Units sold".to_string(), "1270".to_string()],
                        vec!["Unlabeled".to_string(), "42".to_string()],
                        // A "rate" over 1 is a price, not a fraction.
                        vec!["Hourly rate".to_string(), "150".to_string()],
                    ],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::from([
                        ("B3".to_string(), "$#,##0.00".to_string()),
                        ("B4".to_string(), "General".to_string()),
                    ]),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id;

        let report = run_model_check(
            &model_id,
            ModelCheckOptions {
                rules: Some(vec!["semantic_number_format".to_string()]),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(report.checked_rules, ["semantic_number_format"]);
        let anchors = report
            .findings
            .iter()
            .map(|finding| finding.anchor.as_str())
            .collect::<Vec<_>>();
        assert_eq!(anchors, ["P&L!B1", "P&L!B2", "P&L!B3"]);
        assert!(report
            .findings
            .iter()
            .all(|finding| finding.severity == "warning"));
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn semantic_format_rule_reads_a_column_header_past_row_40() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let mut rows = vec![vec!["Revenue".to_string()]];
        rows.extend((0..60).map(|_| vec!["100".to_string()]));
        let model_id = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Tall column".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Data".to_string(),
                    rows,
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id;

        let report = run_model_check(
            &model_id,
            ModelCheckOptions {
                rules: Some(vec!["semantic_number_format".to_string()]),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(report.finding_count, 1, "one format, one finding");
        assert_eq!(report.findings[0].anchor, "Data!A2");
        let evidence = report.findings[0].evidence.as_ref().unwrap();
        assert_eq!(
            evidence["cells"],
            json!(["A2:A61"]),
            "row 61 must get the same verdict as row 2"
        );
        assert_eq!(evidence["cellCount"], 60);
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn semantic_format_rule_respects_shares_and_scenario_column_units() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Scenario format regression".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![
                    SpreadsheetModelSheetInput {
                        name: "Inputs".to_string(),
                        rows: vec![
                            vec!["Recommended host cost share".to_string(), "0.5".to_string()],
                            vec![
                                "Recommended host revenue share".to_string(),
                                "0.3".to_string(),
                            ],
                            vec!["Share price".to_string(), "120".to_string()],
                            vec!["Corporate identifier".to_string(), "42".to_string()],
                            vec!["Costume inventory".to_string(), "18".to_string()],
                            vec!["Wrong cost share".to_string(), "0.5".to_string()],
                            vec!["P/E ratio".to_string(), "18.2".to_string()],
                            vec!["Earnings per share".to_string(), "2.5".to_string()],
                            vec!["Price/earnings ratio".to_string(), "18.2".to_string()],
                            vec!["Growth%".to_string(), "0.1".to_string()],
                            vec!["Margin%".to_string(), "0.4".to_string()],
                            vec!["Revenue per share".to_string(), "9.2".to_string()],
                        ],
                        formulas: BTreeMap::new(),
                        number_formats: BTreeMap::from([
                            ("B1".to_string(), "0%".to_string()),
                            ("B2".to_string(), "0%".to_string()),
                            ("B3".to_string(), "$#,##0".to_string()),
                            ("B6".to_string(), "$#,##0".to_string()),
                            ("B7".to_string(), "0.0\"x\"".to_string()),
                            ("B8".to_string(), "$0.00".to_string()),
                            ("B9".to_string(), "0.0\"x\"".to_string()),
                            ("B11".to_string(), "0%".to_string()),
                            ("B12".to_string(), "$0.00".to_string()),
                        ]),
                        start_row: Some(1),
                        start_column: Some(1),
                    },
                    SpreadsheetModelSheetInput {
                        name: "Scenarios".to_string(),
                        rows: vec![
                            vec![
                                "Scenario".to_string(),
                                "Days".to_string(),
                                "Revenue share".to_string(),
                            ],
                            vec![
                                "2-day, 50/50 cost + 70/30 revenue".to_string(),
                                "2".to_string(),
                                "0.3".to_string(),
                            ],
                            vec![
                                "3-day, 50% cost + 70% revenue".to_string(),
                                "3".to_string(),
                                "0.7".to_string(),
                            ],
                            vec!["Wrong count format".to_string(), "4".to_string()],
                        ],
                        formulas: BTreeMap::new(),
                        number_formats: BTreeMap::from([
                            ("C2".to_string(), "0%".to_string()),
                            ("C3".to_string(), "0%".to_string()),
                            ("B4".to_string(), "0%".to_string()),
                        ]),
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
        let report = run_model_check(
            &model_id,
            ModelCheckOptions {
                rules: Some(vec!["semantic_number_format".to_string()]),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            report
                .findings
                .iter()
                .map(|finding| finding.anchor.as_str())
                .collect::<Vec<_>>(),
            ["Inputs!B6", "Scenarios!B4"]
        );
        let evidence = report.findings[0].evidence.as_ref().unwrap();
        assert_eq!(evidence["cells"], json!(["B6", "B10"]));
        assert_eq!(evidence["numberFormats"], json!(["$#,##0", "General"]));
        crate::spreadsheet::evict_session(&model_id);
    }

    const YEARS: [&str; 6] = ["B", "C", "D", "E", "F", "G"];

    /// A five-year forecast that takes its rates from another sheet and shows
    /// its amounts as plain numbers, as most hand-built models do. `changes`
    /// replaces single cells of the forecast.
    fn forecast(dir: &std::path::Path, changes: &[(&str, Option<Value>, Option<&str>)]) -> String {
        let sheet = |name: &str, rows: Vec<Vec<&str>>| SpreadsheetModelSheetInput {
            name: name.to_string(),
            rows: rows
                .into_iter()
                .map(|row| row.into_iter().map(ToString::to_string).collect())
                .collect(),
            formulas: BTreeMap::new(),
            // The rates are shown as percentages.
            number_formats: if name == "Inputs" {
                (2..=5)
                    .map(|row| (format!("B{row}"), "0%".to_string()))
                    .collect()
            } else {
                BTreeMap::new()
            },
            start_row: Some(1),
            start_column: Some(1),
        };
        let model_id = create_model(
            dir,
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Forecast".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![
                    sheet(
                        "Forecast",
                        vec![
                            vec!["Year", "Y0", "Y1", "Y2", "Y3", "Y4", "Y5", "Total"],
                            vec!["Revenue", "1000"],
                            vec!["Cost of sales"],
                            vec!["Gross profit"],
                            vec!["Selling expense"],
                            vec!["Operating profit"],
                            vec!["Tax expense"],
                            vec!["Net income"],
                            vec!["Closing cash"],
                        ],
                    ),
                    sheet(
                        "Inputs",
                        vec![
                            vec!["Input", "Value"],
                            vec!["Growth", "0.05"],
                            vec!["Share of sales", "0.4"],
                            vec!["Selling share", "0.2"],
                            vec!["Tax share", "0.25"],
                        ],
                    ),
                ],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id;
        let mut formulas: Vec<(String, String)> = Vec::new();
        for (index, column) in YEARS.iter().enumerate() {
            if index > 0 {
                let previous = YEARS[index - 1];
                formulas.push((
                    format!("{column}2"),
                    format!("={previous}2*(1+Inputs!$B$2)"),
                ));
            }
            formulas.push((format!("{column}3"), format!("={column}2*Inputs!$B$3")));
            formulas.push((format!("{column}4"), format!("={column}2-{column}3")));
            formulas.push((format!("{column}5"), format!("={column}2*Inputs!$B$4")));
            formulas.push((format!("{column}6"), format!("={column}4-{column}5")));
            formulas.push((format!("{column}7"), format!("={column}6*Inputs!$B$5")));
            formulas.push((format!("{column}8"), format!("={column}6-{column}7")));
            formulas.push((format!("{column}9"), format!("=SUM($B8:{column}8)")));
        }
        for row in 2..=8 {
            formulas.push((format!("H{row}"), format!("=SUM(B{row}:G{row})")));
        }
        let edits: Vec<(&str, Option<Value>, Option<&str>)> = formulas
            .iter()
            .map(|(cell, formula)| (cell.as_str(), None, Some(formula.as_str())))
            .collect();
        apply_operations(&model_id, "user", vec![set_cells("Forecast", &edits)]).unwrap();
        if !changes.is_empty() {
            apply_operations(&model_id, "user", vec![set_cells("Forecast", changes)]).unwrap();
        }
        model_id
    }

    fn rules_and_cells(report: &ModelCheckReport) -> Vec<(&str, &str)> {
        report
            .findings
            .iter()
            .map(|finding| (finding.rule_id.as_str(), finding.cell_ref.as_str()))
            .collect()
    }

    /// The check used to miss the two mistakes in formulas that use another
    /// sheet, and to bury the others under one format warning for each cell.
    #[test]
    fn planted_mistakes_are_found_and_not_buried() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = forecast(
            dir.path(),
            &[
                ("D2", Some(json!(1100)), None),
                ("E3", None, Some("=E2*Inputs!$B$4")),
                ("G4", None, Some("=G2+G3")),
                ("C6", None, Some("=C4")),
                ("F7", None, Some("=F6*Inputs!$B$6")),
                ("F9", None, Some("=SUM($B8:F8)+25")),
            ],
        );
        let report = run_model_check(&model_id, ModelCheckOptions::default()).unwrap();
        assert!(report.complete, "{report:?}");
        assert_eq!(
            rules_and_cells(&report),
            [
                // Amounts shown as plain numbers: one line for the sheet.
                ("semantic_number_format", "B2"),
                ("hardcoded_constant_in_formula_band", "D2"),
                ("inconsistent_formula_in_band", "E3"),
                ("inconsistent_formula_in_band", "G4"),
                ("inconsistent_formula_in_band", "C6"),
                ("inconsistent_formula_in_band", "F7"),
                ("reference_to_empty_cell", "F7"),
                ("inconsistent_formula_in_band", "F9"),
                ("plug_constant_in_formula", "F9"),
            ]
        );
        assert!(
            report.findings[6].message.contains("Inputs!B6"),
            "{}",
            report.findings[6].message
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn a_correct_forecast_gets_one_line_about_its_formats() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = forecast(dir.path(), &[]);
        let report = run_model_check(&model_id, ModelCheckOptions::default()).unwrap();
        assert!(report.complete, "{report:?}");
        assert_eq!(rules_and_cells(&report), [("semantic_number_format", "B2")]);
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn totals_are_not_reported_but_a_short_total_is() {
        for (formula, position, horizontal, total) in [
            ("=SUM(D2:D9)", (10, 4), false, true),
            ("=SUBTOTAL(9,D2:D9)", (10, 4), false, true),
            ("=D5+D9", (10, 4), false, true),
            ("=SUM(B3:G3)", (3, 8), true, true),
            // The SUM of a column, met while comparing along its row.
            ("=SUM(D2:D8)", (10, 4), true, false),
            ("=SUM(D2:D9)*2", (10, 4), false, false),
            ("=D9*D8", (10, 4), false, false),
            ("=D9", (10, 4), false, false),
            ("=SUM(D9)", (10, 4), false, false),
            ("=B10*C10", (10, 4), false, false),
        ] {
            assert_eq!(
                is_total_along(formula, position, horizontal),
                total,
                "{formula} at {position:?}, horizontal: {horizontal}"
            );
        }
    }

    #[test]
    fn empty_references_skip_first_periods_and_blank_tests() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = forecast(
            dir.path(),
            &[
                // Growth in the balance: the first period has none before it.
                ("C12", Some(json!(1)), None),
                ("D12", Some(json!(2)), None),
                ("E12", Some(json!(3)), None),
                ("C13", None, Some("=C12-B12")),
                ("D13", None, Some("=D12-C12")),
                ("E13", None, Some("=E12-D12")),
                ("C15", None, Some("=IF(J15=\"\",0,J15)")),
                // One formula copied down over inputs nobody filled in.
                ("C16", None, Some("=J16*2")),
                ("C17", None, Some("=J17*2")),
                // Every copy uses one fixed cell, and it is empty.
                ("C19", None, Some("=C12*$A$19")),
                ("D19", None, Some("=D12*$A$19")),
            ],
        );
        let report = run_model_check(
            &model_id,
            ModelCheckOptions {
                rules: Some(vec!["reference_to_empty_cell".to_string()]),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            rules_and_cells(&report),
            [
                ("reference_to_empty_cell", "C16"),
                ("reference_to_empty_cell", "C19"),
            ]
        );
        let evidence = report.findings[0].evidence.as_ref().unwrap();
        assert_eq!(evidence["cells"], json!(["C16:C17"]));
        assert_eq!(evidence["emptyCells"], json!(["J16", "J17"]));
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn ranges_join_runs_and_equal_rows() {
        assert_eq!(
            cell_ranges([(2, 2), (2, 3), (3, 2), (3, 3), (4, 2), (6, 2), (6, 4)]),
            ["B2:C3", "B4", "B6", "D6"]
        );
        assert_eq!(cell_ranges([(2, 1), (3, 1), (4, 1)]), ["A2:A4"]);
    }

    #[test]
    fn plug_literal_scanner_skips_refs_strings_exponents_and_conventions() {
        assert!(
            plug_literals("=B12*C12").is_empty(),
            "cell refs are not literals"
        );
        assert!(
            plug_literals("=$B$12+A1").is_empty(),
            "absolute refs are not literals"
        );
        assert!(
            plug_literals("=B2*1+0-100/12").is_empty(),
            "0/1/12/100 are conventional"
        );
        assert!(
            plug_literals("=B2^2").is_empty(),
            "exponents are structural"
        );
        assert!(
            plug_literals("=B2^(2)").is_empty(),
            "parenthesized exponents are structural"
        );
        assert!(
            plug_literals("=B2^-2").is_empty(),
            "negative exponents are structural"
        );
        assert!(
            plug_literals("=B2^(-2)").is_empty(),
            "parenthesized negative exponents are structural"
        );
        assert!(
            plug_literals("=TEXT(A1,\"0.00\")").is_empty(),
            "string literals are not plugs"
        );
        assert!(
            plug_literals("='FY 2026'!A1").is_empty(),
            "quoted sheet names are not literals"
        );
        assert!(
            plug_literals("=E2/60*F2").is_empty(),
            "60 converts minutes to hours"
        );
        assert!(plug_literals("=G2/(E2/60)").is_empty());
        assert!(
            plug_literals("=B5/B2*365").is_empty(),
            "365 turns a ratio into days"
        );
        assert_eq!(plug_literals("=B2*1.15"), vec!["1.15"]);
        assert_eq!(plug_literals("=SUM(B2:B9)*0.35"), vec!["0.35"]);
        assert_eq!(plug_literals("=B2*1E6"), vec!["1E6"]);
        assert_eq!(
            plug_literals("=B2^2*1.15"),
            vec!["1.15"],
            "the exponent exemption must not leak past the operand"
        );
    }

    /// A number in an ARGUMENT position states structure — which column,
    /// how many digits — not a plugged assumption. Flagging these made the
    /// audit's loudest rule mostly false positives on ordinary finance
    /// formulas, which trains users to ignore it.
    #[test]
    fn plug_literal_scanner_ignores_structural_function_arguments() {
        for formula in [
            "=ROUND(B2,2)",
            "=VLOOKUP(A1,B:C,3,FALSE)",
            "=INDEX(A:A,3)",
            "=EDATE(A1,3)",
            "=ROUNDUP(B2*C2,2)",
            "=OFFSET(A1,3,2)",
        ] {
            assert!(
                plug_literals(formula).is_empty(),
                "{formula} contains only structural arguments, not plugs"
            );
        }

        // The arithmetic case inside the same call still reports.
        assert_eq!(plug_literals("=ROUND(B2*1.15,2)"), vec!["1.15"]);
    }

    #[test]
    fn cycle_walk_reports_depth_cap_truncation_instead_of_reading_clean() {
        let node = |index: usize| ("s1".to_string(), format!("A{index}"));
        // A 3-cycle well under the cap: found, not truncated.
        let mut edges: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
        for index in 0..3 {
            edges.insert(node(index), vec![node((index + 1) % 3)]);
        }
        let (members, truncated) = cycle_members(&edges);
        assert_eq!(members.len(), 3);
        assert!(!truncated);

        // A cycle longer than the depth cap: whatever the walk finds, it
        // must say the graph was not fully explored.
        let mut edges: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
        let length = CIRCULAR_WALK_DEPTH_CAP + 6;
        for index in 0..length {
            edges.insert(node(index), vec![node((index + 1) % length)]);
        }
        let (_, truncated) = cycle_members(&edges);
        assert!(truncated, "a depth-capped walk must be loud");
    }

    /// `error_value` and `circular_reference` read the diagnostics
    /// projection, which only the engine writes. A model too large for eager
    /// calculation opens lazily, so those rows do not exist — and the audit
    /// used to answer "no findings, complete: true", i.e. it certified a
    /// workbook it had not examined. It must report the rules as truncated
    /// instead.
    #[test]
    fn audit_on_a_lazy_session_reports_truncation_rather_than_a_clean_bill() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = defect_fixture(dir.path());
        // Seed a real defect, then drop back to a lazy (unhydrated) session.
        apply_operations(
            &model_id,
            "user",
            vec![set_cells("Model", &[("A2", None, Some("=1/0"))])],
        )
        .unwrap();
        crate::spreadsheet::evict_session(&model_id);
        crate::spreadsheet::session::install_lazy_session_for_test(&model_id).unwrap();

        let report = run_model_check(&model_id, ModelCheckOptions::default()).unwrap();

        assert!(
            !report.complete,
            "an audit that could not read the projection must not claim completeness"
        );
        for rule in PROJECTION_RULES {
            assert!(
                report.truncated_rule_ids.iter().any(|id| id == rule),
                "{rule} must be reported truncated on a lazy session, got {:?}",
                report.truncated_rule_ids
            );
        }
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn unchanged_audit_runs_append_no_ledger_events() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = defect_fixture(dir.path());

        run_model_check(&model_id, ModelCheckOptions::default()).unwrap();
        let sequence_after_first =
            crate::storage::spreadsheet_model::latest_event_sequence(&model_id).unwrap();
        run_model_check(&model_id, ModelCheckOptions::default()).unwrap();
        assert_eq!(
            crate::storage::spreadsheet_model::latest_event_sequence(&model_id).unwrap(),
            sequence_after_first,
            "an audit that changes nothing must not grow the ledger"
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn deleting_a_sheet_takes_its_check_rows_with_it() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = defect_fixture(dir.path());
        apply_operations(
            &model_id,
            "user",
            vec![
                SpreadsheetModelOperation::AddSheet {
                    name: "Extra".to_string(),
                    index: None,
                },
                set_cells("Extra", &[("A1", None, Some("=1/0"))]),
            ],
        )
        .unwrap();
        run_model_check(&model_id, ModelCheckOptions::default()).unwrap();
        let extra_sheet_id =
            query_model(&model_id, "SELECT id FROM sheets WHERE name = 'Extra'", 1)
                .unwrap()
                .rows[0][0]
                .as_str()
                .unwrap()
                .to_string();
        let extra_rows = query_model(
            &model_id,
            &format!(
                "SELECT COUNT(*) FROM diagnostics
                 WHERE sheet_id = '{extra_sheet_id}' AND diagnostic_kind LIKE 'check_%'"
            ),
            1,
        )
        .unwrap()
        .rows[0][0]
            .clone();
        assert_eq!(extra_rows, json!(1));

        apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::DeleteSheet {
                name: "Extra".to_string(),
            }],
        )
        .unwrap();
        let orphans = query_model(
            &model_id,
            &format!("SELECT COUNT(*) FROM diagnostics WHERE sheet_id = '{extra_sheet_id}'"),
            1,
        )
        .unwrap()
        .rows[0][0]
            .clone();
        assert_eq!(
            orphans,
            json!(0),
            "a dropped sheet must take every diagnostics kind with it"
        );
        crate::spreadsheet::evict_session(&model_id);
    }
}
