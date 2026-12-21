//! `chart_render` — one chart implementation, every substrate.
//!
//! This module owns exactly one thing: getting a Vega-Lite spec drawn by
//! Vega. It knows nothing about spreadsheets, decks or documents. A
//! substrate hands it a spec and gets back the SVG that Vega produced and,
//! if it asked for one, a PNG.
//!
//! # Why a browser
//!
//! Because the alternative is a second chart implementation. The chart the
//! user looks at comes from `vegaLiteSpecFromChart`
//! (`apps/desktop/src/components/workbench/spreadsheet/spreadsheetChartVega.ts`),
//! and the only way to draw exactly that chart is to run exactly that code.
//! The sheet rasterizer declined to draw chart interiors for this reason and
//! said so in `spreadsheet::render::paint::paint_charts`; this module is the
//! answer, not a reversal. Note that the two chart paths that already exist
//! — the frontend's palette and `spreadsheet::xlsx_chart`'s — are
//! deliberately byte-aligned with a comment saying so. A third painter would
//! break that discipline, so there isn't one.
//!
//! # Headless output is NOT byte-identical to the on-screen canvas
//!
//! Say it plainly, because someone will eventually compare them. The screen
//! renders on canvas (`vegaEmbedOptions`); this renders with
//! `renderer: 'svg'`, because an SVG string is a golden a human can READ and
//! rasterizes deterministically through the same resvg path the sheet
//! renderer already uses. The screen also leaves the font to the webview's
//! `sans-serif` while this pins the bundled Inter face, since Vega MEASURES
//! text to lay out axes and legends and an unpinned font makes every golden
//! machine-local. **The SVG structure is the thing under test** — the marks,
//! their geometry and the values encoded in them — not a pixel comparison
//! against a canvas.
//!
//! Everything else is held identical on purpose, including the CSP-safe
//! `{ ast: true, expr: interpreter, actions: false }` embed options: the
//! interpreter costs nothing headless and keeps this on the same Vega code
//! path as the screen.
//!
//! # What it costs, measured
//!
//! On an M-series Mac: ~2.4s for the first chart in a process (browser
//! launch plus setting a ~2.5 MB page), then ~500ms per chart while the
//! browser stays warm, and the browser shuts itself down after two idle
//! minutes. Most of the warm cost is vega-lite compiling the spec, not the
//! CDP round trips. That is two orders of magnitude above the chartless
//! sheet raster (~15-40ms), and it is the honest price of never having a
//! second chart implementation. It is paid ONLY by regions that contain a
//! chart; a render with no charts never starts a browser.
//!
//! # This module never fetches data
//!
//! Specs arrive with their values inline. Range resolution belongs to the
//! caller — the frontend injects `fetchRange` into `resolveChartData` and
//! the spreadsheet adapter resolves ranges in Rust. A renderer that could
//! reach the database is a renderer that can disagree with its caller about
//! what it drew.

pub mod bundle;

use std::path::PathBuf;

use serde::Serialize;
use serde_json::Value;

use crate::headless::{self, HeadlessError, PageSpec};
use crate::spreadsheet::render::raster;

pub use bundle::CHART_FONT_FAMILY;

/// The one page this module drives.
static CHART_PAGE: PageSpec = PageSpec {
    key: "chart-render",
    html: bundle::page_html,
};

/// What a caller asks for. Deliberately substrate-free: if you find
/// yourself adding a `model_id` here, the seam is in the wrong place.
#[derive(Debug, Clone)]
pub struct ChartRenderOptions {
    /// The chart's box in CSS pixels, as the substrate stores it.
    pub width_px: u32,
    pub height_px: u32,
    /// Device pixels per CSS pixel for the PNG. Ignored without an
    /// `output_dir`, since no PNG is produced then.
    pub scale: f64,
    pub png_cap_bytes: usize,
    /// Where to write the PNG. `None` means SVG only — which is what a
    /// caller compositing the chart into a larger drawing wants, and it
    /// skips rasterization entirely.
    pub output_dir: Option<PathBuf>,
    /// Filename stem for the PNG, already sanitized by the caller.
    pub file_stem: String,
}

impl Default for ChartRenderOptions {
    fn default() -> Self {
        Self {
            width_px: 480,
            height_px: 300,
            scale: 1.0,
            png_cap_bytes: raster::PNG_CAP_BYTES,
            output_dir: None,
            file_stem: "chart".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ChartRenderStatus {
    /// Vega drew it.
    Rendered,
    /// No browser: absent, still downloading, or unsupported here.
    ChromiumUnavailable,
    /// A browser exists and the render failed — a bad spec, a timeout, a
    /// rasterization failure.
    RenderFailed,
}

/// What came back. `rendered` is the field callers branch on; everything
/// else describes either the drawing or why there isn't one.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderedChart {
    pub rendered: bool,
    pub status: ChartRenderStatus,
    /// Always populated when `!rendered`, and always actionable: an agent
    /// told only "not rasterized" has no next move.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The markup Vega produced. The golden, and the thing under test.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub svg: Option<String>,
    /// Written only when `output_dir` was supplied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub png_path: Option<String>,
    pub width_px: u32,
    pub height_px: u32,
    /// PNG bytes; zero when no PNG was requested.
    pub bytes: usize,
}

impl RenderedChart {
    fn unavailable(options: &ChartRenderOptions, error: &HeadlessError) -> Self {
        let status = match error {
            HeadlessError::Unavailable(_) => ChartRenderStatus::ChromiumUnavailable,
            HeadlessError::Launch(_) | HeadlessError::Failed(_) | HeadlessError::TimedOut(_) => {
                ChartRenderStatus::RenderFailed
            }
        };
        Self {
            rendered: false,
            status,
            detail: Some(error.to_string()),
            svg: None,
            png_path: None,
            width_px: options.width_px,
            height_px: options.height_px,
            bytes: 0,
        }
    }

    fn failed(options: &ChartRenderOptions, detail: String) -> Self {
        Self {
            rendered: false,
            status: ChartRenderStatus::RenderFailed,
            detail: Some(detail),
            svg: None,
            png_path: None,
            width_px: options.width_px,
            height_px: options.height_px,
            bytes: 0,
        }
    }
}

/// The browser situation, without starting anything.
pub fn chromium_status() -> headless::ChromiumStatus {
    headless::status()
}

/// Draw a Vega-Lite spec.
///
/// Never returns `Err` for an environmental problem — a missing browser, a
/// download in flight, a spec Vega rejects all come back as
/// `rendered: false` with a reason, so the caller degrades to whatever it
/// draws without pixels. That is §12's premise: inspection has to be cheap
/// enough to run constantly, and a verify loop that can hang on a 180 MB
/// download is not.
pub fn render(spec: &Value, options: &ChartRenderOptions) -> RenderedChart {
    let expression = page_call(&format!(
        "return await api.renderVegaLite(JSON.parse({}), {}, {});",
        js_string(&spec.to_string()),
        options.width_px,
        options.height_px
    ));
    let svg = match headless::evaluate_json(&CHART_PAGE, expression) {
        Ok(Value::String(svg)) => svg,
        Ok(other) => {
            return RenderedChart::failed(
                options,
                format!("the chart page returned {other} instead of SVG markup"),
            )
        }
        Err(error) => return RenderedChart::unavailable(options, &error),
    };

    let Some(output_dir) = options.output_dir.as_ref() else {
        return RenderedChart {
            rendered: true,
            status: ChartRenderStatus::Rendered,
            detail: None,
            svg: Some(svg),
            png_path: None,
            width_px: options.width_px,
            height_px: options.height_px,
            bytes: 0,
        };
    };

    // Rasterize in Rust rather than screenshotting the page. The SVG is
    // already the golden, so deriving the PNG from exactly that string
    // means a passing golden guarantees the picture; a CDP screenshot would
    // depend on the compositor and device scale factor instead, and would
    // put a second PNG encoder in the tree beside the sheet renderer's.
    let raster = match raster::rasterize_within_cap(&svg, options.scale, options.png_cap_bytes) {
        Ok(raster) => raster,
        Err(detail) => return RenderedChart::failed(options, detail),
    };
    if let Err(error) = std::fs::create_dir_all(output_dir) {
        return RenderedChart::failed(options, format!("could not create the output dir: {error}"));
    }
    let png_path = output_dir.join(format!("{}.png", options.file_stem));
    if let Err(error) = std::fs::write(&png_path, &raster.png) {
        return RenderedChart::failed(options, format!("could not write the PNG: {error}"));
    }
    RenderedChart {
        rendered: true,
        status: ChartRenderStatus::Rendered,
        detail: None,
        svg: Some(svg),
        png_path: Some(png_path.display().to_string()),
        width_px: raster.width_px,
        height_px: raster.height_px,
        bytes: raster.png.len(),
    }
}

/// Run one of the page's named spec builders and return the Vega-Lite spec.
///
/// The seam that keeps this module substrate-free: Rust sends a builder
/// NAME and JSON arguments and cannot ask the page to run anything else.
/// The spreadsheet adapter asks for `vegaLiteSpecFromChart`; a deck will
/// register its own beside it and reuse every line of [`render`] unchanged.
pub fn build_spec(builder: &str, args: &[Value]) -> Result<Value, HeadlessError> {
    let arguments = Value::Array(args.to_vec());
    let expression = page_call(&format!(
        "return api.buildSpec({}, JSON.parse({}));",
        js_string(builder),
        js_string(&arguments.to_string())
    ));
    headless::evaluate_json(&CHART_PAGE, expression)
}

/// The page's own account of which fonts it is drawing with.
///
/// Used by the test that proves no host font reaches the render; see
/// `fontProbe` in `chartRenderEntry.ts` for what the two widths mean.
pub fn font_probe() -> Result<Value, HeadlessError> {
    let expression = page_call(&format!(
        "await api.renderVegaLite(JSON.parse({}), 200, 120);\n  return api.fontProbe();",
        js_string(PROBE_SPEC)
    ));
    headless::evaluate_json(&CHART_PAGE, expression)
}

/// A minimal spec, drawn before probing so the font has been exercised by a
/// real render rather than only by a measurement.
const PROBE_SPEC: &str = r#"{"data":{"values":[{"a":"x","b":1}]},"mark":"bar","encoding":{"x":{"field":"a","type":"nominal"},"y":{"field":"b","type":"quantitative"}}}"#;

/// Wrap a call to the page's API in the boilerplate every call needs.
///
/// Two things happen here. First, `body` runs with `api` already bound: the
/// module script that defines the global loads asynchronously, so the first
/// evaluation can arrive before it exists, and this polls rather than
/// sleeping a fixed amount — a fixed sleep is either flaky or slow, and
/// this is the hot path of a loop meant to run constantly.
///
/// Second, and less obviously, everything is inside ONE function body.
/// Evaluations share a page and therefore share global scope, so a
/// top-level `const` would be redeclared on the second call and every
/// render after the first would fail with a SyntaxError.
fn page_call(body: &str) -> String {
    format!(
        "(async () => {{\n  const started = Date.now();\n  while (!window.glassworkChartRender) \
         {{\n    if (Date.now() - started > 15000) throw new Error('the chart bundle did not \
         load');\n    await new Promise((resolve) => setTimeout(resolve, 5));\n  }}\n  const api = \
         window.glassworkChartRender;\n  {body}\n}})()"
    )
}

/// Every number a drawn chart says it plotted, in mark order.
///
/// Vega gives each mark an `aria-label` naming the fields it encoded
/// (`"category: FY25; value: 41.2%; series: Margin"`), which is what makes
/// "does the picture agree with the numbers" answerable from the MARKUP —
/// no vision, no pixel comparison, no reading bar heights off a scale.
///
/// Two things this deliberately does NOT do. It does not match on the label
/// text: the label carries the FORMATTED value (`41.2%` for `0.412`), so a
/// string compare would be asserting the number format rather than the
/// datum. And it does not reimplement that formatting to undo it — it feeds
/// the label back through
/// [`numeric_cell_value`](crate::storage::spreadsheet_inspect::numeric_cell_value),
/// the same coercion the chart pipeline uses to turn a cell's display
/// string into a number, already pinned against its TypeScript twin.
///
/// Every numeric field is collected rather than a fixed key list, because
/// the key IS the field name and it varies by caller: the spreadsheet
/// builder emits `value`, a waterfall emits `start`/`end`, and a spec
/// written by hand emits whatever its author called the column. Collecting
/// all of them makes this a SUBSET check — "the numbers you bound are
/// somewhere in the drawing" — which is the claim worth making. A category
/// that happens to look like a number adds a harmless extra.
pub fn plotted_numbers(svg: &str) -> Vec<f64> {
    let mut out = Vec::new();
    for label in svg.split("aria-label=\"").skip(1) {
        let Some(label) = label.split('"').next() else {
            continue;
        };
        // Axis, legend and title labels describe a SCALE or chrome, not a
        // datum. Including them would let a chart pass this check by
        // drawing the right axis over the wrong bars.
        if label.contains("-axis ") || label.contains("legend for") || label.starts_with("Title") {
            continue;
        }
        for field in label.split(';') {
            let Some((_field_name, value)) = field.split_once(':') else {
                continue;
            };
            if let Some(number) =
                crate::storage::spreadsheet_inspect::numeric_cell_value(value.trim(), None)
            {
                out.push(number);
            }
        }
    }
    out
}

/// Embed arbitrary text as a JavaScript string literal.
///
/// Everything crossing into the page goes through here and is then
/// `JSON.parse`d on the other side, so a chart title containing a quote, a
/// backslash or a line separator cannot terminate the expression early.
fn js_string(value: &str) -> String {
    serde_json::to_string(value).expect("a string always serializes")
}

#[cfg(test)]
mod tests;
