//! Machine-assertable render state for the Workbench spreadsheet model.
//!
//! An agent cannot see the grid. It can read values with
//! `spreadsheet_model_query`, but values do not answer "did my formatting
//! land?", "does that number still fit its column?", or "is this chart
//! bound to the cells I think it is?". This module answers exactly those
//! questions as DATA, so self-verification is an assertion (`problems ==
//! []`) instead of a guess.
//!
//! Two rules keep it honest:
//!
//! 1. It computes no cell values. Every number and string it reports comes
//!    from the projection as IronCalc already produced it, read through the
//!    same [`super::spreadsheet_grid::fetch_range`] window the grid itself
//!    consumes. A second query path would let this report drift from what
//!    the user sees, which would make the tool worse than useless.
//! 2. Layout answers are ESTIMATES and say so. The renderer measures no
//!    text (it uses CSS `truncate` and spill spans), so a pixel-exact
//!    answer does not exist. The constants below mirror the frontend's
//!    autofit math so the two agree by construction.
//!
//! The response envelope (`artifact` / `summary` / `problems` / `truncated`
//! / `notes` plus at most two format-specific payload arrays) is fixed
//! across artifact kinds: a future DOCX or HTML `inspect` fills the same
//! keys with its own primitives, so an agent learns one shape once.

use serde::Serialize;

use crate::sheet_core::a1::{column_label_one_based, parse_a1_range, parse_cell_ref};

use super::spreadsheet_grid::{column_text_extents, fetch_range, SpreadsheetGridCell};
use super::spreadsheet_model::{list_model_charts, model_sheet_names, model_title};
use crate::sheet_core::ops::{
    SpreadsheetCellStyleState, SpreadsheetChartKind, SpreadsheetChartState,
};

type StorageResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

// Layout constants come from `spreadsheet::render::tokens`, the ONLY copy
// covered by the TOKEN LOCK — a test that reads the TypeScript grid back and
// fails when a constant moves on one side. These were duplicated here with
// comments claiming they mirror the frontend, and nothing checked the claim.
use crate::sheet_core::tokens::{
    CELL_CHROME_PX as GRID_CELL_CHROME_PX, CELL_PX_PER_CHAR as GRID_CELL_PX_PER_CHAR,
    DEFAULT_COL_WIDTH_PX as GRID_DEFAULT_COL_WIDTH_PX,
};
/// How far the renderer scans for empty neighbours before giving up on a
/// spill. Mirrors the 32-column cap in `textOverflowWidth`.
const SPILL_SCAN_COLS: u32 = 32;

/// A line (row or column) needs this many non-empty cells before its modal
/// format is treated as an intended pattern worth linting against.
const MIN_LINE_CELLS: usize = 4;
/// Share of a line that must agree before the odd cell out is a finding.
const LINE_MAJORITY: f64 = 0.7;

const MAX_CELLS_HARD_CAP: usize = 1000;
const DEFAULT_MAX_CELLS: usize = 300;
const MAX_PROBLEMS: usize = 100;
const MAX_CHARTS: usize = 20;
const MAX_SERIES_POINTS: usize = 200;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectArtifact {
    pub kind: &'static str,
    pub model_id: String,
    pub title: String,
    pub scope: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectSummary {
    pub cells_inspected: usize,
    pub problems: usize,
    pub cell_error: usize,
    pub overflow: usize,
    pub format_outlier: usize,
    pub formula_outlier: usize,
    pub chart: usize,
    pub charts: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectProblem {
    pub kind: &'static str,
    pub severity: &'static str,
    pub at: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectFit {
    pub state: &'static str,
    pub text_px: f64,
    pub avail_px: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spill_cols: Option<u32>,
}

impl InspectFit {
    fn fits(&self) -> bool {
        self.state == "fits"
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectCell {
    #[serde(rename = "ref")]
    pub cell_ref: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#type: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub num_fmt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<SpreadsheetCellStyleState>,
    /// Omitted when the text fits its column; only spill and clipped cells
    /// carry layout figures.
    #[serde(skip_serializing_if = "InspectFit::fits")]
    pub fit: InspectFit,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectChartSeries {
    pub name: String,
    pub values_ref: String,
    pub point_count: usize,
    pub numeric_count: usize,
    pub values: Vec<Option<f64>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectChart {
    pub id: String,
    pub sheet: String,
    pub anchor: String,
    pub kind: SpreadsheetChartKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub categories_ref: Option<String>,
    pub series: Vec<InspectChartSeries>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectTruncated {
    pub cells: bool,
    pub problems: bool,
    pub charts: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetInspectReport {
    pub snapshot_id: Option<String>,
    pub ledger_seq: i64,
    pub ok: bool,
    pub artifact: InspectArtifact,
    pub summary: InspectSummary,
    pub problems: Vec<InspectProblem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cells: Option<Vec<InspectCell>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charts: Option<Vec<InspectChart>>,
    pub truncated: InspectTruncated,
    pub notes: Vec<String>,
}

/// What the caller asked to look at, already normalised.
#[derive(Debug, Clone)]
pub struct InspectRequest {
    pub model_id: String,
    pub sheet: Option<String>,
    pub range: Option<String>,
    pub max_cells: usize,
    pub include_cells: bool,
    pub include_charts: bool,
    pub include_outliers: bool,
}

impl InspectRequest {
    pub fn new(model_id: impl Into<String>) -> Self {
        Self {
            model_id: model_id.into(),
            sheet: None,
            range: None,
            max_cells: DEFAULT_MAX_CELLS,
            include_cells: true,
            include_charts: true,
            include_outliers: true,
        }
    }
}

/// Estimated rendered width of `chars` monospace glyphs, in px.
fn glyphs_width_px(chars: usize) -> f64 {
    chars as f64 * GRID_CELL_PX_PER_CHAR
}

/// Estimated rendered width of a cell's display text, in px.
fn text_width_px(text: &str) -> f64 {
    glyphs_width_px(text.chars().count())
}

/// Autofit bounds. Narrower than the minimum a column is unusable; past the
/// maximum one paragraph-length note would push the rest of the sheet off
/// screen, so that cell stays clipped and the overflow check keeps saying so.
pub const AUTOFIT_MIN_COL_WIDTH_PX: f64 = 40.0;
pub const AUTOFIT_MAX_COL_WIDTH_PX: f64 = 600.0;

/// Narrowest column width at which the overflow check in [`inspect_model`]
/// reports `chars` glyphs as "fits". Whole glyph pixels plus the chrome —
/// the frontend's `autofitColumnWidth` — so `width - chrome >= text_px`
/// holds exactly rather than within a float rounding error of 7.2.
fn width_to_fit_px(chars: usize) -> f64 {
    (glyphs_width_px(chars).ceil() + GRID_CELL_CHROME_PX)
        .clamp(AUTOFIT_MIN_COL_WIDTH_PX, AUTOFIT_MAX_COL_WIDTH_PX)
}

/// `(col, width px)` for every occupied column in `col_start..=col_end`
/// whose width an autofit would change. The overflow checker already knows
/// the width each cell needs; this is that same math turned into an answer
/// an operation can apply, so "autofit, then inspect" agrees by
/// construction. Empty columns keep their width.
pub fn autofit_column_widths(
    model_id: &str,
    sheet_name: &str,
    col_start: u32,
    col_end: u32,
) -> StorageResult<Vec<(u32, f64)>> {
    Ok(
        column_text_extents(model_id, sheet_name, col_start, col_end)?
            .into_iter()
            .filter_map(|extent| {
                let fit = width_to_fit_px(extent.max_chars);
                let current = extent.width_px.unwrap_or(GRID_DEFAULT_COL_WIDTH_PX);
                ((fit - current).abs() >= 0.5).then_some((extent.col, fit))
            })
            .collect(),
    )
}

/// Width of a column in px: its custom width when set, else the grid default.
fn column_width_px(widths: &[(u32, f64)], col: u32) -> f64 {
    widths
        .iter()
        .find(|(c, _)| *c == col)
        .map(|(_, w)| *w)
        .unwrap_or(GRID_DEFAULT_COL_WIDTH_PX)
}

/// Overflow message for clipped TEXT. It names the fix — a real run widened
/// by guesswork twice and still shipped clipped headers — except at the
/// autofit ceiling, where the advice could only loop.
fn clipped_text_message(cell_ref: &str, text: &str, column_px: f64) -> String {
    let fix = if column_px < AUTOFIT_MAX_COL_WIDTH_PX {
        "; use autofit_columns"
    } else {
        ""
    };
    format!("{cell_ref} text '{text}' is clipped in a {column_px:.0}px column{fix}.")
}

/// Whether a cell's text can visually spill into empty neighbours.
///
/// Mirrors the renderer: only plain text spills, and only when the cell has
/// no formula and no explicit horizontal alignment.
fn can_spill(cell: &SpreadsheetGridCell) -> bool {
    if cell.f.is_some() || cell.v.is_empty() {
        return false;
    }
    if cell
        .st
        .as_ref()
        .and_then(|style| style.al.as_ref())
        .and_then(|align| align.h.as_ref())
        .is_some()
    {
        return false;
    }
    matches!(cell.t, Some("s") | None)
}

fn a1(row: u32, col: u32) -> String {
    format!("{}{}", column_label_one_based(col as usize), row)
}

/// Signature used to decide whether a cell matches its line's intent.
/// Borders are deliberately excluded: header and total rows carry
/// intentional borders, so including them floods the report.
fn format_signature(cell: &SpreadsheetGridCell) -> String {
    let style = cell.st.as_ref();
    let bold = style.and_then(|s| s.b).unwrap_or(false);
    let italic = style.and_then(|s| s.i).unwrap_or(false);
    let fc = style.and_then(|s| s.fc.clone()).unwrap_or_default();
    let bg = style.and_then(|s| s.bg.clone()).unwrap_or_default();
    let align = style
        .and_then(|s| s.al.as_ref())
        .and_then(|a| a.h.clone())
        .unwrap_or_default();
    format!(
        "{}|{bold}|{italic}|{fc}|{bg}|{align}",
        cell.nf.clone().unwrap_or_default()
    )
}

/// Modal signature of a line plus how many cells share it.
fn modal_signature(signatures: &[String]) -> Option<(String, usize)> {
    let mut best: Option<(String, usize)> = None;
    for candidate in signatures {
        let count = signatures.iter().filter(|s| *s == candidate).count();
        if best
            .as_ref()
            .is_none_or(|(_, best_count)| count > *best_count)
        {
            best = Some((candidate.clone(), count));
        }
    }
    best
}

/// Coerce a display string to a number the way the chart pipeline does.
/// Mirrors `numericCellValue` in `spreadsheetChartVega.ts`.
pub(crate) fn numeric_cell_value(text: &str, value_type: Option<&str>) -> Option<f64> {
    if matches!(value_type, Some("e")) {
        return None;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("true") {
        return Some(1.0);
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return Some(0.0);
    }
    let (body, negate) = match trimmed.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        Some(inner) => (inner, true),
        None => (trimmed, false),
    };
    let percent = body.ends_with('%');
    let body = body.strip_suffix('%').unwrap_or(body);
    let cleaned: String = body
        .chars()
        .filter(|c| !matches!(c, '$' | ',' | ' ' | '\u{a0}'))
        .collect();
    let parsed = cleaned.parse::<f64>().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    let parsed = if percent { parsed / 100.0 } else { parsed };
    Some(if negate { -parsed } else { parsed })
}

/// Build the inspect report for one model/sheet/range.
pub fn inspect_model(request: &InspectRequest) -> StorageResult<SpreadsheetInspectReport> {
    let workbook_owner = super::spreadsheet_access::owner(&request.model_id);
    let _access = workbook_owner.lock();
    let (snapshot_id, ledger_seq) =
        super::spreadsheet_model::model_ledger_identity(&request.model_id)?;
    let sheet_names = model_sheet_names(&request.model_id)?;
    if sheet_names.is_empty() {
        return Err(format!("Model {} has no sheets.", request.model_id).into());
    }

    // A sheet named inside the range ("Model!A1:C9") wins over the `sheet`
    // argument only when `sheet` was not given, so an explicit argument is
    // never silently ignored.
    let (range_sheet, range_body) = match request.range.as_deref() {
        Some(range) => match range.rsplit_once('!') {
            Some((sheet, body)) => (
                Some(sheet.trim().trim_matches('\'').to_string()),
                Some(body),
            ),
            None => (None, Some(range)),
        },
        None => (None, None),
    };

    let wanted_sheet = request.sheet.clone().or(range_sheet);
    let sheet_index = match wanted_sheet {
        Some(name) => sheet_names
            .iter()
            .position(|candidate| candidate.eq_ignore_ascii_case(name.trim()))
            .ok_or_else(|| {
                format!(
                    "Sheet '{}' not found. This model has: {}.",
                    name.trim(),
                    sheet_names.join(", ")
                )
            })? as u32,
        None => 0,
    };

    // One probe read resolves the sheet's occupied extents so an omitted
    // range can default to "everything the sheet actually uses".
    let probe = fetch_range(&request.model_id, sheet_index, 1, 1, 1, 1)?;
    let (mut row_start, mut row_end, mut col_start, mut col_end) = match range_body {
        Some(body) => {
            // parse_cell_ref yields (COLUMN, row) — see a1.rs, and every
            // other caller in the tree. Naming the halves the other way
            // round transposes the range: 'A1:H40' would inspect rows 1-8
            // and columns 1-40.
            let ((c1, r1), (c2, r2)) = parse_a1_range(body)
                .or_else(|| parse_cell_ref(body).map(|cell| (cell, cell)))
                .ok_or_else(|| {
                    format!("Could not parse range '{body}'. Use A1 form, e.g. 'A1:H40'.")
                })?;
            (r1 as u32, r2 as u32, c1 as u32, c2 as u32)
        }
        None => (1, probe.total_rows.max(1), 1, probe.total_cols.max(1)),
    };
    if row_end < row_start {
        std::mem::swap(&mut row_start, &mut row_end);
    }
    if col_end < col_start {
        std::mem::swap(&mut col_start, &mut col_end);
    }
    row_start = row_start.max(1);
    col_start = col_start.max(1);

    let max_cells = request.max_cells.clamp(1, MAX_CELLS_HARD_CAP);
    let mut notes: Vec<String> = Vec::new();
    let mut truncated = InspectTruncated::default();

    // Clamp the requested rectangle to the cell budget rather than erroring:
    // an agent that hits an error mid-verification tends to stop verifying.
    let requested_cells = (row_end - row_start + 1) as usize * (col_end - col_start + 1) as usize;
    if requested_cells > max_cells {
        let cols = (col_end - col_start + 1) as usize;
        let allowed_rows = (max_cells / cols.max(1)).max(1) as u32;
        let clamped_end = row_start + allowed_rows - 1;
        if clamped_end < row_end {
            row_end = clamped_end;
            truncated.cells = true;
            notes.push(format!(
                "Range clamped to {} rows to stay within maxCells={max_cells}; narrow 'range' or raise 'maxCells' for the rest.",
                allowed_rows
            ));
        }
    }

    // Extend the read 32 columns right so the spill scan at the right edge
    // sees real neighbours instead of guessing.
    let scan_col_end = (col_end + SPILL_SCAN_COLS).min(probe.total_cols.max(col_end));
    let window = fetch_range(
        &request.model_id,
        sheet_index,
        row_start,
        row_end,
        col_start,
        scan_col_end,
    )?;

    let sheet_name = window.sheet_name.clone();
    let widths: Vec<(u32, f64)> = window.col_widths.iter().map(|w| (w.c, w.w)).collect();

    let mut problems: Vec<InspectProblem> = Vec::new();
    let mut cells: Vec<InspectCell> = Vec::new();
    let mut summary = InspectSummary::default();

    // Index the window so neighbour lookups during the spill scan are cheap.
    let occupied: std::collections::HashMap<(u32, u32), &SpreadsheetGridCell> = window
        .cells
        .iter()
        .map(|cell| ((cell.r, cell.c), cell))
        .collect();

    for cell in window.cells.iter() {
        if cell.c < col_start || cell.c > col_end {
            continue; // scan-only column, not part of the requested rectangle
        }
        let cell_ref = a1(cell.r, cell.c);
        let qualified = format!("{sheet_name}!{cell_ref}");

        if matches!(cell.t, Some("e")) {
            summary.cell_error += 1;
            problems.push(InspectProblem {
                kind: "cellError",
                severity: "error",
                at: qualified.clone(),
                message: match cell.f.as_deref() {
                    Some(formula) => {
                        format!("{cell_ref} evaluates to {} (formula {formula}).", cell.v)
                    }
                    None => format!("{cell_ref} holds the error value {}.", cell.v),
                },
            });
        }

        let avail_px = (column_width_px(&widths, cell.c) - GRID_CELL_CHROME_PX).max(0.0);
        let text_px = text_width_px(&cell.v);
        let mut spill_cols = None;
        let state = if cell.v.is_empty() || text_px <= avail_px {
            "fits"
        } else if can_spill(cell) {
            // Count consecutive empty neighbours the text can spill across.
            let mut span = 0u32;
            let mut width = avail_px;
            for next in (cell.c + 1)..=(cell.c + SPILL_SCAN_COLS) {
                match occupied.get(&(cell.r, next)) {
                    Some(neighbour) if !neighbour.v.is_empty() => break,
                    _ => {
                        span += 1;
                        width += column_width_px(&widths, next);
                        if width >= text_px {
                            break;
                        }
                    }
                }
            }
            spill_cols = Some(span);
            if width >= text_px {
                "spill"
            } else {
                "clipped"
            }
        } else {
            "clipped"
        };

        if state == "clipped" {
            summary.overflow += 1;
            let numeric = matches!(cell.t, Some("n") | Some("b") | Some("e")) || cell.f.is_some();
            problems.push(InspectProblem {
                kind: "overflow",
                severity: if numeric { "error" } else { "warning" },
                at: qualified.clone(),
                message: if numeric {
                    format!(
                        "{cell_ref} renders '{}' (~{:.0}px) in a {:.0}px column with no room to spill; Excel would show ####. Widen column {} or shorten the number format.",
                        cell.v,
                        text_px,
                        avail_px + GRID_CELL_CHROME_PX,
                        column_label_one_based(cell.c as usize)
                    )
                } else {
                    clipped_text_message(&cell_ref, &cell.v, avail_px + GRID_CELL_CHROME_PX)
                },
            });
        } else if state == "spill" {
            summary.overflow += 1;
            problems.push(InspectProblem {
                kind: "overflow",
                severity: "warning",
                at: qualified.clone(),
                message: format!(
                    "{cell_ref} text overflows its column and paints across {} empty column(s).",
                    spill_cols.unwrap_or(0)
                ),
            });
        }

        if request.include_cells {
            cells.push(InspectCell {
                cell_ref,
                text: cell.v.clone(),
                r#type: cell.t,
                formula: cell.f.clone(),
                num_fmt: cell.nf.clone(),
                style: cell.st.clone(),
                fit: InspectFit {
                    state,
                    text_px,
                    avail_px,
                    spill_cols,
                },
            });
        }
        summary.cells_inspected += 1;
    }

    if request.include_outliers {
        detect_line_outliers(
            &window.cells,
            col_start,
            col_end,
            &sheet_name,
            &mut problems,
            &mut summary,
        );
    }

    let mut charts_out: Option<Vec<InspectChart>> = None;
    if request.include_charts {
        let charts = list_model_charts(&request.model_id)?;
        let mut built: Vec<InspectChart> = Vec::new();
        for chart in charts.into_iter().filter(|c| c.sheet_name == sheet_name) {
            if built.len() >= MAX_CHARTS {
                truncated.charts = true;
                break;
            }
            built.push(build_chart(
                &request.model_id,
                sheet_index,
                &sheet_name,
                &chart,
                &mut problems,
                &mut summary,
            )?);
        }
        summary.charts = built.len();
        charts_out = Some(built);
    }

    summary.problems = problems.len();
    // Errors before warnings so a cap never hides the worst finding.
    problems.sort_by_key(|p| if p.severity == "error" { 0 } else { 1 });
    if problems.len() > MAX_PROBLEMS {
        problems.truncate(MAX_PROBLEMS);
        truncated.problems = true;
    }

    notes.push(
        "inspect reports the projected model only — not fonts, themes, conditional formats, images, or merged cells. Width/overflow figures are estimates from the grid's own autofit math. An empty 'problems' list means no defect this tool can see, not 'looks good'."
            .to_string(),
    );

    Ok(SpreadsheetInspectReport {
        snapshot_id,
        ledger_seq,
        ok: true,
        artifact: InspectArtifact {
            kind: "spreadsheet",
            model_id: request.model_id.clone(),
            title: model_title(&request.model_id).unwrap_or_default(),
            scope: format!(
                "{sheet_name}!{}:{}",
                a1(row_start, col_start),
                a1(row_end, col_end)
            ),
        },
        summary,
        problems,
        cells: request.include_cells.then_some(cells),
        charts: charts_out,
        truncated,
        notes,
    })
}

/// Flag cells that break their row's or column's established pattern —
/// the "someone typed over a formula" and "one cell lost its number
/// format" defects, which are exactly what an agent's own edits cause.
fn detect_line_outliers(
    window_cells: &[SpreadsheetGridCell],
    col_start: u32,
    col_end: u32,
    sheet_name: &str,
    problems: &mut Vec<InspectProblem>,
    summary: &mut InspectSummary,
) {
    let in_scope: Vec<&SpreadsheetGridCell> = window_cells
        .iter()
        .filter(|cell| cell.c >= col_start && cell.c <= col_end && !cell.v.is_empty())
        .collect();

    let mut lines: std::collections::BTreeMap<(bool, u32), Vec<&SpreadsheetGridCell>> =
        std::collections::BTreeMap::new();
    for cell in in_scope {
        lines.entry((true, cell.r)).or_default().push(cell);
        lines.entry((false, cell.c)).or_default().push(cell);
    }

    for ((is_row, index), members) in lines {
        if members.len() < MIN_LINE_CELLS {
            continue;
        }
        let label = if is_row {
            format!("row {index}")
        } else {
            format!("column {}", column_label_one_based(index as usize))
        };

        let signatures: Vec<String> = members.iter().map(|c| format_signature(c)).collect();
        if let Some((modal, count)) = modal_signature(&signatures) {
            if (count as f64) / (members.len() as f64) >= LINE_MAJORITY {
                for (cell, signature) in members.iter().zip(signatures.iter()) {
                    if *signature != modal {
                        summary.format_outlier += 1;
                        problems.push(InspectProblem {
                            kind: "formatOutlier",
                            severity: "warning",
                            at: format!("{sheet_name}!{}", a1(cell.r, cell.c)),
                            message: format!(
                                "{} breaks the formatting shared by {count}/{} cells in {label}.",
                                a1(cell.r, cell.c),
                                members.len()
                            ),
                        });
                    }
                }
            }
        }

        // A constant sitting in a line that is otherwise formulas is the
        // classic hardcode-over-a-formula defect.
        let formula_count = members.iter().filter(|c| c.f.is_some()).count();
        if formula_count >= MIN_LINE_CELLS
            && (formula_count as f64) / (members.len() as f64) >= LINE_MAJORITY
        {
            for cell in members.iter().filter(|c| c.f.is_none()) {
                if matches!(cell.t, Some("n")) {
                    summary.formula_outlier += 1;
                    problems.push(InspectProblem {
                        kind: "formulaOutlier",
                        severity: "warning",
                        at: format!("{sheet_name}!{}", a1(cell.r, cell.c)),
                        message: format!(
                            "{} holds the hardcoded value '{}' while {formula_count}/{} cells in {label} are formulas.",
                            a1(cell.r, cell.c),
                            cell.v,
                            members.len()
                        ),
                    });
                }
            }
        }
    }
}

/// Resolve a chart's series back to the cells it plots, so the agent can
/// confirm the picture matches the numbers.
fn build_chart(
    model_id: &str,
    sheet_index: u32,
    sheet_name: &str,
    chart: &SpreadsheetChartState,
    problems: &mut Vec<InspectProblem>,
    summary: &mut InspectSummary,
) -> StorageResult<InspectChart> {
    let mut series_out = Vec::new();
    for series in chart.spec.series.iter() {
        let values_ref = series.values.clone();
        let series_name = series.name.clone().unwrap_or_else(|| values_ref.clone());
        let (values, numeric_count) =
            read_series_values(model_id, sheet_index, &values_ref).unwrap_or_default();
        let point_count = values.len();
        if point_count == 0 || numeric_count == 0 {
            summary.chart += 1;
            problems.push(InspectProblem {
                kind: "chartSeriesEmpty",
                severity: "error",
                at: format!("{sheet_name}!{}", chart.anchor_cell),
                message: format!(
                    "Chart '{}' series '{series_name}' resolves to no numeric points from {values_ref}; it will render blank.",
                    chart.id
                ),
            });
        }
        series_out.push(InspectChartSeries {
            name: series_name,
            values_ref,
            point_count,
            numeric_count,
            values,
        });
    }

    Ok(InspectChart {
        id: chart.id.clone(),
        sheet: chart.sheet_name.clone(),
        anchor: chart.anchor_cell.clone(),
        kind: chart.spec.kind,
        categories_ref: chart.spec.categories.clone(),
        series: series_out,
    })
}

/// Read a chart series range and coerce it the way the chart renderer does.
fn read_series_values(
    model_id: &str,
    sheet_index: u32,
    reference: &str,
) -> Option<(Vec<Option<f64>>, usize)> {
    let body = reference
        .rsplit_once('!')
        .map(|(_, b)| b)
        .unwrap_or(reference);
    let ((c1, r1), (c2, r2)) =
        parse_a1_range(body).or_else(|| parse_cell_ref(body).map(|cell| (cell, cell)))?;
    let window = fetch_range(
        model_id,
        sheet_index,
        r1 as u32,
        r2 as u32,
        c1 as u32,
        c2 as u32,
    )
    .ok()?;
    let mut values: Vec<Option<f64>> = Vec::new();
    let mut numeric = 0usize;
    for cell in window.cells.iter().take(MAX_SERIES_POINTS) {
        let parsed = numeric_cell_value(&cell.v, cell.t);
        if parsed.is_some() {
            numeric += 1;
        }
        values.push(parsed);
    }
    Some((values, numeric))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_coercion_matches_the_chart_renderer() {
        assert_eq!(numeric_cell_value("1,234.5", Some("n")), Some(1234.5));
        assert_eq!(numeric_cell_value("$42", Some("n")), Some(42.0));
        assert_eq!(numeric_cell_value("(5)", Some("n")), Some(-5.0));
        assert_eq!(numeric_cell_value("10%", Some("s")), Some(0.1));
        assert_eq!(numeric_cell_value("TRUE", Some("b")), Some(1.0));
        // Errors and prose never become silent zeros.
        assert_eq!(numeric_cell_value("#DIV/0!", Some("e")), None);
        assert_eq!(numeric_cell_value("north", Some("s")), None);
        assert_eq!(numeric_cell_value("", None), None);
    }

    #[test]
    fn a_fitting_cell_omits_its_fit_record() {
        let cell = |state| InspectCell {
            cell_ref: "A1".to_string(),
            text: "Revenue".to_string(),
            r#type: Some("s"),
            formula: None,
            num_fmt: None,
            style: None,
            fit: InspectFit {
                state,
                text_px: 50.4,
                avail_px: 17.0,
                spill_cols: None,
            },
        };
        let fits = serde_json::to_value(cell("fits")).unwrap();
        assert!(fits.get("fit").is_none(), "{fits}");
        let clipped = serde_json::to_value(cell("clipped")).unwrap();
        assert_eq!(clipped["fit"]["state"], "clipped");
    }

    #[test]
    fn column_width_falls_back_to_the_grid_default() {
        let widths = vec![(2u32, 40.0f64)];
        assert_eq!(column_width_px(&widths, 2), 40.0);
        assert_eq!(column_width_px(&widths, 3), GRID_DEFAULT_COL_WIDTH_PX);
    }

    #[test]
    fn text_width_uses_the_frontend_glyph_estimate() {
        // 10 glyphs at the grid's 7.2px monospace estimate.
        assert!((text_width_px("1234567890") - 72.0).abs() < f64::EPSILON);
    }

    #[test]
    fn a_fitted_width_always_passes_the_overflow_check() {
        // The checker's own predicate, for every glyph count up to the
        // ceiling: 7.2 is not exactly representable, so a width computed as
        // `text_px + chrome` can land a rounding error short of "fits".
        let widest = ((AUTOFIT_MAX_COL_WIDTH_PX - GRID_CELL_CHROME_PX) / GRID_CELL_PX_PER_CHAR)
            .floor() as usize;
        for chars in 0..=widest {
            let width = width_to_fit_px(chars);
            assert!(
                glyphs_width_px(chars) <= width - GRID_CELL_CHROME_PX,
                "{chars} glyphs must fit a {width}px column"
            );
            assert!((AUTOFIT_MIN_COL_WIDTH_PX..=AUTOFIT_MAX_COL_WIDTH_PX).contains(&width));
        }
        // Tight, not merely sufficient: 11 glyphs = ceil(79.2)px + 26px chrome.
        assert_eq!(width_to_fit_px(11), 106.0);
        assert_eq!(width_to_fit_px(1), AUTOFIT_MIN_COL_WIDTH_PX);
        assert_eq!(width_to_fit_px(5_000), AUTOFIT_MAX_COL_WIDTH_PX);
    }

    #[test]
    fn clipped_text_names_autofit_until_the_autofit_ceiling() {
        let message = clipped_text_message("C3", "Net revenue", 89.0);
        assert_eq!(
            message,
            "C3 text 'Net revenue' is clipped in a 89px column; use autofit_columns."
        );
        // At the ceiling autofit cannot widen further; advising it would loop.
        let capped = clipped_text_message("C3", "a very long note", AUTOFIT_MAX_COL_WIDTH_PX);
        assert!(!capped.contains("autofit_columns"), "{capped}");
    }

    #[test]
    fn modal_signature_finds_the_dominant_pattern() {
        let signatures = vec![
            "a".to_string(),
            "a".to_string(),
            "a".to_string(),
            "b".to_string(),
        ];
        let (modal, count) = modal_signature(&signatures).expect("a modal signature");
        assert_eq!(modal, "a");
        assert_eq!(count, 3);
    }
}
