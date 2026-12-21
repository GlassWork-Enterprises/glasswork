//! Projection cells and styles → a self-contained SVG element list.
//!
//! The paint order below mirrors the React grid's, because the grid's own
//! z-order is load-bearing: cell fills sit under every line, an explicit
//! `st.bd` edge REPLACES the sheet hairline on that edge rather than
//! stacking beside it, and text that spills into empty right neighbours
//! rides above their backgrounds (`z-[4] overflow-visible` in
//! SpreadsheetGrid.tsx).
//!
//! The SVG string is the primary golden. That is the whole reason this
//! emits markup instead of drawing straight to a pixmap: a PNG diff says
//! "1,412 pixels changed", an SVG diff says "stroke-width 1 became 2 on 14
//! elements". Keep it one element per line and keep the numbers stable.

use std::collections::HashMap;

use crate::spreadsheet::a1::column_label_one_based;
use crate::storage::spreadsheet_grid::SpreadsheetGridCell;

use super::facts::{cell_facts, CellFacts};
use super::fonts::has_full_coverage;
use super::layout::GridLayout;
use super::tokens::{
    CELL_BASELINE_IN_LINE_BOX_PX, CELL_FONT_SIZE_PX, CELL_LINE_HEIGHT_PX, CELL_PAD_X_PX,
    CELL_PAD_Y_PX, CELL_PX_PER_CHAR, FONT_FAMILY, HEADER_BORDER, HEADER_FILL, HEADER_INK,
    HIGHLIGHT_STROKE, HIGHLIGHT_WIDTH_PX, SHEET_GRID, SHEET_PAPER,
};

/// Neutral ink for chart text (`CHART_INK` in spreadsheet/xlsx_chart.rs,
/// byte-identical to the frontend's Vega theme).
const CHART_INK: &str = "#404040";
/// Recessive gridline gray (`GRIDLINE_GRAY`, same two-sided pin).
const CHART_GRIDLINE: &str = "#D9D9D9";

/// The card's own `padding: 0.5rem` around the vega host
/// (SpreadsheetChartCard.tsx). The chart drawn into a WxH box therefore
/// measures (W-16)x(H-16), and the headless page sizes its host the same
/// way — so this is where the drawing is placed, not a decoration.
const CHART_PAD_PX: f64 = 8.0;

/// A chart's drawn placement box, resolved by the caller from the chart's
/// anchor cell and pixel size.
#[derive(Debug, Clone)]
pub struct ChartPlacement {
    pub title: String,
    pub kind_label: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// The chart's real drawing, when `chart_render` produced one. Vega's
    /// own SVG, composited into this sheet as a nested `<svg>` rather than
    /// as a base64 image, so the sheet golden stays a document a human can
    /// read and diff.
    pub svg: Option<String>,
}

/// An inclusive cell rectangle to outline in selection blue.
#[derive(Debug, Clone, Copy)]
pub struct HighlightRect {
    pub row_start: u32,
    pub row_end: u32,
    pub col_start: u32,
    pub col_end: u32,
}

#[derive(Debug, Clone)]
pub struct PaintOptions {
    pub headers: bool,
    pub gridlines: bool,
    pub auto_color: bool,
    pub highlight: Vec<HighlightRect>,
}

#[derive(Debug, Default)]
pub struct PaintOutput {
    pub svg: String,
    pub cells_drawn: usize,
    /// Cells whose text did not fit and was cut with an ellipsis. The grid
    /// has no `####` behaviour — it silently clips — so clipping is
    /// invisible in both the DOM and the PNG unless it is reported here.
    /// Measured by the RENDERER, so it can disagree by a character with the
    /// browser's own text metrics.
    pub truncated_cells: Vec<String>,
    /// Cells whose text paints across empty right neighbours.
    pub overflow_cells: Vec<String>,
    /// Cells holding characters the bundled faces cannot draw. They render
    /// as .notdef boxes; reporting them keeps tofu from reading as data
    /// corruption.
    pub missing_glyph_cells: Vec<String>,
    /// Every per-cell decision this paint made. The SVG was drawn FROM
    /// these, so asserting against them asserts against the painter.
    pub facts: Vec<CellFacts>,
}

/// Emit the SVG for one laid-out region.
pub fn paint(
    layout: &GridLayout,
    cells: &[SpreadsheetGridCell],
    charts: &[ChartPlacement],
    options: &PaintOptions,
) -> PaintOutput {
    let width = layout.width_px();
    let height = layout.height_px();
    let mut out = PaintOutput::default();
    let mut svg = String::with_capacity(4096);

    svg.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">\n",
        w = px(width),
        h = px(height)
    ));
    svg.push_str(&format!(
        "<rect x=\"0\" y=\"0\" width=\"{}\" height=\"{}\" fill=\"{SHEET_PAPER}\"/>\n",
        px(width),
        px(height)
    ));

    let index: HashMap<(u32, u32), &SpreadsheetGridCell> =
        cells.iter().map(|cell| ((cell.r, cell.c), cell)).collect();

    // One resolution pass. Everything below draws from it, so the SVG, the
    // reported facts and the contract lock cannot disagree about what a
    // cell looks like.
    let facts = cell_facts(layout, &index, options.auto_color, options.gridlines);

    paint_fills(&mut svg, &facts);
    paint_borders(&mut svg, &facts);
    paint_text(&mut svg, &facts, &mut out);
    paint_charts(&mut svg, charts);
    if options.headers {
        paint_headers(&mut svg, layout);
    }
    paint_highlights(&mut svg, layout, &options.highlight);

    svg.push_str("</svg>\n");
    out.svg = svg;
    out.facts = facts;
    out
}

fn paint_fills(svg: &mut String, facts: &[CellFacts]) {
    for cell in facts {
        let Some(fill) = cell.background_color.as_deref() else {
            continue;
        };
        svg.push_str(&format!(
            "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{}\"/>\n",
            px(cell.x),
            px(cell.y),
            px(cell.width_px),
            px(cell.height_px),
            escape(fill)
        ));
    }
}

/// Draw the four resolved edges of every cell.
///
/// CSS borders sit INSIDE the box, so each edge occupies its own width at
/// the box boundary. `border-b`/`border-r` hairlines and explicit `st.bd`
/// edges are the same drawing operation here because [`CellFacts`] has
/// already decided which one wins — that decision is the part that has to
/// match the DOM, and it lives in one place.
///
/// Two passes, hairlines first. They never overlap along an edge (each edge
/// sits inside its own cell), but they do meet at CORNERS: a neighbour's 3px
/// explicit bottom and this cell's 1px right hairline both claim the same
/// corner pixel. Painting every hairline first puts the explicit line on
/// top, which is what the browser's mitred corners approximate and what the
/// grid looked like before the edges shared a resolution pass.
fn paint_borders(svg: &mut String, facts: &[CellFacts]) {
    paint_edge_pass(svg, facts, true);
    paint_edge_pass(svg, facts, false);
}

fn paint_edge_pass(svg: &mut String, facts: &[CellFacts], hairlines: bool) {
    for cell in facts {
        for (shorthand, side) in [
            (&cell.border_top, EdgeBox::Top),
            (&cell.border_bottom, EdgeBox::Bottom),
            (&cell.border_left, EdgeBox::Left),
            (&cell.border_right, EdgeBox::Right),
        ] {
            if is_hairline(shorthand) != hairlines {
                continue;
            }
            let Some((width, double, color)) = parse_edge_shorthand(shorthand) else {
                continue;
            };
            // A `double` edge is two 1px strokes inside its 3px band —
            // exactly what CSS draws.
            let strokes: &[(f64, f64)] = if double {
                &[(0.0, 1.0), (2.0, 1.0)]
            } else {
                &[(0.0, 0.0)]
            };
            for (offset, override_width) in strokes {
                let stroke_width = if *override_width > 0.0 {
                    *override_width
                } else {
                    width
                };
                let (x, y, w, h) = side.geometry(
                    cell.x,
                    cell.y,
                    cell.width_px,
                    cell.height_px,
                    stroke_width,
                    *offset,
                );
                svg.push_str(&format!(
                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{}\"/>\n",
                    px(x),
                    px(y),
                    px(w),
                    px(h),
                    escape(color)
                ));
            }
        }
    }
}

/// The sheet's own `border-sheet-grid` hairline, as [`super::facts`] spells
/// it. Recognised by value so the two z-order passes need no extra field on
/// the facts record.
fn is_hairline(shorthand: &str) -> bool {
    shorthand == format!("1px solid {SHEET_GRID}")
}

/// `"2px solid #ff0000"` -> `(2.0, false, "#ff0000")`; `"none"` -> `None`.
fn parse_edge_shorthand(shorthand: &str) -> Option<(f64, bool, &str)> {
    let mut parts = shorthand.split(' ');
    let width: f64 = parts.next()?.strip_suffix("px")?.parse().ok()?;
    let style = parts.next()?;
    let color = parts.next()?;
    Some((width, style == "double", color))
}

#[derive(Clone, Copy)]
enum EdgeBox {
    Top,
    Bottom,
    Left,
    Right,
}

impl EdgeBox {
    /// Geometry of one stroke, `offset` px in from the cell boundary.
    fn geometry(
        self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        width: f64,
        offset: f64,
    ) -> (f64, f64, f64, f64) {
        match self {
            EdgeBox::Top => (x, y + offset, w, width),
            EdgeBox::Bottom => (x, y + h - offset - width, w, width),
            EdgeBox::Left => (x + offset, y, width, h),
            EdgeBox::Right => (x + w - offset - width, y, width, h),
        }
    }
}

fn paint_text(svg: &mut String, facts: &[CellFacts], out: &mut PaintOutput) {
    for cell in facts {
        if cell.text.is_empty() {
            continue;
        }
        out.cells_drawn += 1;
        if !has_full_coverage(&cell.text) {
            out.missing_glyph_cells.push(cell.cell_ref.clone());
        }
        let content_width = (cell.width_px - 2.0 * CELL_PAD_X_PX).max(0.0);
        let drawn = if cell.truncated {
            out.truncated_cells.push(cell.cell_ref.clone());
            ellipsize(&cell.text, content_width)
        } else {
            if cell.overflows {
                out.overflow_cells.push(cell.cell_ref.clone());
            }
            cell.text.clone()
        };
        if drawn.is_empty() {
            continue;
        }

        let (text_x, anchor) = match cell.h_align.as_deref() {
            Some("center") => (cell.x + cell.width_px / 2.0, Some("middle")),
            Some("right") => (cell.x + cell.width_px - CELL_PAD_X_PX, Some("end")),
            _ => (cell.x + CELL_PAD_X_PX, None),
        };
        // Every cell is a vertically centred flex box unless it carries an
        // explicit v alignment, in which case `py-2` sets the inset.
        let line_top = match cell.v_align.as_deref() {
            Some("top") => cell.y + CELL_PAD_Y_PX,
            Some("bottom") => cell.y + cell.height_px - CELL_PAD_Y_PX - CELL_LINE_HEIGHT_PX,
            _ => cell.y + (cell.height_px - CELL_LINE_HEIGHT_PX) / 2.0,
        };

        let mut attributes = format!(
            "x=\"{}\" y=\"{}\" font-family=\"{FONT_FAMILY}\" font-size=\"{}\" fill=\"{}\"",
            px(text_x),
            px(line_top + CELL_BASELINE_IN_LINE_BOX_PX),
            px(CELL_FONT_SIZE_PX),
            escape(&cell.color)
        );
        if let Some(anchor) = anchor {
            attributes.push_str(&format!(" text-anchor=\"{anchor}\""));
        }
        if cell.font_weight != 400 {
            attributes.push_str(&format!(" font-weight=\"{}\"", cell.font_weight));
        }
        if cell.font_style != "normal" {
            attributes.push_str(&format!(" font-style=\"{}\"", cell.font_style));
        }
        if cell.text_decoration_line != "none" {
            attributes.push_str(&format!(
                " text-decoration=\"{}\"",
                cell.text_decoration_line
            ));
        }
        svg.push_str(&format!("<text {attributes}>{}</text>\n", escape(&drawn)));
    }
}

/// Charts draw their real picture when there is one, and a placement box
/// when there is not.
///
/// The argument the box was built on has NOT been undone. There is still no
/// pure-Rust Vega-Lite, and hand-writing
/// bar/line/scatter/area/pie/waterfall here would still create a second
/// chart implementation certain to drift from `vegaLiteSpecFromChart`. The
/// picture below is that same function's output: `chart_render` runs the
/// frontend's OWN spec builder and the real vega runtime in the pinned
/// headless Chromium and hands back the SVG. One implementation, drawn
/// twice.
///
/// The box remains the fallback, and it is not a lesser one. Chromium may
/// be absent, mid-download, or unsupported, and a verify loop that stalls
/// on a 180 MB download is worse than a verify loop that shows placement.
/// The box still catches the real chart-layout bugs — a chart parked on
/// live data, wrong anchor, wrong size — and
/// `spreadsheet_model_inspect` still resolves each series back to its
/// cells, so "do the plotted numbers match?" stays answerable with no
/// vision at all.
///
/// The frame is drawn in BOTH cases. Vega paints its own white background
/// but no border, and the border is what makes overlap with live data
/// visible.
fn paint_charts(svg: &mut String, charts: &[ChartPlacement]) {
    for chart in charts {
        svg.push_str(&format!(
            "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{SHEET_PAPER}\" stroke=\"{CHART_GRIDLINE}\" stroke-width=\"1\"/>\n",
            px(chart.x),
            px(chart.y),
            px(chart.width),
            px(chart.height)
        ));
        if let Some(drawing) = chart.svg.as_deref() {
            // Nested `<svg>` inside a translate, rather than rewriting
            // vega's root attributes: the markup crosses this boundary
            // untouched, so what the golden shows is exactly what vega
            // produced.
            svg.push_str(&format!(
                "<g transform=\"translate({},{})\">\n{}\n</g>\n",
                px(chart.x + CHART_PAD_PX),
                px(chart.y + CHART_PAD_PX),
                drawing.trim()
            ));
            continue;
        }
        svg.push_str(&format!(
            "<text x=\"{}\" y=\"{}\" font-family=\"{FONT_FAMILY}\" font-size=\"{}\" fill=\"{CHART_INK}\" font-weight=\"700\">{}</text>\n",
            px(chart.x + CELL_PAD_X_PX),
            px(chart.y + CELL_PAD_X_PX + CELL_FONT_SIZE_PX),
            px(CELL_FONT_SIZE_PX),
            escape(&chart.title)
        ));
        svg.push_str(&format!(
            "<text x=\"{}\" y=\"{}\" font-family=\"{FONT_FAMILY}\" font-size=\"{}\" fill=\"{CHART_INK}\">{} (not rasterized)</text>\n",
            px(chart.x + CELL_PAD_X_PX),
            px(chart.y + CELL_PAD_X_PX + CELL_FONT_SIZE_PX * 2.5),
            px(CELL_FONT_SIZE_PX),
            escape(&chart.kind_label)
        ));
    }
}

/// The A/B/C and 1/2/3 bands, so cell addresses are readable in the image.
///
/// Header chrome rides the APP theme, unlike the data area; the colours are
/// pinned to opaque hexes in `tokens.rs` because carrying alpha into the
/// SVG is a determinism hazard for no visual benefit.
fn paint_headers(svg: &mut String, layout: &GridLayout) {
    let width = layout.width_px();
    let height = layout.height_px();
    svg.push_str(&format!(
        "<rect x=\"0\" y=\"0\" width=\"{}\" height=\"{}\" fill=\"{HEADER_FILL}\"/>\n",
        px(width),
        px(layout.origin_y)
    ));
    svg.push_str(&format!(
        "<rect x=\"0\" y=\"0\" width=\"{}\" height=\"{}\" fill=\"{HEADER_FILL}\"/>\n",
        px(layout.origin_x),
        px(height)
    ));
    for col in layout.col_start..=layout.col_end {
        let (Some(x), Some(w)) = (layout.col_left(col), layout.col_width(col)) else {
            continue;
        };
        svg.push_str(&format!(
            "<rect x=\"{}\" y=\"0\" width=\"1\" height=\"{}\" fill=\"{HEADER_BORDER}\"/>\n",
            px(x + w - 1.0),
            px(layout.origin_y)
        ));
        svg.push_str(&format!(
            "<text x=\"{}\" y=\"{}\" font-family=\"{FONT_FAMILY}\" font-size=\"{}\" fill=\"{HEADER_INK}\" text-anchor=\"middle\">{}</text>\n",
            px(x + w / 2.0),
            px(centered_baseline(0.0, layout.origin_y)),
            px(CELL_FONT_SIZE_PX),
            column_label_one_based(col as usize)
        ));
    }
    for row in layout.row_start..=layout.row_end {
        let (Some(y), Some(h)) = (layout.row_top(row), layout.row_height(row)) else {
            continue;
        };
        svg.push_str(&format!(
            "<rect x=\"0\" y=\"{}\" width=\"{}\" height=\"1\" fill=\"{HEADER_BORDER}\"/>\n",
            px(y + h - 1.0),
            px(layout.origin_x)
        ));
        svg.push_str(&format!(
            "<text x=\"{}\" y=\"{}\" font-family=\"{FONT_FAMILY}\" font-size=\"{}\" fill=\"{HEADER_INK}\" text-anchor=\"end\">{row}</text>\n",
            px(layout.origin_x - CELL_PAD_X_PX),
            px(centered_baseline(y, h)),
            px(CELL_FONT_SIZE_PX)
        ));
    }
    svg.push_str(&format!(
        "<rect x=\"{}\" y=\"0\" width=\"1\" height=\"{}\" fill=\"{HEADER_BORDER}\"/>\n",
        px(layout.origin_x - 1.0),
        px(height)
    ));
}

fn paint_highlights(svg: &mut String, layout: &GridLayout, rects: &[HighlightRect]) {
    for rect in rects {
        let (Some(x), Some(y)) = (
            layout.col_left(rect.col_start),
            layout.row_top(rect.row_start),
        ) else {
            continue;
        };
        let right = (rect.col_start..=rect.col_end)
            .filter_map(|col| Some(layout.col_left(col)? + layout.col_width(col)?))
            .fold(f64::NEG_INFINITY, f64::max);
        let bottom = (rect.row_start..=rect.row_end)
            .filter_map(|row| Some(layout.row_top(row)? + layout.row_height(row)?))
            .fold(f64::NEG_INFINITY, f64::max);
        if !right.is_finite() || !bottom.is_finite() {
            continue;
        }
        let inset = HIGHLIGHT_WIDTH_PX / 2.0;
        svg.push_str(&format!(
            "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"none\" stroke=\"{HIGHLIGHT_STROKE}\" stroke-width=\"{}\"/>\n",
            px(x + inset),
            px(y + inset),
            px((right - x - HIGHLIGHT_WIDTH_PX).max(0.0)),
            px((bottom - y - HIGHLIGHT_WIDTH_PX).max(0.0)),
            px(HIGHLIGHT_WIDTH_PX)
        ));
    }
}

/// CSS `truncate` (`text-overflow: ellipsis`): keep as many glyphs as fit
/// beside the ellipsis. Monospace, so this is arithmetic, not measurement.
fn ellipsize(text: &str, content_width: f64) -> String {
    let capacity = (content_width / CELL_PX_PER_CHAR).floor() as usize;
    if capacity == 0 {
        return String::new();
    }
    if capacity == 1 {
        return "…".to_string();
    }
    let kept: String = text.chars().take(capacity - 1).collect();
    format!("{kept}…")
}

fn centered_baseline(top: f64, height: f64) -> f64 {
    top + (height - CELL_LINE_HEIGHT_PX) / 2.0 + CELL_BASELINE_IN_LINE_BOX_PX
}

/// Stable, terse number formatting. Goldens are diffed by humans, so
/// "132" beats "132.00000000000001".
fn px(value: f64) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    let rounded = if rounded == 0.0 { 0.0 } else { rounded };
    if rounded.fract() == 0.0 {
        format!("{}", rounded as i64)
    } else {
        format!("{rounded}")
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn px_is_terse_and_stable() {
        assert_eq!(px(132.0), "132");
        assert_eq!(px(48.32), "48.32");
        assert_eq!(px(0.1 + 0.2), "0.3");
        assert_eq!(px(-0.0), "0");
    }

    #[test]
    fn escape_covers_every_xml_metacharacter() {
        assert_eq!(
            escape("a & b < c > d \" e ' f"),
            "a &amp; b &lt; c &gt; d &quot; e &apos; f"
        );
    }

    #[test]
    fn ellipsize_keeps_what_fits_beside_the_ellipsis() {
        // 108px of content = 15 glyphs; 14 kept plus the ellipsis.
        assert_eq!(ellipsize("Revenue by segment", 108.0), "Revenue by seg…");
        assert_eq!(ellipsize("Revenue", 7.2), "…");
        assert_eq!(ellipsize("Revenue", 3.0), "");
    }

    #[test]
    fn double_edges_draw_two_strokes_inside_the_three_pixel_band() {
        let (x, y, w, h) = EdgeBox::Bottom.geometry(0.0, 0.0, 100.0, 36.0, 1.0, 0.0);
        assert_eq!((x, y, w, h), (0.0, 35.0, 100.0, 1.0));
        let (_, y2, _, _) = EdgeBox::Bottom.geometry(0.0, 0.0, 100.0, 36.0, 1.0, 2.0);
        assert_eq!(y2, 33.0, "the second stroke sits 2px in, leaving the gap");
        // Top/left grow inward from their own boundary.
        assert_eq!(
            EdgeBox::Top.geometry(0.0, 0.0, 100.0, 36.0, 3.0, 0.0),
            (0.0, 0.0, 100.0, 3.0)
        );
        assert_eq!(
            EdgeBox::Left.geometry(10.0, 0.0, 100.0, 36.0, 2.0, 0.0),
            (10.0, 0.0, 2.0, 36.0)
        );
        assert_eq!(
            EdgeBox::Right.geometry(10.0, 0.0, 100.0, 36.0, 2.0, 0.0),
            (108.0, 0.0, 2.0, 36.0)
        );
    }
}
