//! The spreadsheet's adapter onto [`crate::chart_render`].
//!
//! A THIN layer ABOVE the seam, and deliberately so. Everything below —
//! the browser, the page, vega, the SVG — knows nothing about spreadsheets.
//! This module knows the two things that are specific to one: how to read a
//! chart's ranges out of the live projection, and which page builder turns
//! a `SpreadsheetChartSpec` into a Vega-Lite spec. A deck supplies its own
//! answers to those two questions and reuses the rest unchanged.
//!
//! # Ranges are resolved HERE, not in the renderer
//!
//! The frontend injects `fetchRange` into `resolveChartData`, so range
//! resolution has always been the caller's job; this is the Rust half of
//! that same split. A renderer able to reach the database is a renderer
//! that can disagree with its caller about what it drew — and the whole
//! value of a chart image is that it agrees.

use serde_json::{json, Map, Value};

use crate::chart_render::{self, ChartRenderOptions, RenderedChart};
use crate::spreadsheet::a1::{parse_a1_range, parse_cell_ref};
use crate::spreadsheet::ops::{SpreadsheetChartSpec, SpreadsheetChartState};
use crate::storage::spreadsheet_grid::fetch_range;

/// The page builder that turns a stored chart spec into Vega-Lite. Named
/// rather than inlined so the one string that couples Rust to the frontend
/// is greppable from both sides.
const SPEC_BUILDER: &str = "vegaLiteSpecFromChart";

/// `resolveChartData` caps a single range at the projection's own window,
/// and a chart range beyond that is a spec bug rather than a fetch to fan
/// out. Mirrored from `spreadsheetChartVega.ts` so both sides truncate the
/// same range identically.
const MAX_RANGE_ROWS: u32 = 512;
const MAX_RANGE_COLS: u32 = 128;

/// Draw one stored chart, or explain why not.
///
/// Never fails: a missing browser, a download in flight, or a spec vega
/// rejects all come back as `rendered: false` with a reason, and the caller
/// keeps drawing its placement box.
pub fn render_chart(
    model_id: &str,
    sheet_names: &[String],
    chart: &SpreadsheetChartState,
) -> RenderedChart {
    let options = ChartRenderOptions {
        width_px: chart.width_px.round().max(1.0) as u32,
        height_px: chart.height_px.round().max(1.0) as u32,
        ..Default::default()
    };
    let resolved = resolve_chart_data(model_id, sheet_names, &chart.spec);
    let spec_value = match serde_json::to_value(&chart.spec) {
        Ok(value) => value,
        Err(error) => {
            return not_rendered(
                &options,
                format!("the stored chart spec is not JSON: {error}"),
            )
        }
    };
    match chart_render::build_spec(SPEC_BUILDER, &[spec_value, resolved]) {
        Ok(vega_lite) => chart_render::render(&vega_lite, &options),
        Err(error) => not_rendered(&options, error.to_string()),
    }
}

fn not_rendered(options: &ChartRenderOptions, detail: String) -> RenderedChart {
    RenderedChart {
        rendered: false,
        status: chart_render::ChartRenderStatus::RenderFailed,
        detail: Some(detail),
        svg: None,
        png_path: None,
        width_px: options.width_px,
        height_px: options.height_px,
        bytes: 0,
    }
}

/// Every sheet-qualified range a chart references, in spec order, deduped.
///
/// The Rust twin of `chartRangeRefs`: categories, then each series' values
/// and — only when it is itself a reference rather than a literal label —
/// its name.
fn chart_range_refs(spec: &SpreadsheetChartSpec) -> Vec<String> {
    let mut refs: Vec<String> = Vec::new();
    let mut push = |candidate: Option<&String>| {
        if let Some(reference) = candidate {
            if parse_range(reference).is_some() && !refs.contains(reference) {
                refs.push(reference.clone());
            }
        }
    };
    push(spec.categories.as_ref());
    for series in &spec.series {
        push(Some(&series.values));
        push(series.name.as_ref());
    }
    refs
}

/// Sheet name plus 1-based inclusive bounds, or `None` for anything that is
/// not a sheet-qualified A1 range.
///
/// Chart refs MUST be sheet-qualified — there is no active-sheet fallback
/// to guess against, on either side.
fn parse_range(reference: &str) -> Option<(String, u32, u32, u32, u32)> {
    let (sheet, body) = crate::spreadsheet::ops::split_sheet_qualified_ref(reference)?;
    let body = body.replace('$', "");
    // parse_cell_ref yields (COLUMN, row).
    let ((c1, r1), (c2, r2)) =
        parse_a1_range(&body).or_else(|| parse_cell_ref(&body).map(|cell| (cell, cell)))?;
    Some((
        sheet,
        r1.min(r2) as u32,
        r1.max(r2) as u32,
        c1.min(c2) as u32,
        c1.max(c2) as u32,
    ))
}

/// Read every range a chart needs, keyed by the ref EXACTLY as written.
///
/// The Rust twin of `resolveChartData`: ranges flatten row-major with blank
/// cells KEPT, so a series stays aligned with its categories. An
/// unresolvable ref is omitted rather than faked, and the spec builder
/// already treats a missing key as an empty series.
fn resolve_chart_data(
    model_id: &str,
    sheet_names: &[String],
    spec: &SpreadsheetChartSpec,
) -> Value {
    let mut resolved = Map::new();
    for reference in chart_range_refs(spec) {
        let Some((sheet, row_start, row_end, col_start, col_end)) = parse_range(&reference) else {
            continue;
        };
        let Some(sheet_index) = sheet_names
            .iter()
            .position(|name| name.eq_ignore_ascii_case(&sheet))
        else {
            continue;
        };
        let row_end = row_end.min(row_start + MAX_RANGE_ROWS - 1);
        let col_end = col_end.min(col_start + MAX_RANGE_COLS - 1);
        let Ok(window) = fetch_range(
            model_id,
            sheet_index as u32,
            row_start,
            row_end,
            col_start,
            col_end,
        ) else {
            continue;
        };
        let mut cells =
            Vec::with_capacity(((row_end - row_start + 1) * (col_end - col_start + 1)) as usize);
        for row in row_start..=row_end {
            for col in col_start..=col_end {
                let found = window
                    .cells
                    .iter()
                    .find(|cell| cell.r == row && cell.c == col);
                cells.push(match found {
                    Some(cell) => match cell.t {
                        Some(kind) => json!({ "v": cell.v, "t": kind }),
                        None => json!({ "v": cell.v }),
                    },
                    None => json!({ "v": "" }),
                });
            }
        }
        resolved.insert(reference, Value::Array(cells));
    }
    Value::Object(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> SpreadsheetChartSpec {
        serde_json::from_value(json!({
            "kind": "column",
            "title": "Revenue",
            "categories": "Model!$B$4:$E$4",
            "series": [
                { "values": "Model!$B$5:$E$5", "name": "Model!$A$5" },
                // A literal legend label, not a reference.
                { "values": "Model!$B$6:$E$6", "name": "Retail" },
                // A duplicate of the first series' values.
                { "values": "Model!$B$5:$E$5" }
            ]
        }))
        .expect("the fixture matches the stored spec shape")
    }

    #[test]
    fn range_refs_match_the_typescript_rules() {
        // Ported from `chartRangeRefs`: categories first, then per series
        // values then name; literal names are NOT refs; duplicates collapse
        // while preserving first-seen order.
        assert_eq!(
            chart_range_refs(&spec()),
            vec![
                "Model!$B$4:$E$4".to_string(),
                "Model!$B$5:$E$5".to_string(),
                "Model!$A$5".to_string(),
                "Model!$B$6:$E$6".to_string(),
            ]
        );
    }

    #[test]
    fn a_ref_that_is_not_sheet_qualified_is_not_a_ref() {
        // Both sides refuse to guess an active sheet, so an unqualified
        // range must resolve to nothing rather than to the first sheet.
        assert!(parse_range("B4:E4").is_none());
        assert!(parse_range("Model!B4:E4").is_some());
        assert!(parse_range("'My Sheet'!$B$4").is_some());
    }

    #[test]
    fn ranges_parse_column_first_exactly_as_a1_returns_them() {
        // The trap slice 1 fell into: `parse_cell_ref` yields (COLUMN, row),
        // and naming the halves the other way round silently transposes the
        // region — a plausible-looking chart drawn from the wrong cells.
        let (sheet, row_start, row_end, col_start, col_end) =
            parse_range("Model!$B$4:$E$9").expect("parses");
        assert_eq!(sheet, "Model");
        assert_eq!((row_start, row_end), (4, 9));
        assert_eq!((col_start, col_end), (2, 5));
    }

    #[test]
    fn a_reversed_range_is_normalized_rather_than_read_backwards() {
        let (_, row_start, row_end, col_start, col_end) =
            parse_range("Model!$E$9:$B$4").expect("parses");
        assert_eq!((row_start, row_end, col_start, col_end), (4, 9, 2, 5));
    }
}
