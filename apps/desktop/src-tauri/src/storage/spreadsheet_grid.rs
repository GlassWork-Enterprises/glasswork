//! Windowed grid projection for the Workbench spreadsheet viewport.
//!
//! `project_model` materializes whole sheets; a virtualized grid must not.
//! This module serves one viewport window as sparse cells plus the sheet's
//! total extents so the grid can size its scrollbars. The response shape is
//! designed to survive the planned canvas renderer unchanged.

use crate::sheet_core::a1::parse_cell_ref;
use duckdb::params as duck_params;
use serde::Serialize;
use serde_json::Value;

use super::spreadsheet_model::{
    cell_style_extents, cell_styles_for_range, column_widths_for_sheet, get_model_record,
    open_duckdb, row_heights_for_sheet, sheet_freeze_panes_in_order, sheet_names_in_order,
    sheet_tab_colors_in_order, SpreadsheetSheetFreezePanes,
};
use crate::sheet_core::ops::SpreadsheetCellStyleState;

type StorageResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Hard per-request window bounds. A 512x128 window is ~4x the largest
/// plausible visible viewport; anything larger means a caller bug, and
/// clamping (reflected in the response) beats materializing a whole sheet.
const MAX_WINDOW_ROWS: u32 = 512;
const MAX_WINDOW_COLS: u32 = 128;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetGridCell {
    pub r: u32,
    pub c: u32,
    pub v: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f: Option<String>,
    /// Number-format code (e.g. `"0%"`). `v` is already engine-formatted;
    /// this rides along so the grid can render/format-cycle later.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nf: Option<String>,
    /// Value type discriminant: `"n"` number, `"b"` bool, `"e"` error,
    /// `"s"` text. Retained from source/engine kind alongside `value_json` so the grid
    /// styles by actual type, not appearance — quote-prefixed text like
    /// `'10%` displays as a number but stays `"s"`. Legacy rows without a
    /// typed value are text unless they hold a formula (then unknown and
    /// omitted).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub t: Option<&'static str>,
    /// Cell style (`fc` font color, `b` bold, `bg` fill), present only when
    /// the cell holds one. A styled EMPTY cell (no content row) still gets
    /// a window entry so the grid can render its fill.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub st: Option<SpreadsheetCellStyleState>,
    /// User-input form of the stored value ("5.3" when the display rounds
    /// to "5"). Formula bar / edit drafts read this; `v` is display-only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
    /// Click-through provenance attached to this exact cell. Kept compact
    /// enough to ride viewport fetches; the grid opens the URI/anchor only
    /// when the user clicks the source chip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub src: Option<SpreadsheetGridCellSource>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetGridCellSource {
    pub id: String,
    pub title: String,
    pub retrieved_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
}

/// Whether a stored value is an error display the engine renders for
/// `CellScalar::Error`: an Excel error literal or an engine-private failure
/// marker. This recognizes code spelling only: callers classifying a cell
/// must also check its retained kind, since literal text may use the same code.
pub(crate) fn is_cell_error(value: &str) -> bool {
    let value = value.trim().to_ascii_uppercase();
    crate::calc::is_excel_error_literal(&value) || crate::calc::is_engine_private_failure(&value)
}

/// The user-input form of a stored value: what the formula bar should show
/// and what re-committing unchanged must round-trip. Numbers render as
/// canonical decimals (serde preserves what the engine stored — no display
/// format applied), booleans as TRUE/FALSE, text as itself. `None` for
/// null/containers (no raw form).
pub(crate) fn raw_input_of_json(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Number(number) => Some(number.to_string()),
        serde_json::Value::Bool(true) => Some("TRUE".to_string()),
        serde_json::Value::Bool(false) => Some("FALSE".to_string()),
        serde_json::Value::String(text) => Some(text.clone()),
        _ => None,
    }
}

/// JSON primitives distinguish text, numbers and booleans. Errors need the
/// retained/engine value type: literal "#VALUE!" is also a JSON string.
pub(crate) fn value_type_of_json(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Number(_) => "n",
        serde_json::Value::Bool(_) => "b",
        _ => "s",
    }
}

/// Matches `-?\d+(\.\d+)?` only. Exponent forms ("1E5") and leading `+`
/// ("+5") are TEXT: feeding them raw would rehydrate "1E5" as 100000.
/// Used only at display-only import boundaries; never reinterpret typed text.
pub(crate) fn is_plain_number(text: &str) -> bool {
    let trimmed = text.trim();
    let unsigned = trimmed.strip_prefix('-').unwrap_or(trimmed);
    let (integer, fraction) = match unsigned.split_once('.') {
        Some((integer, fraction)) => (integer, Some(fraction)),
        None => (unsigned, None),
    };
    let all_digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    all_digits(integer)
        && fraction.is_none_or(all_digits)
        && trimmed
            .parse::<f64>()
            .map(|value| value.is_finite())
            .unwrap_or(false)
}

/// CSV and legacy rows have no scalar types. Infer only unambiguous decimal
/// numbers; preserve leading-zero identifiers, padding and long digit strings.
/// A typed XLSX source value always takes precedence over this fallback.
pub(crate) fn value_from_legacy_display(text: &str) -> serde_json::Value {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let integer = unsigned.split('.').next().unwrap_or_default();
    let significant_digits = unsigned.bytes().filter(u8::is_ascii_digit).count();
    if text.trim() == text
        && is_plain_number(text)
        && (integer == "0" || !integer.starts_with('0'))
        && significant_digits <= 15
    {
        if let Ok(number) = serde_json::from_str::<serde_json::Number>(text) {
            return serde_json::Value::Number(number);
        }
    }
    serde_json::Value::String(text.to_string())
}

/// Derive the `t` discriminant from a cell's stored `value_json` (typed
/// since the live-apply work; see `SpreadsheetGridCell::t` for the legacy
/// fallback rules).
fn cell_value_type(
    value_json: Option<&str>,
    has_formula: bool,
    value_type: Option<&str>,
) -> Option<&'static str> {
    if let Some(kind) = retained_value_type(value_type) {
        return Some(kind);
    }
    let typed = value_json
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .map(|value| value_type_of_json(&value));
    match typed {
        Some(kind) => Some(kind),
        // Legacy string-only rows: display text without a typed value is
        // text; a formula's result type is unknowable without the value.
        None if has_formula => None,
        None => Some("s"),
    }
}

pub(crate) fn retained_value_type(value_type: Option<&str>) -> Option<&'static str> {
    match value_type {
        Some("n") => Some("n"),
        Some("b") => Some("b"),
        Some("s") => Some("s"),
        Some("e") => Some("e"),
        _ => None,
    }
}

/// One custom column width: `c` 1-based column, `w` engine pixels.
#[derive(Debug, Clone, Serialize)]
pub struct SpreadsheetGridColWidth {
    pub c: u32,
    pub w: f64,
}

/// One custom row height: `r` 1-based row, `h` engine pixels.
#[derive(Debug, Clone, Serialize)]
pub struct SpreadsheetGridRowHeight {
    pub r: u32,
    pub h: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetGridRange {
    pub ledger_seq: i64,
    /// Immutable state served by this range; required for a guarded edit.
    pub snapshot_id: Option<String>,
    pub model_id: String,
    pub sheet_index: u32,
    pub sheet_name: String,
    /// Canonical live workbook structure. Import-session JSON is only a
    /// historical snapshot and must never drive sheet insertion/naming.
    pub sheet_names: Vec<String>,
    pub sheet_tab_colors: Vec<SpreadsheetGridSheetTabColor>,
    pub sheet_freeze_panes: Vec<SpreadsheetSheetFreezePanes>,
    /// Extents of occupied cells in the whole sheet (1-based, inclusive).
    pub total_rows: u32,
    pub total_cols: u32,
    /// The window actually served, after clamping (1-based, inclusive).
    pub row_start: u32,
    pub row_end: u32,
    pub col_start: u32,
    pub col_end: u32,
    /// Sparse: only occupied cells inside the window.
    pub cells: Vec<SpreadsheetGridCell>,
    /// The sheet's COMPLETE custom-width list (not windowed): it is tiny
    /// compared to a cell window, and shipping it whole on every fetch is
    /// simpler than a separate call — each response fully replaces the
    /// grid's width cache for the sheet.
    pub col_widths: Vec<SpreadsheetGridColWidth>,
    /// The sheet's COMPLETE custom-height list, same contract as
    /// `col_widths`: each response fully replaces the grid's height cache.
    pub row_heights: Vec<SpreadsheetGridRowHeight>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetGridSheetTabColor {
    pub sheet_name: String,
    pub color: Option<String>,
}

/// Resolve a caller's 0-based sheet ORDINAL (frontend tab order) to
/// (sheet_id, name), positionally via ORDER BY + OFFSET. The stored
/// `sheets.sheet_index` column is 1-based — do NOT "simplify" this to
/// `WHERE sheet_index = ?`, it would be off by one.
fn resolve_sheet(
    conn: &duckdb::Connection,
    model_id: &str,
    sheet_index: u32,
) -> StorageResult<(String, String)> {
    conn.query_row(
        "SELECT id, name FROM sheets
         WHERE model_id = ?1
         ORDER BY sheet_index
         LIMIT 1 OFFSET ?2",
        duck_params![model_id, sheet_index as i64],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )
    .map_err(|_| format!("Sheet index {sheet_index} not found for model {model_id}").into())
}

/// Target of a Ctrl/Cmd+Arrow data-edge jump (Excel semantics).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetGridEdgeTarget {
    pub row: u32,
    pub col: u32,
    /// False when no occupied cell exists in the direction. The returned
    /// position is then the line start (up/left) or the caller's own cell
    /// (down/right) — the grid should jump to its VIRTUAL edge instead,
    /// which only the frontend knows.
    pub found_data: bool,
}

/// Excel data-edge jump along one axis. `occupied` is the sorted 1-based
/// positions of occupied cells on the line; `from` the current position.
/// Rules: standing inside a contiguous run with an occupied neighbor jumps
/// to the run's end; otherwise jump to the next occupied cell; otherwise
/// signal no-data (caller decides the edge).
fn edge_jump(occupied: &[u32], from: u32, forward: bool) -> (u32, bool) {
    let at = |p: u32| occupied.binary_search(&p).is_ok();
    let neighbor = if forward {
        from.checked_add(1)
    } else {
        from.checked_sub(1)
    };
    let Some(neighbor) = neighbor.filter(|n| *n >= 1) else {
        return (from.max(1), false);
    };
    if at(from) && at(neighbor) {
        // Walk to the end of the contiguous run.
        let mut position = neighbor;
        loop {
            let next = if forward {
                position + 1
            } else {
                position.saturating_sub(1)
            };
            if next < 1 || !at(next) {
                return (position, true);
            }
            position = next;
        }
    }
    let next_occupied = if forward {
        occupied.iter().copied().find(|p| *p > from)
    } else {
        occupied.iter().rev().copied().find(|p| *p < from)
    };
    match next_occupied {
        Some(position) => (position, true),
        None => ((if forward { from } else { 1 }), false),
    }
}

pub fn data_edge(
    model_id: &str,
    sheet_index: u32,
    row: u32,
    col: u32,
    direction: &str,
) -> StorageResult<SpreadsheetGridEdgeTarget> {
    if row == 0 || col == 0 {
        return Err("row and col are 1-based and must be >= 1.".into());
    }
    let (vertical, forward) = match direction {
        "up" => (true, false),
        "down" => (true, true),
        "left" => (false, false),
        "right" => (false, true),
        other => return Err(format!("Unknown direction: {other}").into()),
    };
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    // Applies commit atomically; the read-only clone serves the last
    // committed viewport until the post-commit event triggers a refresh.
    let conn = conn.read_lock();
    let (sheet_id, _) = resolve_sheet(&conn, &record.model_id, sheet_index)?;

    let (select, line) = if vertical {
        ("row_index", ("column_index", col))
    } else {
        ("column_index", ("row_index", row))
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT {select} FROM cells
         WHERE model_id = ?1 AND sheet_id = ?2 AND {} = ?3
           AND (COALESCE(display_value, '') <> '' OR COALESCE(formula, '') <> '')
         ORDER BY {select}",
        line.0
    ))?;
    let mut rows = stmt.query(duck_params![
        record.model_id.as_str(),
        sheet_id.as_str(),
        line.1 as i64,
    ])?;
    let mut occupied = Vec::new();
    while let Some(entry) = rows.next()? {
        let position: i64 = entry.get(0)?;
        if position >= 1 {
            occupied.push(position as u32);
        }
    }

    let from = if vertical { row } else { col };
    let (target, found_data) = edge_jump(&occupied, from, forward);
    Ok(SpreadsheetGridEdgeTarget {
        row: if vertical { target } else { row },
        col: if vertical { col } else { target },
        found_data,
    })
}

/// One occupied column as a column autofit sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct SpreadsheetColumnTextExtent {
    /// 1-based column index.
    pub col: u32,
    /// Characters in the column's longest display text.
    pub max_chars: usize,
    /// The column's custom width in px; `None` = the grid default.
    pub width_px: Option<f64>,
}

/// Longest display text of every occupied column in `col_start..=col_end`,
/// with its committed width. One aggregate over every row on purpose: a
/// `fetch_range` window stops at `MAX_WINDOW_ROWS`, and an autofit that
/// never saw row 513 would clip it. DuckDB's `length` counts code points,
/// the same unit as the overflow checker's `chars().count()`.
pub fn column_text_extents(
    model_id: &str,
    sheet_name: &str,
    col_start: u32,
    col_end: u32,
) -> StorageResult<Vec<SpreadsheetColumnTextExtent>> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.read_lock();
    let sheet_names = sheet_names_in_order(&conn, &record.model_id)?;
    // By exact NAME only. Write operations also accept a sheet's DuckDB id
    // for legacy parity; autofit is new and documents `sheet_name`, so an id
    // fails here with the list of names.
    let sheet_index = sheet_names
        .iter()
        .position(|candidate| candidate == sheet_name)
        .ok_or_else(|| {
            format!(
                "Sheet '{sheet_name}' not found. This model has: {}.",
                sheet_names.join(", ")
            )
        })?;
    let (sheet_id, _) = resolve_sheet(&conn, &record.model_id, sheet_index as u32)?;
    let widths = column_widths_for_sheet(&conn, &record.model_id, &sheet_id)?;

    let mut stmt = conn.prepare(
        "SELECT column_index, MAX(length(display_value))
         FROM cells
         WHERE model_id = ?1 AND sheet_id = ?2
           AND column_index BETWEEN ?3 AND ?4
           AND COALESCE(display_value, '') <> ''
         GROUP BY column_index
         ORDER BY column_index",
    )?;
    let mut rows = stmt.query(duck_params![
        record.model_id.as_str(),
        sheet_id.as_str(),
        col_start as i64,
        col_end as i64,
    ])?;
    let mut extents = Vec::new();
    while let Some(row) = rows.next()? {
        let col: i64 = row.get(0)?;
        let max_chars: i64 = row.get(1)?;
        extents.push(SpreadsheetColumnTextExtent {
            col: col.max(1) as u32,
            max_chars: max_chars.max(0) as usize,
            width_px: widths
                .iter()
                .find(|(width_col, _)| *width_col == col)
                .map(|(_, width)| *width),
        });
    }
    Ok(extents)
}

pub fn fetch_range(
    model_id: &str,
    sheet_index: u32,
    row_start: u32,
    row_end: u32,
    col_start: u32,
    col_end: u32,
) -> StorageResult<SpreadsheetGridRange> {
    let workbook_owner = super::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    if row_start == 0 || col_start == 0 {
        return Err("rowStart and colStart are 1-based and must be >= 1.".into());
    }
    if row_end < row_start || col_end < col_start {
        return Err("Range end must not precede range start.".into());
    }
    let row_end = row_end.min(row_start.saturating_add(MAX_WINDOW_ROWS - 1));
    let col_end = col_end.min(col_start.saturating_add(MAX_WINDOW_COLS - 1));

    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    // Applies commit atomically; the read-only clone serves the last
    // committed viewport until the post-commit event triggers a refresh.
    let conn = conn.read_lock();

    let (sheet_id, sheet_name) = resolve_sheet(&conn, &record.model_id, sheet_index)?;
    let sheet_names = sheet_names_in_order(&conn, &record.model_id)?;
    let sheet_tab_colors = sheet_tab_colors_in_order(&conn, &record.model_id)?
        .into_iter()
        .map(|(sheet_name, color)| SpreadsheetGridSheetTabColor { sheet_name, color })
        .collect();
    let sheet_freeze_panes = sheet_freeze_panes_in_order(&conn, &record.model_id)?;

    let (total_rows, total_cols) = conn.query_row(
        "SELECT COALESCE(MAX(row_index), 0), COALESCE(MAX(column_index), 0)
         FROM cells
         WHERE model_id = ?1 AND sheet_id = ?2",
        duck_params![record.model_id.as_str(), sheet_id.as_str()],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
    )?;

    // Style rows keyed by (row, col). Styled cells extend the sheet extents
    // too — a fill past the data edge must stay reachable by scrolling.
    let mut style_map: std::collections::HashMap<(u32, u32), SpreadsheetCellStyleState> =
        std::collections::HashMap::new();
    let (styled_max_row, styled_max_col) = cell_style_extents(&conn, &record.model_id, &sheet_id)?;
    for (cell_ref, style) in cell_styles_for_range(
        &conn,
        &record.model_id,
        &sheet_id,
        row_start as i64,
        row_end as i64,
        col_start as i64,
        col_end as i64,
    )? {
        let Some((col, row)) = parse_cell_ref(&cell_ref) else {
            continue;
        };
        style_map.insert((row as u32, col as u32), style.to_state());
    }
    let total_rows = total_rows.max(styled_max_row);
    let total_cols = total_cols.max(styled_max_col);

    let mut stmt = conn.prepare(
        "SELECT c.row_index, c.column_index, COALESCE(c.display_value, ''), c.formula,
                c.number_format, c.value_json, s.id, s.title, s.uri, s.source_type,
                s.anchor_json, s.excerpt, COALESCE(s.retrieved_at, s.created_at), c.value_type
         FROM cells c
         LEFT JOIN sources s ON s.model_id = c.model_id AND s.id = c.source_id
         WHERE c.model_id = ?1 AND c.sheet_id = ?2
           AND c.row_index BETWEEN ?3 AND ?4
           AND c.column_index BETWEEN ?5 AND ?6
         ORDER BY c.row_index, c.column_index",
    )?;
    let mut rows = stmt.query(duck_params![
        record.model_id.as_str(),
        sheet_id.as_str(),
        row_start as i64,
        row_end as i64,
        col_start as i64,
        col_end as i64,
    ])?;

    let mut cells = Vec::new();
    while let Some(row) = rows.next()? {
        let r: i64 = row.get(0)?;
        let c: i64 = row.get(1)?;
        let v: String = row.get(2)?;
        let f: Option<String> = row.get(3)?;
        let nf: Option<String> = row.get(4)?;
        let value_json: Option<String> = row.get(5)?;
        let source_id: Option<String> = row.get(6)?;
        let source_title: Option<String> = row.get(7)?;
        let source_uri: Option<String> = row.get(8)?;
        let source_type: Option<String> = row.get(9)?;
        let source_anchor: Option<String> = row.get(10)?;
        let source_excerpt: Option<String> = row.get(11)?;
        let source_retrieved_at: Option<String> = row.get(12)?;
        let f = f.filter(|formula| !formula.trim().is_empty());
        let value_type: Option<String> = row.get(13)?;
        let t = cell_value_type(value_json.as_deref(), f.is_some(), value_type.as_deref());
        let (r, c) = (r.max(1) as u32, c.max(1) as u32);
        let src = source_id.zip(source_title).zip(source_retrieved_at).map(
            |((id, title), retrieved_at)| SpreadsheetGridCellSource {
                id,
                title,
                retrieved_at,
                uri: source_uri.filter(|value| !value.trim().is_empty()),
                source_type: source_type.filter(|value| !value.trim().is_empty()),
                anchor: source_anchor
                    .as_deref()
                    .and_then(|raw| serde_json::from_str(raw).ok()),
                excerpt: source_excerpt.filter(|value| !value.trim().is_empty()),
            },
        );
        let raw = value_json
            .as_deref()
            .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
            .as_ref()
            .and_then(raw_input_of_json);
        cells.push(SpreadsheetGridCell {
            r,
            c,
            v,
            f,
            nf: nf.filter(|format| !format.trim().is_empty()),
            t,
            st: style_map.remove(&(r, c)),
            src,
            raw,
        });
    }
    // Styled cells with no content row: emit them (inside the window) as
    // empty cells carrying only `st`, then restore (row, col) ordering.
    let mut styled_only: Vec<(u32, u32)> = style_map
        .keys()
        .filter(|(r, c)| *r >= row_start && *r <= row_end && *c >= col_start && *c <= col_end)
        .copied()
        .collect();
    styled_only.sort_unstable();
    for (r, c) in styled_only {
        let st = style_map.remove(&(r, c));
        cells.push(SpreadsheetGridCell {
            r,
            c,
            v: String::new(),
            f: None,
            nf: None,
            t: None,
            st,
            src: None,
            raw: None,
        });
    }
    cells.sort_by_key(|cell| (cell.r, cell.c));

    let col_widths = column_widths_for_sheet(&conn, &record.model_id, &sheet_id)?
        .into_iter()
        .filter(|(col, _)| *col >= 1)
        .map(|(col, width)| SpreadsheetGridColWidth {
            c: col as u32,
            w: width,
        })
        .collect();

    let row_heights = row_heights_for_sheet(&conn, &record.model_id, &sheet_id)?
        .into_iter()
        .filter(|(row, _)| *row >= 1)
        .map(|(row, height)| SpreadsheetGridRowHeight {
            r: row as u32,
            h: height,
        })
        .collect();

    Ok(SpreadsheetGridRange {
        ledger_seq: super::spreadsheet_model::served_ledger_sequence(&conn, &record.model_id)?,
        snapshot_id: record.active_snapshot_id.clone(),
        model_id: record.model_id,
        sheet_index,
        sheet_name,
        sheet_names,
        sheet_tab_colors,
        sheet_freeze_panes,
        total_rows: total_rows.max(0) as u32,
        total_cols: total_cols.max(0) as u32,
        row_start,
        row_end,
        col_start,
        col_end,
        cells,
        col_widths,
        row_heights,
    })
}

#[cfg(test)]
mod tests {
    /// Every engine error code is recognized, including private markers,
    /// but its JSON string representation alone cannot prove it is an error.
    #[test]
    fn engine_error_codes_require_retained_type_to_classify_cells() {
        use crate::calc::{CalcEngine, CellScalar, IronCalcEngine};
        use serde_json::json;
        let mut engine = IronCalcEngine::new_empty().unwrap();
        let inputs = [
            "=_FV(\"META\",\"Price\")",
            "='[2]GAAP-Financials'!$E$5",
            "=NOPE((",
            "=1/0",
        ];
        for (index, input) in inputs.iter().enumerate() {
            engine.set_input(0, 1, index as i32 + 1, input).unwrap();
        }
        engine.evaluate();
        for (index, input) in inputs.iter().enumerate() {
            let CellScalar::Error(code) = engine.cell_value(0, 1, index as i32 + 1).unwrap() else {
                panic!("{input} did not evaluate to an error");
            };
            assert!(super::is_cell_error(&code), "{code}");
            assert_eq!(super::value_type_of_json(&json!(code)), "s", "{code}");
            let encoded = serde_json::to_string(&code).unwrap();
            assert_eq!(
                super::cell_value_type(Some(&encoded), true, Some("e")),
                Some("e")
            );
            assert_eq!(
                super::cell_value_type(Some(&encoded), true, Some("s")),
                Some("s")
            );
        }
        for display in ["#N/IMPL", "#CIRC!", " #n/a "] {
            assert!(super::is_cell_error(display), "{display}");
        }
        assert!(!super::is_cell_error("#hashtag"));
    }

    #[test]
    fn raw_input_round_trips_stored_values_without_display_formatting() {
        use serde_json::json;
        // The 5.3-under-integer-format case: display renders "5", raw must
        // stay "5.3" so editing surfaces round-trip the stored value.
        assert_eq!(
            super::raw_input_of_json(&json!(5.3)).as_deref(),
            Some("5.3")
        );
        assert_eq!(
            super::raw_input_of_json(&json!(true)).as_deref(),
            Some("TRUE")
        );
        assert_eq!(
            super::raw_input_of_json(&json!("'10%")).as_deref(),
            Some("'10%")
        );
        assert_eq!(super::raw_input_of_json(&json!(null)), None);
    }

    use super::*;
    use crate::storage::db::init_with_connection;
    use crate::storage::spreadsheet_model::{
        create_model, SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
    };
    use rusqlite::Connection;
    use std::collections::BTreeMap;
    use tempfile::tempdir;

    fn seeded_model(dir: &std::path::Path) -> String {
        let created = create_model(
            dir,
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Grid model".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Model".to_string(),
                    rows: (1..=40)
                        .map(|row| vec![format!("r{row}c1"), format!("r{row}c2"), String::new()])
                        .collect(),
                    formulas: BTreeMap::from([("B2".to_string(), "=A2".to_string())]),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        created.model_id
    }

    #[test]
    fn serves_a_window_with_extents_and_sparse_cells() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = seeded_model(dir.path());

        let range = fetch_range(&model_id, 0, 10, 12, 1, 2).unwrap();
        assert_eq!(range.sheet_name, "Model");
        assert_eq!(range.total_rows, 40);
        assert_eq!((range.row_start, range.row_end), (10, 12));
        // 3 rows x 2 occupied columns; the empty third column never appears.
        assert_eq!(range.cells.len(), 6);
        assert_eq!(range.cells[0].r, 10);
        assert_eq!(range.cells[0].v, "r10c1");
        assert!(range.cells.iter().all(|cell| cell.c <= 2));
    }

    #[test]
    fn every_window_carries_canonical_workbook_structure() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = seeded_model(dir.path());
        crate::spreadsheet::apply_operations(
            &model_id,
            "user",
            vec![
                crate::spreadsheet::ops::SpreadsheetModelOperation::AddSheet {
                    name: "Sheet2".to_string(),
                    index: None,
                },
            ],
        )
        .unwrap();
        crate::spreadsheet::apply_operations(
            &model_id,
            "user",
            vec![
                crate::spreadsheet::ops::SpreadsheetModelOperation::SetSheetTabColor {
                    name: "Sheet2".to_string(),
                    color: Some("#4472C4".to_string()),
                },
            ],
        )
        .unwrap();

        let range = fetch_range(&model_id, 0, 1, 2, 1, 2).unwrap();
        assert_eq!(range.sheet_names, vec!["Model", "Sheet2"]);
        assert_eq!(range.sheet_tab_colors.len(), 2);
        assert_eq!(range.sheet_tab_colors[1].sheet_name, "Sheet2");
        assert_eq!(range.sheet_tab_colors[1].color.as_deref(), Some("#4472C4"));

        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn includes_formulas_only_where_present() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = seeded_model(dir.path());

        let range = fetch_range(&model_id, 0, 1, 4, 1, 3).unwrap();
        let b2 = range
            .cells
            .iter()
            .find(|cell| cell.r == 2 && cell.c == 2)
            .unwrap();
        assert_eq!(b2.f.as_deref(), Some("=A2"));
        let a2 = range
            .cells
            .iter()
            .find(|cell| cell.r == 2 && cell.c == 1)
            .unwrap();
        assert_eq!(a2.f, None);
    }

    #[test]
    fn fetch_range_carries_number_formats() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = seeded_model(dir.path());

        // Type "10%" through the real edit path so the engine assigns a
        // percent format and the projection persists it.
        crate::spreadsheet::apply_operations(
            &model_id,
            "user",
            vec![
                crate::spreadsheet::ops::SpreadsheetModelOperation::SetCells {
                    sheet_name: "Model".to_string(),
                    cells: vec![crate::spreadsheet::ops::SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "D1".to_string(),
                        value: Some(serde_json::Value::String("10%".to_string())),
                        formula: None,
                        number_format: None,
                    }],
                },
            ],
        )
        .unwrap();

        let range = fetch_range(&model_id, 0, 1, 2, 1, 4).unwrap();
        let d1 = range
            .cells
            .iter()
            .find(|cell| cell.r == 1 && cell.c == 4)
            .unwrap();
        assert_eq!(d1.v, "10%");
        assert_eq!(d1.nf.as_deref(), Some("#,##0%"));
        // Unformatted cells omit nf entirely.
        let a1 = range
            .cells
            .iter()
            .find(|cell| cell.r == 1 && cell.c == 1)
            .unwrap();
        assert_eq!(a1.nf, None);

        crate::spreadsheet::evict_session(&model_id);
    }

    /// fetch_range ships the sheet's complete custom-width list on every
    /// window (it is tiny; each response replaces the grid's width cache).
    #[test]
    fn fetch_range_carries_column_widths() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = seeded_model(dir.path());

        // No custom widths yet.
        let range = fetch_range(&model_id, 0, 1, 2, 1, 2).unwrap();
        assert!(range.col_widths.is_empty());

        crate::spreadsheet::apply_operations(
            &model_id,
            "user",
            vec![
                crate::spreadsheet::ops::SpreadsheetModelOperation::SetColumnWidth {
                    sheet_name: "Model".to_string(),
                    col: 2,
                    width: 210.0,
                },
            ],
        )
        .unwrap();

        // The width list is not windowed: a window that excludes column 2
        // still carries it.
        let range = fetch_range(&model_id, 0, 1, 2, 3, 4).unwrap();
        assert_eq!(range.col_widths.len(), 1);
        assert_eq!(range.col_widths[0].c, 2);
        assert_eq!(range.col_widths[0].w, 210.0);

        crate::spreadsheet::evict_session(&model_id);
    }

    /// fetch_range ships the sheet's complete custom-height list on every
    /// window, same contract as the width list.
    #[test]
    fn fetch_range_carries_row_heights() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = seeded_model(dir.path());

        // No custom heights yet.
        let range = fetch_range(&model_id, 0, 1, 2, 1, 2).unwrap();
        assert!(range.row_heights.is_empty());

        crate::spreadsheet::apply_operations(
            &model_id,
            "user",
            vec![
                crate::spreadsheet::ops::SpreadsheetModelOperation::SetRowHeight {
                    sheet_name: "Model".to_string(),
                    row: 3,
                    height: 44.0,
                },
            ],
        )
        .unwrap();

        // The height list is not windowed: a window that excludes row 3
        // still carries it.
        let range = fetch_range(&model_id, 0, 10, 12, 1, 2).unwrap();
        assert_eq!(range.row_heights.len(), 1);
        assert_eq!(range.row_heights[0].r, 3);
        assert_eq!(range.row_heights[0].h, 44.0);

        crate::spreadsheet::evict_session(&model_id);
    }

    /// fetch_range carries `st` for styled cells, emits style-only entries
    /// for styled EMPTY cells inside the window (so fills render), and
    /// extends the sheet extents to cover styles past the data edge.
    #[test]
    fn fetch_range_carries_cell_styles() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = seeded_model(dir.path());

        use crate::sheet_core::ops::{
            SpreadsheetAlignDirective, SpreadsheetBorderDirective, SpreadsheetCellStyleEdit,
            SpreadsheetModelOperation,
        };
        crate::spreadsheet::apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCellStyles {
                sheet_name: "Model".to_string(),
                styles: vec![
                    SpreadsheetCellStyleEdit {
                        cell: "A1".to_string(),
                        font_color: Some(Some("#0000FF".to_string())),
                        bold: Some(Some(true)),
                        border: Some(Some(SpreadsheetBorderDirective {
                            edges: Some("bottom".to_string()),
                            style: Some("double".to_string()),
                            color: Some("#FF0000".to_string()),
                            ..Default::default()
                        })),
                        align: Some(Some(SpreadsheetAlignDirective {
                            h: Some(Some("center".to_string())),
                            v: None,
                        })),
                        ..Default::default()
                    },
                    // Styled EMPTY cell beyond the 40x2 data extents.
                    SpreadsheetCellStyleEdit {
                        cell: "E50".to_string(),
                        fill_color: Some(Some("#FFF2CC".to_string())),
                        ..Default::default()
                    },
                ],
            }],
        )
        .unwrap();

        let range = fetch_range(&model_id, 0, 1, 2, 1, 2).unwrap();
        let a1 = range
            .cells
            .iter()
            .find(|cell| cell.r == 1 && cell.c == 1)
            .unwrap();
        let st = a1.st.as_ref().expect("styled cell carries st");
        assert_eq!(st.fc.as_deref(), Some("#0000FF"));
        assert_eq!(st.b, Some(true));
        assert_eq!(st.bg, None);
        // Slice-2 wire parity: fetch_range carries bd/al like cells_updated.
        assert_eq!(
            serde_json::to_value(st.bd.as_ref().unwrap()).unwrap(),
            serde_json::json!({ "b": { "s": "double", "c": "#FF0000" } })
        );
        assert_eq!(
            serde_json::to_value(st.al.as_ref().unwrap()).unwrap(),
            serde_json::json!({ "h": "center" })
        );
        // Unstyled cells omit st entirely.
        let a2 = range
            .cells
            .iter()
            .find(|cell| cell.r == 2 && cell.c == 1)
            .unwrap();
        assert!(a2.st.is_none());
        // The styled empty cell extends the extents…
        assert_eq!((range.total_rows, range.total_cols), (50, 5));

        // …and appears as a style-only entry when the window covers it.
        let range = fetch_range(&model_id, 0, 49, 51, 4, 6).unwrap();
        assert_eq!(range.cells.len(), 1);
        let e50 = &range.cells[0];
        assert_eq!((e50.r, e50.c), (50, 5));
        assert_eq!(e50.v, "");
        assert_eq!(
            e50.st.as_ref().and_then(|st| st.bg.as_deref()),
            Some("#FFF2CC")
        );

        crate::spreadsheet::evict_session(&model_id);
    }

    /// Finding 4: the grid styles by stored value TYPE, not appearance —
    /// quote-prefixed text that displays like a number ("'10%") must be
    /// "s", real numbers "n", booleans "b", and formula errors "e".
    #[test]
    fn fetch_range_discriminates_cell_value_types() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = seeded_model(dir.path());

        use crate::sheet_core::ops::{SpreadsheetCellEdit, SpreadsheetModelOperation};
        let edit = |cell_ref: &str, value: Option<serde_json::Value>, formula: Option<&str>| {
            SpreadsheetCellEdit {
                cached_value_type: None,
                cell_ref: cell_ref.to_string(),
                value,
                formula: formula.map(ToOwned::to_owned),
                number_format: None,
            }
        };
        crate::spreadsheet::apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Model".to_string(),
                cells: vec![
                    edit("D1", Some(serde_json::json!(42)), None),
                    edit(
                        "E1",
                        Some(serde_json::Value::String("'10%".to_string())),
                        None,
                    ),
                    edit("F1", Some(serde_json::Value::Bool(true)), None),
                    edit("G1", None, Some("=1/0")),
                ],
            }],
        )
        .unwrap();

        let range = fetch_range(&model_id, 0, 1, 1, 1, 8).unwrap();
        let type_of = |col: u32| {
            range
                .cells
                .iter()
                .find(|cell| cell.r == 1 && cell.c == col)
                .and_then(|cell| cell.t)
        };
        assert_eq!(type_of(4), Some("n"));
        // Quote-prefixed text that LOOKS numeric stays text.
        let e1 = range
            .cells
            .iter()
            .find(|cell| cell.r == 1 && cell.c == 5)
            .unwrap();
        assert_eq!(e1.v, "10%");
        assert_eq!(e1.t, Some("s"));
        assert_eq!(type_of(6), Some("b"));
        assert_eq!(type_of(7), Some("e"));
        // Seeded text cells ("r1c1") are text too.
        assert_eq!(type_of(1), Some("s"));

        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn cell_value_type_handles_legacy_untyped_rows() {
        // Legacy rows without value_json: text unless a formula makes the
        // result type unknowable.
        assert_eq!(cell_value_type(None, false, None), Some("s"));
        assert_eq!(cell_value_type(None, true, None), None);
        // Primitive JSON provides scalar types; only retained kinds identify errors.
        assert_eq!(cell_value_type(Some("3.5"), false, None), Some("n"));
        assert_eq!(cell_value_type(Some("false"), true, None), Some("b"));
        assert_eq!(
            cell_value_type(Some("\"#DIV/0!\""), true, Some("e")),
            Some("e")
        );
        assert_eq!(
            cell_value_type(Some("\"#hashtag\""), false, None),
            Some("s")
        );
        assert_eq!(cell_value_type(Some("\"10%\""), false, None), Some("s"));
    }

    #[test]
    fn typed_strings_keep_their_type_and_display_only_imports_preserve_identifiers() {
        for text in [
            "00123",
            "389.9",
            "-42",
            "10%",
            "1,234",
            "1E5",
            "1234567890123456",
            " 42",
        ] {
            let encoded = serde_json::to_string(text).unwrap();
            assert_eq!(cell_value_type(Some(&encoded), false, None), Some("s"));
        }
        for text in ["00123", "-0042", "000.5", "1E5", "1234567890123456", " 42"] {
            assert_eq!(
                super::value_from_legacy_display(text),
                serde_json::json!(text)
            );
        }
        assert_eq!(
            super::value_from_legacy_display("389.9"),
            serde_json::json!(389.9)
        );
        assert_eq!(
            super::value_from_legacy_display("-42"),
            serde_json::json!(-42)
        );
    }

    #[test]
    fn edge_jump_matches_excel_semantics() {
        let occupied = &[2, 3, 4, 8, 9, 15];
        // Inside a run with occupied neighbor: jump to run end.
        assert_eq!(edge_jump(occupied, 2, true), (4, true));
        assert_eq!(edge_jump(occupied, 9, false), (8, true));
        // Occupied but neighbor empty: jump to next occupied cell.
        assert_eq!(edge_jump(occupied, 4, true), (8, true));
        assert_eq!(edge_jump(occupied, 15, false), (9, true));
        // Empty cell: jump to next occupied cell.
        assert_eq!(edge_jump(occupied, 6, true), (8, true));
        assert_eq!(edge_jump(occupied, 6, false), (4, true));
        // No data ahead: line start backward, stay put forward (frontend
        // extends to its virtual edge).
        assert_eq!(edge_jump(occupied, 15, true), (15, false));
        assert_eq!(edge_jump(occupied, 2, false), (1, false));
        assert_eq!(edge_jump(&[], 5, true), (5, false));
        assert_eq!(edge_jump(&[], 5, false), (1, false));
        assert_eq!(edge_jump(occupied, 1, false), (1, false));
    }

    #[test]
    fn data_edge_navigates_the_seeded_model() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = seeded_model(dir.path());

        // Seeded sheet: rows 1..=40 occupied in cols 1-2, col 3 empty.
        let down = data_edge(&model_id, 0, 1, 1, "down").unwrap();
        assert_eq!((down.row, down.col, down.found_data), (40, 1, true));
        let right = data_edge(&model_id, 0, 5, 1, "right").unwrap();
        assert_eq!((right.row, right.col, right.found_data), (5, 2, true));
        let beyond = data_edge(&model_id, 0, 5, 2, "right").unwrap();
        assert_eq!((beyond.col, beyond.found_data), (2, false));
        let up = data_edge(&model_id, 0, 40, 2, "up").unwrap();
        assert_eq!((up.row, up.found_data), (1, true));
        assert!(data_edge(&model_id, 0, 0, 1, "down").is_err());
        assert!(data_edge(&model_id, 0, 1, 1, "sideways").is_err());
    }

    #[test]
    fn clamps_oversized_windows_and_rejects_invalid_ones() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = seeded_model(dir.path());

        let range = fetch_range(&model_id, 0, 1, 100_000, 1, 100_000).unwrap();
        assert_eq!(range.row_end, MAX_WINDOW_ROWS);
        assert_eq!(range.col_end, MAX_WINDOW_COLS);

        assert!(fetch_range(&model_id, 0, 0, 5, 1, 5).is_err());
        assert!(fetch_range(&model_id, 0, 5, 1, 1, 5).is_err());
        assert!(fetch_range(&model_id, 9, 1, 5, 1, 5).is_err());
    }
}
