//! Every decision the painter makes about one cell, as a typed record.
//!
//! This exists so the renderer has ONE place where "what does this cell look
//! like" is decided. [`super::paint`] draws from these records rather than
//! re-deriving anything, and the contract lock
//! (`fixtures/render/contract.facts.json`, asserted against the real DOM by
//! `apps/desktop/e2e/workbench-spreadsheet-render-contract.spec.ts`) reads the
//! same records. A lock that re-derived the answer would test its own
//! arithmetic; this one tests the code that paints.
//!
//! The field names and value vocabulary are CSS on purpose — `fontWeight`
//! 700, `alignItems` "flex-start", `borderBottom` "1px solid #d8dce3" — so
//! the Playwright side can compare against `getComputedStyle` with nothing
//! but a colour-notation normalisation in between. Where the two could
//! disagree only by spelling, the spelling is the browser's.

use std::collections::HashMap;

use serde::Serialize;

use crate::spreadsheet::a1::column_label_one_based;
use crate::storage::spreadsheet_grid::SpreadsheetGridCell;

use super::autocolor::{auto_color_for, is_numeric_input};
use super::borders::{resolve_cell_borders, NeighborBorders, ResolvedEdge};
use super::display::format_display_value;
use super::layout::GridLayout;
use super::tokens::{CELL_PAD_X_PX, CELL_PX_PER_CHAR, SHEET_GRID, SHEET_INK};

/// How far the spill scan looks for empty neighbours. Mirrors the 32-column
/// cap in `textOverflowWidth` (SpreadsheetGrid.tsx).
pub const SPILL_SCAN_COLS: u32 = 32;

/// One cell's resolved appearance.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CellFacts {
    #[serde(rename = "ref")]
    pub cell_ref: String,
    /// The FULL display string — engine-formatted `v` plus the frontend's
    /// own number formatting. Not the ellipsized form: CSS `text-overflow`
    /// is visual only, so the DOM's `textContent` is the full string too.
    pub text: String,
    pub color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_color: Option<String>,
    pub font_weight: u16,
    pub font_style: &'static str,
    pub text_decoration_line: &'static str,
    pub text_align: &'static str,
    pub align_items: &'static str,
    pub justify_content: &'static str,
    pub border_top: String,
    pub border_right: String,
    pub border_bottom: String,
    pub border_left: String,
    pub width_px: f64,
    pub height_px: f64,
    /// The renderer cut this value with an ellipsis. Reported because the
    /// grid clips silently — there is no `####` — so clipping is otherwise
    /// invisible in the DOM AND in the PNG.
    pub truncated: bool,
    /// This cell's text paints across empty right neighbours.
    pub overflows: bool,
    /// Position within the canvas. Painting needs it; the DOM contract does
    /// not, and including it would make the golden depend on where the
    /// region starts.
    #[serde(skip)]
    pub x: f64,
    #[serde(skip)]
    pub y: f64,
    /// Explicit alignment, kept for the text emitter's baseline maths.
    #[serde(skip)]
    pub h_align: Option<String>,
    #[serde(skip)]
    pub v_align: Option<String>,
}

/// Resolve every cell in the region, in row-major order.
///
/// EVERY cell gets a record, occupied or not: the grid renders a button per
/// cell regardless of content, so an empty cell still has borders, a width
/// and a height worth checking.
pub fn cell_facts(
    layout: &GridLayout,
    index: &HashMap<(u32, u32), &SpreadsheetGridCell>,
    auto_color: bool,
    gridlines: bool,
) -> Vec<CellFacts> {
    let mut out = Vec::new();
    for row in layout.row_start..=layout.row_end {
        for col in layout.col_start..=layout.col_end {
            out.push(resolve_cell(layout, index, row, col, auto_color, gridlines));
        }
    }
    out
}

fn resolve_cell(
    layout: &GridLayout,
    index: &HashMap<(u32, u32), &SpreadsheetGridCell>,
    row: u32,
    col: u32,
    auto_color: bool,
    gridlines: bool,
) -> CellFacts {
    let cell = index.get(&(row, col)).copied();
    let style = cell.and_then(|c| c.st.as_ref());
    let x = layout.col_left(col).unwrap_or(0.0);
    let y = layout.row_top(row).unwrap_or(0.0);
    let width_px = layout.col_width(col).unwrap_or(0.0);
    let height_px = layout.row_height(row).unwrap_or(0.0);

    let text = cell
        .map(|c| format_display_value(&c.v, c.raw.as_deref(), c.nf.as_deref()))
        .unwrap_or_default();

    // Colour precedence: while the AutoColor lens is on it OWNS the visible
    // font colour, overriding a persisted `st.fc` without mutating it
    // (`autoColorClassFor` emits an `!important` class).
    let lens = cell.and_then(|c| {
        auto_color
            .then(|| auto_color_for(&c.v, c.f.as_deref(), c.t))
            .flatten()
    });
    let color = lens
        .or_else(|| style.and_then(|s| s.fc.as_deref()))
        .unwrap_or(SHEET_INK)
        .to_string();

    let h_align = style
        .and_then(|s| s.al.as_ref())
        .and_then(|a| a.h.clone())
        .filter(|value| matches!(value.as_str(), "left" | "center" | "right"));
    let v_align = style
        .and_then(|s| s.al.as_ref())
        .and_then(|a| a.v.clone())
        .filter(|value| matches!(value.as_str(), "top" | "middle" | "bottom"));

    let content_width = (width_px - 2.0 * CELL_PAD_X_PX).max(0.0);
    let text_width = text.chars().count() as f64 * CELL_PX_PER_CHAR;
    let too_wide = !text.is_empty() && text_width > content_width;
    let overflows = too_wide
        && h_align.is_none()
        && cell.is_some_and(text_can_overflow)
        && has_empty_right_neighbour(index, row, col, layout.col_end);

    let resolved = resolve_borders_for(index, row, col);
    CellFacts {
        cell_ref: format!("{}{row}", column_label_one_based(col as usize)),
        text,
        color,
        background_color: style.and_then(|s| s.bg.clone()),
        font_weight: if style.and_then(|s| s.b) == Some(true) {
            700
        } else {
            400
        },
        font_style: if style.and_then(|s| s.i) == Some(true) {
            "italic"
        } else {
            "normal"
        },
        text_decoration_line: if style.and_then(|s| s.u) == Some(true) {
            "underline"
        } else {
            "none"
        },
        // The grid does NOT auto-right-align numbers: `text-left` sits on
        // every cell. Neither may this.
        text_align: match h_align.as_deref() {
            Some("center") => "center",
            Some("right") => "right",
            _ => "left",
        },
        align_items: match v_align.as_deref() {
            Some("top") => "flex-start",
            Some("bottom") => "flex-end",
            _ => "center",
        },
        // `justify-content` carries horizontal alignment because text-align
        // cannot move an anonymous flex item; unset reads as CSS `normal`.
        justify_content: match h_align.as_deref() {
            Some("left") => "flex-start",
            Some("center") => "center",
            Some("right") => "flex-end",
            _ => "normal",
        },
        border_top: edge_css(&resolved.top, Side::Top, gridlines),
        border_right: edge_css(&resolved.right, Side::Right, gridlines),
        border_bottom: edge_css(&resolved.bottom, Side::Bottom, gridlines),
        border_left: edge_css(&resolved.left, Side::Left, gridlines),
        width_px,
        height_px,
        truncated: too_wide && !overflows,
        overflows,
        x,
        y,
        h_align,
        v_align,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

/// The FINAL painted edge, in CSS shorthand — what `getComputedStyle` would
/// report, not the intermediate resolve decision. The grid paints hairlines
/// on bottom and right only (`border-b border-r`), so an unstyled top or
/// left edge is genuinely nothing.
fn edge_css(edge: &ResolvedEdge, side: Side, gridlines: bool) -> String {
    match edge {
        ResolvedEdge::Painted(paint) => format!(
            "{}px {} {}",
            trim_px(paint.width_px),
            if paint.double { "double" } else { "solid" },
            paint.color.to_lowercase()
        ),
        ResolvedEdge::Suppressed => "none".to_string(),
        ResolvedEdge::Default => match side {
            Side::Bottom | Side::Right if gridlines => format!("1px solid {SHEET_GRID}"),
            _ => "none".to_string(),
        },
    }
}

fn trim_px(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn resolve_borders_for(
    index: &HashMap<(u32, u32), &SpreadsheetGridCell>,
    row: u32,
    col: u32,
) -> super::borders::ResolvedCellBorders {
    let borders = |r: u32, c: u32| {
        index
            .get(&(r, c))
            .and_then(|cell| cell.st.as_ref())
            .and_then(|style| style.bd.as_ref())
    };
    resolve_cell_borders(
        borders(row, col),
        &NeighborBorders {
            above: row.checked_sub(1).and_then(|r| borders(r, col)),
            below: borders(row + 1, col),
            left: col.checked_sub(1).and_then(|c| borders(row, c)),
            right: borders(row, col + 1),
        },
    )
}

/// Mirrors `textCanOverflow` in SpreadsheetGrid.tsx: only plain text spills,
/// and only when the cell holds no formula.
fn text_can_overflow(cell: &SpreadsheetGridCell) -> bool {
    if cell.f.is_some() || cell.v.is_empty() {
        return false;
    }
    match cell.t {
        Some("s") => true,
        None => !is_numeric_input(&cell.v),
        Some(_) => false,
    }
}

fn has_empty_right_neighbour(
    index: &HashMap<(u32, u32), &SpreadsheetGridCell>,
    row: u32,
    col: u32,
    col_end: u32,
) -> bool {
    let limit = (col + SPILL_SCAN_COLS).min(col_end);
    (col + 1..=limit).any(|next| {
        index
            .get(&(row, next))
            .is_none_or(|cell| cell.f.is_none() && cell.v.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unstyled_cell_reads_as_the_grids_own_defaults() {
        // The DOM's baseline: black ink on no background, weight 400, left
        // aligned, vertically centred, hairlines on bottom and right only.
        let layout = GridLayout::build(1, 1, 1, 1, &[], &[], false);
        let facts = cell_facts(&layout, &HashMap::new(), true, true);
        let cell = &facts[0];
        assert_eq!(cell.cell_ref, "A1");
        assert_eq!(cell.color, SHEET_INK);
        assert_eq!(cell.background_color, None);
        assert_eq!(cell.font_weight, 400);
        assert_eq!(cell.text_align, "left");
        assert_eq!(cell.align_items, "center");
        assert_eq!(cell.justify_content, "normal");
        assert_eq!(cell.border_bottom, format!("1px solid {SHEET_GRID}"));
        assert_eq!(cell.border_right, format!("1px solid {SHEET_GRID}"));
        // No `border-t`/`border-l` class exists on a grid cell.
        assert_eq!(cell.border_top, "none");
        assert_eq!(cell.border_left, "none");
    }

    #[test]
    fn every_cell_in_the_region_gets_a_record_occupied_or_not() {
        // The grid renders a button per cell regardless of content, so an
        // empty cell still has borders and a size worth checking.
        let layout = GridLayout::build(1, 3, 1, 2, &[], &[], false);
        let facts = cell_facts(&layout, &HashMap::new(), true, true);
        assert_eq!(facts.len(), 6);
        let refs: Vec<&str> = facts.iter().map(|f| f.cell_ref.as_str()).collect();
        assert_eq!(refs, ["A1", "B1", "A2", "B2", "A3", "B3"]);
    }

    #[test]
    fn border_shorthand_reads_the_way_the_browser_spells_it() {
        use super::super::borders::EdgePaint;
        let painted = ResolvedEdge::Painted(EdgePaint {
            color: "#FF0000".into(),
            width_px: 2.0,
            double: false,
        });
        assert_eq!(edge_css(&painted, Side::Bottom, true), "2px solid #ff0000");
        let double = ResolvedEdge::Painted(EdgePaint {
            color: "#000000".into(),
            width_px: 3.0,
            double: true,
        });
        assert_eq!(edge_css(&double, Side::Bottom, true), "3px double #000000");
        // A neighbour owning the shared edge means this cell paints nothing.
        assert_eq!(
            edge_css(&ResolvedEdge::Suppressed, Side::Bottom, true),
            "none"
        );
        // Gridlines off removes the hairline from the render — which is why
        // the contract fixture must keep the grid's real defaults.
        assert_eq!(
            edge_css(&ResolvedEdge::Default, Side::Bottom, false),
            "none"
        );
    }
}
