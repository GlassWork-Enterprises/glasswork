//! Post-apply error read-back with provenance triage (master plan SL5:
//! §12 check 1 + Track F).
//!
//! Every apply batch scans its recalculated post-state for error values
//! (`#REF!`, `#DIV/0!`, …) in the cells the batch wrote or dirtied, and
//! reports them triaged **new / resolved / preexisting** relative to the
//! pre-batch state — spreadsheet-mcp's set-difference framing. Ours is
//! shift-aware: structural row/column edits move cells, so an error cell
//! that merely moved is triaged `preexisting` at its new address, never
//! new + resolved (the known blind spot of address-keyed set difference).
//!
//! This module is pure classification: callers supply the recorded
//! post-state diff, the batch's operations (for the shift map), and a
//! pre-batch lookup. No engine, no database.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;

use crate::spreadsheet::a1::{column_label_one_based, parse_a1_range, parse_cell_ref};
use crate::spreadsheet::ops::SpreadsheetModelOperation;
use crate::spreadsheet::session::ProjectedCell;
use crate::storage::spreadsheet_grid::is_cell_error;
use crate::storage::spreadsheet_model::SpreadsheetBatchPostState;

/// Cap per triage bucket in the structured outcome; `*_omitted` counts
/// carry the rest explicitly (no silent caps).
pub const ERROR_TRIAGE_LIST_LIMIT: usize = 20;

/// Cells named per bucket inside the one-line summary.
const ERROR_TRIAGE_SUMMARY_CELL_LIMIT: usize = 3;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetErrorTriageCell {
    pub sheet_name: String,
    /// A1 address. Post-batch for `new`/`preexisting` and for `resolved`
    /// cells that still exist; pre-batch for `resolved` cells a structural
    /// delete destroyed.
    pub cell: String,
    /// The error code (`#DIV/0!`, `#REF!`, …): the post-state code for
    /// new/preexisting entries, the pre-state code for resolved entries.
    pub error: String,
}

/// The `errorTriage` field of an apply outcome. Present only when the scan
/// found something — an absent field means "scanned clean", because the
/// scan runs on EVERY batch (refetch only elides the outcome's cell list,
/// never this scan).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetErrorTriage {
    /// One-line digest of the buckets, for the tool-result message.
    pub summary: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub new: Vec<SpreadsheetErrorTriageCell>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub resolved: Vec<SpreadsheetErrorTriageCell>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub preexisting: Vec<SpreadsheetErrorTriageCell>,
    /// Entries beyond `ERROR_TRIAGE_LIST_LIMIT` per bucket.
    #[serde(skip_serializing_if = "is_zero")]
    pub new_omitted: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub resolved_omitted: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub preexisting_omitted: usize,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// The typed error code of a projection `value_json`, when the value is a
/// retained or engine error. JSON strings alone cannot distinguish errors
/// from literal text, so the separately retained kind must be `"e"`.
pub(crate) fn error_code<'a>(
    value_json: Option<&'a Value>,
    value_type: Option<&str>,
) -> Option<&'a str> {
    if value_type != Some("e") {
        return None;
    }
    value_json?.as_str().filter(|text| is_cell_error(text))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShiftAxis {
    Rows,
    Cols,
}

#[derive(Debug)]
struct ShiftStep {
    sheet_id: String,
    axis: ShiftAxis,
    /// 1-based first shifted index.
    start: i32,
    count: i32,
    insert: bool,
}

/// What the batch's op itself supplied for one direct cell write. `None`s
/// for `FillDown` targets, which the engine computes. The full-diff
/// read-back uses it to keep an op-restored committed cache when the
/// engine cannot evaluate the restored formula text (see apply's
/// `preserve_op_cached_cell`).
#[derive(Debug, Clone, Default)]
pub(crate) struct DirectWritePayload {
    pub value: Option<Value>,
    pub formula: Option<String>,
    pub cached_value_type: Option<String>,
}

/// The batch's structural address rewrites, in operation order, keyed by
/// stable sheet id — plus the post-batch addresses of the cells the
/// batch's ops wrote directly. `Default` is the identity map with no
/// direct writes (cell-only batches).
#[derive(Debug, Default)]
pub(crate) struct BatchShiftMap {
    steps: Vec<ShiftStep>,
    /// Post-batch addresses of `SetCell`/`SetCells`/`FillDown` targets,
    /// keyed by stable sheet id, each holding the op-supplied payload
    /// (last write wins). Each target is recorded at op time and folded
    /// through the structural steps that FOLLOWED it, so a mixed batch
    /// knows which post-state cells hold deliberate edits rather than
    /// read-back of committed state the batch merely moved.
    direct_writes: HashMap<String, HashMap<(i32, i32), DirectWritePayload>>,
}

/// Fold a pre-`steps` address forward through the given steps; `None` when
/// a structural delete destroys the cell outright.
fn shift_forward(
    steps: &[ShiftStep],
    sheet_id: &str,
    mut row: i32,
    mut col: i32,
) -> Option<(i32, i32)> {
    for step in steps.iter().filter(|step| step.sheet_id == sheet_id) {
        let value = match step.axis {
            ShiftAxis::Rows => &mut row,
            ShiftAxis::Cols => &mut col,
        };
        if step.insert {
            if *value >= step.start {
                *value += step.count;
            }
        } else if *value >= step.start + step.count {
            *value -= step.count;
        } else if *value >= step.start {
            return None;
        }
    }
    Some((row, col))
}

impl BatchShiftMap {
    fn has_deletes(&self) -> bool {
        self.steps.iter().any(|step| !step.insert)
    }

    /// Post-batch address of the pre-batch cell; `None` when a structural
    /// delete destroyed the cell outright.
    pub(crate) fn post_address(&self, sheet_id: &str, row: i32, col: i32) -> Option<(i32, i32)> {
        shift_forward(&self.steps, sheet_id, row, col)
    }

    /// The op payload of the direct write that landed at this post-batch
    /// address, `None` when the batch merely shifted committed state into
    /// it.
    pub(crate) fn direct_write(
        &self,
        sheet_id: &str,
        row: i32,
        col: i32,
    ) -> Option<&DirectWritePayload> {
        self.direct_writes
            .get(sheet_id)
            .and_then(|cells| cells.get(&(row, col)))
    }

    /// Pre-batch address of the cell now at the post-batch address; `None`
    /// when the address is space the batch created (inserted rows/cols).
    pub(crate) fn pre_address(
        &self,
        sheet_id: &str,
        mut row: i32,
        mut col: i32,
    ) -> Option<(i32, i32)> {
        for step in self
            .steps
            .iter()
            .rev()
            .filter(|step| step.sheet_id == sheet_id)
        {
            let value = match step.axis {
                ShiftAxis::Rows => &mut row,
                ShiftAxis::Cols => &mut col,
            };
            if step.insert {
                if *value >= step.start + step.count {
                    *value -= step.count;
                } else if *value >= step.start {
                    return None;
                }
            } else if *value >= step.start {
                *value += step.count;
            }
        }
        Some((row, col))
    }
}

/// Build the batch's shift map, including the post-batch addresses of its
/// direct cell writes. `pre_sheets` is the canonical (sheet_id, sheet_name)
/// list AT BATCH START: ops resolve sheet names against the state each op
/// saw, so the working name list replays add/copy/rename/delete alongside
/// the shift ops. Sheets created in this batch carry no id (their cells
/// have no pre-batch counterpart anyway).
pub(crate) fn batch_shift_map(
    pre_sheets: &[(String, String)],
    operations: &[SpreadsheetModelOperation],
) -> BatchShiftMap {
    let mut sheets: Vec<(Option<String>, String)> = pre_sheets
        .iter()
        .map(|(id, name)| (Some(id.clone()), name.clone()))
        .collect();
    // Ops address sheets by name or id, matching `canonical_position`.
    fn resolve(sheets: &[(Option<String>, String)], key: &str) -> Option<usize> {
        sheets
            .iter()
            .position(|(id, name)| name == key || id.as_deref() == Some(key))
    }
    let mut steps = Vec::new();
    let step = |sheets: &[(Option<String>, String)],
                steps: &mut Vec<ShiftStep>,
                sheet: &str,
                axis: ShiftAxis,
                start: u32,
                count: u32,
                insert: bool| {
        if let Some(sheet_id) = resolve(sheets, sheet).and_then(|index| sheets[index].0.clone()) {
            steps.push(ShiftStep {
                sheet_id,
                axis,
                start: start as i32,
                count: count as i32,
                insert,
            });
        }
    };
    // Direct cell writes at op time: (sheet id, row, col, steps recorded so
    // far, op payload). Later structural steps still shift them, so post
    // addresses are resolved after the fold. Sheets created this batch have
    // no id and are skipped — their cells have no committed pre-image to
    // displace anyway.
    let mut writes: Vec<(String, i32, i32, usize, DirectWritePayload)> = Vec::new();
    let record =
        |sheets: &[(Option<String>, String)],
         writes: &mut Vec<(String, i32, i32, usize, DirectWritePayload)>,
         step_count: usize,
         sheet: &str,
         cells: &mut dyn Iterator<Item = (i32, i32, DirectWritePayload)>| {
            if let Some(sheet_id) = resolve(sheets, sheet).and_then(|index| sheets[index].0.clone())
            {
                for (row, col, payload) in cells {
                    writes.push((sheet_id.clone(), row, col, step_count, payload));
                }
            }
        };
    for operation in operations {
        match operation {
            SpreadsheetModelOperation::InsertRows {
                sheet_name,
                row,
                count,
            } => step(
                &sheets,
                &mut steps,
                sheet_name,
                ShiftAxis::Rows,
                *row,
                *count,
                true,
            ),
            SpreadsheetModelOperation::DeleteRows {
                sheet_name,
                row,
                count,
            } => step(
                &sheets,
                &mut steps,
                sheet_name,
                ShiftAxis::Rows,
                *row,
                *count,
                false,
            ),
            SpreadsheetModelOperation::InsertCols {
                sheet_name,
                col,
                count,
            } => step(
                &sheets,
                &mut steps,
                sheet_name,
                ShiftAxis::Cols,
                *col,
                *count,
                true,
            ),
            SpreadsheetModelOperation::DeleteCols {
                sheet_name,
                col,
                count,
            } => step(
                &sheets,
                &mut steps,
                sheet_name,
                ShiftAxis::Cols,
                *col,
                *count,
                false,
            ),
            SpreadsheetModelOperation::AddSheet { name, .. }
            | SpreadsheetModelOperation::CopySheet { name, .. } => {
                sheets.push((None, name.trim().to_string()));
            }
            SpreadsheetModelOperation::RenameSheet { old, new } => {
                if let Some(index) = resolve(&sheets, old) {
                    sheets[index].1 = new.trim().to_string();
                }
            }
            SpreadsheetModelOperation::DeleteSheet { name } => {
                if let Some(index) = resolve(&sheets, name) {
                    sheets.remove(index);
                }
            }
            SpreadsheetModelOperation::SetCell {
                sheet,
                cell,
                value,
                formula,
            } => {
                let mut cells = parse_cell_ref(cell).into_iter().map(|(col, row)| {
                    (
                        row as i32,
                        col as i32,
                        DirectWritePayload {
                            value: value.clone(),
                            formula: formula.clone(),
                            cached_value_type: None,
                        },
                    )
                });
                record(&sheets, &mut writes, steps.len(), sheet, &mut cells);
            }
            SpreadsheetModelOperation::SetCells { sheet_name, cells } => {
                let mut cells = cells.iter().filter_map(|cell| {
                    parse_cell_ref(&cell.cell_ref).map(|(col, row)| {
                        (
                            row as i32,
                            col as i32,
                            DirectWritePayload {
                                value: cell.value.clone(),
                                formula: cell.formula.clone(),
                                cached_value_type: cell.cached_value_type.clone(),
                            },
                        )
                    })
                });
                record(&sheets, &mut writes, steps.len(), sheet_name, &mut cells);
            }
            SpreadsheetModelOperation::FillDown {
                sheet_name,
                source_ref,
                target_end_row,
            } => {
                // The filled rect below the source block, mirroring
                // `fill_down_rect` (already validated when the op applied).
                if let Some(((start_col, start_row), (end_col, end_row))) =
                    parse_a1_range(source_ref)
                {
                    let (first_col, last_col) = (start_col.min(end_col), start_col.max(end_col));
                    let last_row = start_row.max(end_row);
                    let mut cells = ((last_row + 1)..=(*target_end_row as usize)).flat_map(|row| {
                        (first_col..=last_col)
                            .map(move |col| (row as i32, col as i32, DirectWritePayload::default()))
                    });
                    record(&sheets, &mut writes, steps.len(), sheet_name, &mut cells);
                }
            }
            // Every other operation moves no cell address and writes no
            // cell. Exhaustive on purpose: a future structural variant must
            // be classified here, never silently skipped by a wildcard (the
            // op-enum wildcard-match trap).
            SpreadsheetModelOperation::SetColumnWidth { .. }
            | SpreadsheetModelOperation::SetRowHeight { .. }
            | SpreadsheetModelOperation::MoveSheet { .. }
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
            | SpreadsheetModelOperation::DeleteChart { .. } => {}
        }
    }
    let mut direct_writes: HashMap<String, HashMap<(i32, i32), DirectWritePayload>> =
        HashMap::new();
    for (sheet_id, row, col, recorded_steps, payload) in writes {
        if let Some(address) = shift_forward(&steps[recorded_steps..], &sheet_id, row, col) {
            direct_writes
                .entry(sheet_id)
                .or_default()
                .insert(address, payload);
        }
    }
    BatchShiftMap {
        steps,
        direct_writes,
    }
}

/// Pre-batch error cells a structural delete destroyed outright — cells
/// INSIDE a deleted row/column band, which shift to no post address and
/// therefore never appear in the post-state diff. Bounded: only sheets this
/// batch ran a delete on are scanned, and only when the batch had one (a
/// delete is already O(sheet) work in the engine).
pub(crate) fn destroyed_pre_errors(
    shifts: &BatchShiftMap,
    pre_mirror: &HashMap<String, HashMap<(i32, i32), ProjectedCell>>,
) -> Vec<(String, i32, i32, String)> {
    if !shifts.has_deletes() {
        return Vec::new();
    }
    let deleted_sheets: HashSet<&str> = shifts
        .steps
        .iter()
        .filter(|step| !step.insert)
        .map(|step| step.sheet_id.as_str())
        .collect();
    let mut destroyed = Vec::new();
    for sheet_id in deleted_sheets {
        let Some(cells) = pre_mirror.get(sheet_id) else {
            continue;
        };
        for ((row, col), cell) in cells {
            if shifts.post_address(sheet_id, *row, *col).is_none() {
                if let Some(code) = error_code(cell.value_json.as_ref(), cell.value_type.as_deref())
                {
                    destroyed.push((sheet_id.to_string(), *row, *col, code.to_string()));
                }
            }
        }
    }
    destroyed
}

/// Triage the post-state diff's error values against the pre-batch state.
///
/// `pre_error_code(sheet_id, row, col)` answers "did the PRE-batch cell at
/// this pre-batch address hold an error, and which?" — the full engine
/// path backs it with the pre-batch projection mirror, the cold paths with
/// the per-cell pre-images they already read. `destroyed` carries pre-batch
/// error cells a delete destroyed (see `destroyed_pre_errors`); those are
/// dirtied but invisible in the address-keyed diff.
///
/// Returns `None` when the scan finds nothing, so a clean batch adds zero
/// noise to the outcome.
pub(crate) fn triage_batch_errors(
    post: &SpreadsheetBatchPostState,
    shifts: &BatchShiftMap,
    pre_error_code: impl Fn(&str, i32, i32) -> Option<String>,
    destroyed: Vec<(String, i32, i32, String)>,
) -> Option<SpreadsheetErrorTriage> {
    let sheet_names: HashMap<&str, &str> = post
        .sheets
        .iter()
        .map(|sheet| (sheet.id.as_str(), sheet.name.as_str()))
        .collect();
    // Post-state verdict at every diffed address: Some(code) = error.
    let mut post_codes: HashMap<(&str, i32, i32), Option<&str>> =
        HashMap::with_capacity(post.upserts.len());
    for cell in &post.upserts {
        post_codes.insert(
            (cell.sheet_id.as_str(), cell.row as i32, cell.column as i32),
            error_code(cell.value_json.as_ref(), cell.value_type.as_deref()),
        );
    }
    let removed: HashSet<(&str, i32, i32)> = post
        .removed
        .iter()
        .filter_map(|cell| {
            let (col, row) = parse_cell_ref(&cell.cell_ref)?;
            Some((cell.sheet_id.as_str(), row as i32, col as i32))
        })
        .collect();

    // (sheet_name, row, col, code) triples per bucket; sorted+capped below.
    let mut new_cells = Vec::new();
    let mut preexisting = Vec::new();
    let mut resolved = Vec::new();

    // Post side: every error at a diffed address is new unless the
    // pre-batch cell that occupied — or moved into — that address already
    // erred.
    for cell in &post.upserts {
        let Some(code) = error_code(cell.value_json.as_ref(), cell.value_type.as_deref()) else {
            continue;
        };
        let pre_error = shifts
            .pre_address(&cell.sheet_id, cell.row as i32, cell.column as i32)
            .and_then(|(row, col)| pre_error_code(&cell.sheet_id, row, col));
        let entry = (
            cell.sheet_name.clone(),
            cell.row as i32,
            cell.column as i32,
            code.to_string(),
        );
        if pre_error.is_some() {
            preexisting.push(entry);
        } else {
            new_cells.push(entry);
        }
    }

    // Pre side: pre-batch error cells in the dirtied set whose post
    // counterpart no longer errs. Candidates are the pre-images of the
    // diffed addresses (`removed` entries ARE pre-mirror addresses) plus
    // the destroyed cells.
    let mut seen_pre: HashSet<(String, i32, i32)> = HashSet::new();
    let mut candidates: Vec<(String, i32, i32)> = Vec::new();
    for cell in &post.upserts {
        if let Some((row, col)) =
            shifts.pre_address(&cell.sheet_id, cell.row as i32, cell.column as i32)
        {
            if seen_pre.insert((cell.sheet_id.clone(), row, col)) {
                candidates.push((cell.sheet_id.clone(), row, col));
            }
        }
    }
    for (sheet_id, row, col) in &removed {
        if seen_pre.insert(((*sheet_id).to_string(), *row, *col)) {
            candidates.push(((*sheet_id).to_string(), *row, *col));
        }
    }
    for (sheet_id, row, col) in candidates {
        let Some(code) = pre_error_code(&sheet_id, row, col) else {
            continue;
        };
        let Some(sheet_name) = sheet_names.get(sheet_id.as_str()) else {
            continue;
        };
        match shifts.post_address(&sheet_id, row, col) {
            // Destroyed by a delete whose band the diff still recorded (a
            // trailing `removed` hole): report at the pre-batch address.
            None => resolved.push((sheet_name.to_string(), row, col, code)),
            Some((post_row, post_col)) => {
                match post_codes.get(&(sheet_id.as_str(), post_row, post_col)) {
                    // Still an error: counted `preexisting` post-side.
                    Some(Some(_)) => {}
                    Some(None) => resolved.push((sheet_name.to_string(), post_row, post_col, code)),
                    None => {
                        if removed.contains(&(sheet_id.as_str(), post_row, post_col)) {
                            resolved.push((sheet_name.to_string(), post_row, post_col, code));
                        }
                        // Else the post address left the diff: not dirtied.
                    }
                }
            }
        }
    }
    for (sheet_id, row, col, code) in destroyed {
        if !seen_pre.insert((sheet_id.clone(), row, col)) {
            continue;
        }
        if let Some(sheet_name) = sheet_names.get(sheet_id.as_str()) {
            resolved.push((sheet_name.to_string(), row, col, code));
        }
    }

    if new_cells.is_empty() && resolved.is_empty() && preexisting.is_empty() {
        return None;
    }
    let (new_cells, new_omitted) = finish_bucket(new_cells);
    let (resolved, resolved_omitted) = finish_bucket(resolved);
    let (preexisting, preexisting_omitted) = finish_bucket(preexisting);
    let summary = [
        bucket_summary("new", &new_cells, new_omitted),
        bucket_summary("resolved", &resolved, resolved_omitted),
        bucket_summary("preexisting", &preexisting, preexisting_omitted),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("; ");
    Some(SpreadsheetErrorTriage {
        summary: format!("Post-apply error scan: {summary}."),
        new: new_cells,
        resolved,
        preexisting,
        new_omitted,
        resolved_omitted,
        preexisting_omitted,
    })
}

/// Sort a bucket deterministically, cap it, and return the omitted count.
fn finish_bucket(
    mut entries: Vec<(String, i32, i32, String)>,
) -> (Vec<SpreadsheetErrorTriageCell>, usize) {
    entries.sort_by(|a, b| (&a.0, a.1, a.2).cmp(&(&b.0, b.1, b.2)));
    let omitted = entries.len().saturating_sub(ERROR_TRIAGE_LIST_LIMIT);
    entries.truncate(ERROR_TRIAGE_LIST_LIMIT);
    let cells = entries
        .into_iter()
        .map(|(sheet_name, row, col, error)| SpreadsheetErrorTriageCell {
            sheet_name,
            cell: format!("{}{row}", column_label_one_based(col.max(1) as usize)),
            error,
        })
        .collect();
    (cells, omitted)
}

fn bucket_summary(
    label: &str,
    cells: &[SpreadsheetErrorTriageCell],
    omitted: usize,
) -> Option<String> {
    let total = cells.len() + omitted;
    if total == 0 {
        return None;
    }
    let shown = cells
        .iter()
        .take(ERROR_TRIAGE_SUMMARY_CELL_LIMIT)
        .map(|cell| format!("{}!{} {}", cell.sheet_name, cell.cell, cell.error))
        .collect::<Vec<_>>()
        .join(", ");
    let more = total - cells.len().min(ERROR_TRIAGE_SUMMARY_CELL_LIMIT);
    Some(if more > 0 {
        format!("{total} {label} ({shown}, +{more} more)")
    } else {
        format!("{total} {label} ({shown})")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_private_failures_are_triaged_as_errors() {
        use serde_json::json;
        for code in ["#N/IMPL!", "#ERROR!", "#CIRC!", "#REF!"] {
            assert_eq!(error_code(Some(&json!(code)), Some("e")), Some(code));
            assert_eq!(error_code(Some(&json!(code)), Some("s")), None);
            assert_eq!(error_code(Some(&json!(code)), None), None);
        }
        assert_eq!(error_code(Some(&json!("#hashtag")), Some("s")), None);
    }

    fn sheets(entries: &[(&str, &str)]) -> Vec<(String, String)> {
        entries
            .iter()
            .map(|(id, name)| (id.to_string(), name.to_string()))
            .collect()
    }

    /// The map must fold shifts in op order, resolve names as each op saw
    /// them (renames included), and mark deleted-band cells destroyed.
    #[test]
    fn shift_map_folds_inserts_deletes_and_renames_in_op_order() {
        let map = batch_shift_map(
            &sheets(&[("sid_1", "Model")]),
            &[
                SpreadsheetModelOperation::InsertRows {
                    sheet_name: "Model".to_string(),
                    row: 2,
                    count: 3,
                },
                SpreadsheetModelOperation::RenameSheet {
                    old: "Model".to_string(),
                    new: "Forecast".to_string(),
                },
                SpreadsheetModelOperation::DeleteCols {
                    sheet_name: "Forecast".to_string(),
                    col: 1,
                    count: 1,
                },
            ],
        );
        // Row 5 slid to 8 and column B slid to A; row 1 held.
        assert_eq!(map.post_address("sid_1", 5, 2), Some((8, 1)));
        assert_eq!(map.post_address("sid_1", 1, 2), Some((1, 1)));
        // Column A's cells were destroyed by the delete.
        assert_eq!(map.post_address("sid_1", 5, 1), None);
        // Inverse: the moved cell maps back exactly; created space has no
        // pre-image.
        assert_eq!(map.pre_address("sid_1", 8, 1), Some((5, 2)));
        assert_eq!(map.pre_address("sid_1", 2, 1), None);
        // Untouched sheets pass through as identity.
        assert_eq!(map.post_address("sid_2", 5, 2), Some((5, 2)));
    }

    /// Direct writes land at their POST-batch addresses: a write recorded
    /// before a shift folds through it, a write after a shift stays put,
    /// and a write into a band a later delete destroys is dropped.
    #[test]
    fn direct_writes_resolve_to_post_batch_addresses() {
        use crate::spreadsheet::ops::SpreadsheetCellEdit;
        let map = batch_shift_map(
            &sheets(&[("sid_1", "Model")]),
            &[
                // Before the insert: B5 slides to B8.
                SpreadsheetModelOperation::SetCell {
                    sheet: "Model".to_string(),
                    cell: "B5".to_string(),
                    value: None,
                    formula: Some("=1".to_string()),
                },
                // Destroyed by the delete below.
                SpreadsheetModelOperation::SetCells {
                    sheet_name: "Model".to_string(),
                    cells: vec![SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "A20".to_string(),
                        value: Some(serde_json::json!(1)),
                        formula: None,
                        number_format: None,
                    }],
                },
                SpreadsheetModelOperation::InsertRows {
                    sheet_name: "Model".to_string(),
                    row: 2,
                    count: 3,
                },
                SpreadsheetModelOperation::DeleteRows {
                    sheet_name: "Model".to_string(),
                    row: 23,
                    count: 1,
                },
                // After both shifts: recorded as-is.
                SpreadsheetModelOperation::SetCell {
                    sheet: "Model".to_string(),
                    cell: "C2".to_string(),
                    value: Some(serde_json::json!(7)),
                    formula: None,
                },
            ],
        );
        assert!(
            map.direct_write("sid_1", 8, 2).is_some(),
            "B5 folded through the insert"
        );
        assert!(
            map.direct_write("sid_1", 5, 2).is_none(),
            "B5's op-time address is not direct"
        );
        assert!(
            map.direct_write("sid_1", 23, 1).is_none(),
            "deleted-band write dropped"
        );
        assert!(
            map.direct_write("sid_1", 2, 3).is_some(),
            "post-shift write stays put"
        );
    }

    /// `FillDown` targets are direct writes; the source block is not.
    #[test]
    fn fill_down_targets_are_direct_writes() {
        let map = batch_shift_map(
            &sheets(&[("sid_1", "Model")]),
            &[SpreadsheetModelOperation::FillDown {
                sheet_name: "Model".to_string(),
                source_ref: "B2:C2".to_string(),
                target_end_row: 4,
            }],
        );
        assert!(
            map.direct_write("sid_1", 2, 2).is_none(),
            "source row is untouched"
        );
        assert!(map.direct_write("sid_1", 3, 2).is_some());
        assert!(map.direct_write("sid_1", 4, 3).is_some());
        assert!(
            map.direct_write("sid_1", 5, 2).is_none(),
            "below target_end_row"
        );
    }

    /// A sheet created mid-batch has no pre-batch id: shifts on it record
    /// no steps, and its addresses resolve as identity (its cells have no
    /// pre-batch counterpart to protect).
    #[test]
    fn shift_map_ignores_sheets_created_in_the_same_batch() {
        let map = batch_shift_map(
            &sheets(&[("sid_1", "Model")]),
            &[
                SpreadsheetModelOperation::AddSheet {
                    name: "Scratch".to_string(),
                    index: None,
                },
                SpreadsheetModelOperation::InsertRows {
                    sheet_name: "Scratch".to_string(),
                    row: 1,
                    count: 10,
                },
            ],
        );
        assert_eq!(map.post_address("sid_1", 3, 3), Some((3, 3)));
        assert_eq!(map.pre_address("sid_1", 3, 3), Some((3, 3)));
    }
}
