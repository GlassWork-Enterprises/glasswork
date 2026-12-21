//! Deterministic sheet-region rasterizer: the agent's eyes on the grid it
//! just formatted.
//!
//! `spreadsheet_model_inspect` (storage/spreadsheet_inspect.rs) answers
//! "what does this render as" as DATA. This module answers the half data
//! cannot: it draws the region as a picture the model can look at, straight
//! from the live DuckDB projection — no export, no LibreOffice and no
//! window. The GRID needs no browser and no spawned process, which is what
//! lets it run inside `cargo test`, in a Routines background run, and on a
//! GUI-less CI runner. CHART INTERIORS are the one exception and always
//! will be: they come from [`crate::chart_render`], which runs the
//! frontend's own spec builder in a pinned headless Chromium, because the
//! alternative is a second chart implementation. When that browser is
//! absent the chart degrades to a placement box and everything else on this
//! page still draws. It reads the very same
//! [`fetch_range`](crate::storage::spreadsheet_grid::fetch_range) window the
//! grid itself consumes, so what the agent sees cannot drift from what the
//! user sees for reasons of DATA. It can still drift for reasons of PAINT,
//! and that is what the rest of this note is about.
//!
//! # The authority
//!
//! `apps/desktop/src/components/workbench/spreadsheet/SpreadsheetGrid.tsx`
//! is the painter of record — the cell paint block, and the base cell
//! classes `border-b border-r border-sheet-grid px-3 py-2 text-left
//! font-mono text-xs text-sheet-ink`. If you change how the grid paints,
//! this module is the second place to change. Three mechanical locks make
//! that failure loud rather than silent:
//!
//! 1. TOKEN LOCK — [`tokens::tests::paint_tokens_match_the_frontend`] reads
//!    the TypeScript back and fails when a constant moves on one side only.
//! 2. PORT LOCKS — [`borders`], [`display`] and [`autocolor`] are ports of
//!    three frontend modules, each carrying its TypeScript test table
//!    verbatim, so both suites assert the same things about the same
//!    inputs.
//! 3. GOLDEN LOCK — the emitted SVG string is committed under
//!    `fixtures/render/`. That is why this renders markup rather than
//!    drawing straight to a pixmap: a PNG diff says "1,412 pixels changed",
//!    an SVG diff says "stroke-width 1 became 2 on 14 elements".
//! 4. CONTRACT LOCK — the highest-value one, because it compares MEANING
//!    rather than constants. [`facts::cell_facts`] is the single place this
//!    renderer decides what a cell looks like; the SVG above is drawn from
//!    it, and `fixtures/render/contract.facts.json` records it. The
//!    Playwright spec `apps/desktop/e2e/workbench-spreadsheet-render-contract.spec.ts`
//!    seeds the same fixture into the real React grid and asserts
//!    `getComputedStyle` agrees, cell by cell and property by property. It
//!    catches the drift the other three cannot: a grid that composes the
//!    same constants differently.
//!
//! # Deliberately out of scope
//!
//! Selection chrome, hover states, provenance chips, dependency arrows,
//! editors and the formula bar. This exists to catch formatting and layout
//! mistakes, not to be a second spreadsheet UI; every added surface is
//! another thing that can drift. A Rust chart renderer is out of scope
//! permanently rather than temporarily — see [`paint::paint_charts`] and
//! [`chart`] for where chart pixels come from instead.

pub mod autocolor;
pub mod borders;
pub mod chart;
pub mod display;
pub mod facts;
pub mod fonts;
#[cfg(test)]
mod golden;
pub mod layout;
pub mod paint;
pub mod raster;
pub use crate::sheet_core::tokens;

use std::path::PathBuf;

use serde::Serialize;

use crate::spreadsheet::a1::{column_label_one_based, parse_a1_range, parse_cell_ref};
use crate::spreadsheet::operation::{SpreadsheetOperationContext, SpreadsheetOperationPhase};
use crate::storage::spreadsheet_grid::fetch_range;
use crate::storage::spreadsheet_model::{list_model_charts, model_sheet_names};

use facts::SPILL_SCAN_COLS;
use layout::{resolve_scale, GridLayout};
use paint::{ChartPlacement, HighlightRect, PaintOptions};
use raster::PNG_CAP_BYTES;
use tokens::{DEFAULT_COL_WIDTH_PX, DEFAULT_ROW_HEIGHT_PX};

type StorageResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Region defaults, chosen by LEGIBILITY rather than by the projection's
/// own cap. `fetch_range` clamps at 512x128, but 128 default-width columns
/// is ~16,900 CSS px — fitting that under the image cap would render 12px
/// text at about 1.1px. At the 0.75 floor about 15 default-width columns and
/// 57 default-height rows fit (`layout::resolve_scale`); 50 x 15 keeps the
/// default extent above it.
pub const DEFAULT_RENDER_ROWS: u32 = 50;
pub const DEFAULT_RENDER_COLS: u32 = 15;
/// Hard cap. Well inside `fetch_range`'s own window bounds, and clamped
/// with the same clamp-and-report contract: an agent that hits an error
/// mid-verification tends to stop verifying.
pub const MAX_RENDER_ROWS: u32 = 200;
pub const MAX_RENDER_COLS: u32 = 40;
/// Highlight ranges accepted per call.
pub const MAX_HIGHLIGHTS: usize = 32;

/// What the caller asked to draw, already normalised.
#[derive(Debug, Clone)]
pub struct RenderRequest {
    pub model_id: String,
    pub sheet: Option<String>,
    pub range: Option<String>,
    pub headers: bool,
    pub gridlines: bool,
    pub auto_color: bool,
    pub highlight: Vec<String>,
    pub scale: Option<f64>,
    pub output_dir: Option<PathBuf>,
}

impl RenderRequest {
    pub fn new(model_id: impl Into<String>) -> Self {
        Self {
            model_id: model_id.into(),
            sheet: None,
            range: None,
            headers: true,
            gridlines: true,
            auto_color: true,
            highlight: Vec::new(),
            scale: None,
            output_dir: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderFonts {
    pub family: &'static str,
    pub source: &'static str,
    pub missing_glyph_cells: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderChart {
    pub id: String,
    pub anchor_cell: String,
    pub width_px: f64,
    pub height_px: f64,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub covers_cells: String,
    /// Whether the chart's INTERIOR was really drawn — the frontend's own
    /// `vegaLiteSpecFromChart` run through vega in the pinned headless
    /// Chromium — or only its placement box. Stated in the payload so an
    /// agent never concludes a chart is verified when only its box was
    /// drawn.
    pub rasterized: bool,
    /// Why not, when `rasterized` is false. Always actionable: "Chromium is
    /// downloading, retry shortly" is a different next move from "vega
    /// rejected the spec".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_rasterized_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpreadsheetRenderReport {
    pub ok: bool,
    pub model_id: String,
    pub sheet: String,
    pub requested_range: String,
    pub served_range: String,
    pub clamped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clamp_reason: Option<String>,
    pub png_path: String,
    pub width_px: u32,
    pub height_px: u32,
    pub scale: f64,
    pub bytes: usize,
    pub cells_drawn: usize,
    pub truncated_cells: Vec<String>,
    pub overflow_cells: Vec<String>,
    pub auto_color: bool,
    pub fonts: RenderFonts,
    pub charts: Vec<RenderChart>,
    pub notes: Vec<String>,
}

/// Draw one model/sheet/region and write the PNG.
pub fn render_model(request: &RenderRequest) -> StorageResult<SpreadsheetRenderReport> {
    render_model_with_context(request, &SpreadsheetOperationContext::default())
}

pub fn render_model_with_context(
    request: &RenderRequest,
    context: &SpreadsheetOperationContext,
) -> StorageResult<SpreadsheetRenderReport> {
    context.report(
        SpreadsheetOperationPhase::Rendering,
        Some(0),
        None,
        "Reading the render region",
    )?;
    let sheet_names = model_sheet_names(&request.model_id)?;
    if sheet_names.is_empty() {
        return Err(format!("Model {} has no sheets.", request.model_id).into());
    }

    // A sheet named inside the range ("Model!A1:H40") wins over the `sheet`
    // argument only when `sheet` was not given, so an explicit argument is
    // never silently ignored. Same rule as inspect.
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
    // range can default to "everything the sheet uses", capped for legibility.
    let probe = fetch_range(&request.model_id, sheet_index, 1, 1, 1, 1)?;
    let (mut row_start, mut row_end, mut col_start, mut col_end) = match range_body {
        Some(body) => {
            // parse_cell_ref yields (COLUMN, row) — see a1.rs. Naming the
            // halves the other way round silently transposes the region.
            let ((c1, r1), (c2, r2)) = parse_a1_range(body)
                .or_else(|| parse_cell_ref(body).map(|cell| (cell, cell)))
                .ok_or_else(|| {
                    format!("Could not parse range '{body}'. Use A1 form, e.g. 'A1:H40'.")
                })?;
            (r1 as u32, r2 as u32, c1 as u32, c2 as u32)
        }
        None => (
            1,
            probe.total_rows.clamp(1, DEFAULT_RENDER_ROWS),
            1,
            probe.total_cols.clamp(1, DEFAULT_RENDER_COLS),
        ),
    };
    if row_end < row_start {
        std::mem::swap(&mut row_start, &mut row_end);
    }
    if col_end < col_start {
        std::mem::swap(&mut col_start, &mut col_end);
    }
    row_start = row_start.max(1);
    col_start = col_start.max(1);
    let requested_range = format!("{}:{}", a1(row_start, col_start), a1(row_end, col_end));

    let (row_end, col_end, clamp_reason) = clamp_region(row_start, row_end, col_start, col_end);
    let clamped = clamp_reason.is_some();
    let served_range = format!("{}:{}", a1(row_start, col_start), a1(row_end, col_end));

    // Read one row above / one column left so `resolve_cell_borders` sees
    // the same neighbours the grid reads from its window cache, and 32
    // columns right so the spill scan at the right edge sees real cells.
    let read_row_start = row_start.saturating_sub(1).max(1);
    let read_col_start = col_start.saturating_sub(1).max(1);
    let window = fetch_range(
        &request.model_id,
        sheet_index,
        read_row_start,
        row_end + 1,
        read_col_start,
        col_end + SPILL_SCAN_COLS,
    )?;
    context.checkpoint()?;
    let sheet_name = window.sheet_name.clone();

    let col_widths: Vec<(u32, f64)> = window.col_widths.iter().map(|w| (w.c, w.w)).collect();
    let row_heights: Vec<(u32, f64)> = window.row_heights.iter().map(|h| (h.r, h.h)).collect();
    let grid = GridLayout::build(
        row_start,
        row_end,
        col_start,
        col_end,
        &col_widths,
        &row_heights,
        request.headers,
    );

    let scale = resolve_scale(grid.width_px(), grid.height_px(), request.scale)?;

    let charts = collect_charts(
        &request.model_id,
        &sheet_names,
        &sheet_name,
        &grid,
        &col_widths,
        &row_heights,
    )?;
    let placements: Vec<ChartPlacement> = charts
        .iter()
        .filter_map(|(chart, placement)| {
            let _ = chart;
            placement.clone()
        })
        .collect();

    let options = PaintOptions {
        headers: request.headers,
        gridlines: request.gridlines,
        auto_color: request.auto_color,
        highlight: parse_highlights(&request.highlight),
    };
    let painted = paint::paint(&grid, &window.cells, &placements, &options);
    context.report(
        SpreadsheetOperationPhase::Rendering,
        Some(painted.cells_drawn as u64),
        Some(painted.cells_drawn as u64),
        "Rasterizing the render region",
    )?;
    let raster = raster::rasterize_within_cap(&painted.svg, scale, PNG_CAP_BYTES)?;

    // The tools' temp folder by default, the posture artifact_verify's
    // PDF previews take. A verification preview is not a deliverable, so
    // it never becomes an artifact version.
    let out_dir = request
        .output_dir
        .clone()
        .unwrap_or_else(crate::utils::tool_temp_dir);
    std::fs::create_dir_all(&out_dir)?;
    let png_path = out_dir.join(format!(
        "glasswork_render_{}_{}_{}.png",
        sanitize(&request.model_id),
        sanitize(&sheet_name),
        sanitize(&served_range)
    ));
    let temp_path = png_path.with_extension("png.render.tmp");
    std::fs::write(&temp_path, &raster.png)?;
    if let Err(error) = context.checkpoint() {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error.into());
    }
    if let Err(error) = crate::utils::commit_sibling_temp_file(&temp_path, &png_path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error.into());
    }

    let mut notes = vec![
        "render draws the projected model only — no conditional formats, merged cells, images, \
         or selection chrome. Truncation is measured by the renderer's own monospace metrics, so \
         it can disagree with the browser by a character."
            .to_string(),
    ];
    if let Some(warning) = unrasterized_chart_note(charts.iter().map(|(chart, _)| chart)) {
        notes.push(warning);
    }
    if !painted.missing_glyph_cells.is_empty() {
        notes.push(
            "Some cells contain characters the bundled JetBrains Mono faces cannot draw; they \
             render as empty boxes. That is a font gap in the renderer, NOT corrupt data."
                .to_string(),
        );
    }

    let report = SpreadsheetRenderReport {
        ok: true,
        model_id: request.model_id.clone(),
        sheet: sheet_name,
        requested_range,
        served_range,
        clamped,
        clamp_reason,
        png_path: png_path.display().to_string(),
        width_px: raster.width_px,
        height_px: raster.height_px,
        scale: raster.scale,
        bytes: raster.png.len(),
        cells_drawn: painted.cells_drawn,
        truncated_cells: painted.truncated_cells,
        overflow_cells: painted.overflow_cells,
        auto_color: request.auto_color,
        fonts: RenderFonts {
            family: tokens::FONT_FAMILY,
            source: "bundled",
            missing_glyph_cells: painted.missing_glyph_cells,
        },
        charts: charts.into_iter().map(|(chart, _)| chart).collect(),
        notes,
    };
    context.report_committed(
        Some(report.cells_drawn as u64),
        Some(report.cells_drawn as u64),
        "Workbook render complete",
    );
    Ok(report)
}

/// The caveat for charts that did NOT draw, or `None` when they all did.
///
/// Per-render, not per-build. The old build-wide warning was true of every
/// render and an agent learns to skip a caveat that never varies; this one
/// names the charts it applies to and says why, so its presence is
/// information. Extracted so BOTH branches are testable on a machine that
/// can only ever produce one of them.
fn unrasterized_chart_note<'a>(charts: impl Iterator<Item = &'a RenderChart>) -> Option<String> {
    let undrawn: Vec<&RenderChart> = charts.filter(|chart| !chart.rasterized).collect();
    if undrawn.is_empty() {
        return None;
    }
    Some(format!(
        "Chart interiors were NOT drawn for {}. The box shows placement, size and overlap only — \
         call spreadsheet_model_inspect for each chart's series resolved back to its cells and \
         assert the plotted numbers there. Reason: {}",
        undrawn
            .iter()
            .map(|chart| chart.id.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        undrawn
            .first()
            .and_then(|chart| chart.not_rasterized_reason.as_deref())
            .unwrap_or("unknown")
    ))
}

/// Clamp an oversized region and say what to render next, rather than
/// rejecting the call.
fn clamp_region(
    row_start: u32,
    row_end: u32,
    col_start: u32,
    col_end: u32,
) -> (u32, u32, Option<String>) {
    let rows = row_end - row_start + 1;
    let cols = col_end - col_start + 1;
    if rows <= MAX_RENDER_ROWS && cols <= MAX_RENDER_COLS {
        return (row_end, col_end, None);
    }
    let served_row_end = row_start + rows.min(MAX_RENDER_ROWS) - 1;
    let served_col_end = col_start + cols.min(MAX_RENDER_COLS) - 1;
    let mut next = Vec::new();
    if served_col_end < col_end {
        next.push(format!(
            "{}:{}",
            a1(row_start, served_col_end + 1),
            a1(served_row_end, col_end)
        ));
    }
    if served_row_end < row_end {
        next.push(format!(
            "{}:{}",
            a1(served_row_end + 1, col_start),
            a1(row_end, col_end)
        ));
    }
    (
        served_row_end,
        served_col_end,
        Some(format!(
            "Region capped to {MAX_RENDER_ROWS} rows x {MAX_RENDER_COLS} columns; \
             render {}:{} first, then {}.",
            a1(row_start, col_start),
            a1(served_row_end, served_col_end),
            next.join(" and ")
        )),
    )
}

/// Charts anchored inside the region: metadata for the payload, plus the
/// placement box to draw (absent when the anchor sits outside the layout).
type ChartEntry = (RenderChart, Option<ChartPlacement>);

fn collect_charts(
    model_id: &str,
    sheet_names: &[String],
    sheet_name: &str,
    grid: &GridLayout,
    col_widths: &[(u32, f64)],
    row_heights: &[(u32, f64)],
) -> StorageResult<Vec<ChartEntry>> {
    let mut out = Vec::new();
    for chart in list_model_charts(model_id)?
        .into_iter()
        .filter(|chart| chart.sheet_name == sheet_name)
    {
        let Some((anchor_col, anchor_row)) = parse_cell_ref(&chart.anchor_cell) else {
            continue;
        };
        let (anchor_row, anchor_col) = (anchor_row as u32, anchor_col as u32);
        if anchor_row < grid.row_start
            || anchor_row > grid.row_end
            || anchor_col < grid.col_start
            || anchor_col > grid.col_end
        {
            continue;
        }
        let kind = serde_json::to_value(chart.spec.kind)?
            .as_str()
            .unwrap_or("chart")
            .to_string();
        // Ask for the real picture. This never fails and never blocks: an
        // absent or still-downloading browser comes back as
        // `rendered: false` with a reason and the placement box below is
        // drawn instead.
        let drawn = chart::render_chart(model_id, sheet_names, &chart);
        let placement = grid
            .col_left(anchor_col)
            .zip(grid.row_top(anchor_row))
            .map(|(x, y)| ChartPlacement {
                title: chart.spec.title.clone().unwrap_or_else(|| chart.id.clone()),
                kind_label: kind.clone(),
                x,
                y,
                width: chart.width_px,
                height: chart.height_px,
                svg: drawn.svg.clone(),
            });
        out.push((
            RenderChart {
                id: chart.id.clone(),
                anchor_cell: chart.anchor_cell.clone(),
                width_px: chart.width_px,
                height_px: chart.height_px,
                kind,
                title: chart.spec.title.clone(),
                covers_cells: covers_cells(
                    anchor_row,
                    anchor_col,
                    chart.width_px,
                    chart.height_px,
                    col_widths,
                    row_heights,
                ),
                rasterized: drawn.rendered,
                not_rasterized_reason: (!drawn.rendered).then(|| {
                    drawn
                        .detail
                        .clone()
                        .unwrap_or_else(|| "the chart renderer returned no reason".to_string())
                }),
            },
            placement,
        ));
    }
    Ok(out)
}

/// The cell rectangle a chart box sits on top of — the answer to "is this
/// chart parked over live data?".
fn covers_cells(
    anchor_row: u32,
    anchor_col: u32,
    width_px: f64,
    height_px: f64,
    col_widths: &[(u32, f64)],
    row_heights: &[(u32, f64)],
) -> String {
    let span = |start: u32, extent: f64, sizes: &[(u32, f64)], default: f64| {
        let mut used = 0.0;
        let mut index = start;
        while used < extent && index < start + 4096 {
            used += sizes
                .iter()
                .find(|(candidate, _)| *candidate == index)
                .map(|(_, size)| *size)
                .unwrap_or(default);
            index += 1;
        }
        index.saturating_sub(1).max(start)
    };
    let end_col = span(anchor_col, width_px, col_widths, DEFAULT_COL_WIDTH_PX);
    let end_row = span(anchor_row, height_px, row_heights, DEFAULT_ROW_HEIGHT_PX);
    format!("{}:{}", a1(anchor_row, anchor_col), a1(end_row, end_col))
}

fn parse_highlights(values: &[String]) -> Vec<HighlightRect> {
    values
        .iter()
        .take(MAX_HIGHLIGHTS)
        .filter_map(|value| {
            let body = value.rsplit_once('!').map(|(_, b)| b).unwrap_or(value);
            let body = body.replace('$', "");
            let ((c1, r1), (c2, r2)) =
                parse_a1_range(&body).or_else(|| parse_cell_ref(&body).map(|cell| (cell, cell)))?;
            Some(HighlightRect {
                row_start: (r1 as u32).min(r2 as u32),
                row_end: (r1 as u32).max(r2 as u32),
                col_start: (c1 as u32).min(c2 as u32),
                col_end: (c1 as u32).max(c2 as u32),
            })
        })
        .collect()
}

fn a1(row: u32, col: u32) -> String {
    format!("{}{row}", column_label_one_based(col as usize))
}

fn sanitize(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

/// Where the SVG goldens live.
#[cfg(test)]
pub(crate) fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/render")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A live model with one sheet, so the render can be exercised end to
    /// end through the same projection the grid reads.
    fn live_model(
        rows: Vec<Vec<String>>,
        number_formats: &[(&str, &str)],
    ) -> (tempfile::TempDir, String) {
        use std::collections::BTreeMap;
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().expect("temp dir");
        let created = crate::storage::spreadsheet_model::create_model(
            dir.path(),
            crate::storage::spreadsheet_model::SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Render fixture".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![
                    crate::storage::spreadsheet_model::SpreadsheetModelSheetInput {
                        name: "Model".to_string(),
                        rows,
                        formulas: BTreeMap::new(),
                        number_formats: number_formats
                            .iter()
                            .map(|(cell, code)| (cell.to_string(), code.to_string()))
                            .collect(),
                        start_row: Some(1),
                        start_column: Some(1),
                    },
                ],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .expect("create model");
        (dir, created.model_id)
    }

    #[test]
    fn cancelled_render_leaves_no_partial_png() {
        let (dir, model_id) = live_model(vec![vec!["value".to_string()]], &[]);
        let token = crate::spreadsheet::operation::SpreadsheetCancellationToken::default();
        token.cancel();
        let context = SpreadsheetOperationContext::new(
            token,
            crate::spreadsheet::operation::SpreadsheetOperationLimits::default(),
        );
        let mut request = RenderRequest::new(model_id);
        request.output_dir = Some(dir.path().to_path_buf());
        let error = render_model_with_context(&request, &context)
            .unwrap_err()
            .to_string();
        assert!(error.contains("spreadsheet_operation_cancelled"));
        assert!(std::fs::read_dir(dir.path()).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("glasswork_render_")
        }));
    }

    fn row(cells: &[&str]) -> Vec<String> {
        cells.iter().map(|cell| cell.to_string()).collect()
    }

    #[test]
    fn rendering_a_live_model_writes_a_real_png_and_reports_its_facts() {
        let (dir, model_id) = live_model(
            vec![
                row(&["Line", "FY26A", "FY27E"]),
                row(&["Revenue", "66731082", "72000000"]),
                row(&["Price", "198.9", "-198.9"]),
            ],
            &[
                ("B2", "#,##0"),
                ("C2", "#,##0"),
                ("B3", "$#,##0.00"),
                ("C3", "$#,##0.00;($#,##0.00)"),
            ],
        );
        let mut request = RenderRequest::new(&model_id);
        request.range = Some("A1:C3".to_string());
        request.output_dir = Some(dir.path().to_path_buf());
        let report = render_model(&request).expect("renders");

        assert!(report.ok);
        assert_eq!(report.sheet, "Model");
        assert_eq!(report.served_range, "A1:C3");
        assert!(!report.clamped);
        assert_eq!(report.cells_drawn, 9);
        // Real bytes on disk, with the PNG magic header — this is the file
        // the tool attaches to the model's context.
        let bytes = std::fs::read(&report.png_path).expect("png written");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(bytes.len(), report.bytes);
        assert!(report.width_px > 0 && report.height_px > 0);
        assert_eq!(report.fonts.family, "JetBrains Mono");
        assert_eq!(report.fonts.source, "bundled");
        assert!(report.fonts.missing_glyph_cells.is_empty());
        // The image is the second-best half: the notes must say what the
        // renderer cannot see, so an empty report never reads as "correct".
        assert!(report
            .notes
            .iter()
            .any(|note| note.contains("projected model only")));
    }

    #[test]
    fn a_narrow_column_reports_the_value_it_cut_off() {
        // The grid clips silently — there is no #### anywhere in the
        // codebase — so a truncated number is invisible in the DOM AND in
        // the PNG unless the payload says so.
        let (dir, model_id) = live_model(vec![row(&["1234567890123456789012345"])], &[]);
        crate::spreadsheet::apply_operations(
            &model_id,
            "test",
            vec![
                crate::spreadsheet::ops::SpreadsheetModelOperation::SetColumnWidth {
                    sheet_name: "Model".to_string(),
                    col: 1,
                    width: 5.0,
                },
            ],
        )
        .expect("narrow the column");

        let mut request = RenderRequest::new(&model_id);
        request.range = Some("A1".to_string());
        request.output_dir = Some(dir.path().to_path_buf());
        let report = render_model(&request).expect("renders");
        assert_eq!(report.truncated_cells, vec!["A1".to_string()]);
    }

    #[test]
    fn the_default_extent_renders_at_or_above_the_readability_floor() {
        // An omitted range must never draw a region the floor refuses.
        let grid = GridLayout::build(
            1,
            DEFAULT_RENDER_ROWS,
            1,
            DEFAULT_RENDER_COLS,
            &[],
            &[],
            true,
        );
        let scale = resolve_scale(grid.width_px(), grid.height_px(), None)
            .expect("the default extent fits");
        assert!(scale >= layout::MIN_SCALE, "{scale}");
    }

    #[test]
    fn an_oversized_request_clamps_and_still_renders() {
        // Clamp-and-report, never reject: an agent that hits an error
        // mid-verification tends to stop verifying.
        let (dir, model_id) = live_model(vec![row(&["a", "b"])], &[]);
        let mut request = RenderRequest::new(&model_id);
        request.range = Some("A1:BZ400".to_string());
        request.scale = Some(0.75);
        request.output_dir = Some(dir.path().to_path_buf());
        let report = render_model(&request).expect("renders");
        assert!(report.clamped);
        assert_eq!(report.served_range, format!("A1:AN{MAX_RENDER_ROWS}"));
        let reason = report.clamp_reason.expect("a clamp reason");
        assert!(reason.contains("AO1:"), "{reason}");
        assert!(std::path::Path::new(&report.png_path).exists());
    }

    /// A live model with one column chart over B2:D2, and the values it
    /// plots.
    fn live_model_with_chart() -> (tempfile::TempDir, String, Vec<f64>) {
        let (dir, model_id) = live_model(
            vec![
                row(&["Segment", "FY25", "FY26", "FY27E"]),
                row(&["Revenue", "41250", "52180", "63400"]),
            ],
            &[],
        );
        let operation: crate::spreadsheet::ops::SpreadsheetModelOperation = serde_json::from_str(
            r#"{"type":"add_chart","sheet_name":"Model","anchor_cell":"F2","width":480.0,
                    "height":300.0,"spec":{"kind":"column","title":"Revenue by year",
                    "categories":"Model!$B$1:$D$1",
                    "series":[{"name":"Revenue","values":"Model!$B$2:$D$2"}]}}"#,
        )
        .expect("the chart operation parses");
        crate::spreadsheet::apply_operations(&model_id, "test", vec![operation])
            .expect("adds the chart");
        (dir, model_id, vec![41250.0, 52180.0, 63400.0])
    }

    #[test]
    fn the_drawn_chart_plots_the_same_numbers_inspect_reports() {
        // THE ASSERTION THAT MAKES A CHART IMAGE WORTH SENDING. `inspect`
        // already resolves each series back to its cells; if the picture
        // and those numbers can disagree, the picture is worse than
        // useless because it looks authoritative. Vega labels every mark
        // with the values it encoded, so this is checkable from the markup
        // — no vision, no pixel comparison.
        let (_dir, model_id, plotted) = live_model_with_chart();

        let inspected = crate::storage::spreadsheet_inspect::inspect_model(
            &crate::storage::spreadsheet_inspect::InspectRequest::new(&model_id),
        )
        .expect("inspects");
        let charts = inspected.charts.expect("charts are inspected");
        let series = &charts.first().expect("one chart").series;
        let inspected_values: Vec<f64> = series
            .iter()
            .flat_map(|series| series.values.iter().flatten().copied())
            .collect();
        assert_eq!(
            inspected_values, plotted,
            "the fixture and inspect must agree before the render is asked to"
        );

        let mut request = RenderRequest::new(&model_id);
        request.range = Some("A1:H12".to_string());
        request.output_dir = Some(_dir.path().to_path_buf());
        let report = render_model(&request).expect("renders");
        let chart = report.charts.first().expect("one chart in the region");

        if !chart.rasterized {
            // No browser here. The OTHER reachable state, asserted in
            // `an_undrawable_chart_keeps_the_placement_box_and_says_why`.
            eprintln!(
                "SKIPPED the plotted-values assertion: {}",
                chart.not_rasterized_reason.clone().unwrap_or_default()
            );
            return;
        }

        // The sheet SVG now carries vega's own markup, so the chart's
        // values are readable straight out of the region render.
        let svg = paint_svg_for(&model_id, &request);
        let drawn = crate::chart_render::plotted_numbers(&svg);
        for value in &inspected_values {
            assert!(
                drawn.iter().any(|drawn| (drawn - value).abs() < 1e-9),
                "inspect says the chart plots {value}, but the drawn marks carry {drawn:?} — the \
                 picture and the numbers disagree"
            );
        }
    }

    /// Re-paint the same request and return the SVG, since the report
    /// carries the PNG rather than the markup.
    fn paint_svg_for(model_id: &str, request: &RenderRequest) -> String {
        let sheet_names = model_sheet_names(model_id).expect("sheets");
        let window = fetch_range(model_id, 0, 1, 12, 1, 8 + SPILL_SCAN_COLS).expect("window");
        let col_widths: Vec<(u32, f64)> = window.col_widths.iter().map(|w| (w.c, w.w)).collect();
        let row_heights: Vec<(u32, f64)> = window.row_heights.iter().map(|h| (h.r, h.h)).collect();
        let grid = GridLayout::build(1, 12, 1, 8, &col_widths, &row_heights, request.headers);
        let charts = collect_charts(
            model_id,
            &sheet_names,
            &window.sheet_name,
            &grid,
            &col_widths,
            &row_heights,
        )
        .expect("charts");
        let placements: Vec<ChartPlacement> = charts
            .into_iter()
            .filter_map(|(_, placement)| placement)
            .collect();
        paint::paint(
            &grid,
            &window.cells,
            &placements,
            &PaintOptions {
                headers: request.headers,
                gridlines: request.gridlines,
                auto_color: request.auto_color,
                highlight: Vec::new(),
            },
        )
        .svg
    }

    fn chart_entry(id: &str, rasterized: bool, reason: Option<&str>) -> RenderChart {
        RenderChart {
            id: id.to_string(),
            anchor_cell: "F2".to_string(),
            width_px: 480.0,
            height_px: 300.0,
            kind: "column".to_string(),
            title: None,
            covers_cells: "F2:J9".to_string(),
            rasterized,
            not_rasterized_reason: reason.map(str::to_string),
        }
    }

    #[test]
    fn the_unrasterized_warning_appears_only_for_charts_that_failed() {
        // BOTH STATES, DETERMINISTICALLY. The end-to-end test below can only
        // exercise whichever branch this machine's browser puts it in, so
        // the note itself is asserted here where both are reachable.
        assert!(unrasterized_chart_note([].iter()).is_none());
        assert!(
            unrasterized_chart_note([chart_entry("cht_1", true, None)].iter()).is_none(),
            "a drawn chart must not carry a warning about undrawn interiors"
        );

        let note = unrasterized_chart_note(
            [
                chart_entry("cht_1", true, None),
                chart_entry(
                    "cht_2",
                    false,
                    Some("Chromium revision 1585606 is downloading"),
                ),
            ]
            .iter(),
        )
        .expect("a mixed render warns about the chart that failed");
        assert!(note.contains("cht_2"), "{note}");
        assert!(
            !note.contains("cht_1"),
            "the warning must name only the charts it applies to: {note}"
        );
        // The reason is the actionable half: "still downloading, retry" is a
        // different next move from "the spec was rejected".
        assert!(note.contains("downloading"), "{note}");
        assert!(note.contains("spreadsheet_model_inspect"), "{note}");
    }

    #[test]
    fn a_drawn_chart_drops_the_unrasterized_warning_and_an_undrawn_one_keeps_it() {
        // BOTH STATES MUST BE REACHABLE. A `rasterized` flag that is always
        // false teaches an agent to ignore it; one that is always true
        // hides a real degradation. This asserts whichever state this
        // machine is in, and that the notes agree with it.
        let (_dir, model_id, _) = live_model_with_chart();
        let mut request = RenderRequest::new(&model_id);
        request.range = Some("A1:H12".to_string());
        request.output_dir = Some(_dir.path().to_path_buf());
        let report = render_model(&request).expect("renders");
        let chart = report.charts.first().expect("one chart");
        let warned = report
            .notes
            .iter()
            .any(|note| note.contains("Chart interiors were NOT drawn"));

        if chart.rasterized {
            assert!(
                chart.not_rasterized_reason.is_none(),
                "a drawn chart must not also carry a reason it was not drawn"
            );
            assert!(
                !warned,
                "the unrasterized warning must disappear once the chart is really drawn: {:?}",
                report.notes
            );
        } else {
            // Degraded, and it must say why in terms an agent can act on.
            let reason = chart
                .not_rasterized_reason
                .as_deref()
                .expect("an undrawn chart states its reason");
            assert!(reason.len() > 20, "uninformative reason: {reason}");
            assert!(warned, "an undrawn chart must warn: {:?}", report.notes);
        }
    }

    /// The composited picture, for a human to LOOK at.
    ///
    /// The assertions above prove the chart's numbers and the note's
    /// wording; only an eye catches a chart nested one column off, which is
    /// exactly how the `parse_cell_ref` transposition bug was found.
    ///
    /// ```text
    /// cargo test --lib spreadsheet::render::tests::eyeball -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "writes a PNG for a human to look at"]
    fn eyeball_a_sheet_with_a_real_chart() {
        let (dir, model_id, _) = live_model_with_chart();
        let mut request = RenderRequest::new(&model_id);
        request.range = Some("A1:H12".to_string());
        request.output_dir = Some(dir.path().to_path_buf());
        let report = render_model(&request).expect("renders");
        let keep = std::env::temp_dir().join("glasswork_sheet_chart_eyeball.png");
        std::fs::copy(&report.png_path, &keep).expect("copy");
        println!(
            "{} rasterized={}",
            keep.display(),
            report.charts[0].rasterized
        );
    }

    #[test]
    fn an_unknown_sheet_names_the_sheets_that_exist() {
        let (_dir, model_id) = live_model(vec![row(&["a"])], &[]);
        let mut request = RenderRequest::new(&model_id);
        request.sheet = Some("Nope".to_string());
        let error = render_model(&request).expect_err("refused").to_string();
        assert!(error.contains("Nope"), "{error}");
        assert!(error.contains("Model"), "{error}");
    }

    #[test]
    fn a_region_inside_the_caps_is_served_whole() {
        let (row_end, col_end, reason) = clamp_region(1, 40, 1, 8);
        assert_eq!((row_end, col_end), (40, 8));
        assert!(reason.is_none());
    }

    #[test]
    fn an_oversized_region_clamps_and_names_the_follow_up() {
        let (row_end, col_end, reason) = clamp_region(1, 400, 1, 60);
        assert_eq!((row_end, col_end), (MAX_RENDER_ROWS, MAX_RENDER_COLS));
        let reason = reason.expect("a clamp reason");
        // The agent must be told exactly what to render next, or it stops.
        assert!(reason.contains("A1:AN200"), "{reason}");
        assert!(reason.contains("AO1:BH200"), "{reason}");
        assert!(reason.contains("A201:BH400"), "{reason}");
    }

    #[test]
    fn highlights_accept_qualified_absolute_and_bare_refs() {
        let rects = parse_highlights(&[
            "Model!$B$2:$D$4".to_string(),
            "A1".to_string(),
            "not a ref".to_string(),
        ]);
        assert_eq!(rects.len(), 2);
        assert_eq!(
            (
                rects[0].row_start,
                rects[0].row_end,
                rects[0].col_start,
                rects[0].col_end
            ),
            (2, 4, 2, 4)
        );
        assert_eq!(rects[1].row_start, 1);
    }

    #[test]
    fn highlights_are_capped_rather_than_unbounded() {
        let many: Vec<String> = (1..=64).map(|row| format!("A{row}")).collect();
        assert_eq!(parse_highlights(&many).len(), MAX_HIGHLIGHTS);
    }

    #[test]
    fn covers_cells_answers_whether_a_chart_sits_on_live_data() {
        // 480x300 at default 132x36 covers 4 columns and 9 rows from J3.
        let covers = covers_cells(3, 10, 480.0, 300.0, &[], &[]);
        assert_eq!(covers, "J3:M11");
        // A custom-width column shifts the answer.
        let covers = covers_cells(3, 10, 480.0, 300.0, &[(10, 480.0)], &[]);
        assert_eq!(covers, "J3:J11");
    }
}
