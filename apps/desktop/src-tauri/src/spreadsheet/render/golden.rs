//! SVG goldens: the primary regression gate for the painter.
//!
//! Each fixture in `fixtures/render/` is a JSON description of one region —
//! cells, styles, widths, heights, charts, options — beside the SVG string
//! it must produce. A failure here is meant to be READ, not just noticed:
//! the diff names the attribute and the element that changed, which is the
//! whole reason this renderer emits markup on the way to pixels.
//!
//! Regenerate after an intentional painter change:
//!
//! ```text
//! GLASSWORK_UPDATE_RENDER_GOLDENS=1 cargo test --lib render::golden
//! ```
//!
//! and READ the resulting diff before committing it. A golden updated
//! without reading the diff is a golden that no longer tests anything.
//!
//! The fixture types below mirror the projection's wire structs rather than
//! deriving `Deserialize` on them: those structs are the frontend contract,
//! and a test harness is not a reason to widen them.

use std::collections::HashMap;

use serde::Deserialize;

use crate::spreadsheet::a1::parse_cell_ref;
use crate::spreadsheet::ops::{
    SpreadsheetAlignState, SpreadsheetBorderEdgeState, SpreadsheetBorderState,
    SpreadsheetCellStyleState,
};
use crate::storage::spreadsheet_grid::SpreadsheetGridCell;

use super::layout::GridLayout;
use super::paint::{paint, ChartPlacement, PaintOptions};
use super::{fixture_dir, parse_highlights};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    /// Why this fixture exists. Printed on failure so the diff is readable
    /// without opening the JSON.
    what: String,
    row_start: u32,
    row_end: u32,
    col_start: u32,
    col_end: u32,
    #[serde(default)]
    col_widths: Vec<(u32, f64)>,
    #[serde(default)]
    row_heights: Vec<(u32, f64)>,
    #[serde(default = "yes")]
    headers: bool,
    #[serde(default = "yes")]
    gridlines: bool,
    #[serde(default = "yes")]
    auto_color: bool,
    #[serde(default)]
    highlight: Vec<String>,
    #[serde(default)]
    charts: Vec<FixtureChart>,
    #[serde(default)]
    cells: Vec<FixtureCell>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FixtureChart {
    title: String,
    kind: String,
    anchor_cell: String,
    width_px: f64,
    height_px: f64,
    /// A vega drawing to composite, standing in for a live headless render
    /// so the compositing path is golden-ed with no browser.
    #[serde(default)]
    svg: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FixtureCell {
    r: u32,
    c: u32,
    #[serde(default)]
    v: String,
    #[serde(default)]
    f: Option<String>,
    #[serde(default)]
    nf: Option<String>,
    #[serde(default)]
    t: Option<String>,
    #[serde(default)]
    st: Option<FixtureStyle>,
}

#[derive(Debug, Deserialize)]
struct FixtureStyle {
    #[serde(default)]
    fc: Option<String>,
    #[serde(default)]
    b: Option<bool>,
    #[serde(default)]
    i: Option<bool>,
    #[serde(default)]
    u: Option<bool>,
    #[serde(default)]
    bg: Option<String>,
    #[serde(default)]
    bd: Option<FixtureBorders>,
    #[serde(default)]
    al: Option<FixtureAlign>,
}

#[derive(Debug, Deserialize)]
struct FixtureBorders {
    #[serde(default)]
    t: Option<FixtureEdge>,
    #[serde(default)]
    b: Option<FixtureEdge>,
    #[serde(default)]
    l: Option<FixtureEdge>,
    #[serde(default)]
    r: Option<FixtureEdge>,
}

#[derive(Debug, Deserialize)]
struct FixtureEdge {
    s: String,
    c: String,
}

#[derive(Debug, Deserialize)]
struct FixtureAlign {
    #[serde(default)]
    h: Option<String>,
    #[serde(default)]
    v: Option<String>,
}

/// The projection serves `t` as a `&'static str`; map the fixture's owned
/// string onto the same four discriminants the engine produces.
fn value_type(raw: Option<&str>) -> Option<&'static str> {
    match raw {
        Some("n") => Some("n"),
        Some("b") => Some("b"),
        Some("e") => Some("e"),
        Some("s") => Some("s"),
        _ => None,
    }
}

impl FixtureEdge {
    fn into_state(self) -> SpreadsheetBorderEdgeState {
        SpreadsheetBorderEdgeState {
            s: self.s,
            c: self.c,
        }
    }
}

impl FixtureStyle {
    fn into_state(self) -> SpreadsheetCellStyleState {
        SpreadsheetCellStyleState {
            fc: self.fc,
            b: self.b,
            i: self.i,
            u: self.u,
            bg: self.bg,
            bd: self.bd.map(|bd| SpreadsheetBorderState {
                t: bd.t.map(FixtureEdge::into_state),
                b: bd.b.map(FixtureEdge::into_state),
                l: bd.l.map(FixtureEdge::into_state),
                r: bd.r.map(FixtureEdge::into_state),
            }),
            al: self.al.map(|al| SpreadsheetAlignState { h: al.h, v: al.v }),
        }
    }
}

impl FixtureCell {
    fn into_cell(self) -> SpreadsheetGridCell {
        SpreadsheetGridCell {
            r: self.r,
            c: self.c,
            v: self.v,
            f: self.f,
            nf: self.nf,
            t: value_type(self.t.as_deref()),
            st: self.st.map(FixtureStyle::into_state),
            src: None,
            raw: None,
        }
    }
}

/// Render one fixture to its SVG string.
fn render_fixture(fixture: Fixture) -> String {
    let grid = GridLayout::build(
        fixture.row_start,
        fixture.row_end,
        fixture.col_start,
        fixture.col_end,
        &fixture.col_widths,
        &fixture.row_heights,
        fixture.headers,
    );
    let placements: Vec<ChartPlacement> = fixture
        .charts
        .iter()
        .filter_map(|chart| {
            let (col, row) = parse_cell_ref(&chart.anchor_cell)?;
            Some(ChartPlacement {
                title: chart.title.clone(),
                kind_label: chart.kind.clone(),
                x: grid.col_left(col as u32)?,
                y: grid.row_top(row as u32)?,
                width: chart.width_px,
                height: chart.height_px,
                // Fixtures may carry a pre-recorded vega drawing so the
                // COMPOSITING is locked by a golden without these tests
                // needing a browser. The chart's own markup is golden-ed
                // separately under `fixtures/chart/`.
                svg: chart.svg.clone(),
            })
        })
        .collect();
    let cells: Vec<SpreadsheetGridCell> = fixture
        .cells
        .into_iter()
        .map(FixtureCell::into_cell)
        .collect();
    let options = PaintOptions {
        headers: fixture.headers,
        gridlines: fixture.gridlines,
        auto_color: fixture.auto_color,
        highlight: parse_highlights(&fixture.highlight),
    };
    paint(&grid, &cells, &placements, &options).svg
}

fn fixture_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(fixture_dir())
        .expect("fixtures/render exists")
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            // `contract.facts.json` is the renderer's OUTPUT for the
            // contract fixture, not another fixture to render.
            let stem = path.file_stem()?.to_str()?;
            (path.extension()?.to_str()? == "json" && !stem.ends_with(".facts"))
                .then(|| stem.to_string())
        })
        .collect();
    names.sort();
    names
}

#[test]
fn svg_goldens() {
    let update = std::env::var("GLASSWORK_UPDATE_RENDER_GOLDENS").is_ok();
    let names = fixture_names();
    assert!(!names.is_empty(), "no render fixtures found");
    let mut failures: Vec<String> = Vec::new();

    for name in &names {
        let json_path = fixture_dir().join(format!("{name}.json"));
        let svg_path = fixture_dir().join(format!("{name}.svg"));
        let raw = std::fs::read_to_string(&json_path).expect("read fixture");
        let fixture: Fixture = serde_json::from_str(&raw)
            .unwrap_or_else(|error| panic!("parse fixture {name}: {error}"));
        let what = fixture.what.clone();
        let actual = render_fixture(fixture);

        if update {
            std::fs::write(&svg_path, &actual).expect("write golden");
            continue;
        }
        let expected = std::fs::read_to_string(&svg_path).unwrap_or_else(|error| {
            panic!(
                "missing golden {}: {error} — regenerate with GLASSWORK_UPDATE_RENDER_GOLDENS=1",
                svg_path.display()
            )
        });
        if expected != actual {
            failures.push(format!(
                "{name} ({what}):\n{}",
                first_diff(&expected, &actual)
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "SVG goldens drifted. Read every line below before regenerating with \
         GLASSWORK_UPDATE_RENDER_GOLDENS=1 — an unread golden update tests nothing.\n\n{}",
        failures.join("\n\n")
    );
}

/// The differing lines, which is the whole value of an SVG golden over a
/// pixel one.
fn first_diff(expected: &str, actual: &str) -> String {
    let expected: Vec<&str> = expected.lines().collect();
    let actual: Vec<&str> = actual.lines().collect();
    let mut out = Vec::new();
    for index in 0..expected.len().max(actual.len()) {
        let (left, right) = (expected.get(index), actual.get(index));
        if left != right {
            out.push(format!(
                "  line {}:\n    expected: {}\n    actual:   {}",
                index + 1,
                left.unwrap_or(&"<end of file>"),
                right.unwrap_or(&"<end of file>")
            ));
        }
        if out.len() >= 8 {
            out.push("  ... (further differences suppressed)".to_string());
            break;
        }
    }
    out.join("\n")
}

#[test]
fn every_fixture_rasterizes_deterministically() {
    // Tier 2 in miniature. Committed PNG goldens are deliberately NOT part
    // of this suite: antialiasing shifts on a resvg/tiny-skia bump would
    // break them for no semantic reason, and the SVG above already catches
    // every change that means something. What must hold is that each
    // fixture reaches real PNG bytes and does so identically on repeat —
    // the property that makes the whole renderer trustworthy in CI.
    for name in fixture_names() {
        let raw = std::fs::read_to_string(fixture_dir().join(format!("{name}.json")))
            .expect("read fixture");
        let fixture: Fixture = serde_json::from_str(&raw).expect("parse fixture");
        let svg = render_fixture(fixture);
        let first = super::raster::rasterize(&svg, 1.0)
            .unwrap_or_else(|error| panic!("rasterize {name}: {error}"));
        let second = super::raster::rasterize(&svg, 1.0).expect("rasterize again");
        assert_eq!(&first.png[..8], b"\x89PNG\r\n\x1a\n", "{name} is not a PNG");
        assert_eq!(first.png, second.png, "{name} rasterized differently twice");
        assert!(first.width_px > 0 && first.height_px > 0, "{name} is empty");
    }
}

#[test]
fn fixtures_cover_the_features_that_actually_break() {
    // A golden suite that quietly loses a case is worse than none. These
    // are the paint behaviours with a history of drifting between the two
    // painters; dropping one should fail here, not go unnoticed.
    let mut seen: HashMap<&str, bool> = [
        ("number formats", false),
        ("explicit borders", false),
        ("font styles", false),
        ("custom geometry", false),
        ("truncation", false),
        ("charts", false),
        ("empty region", false),
    ]
    .into_iter()
    .collect();

    for name in fixture_names() {
        let raw = std::fs::read_to_string(fixture_dir().join(format!("{name}.json")))
            .expect("read fixture");
        let fixture: Fixture = serde_json::from_str(&raw).expect("parse fixture");
        if fixture.cells.iter().any(|cell| cell.nf.is_some()) {
            seen.insert("number formats", true);
        }
        if fixture
            .cells
            .iter()
            .any(|cell| cell.st.as_ref().is_some_and(|st| st.bd.is_some()))
        {
            seen.insert("explicit borders", true);
        }
        if fixture.cells.iter().any(|cell| {
            cell.st
                .as_ref()
                .is_some_and(|st| st.b.is_some() || st.i.is_some() || st.u.is_some())
        }) {
            seen.insert("font styles", true);
        }
        if !fixture.col_widths.is_empty() || !fixture.row_heights.is_empty() {
            seen.insert("custom geometry", true);
        }
        if fixture.what.contains("truncat") {
            seen.insert("truncation", true);
        }
        if !fixture.charts.is_empty() {
            seen.insert("charts", true);
        }
        if fixture.cells.is_empty() {
            seen.insert("empty region", true);
        }
    }

    let missing: Vec<&str> = seen
        .iter()
        .filter(|(_, covered)| !**covered)
        .map(|(feature, _)| *feature)
        .collect();
    assert!(
        missing.is_empty(),
        "the render golden suite lost coverage of: {missing:?}"
    );
}

#[test]
#[ignore = "developer eyeball: writes PNGs to the scratchpad for visual review"]
fn write_fixture_pngs_for_review() {
    let out = std::path::PathBuf::from(
        std::env::var("GLASSWORK_RENDER_PREVIEW_DIR").unwrap_or_else(|_| "/tmp".to_string()),
    );
    for name in fixture_names() {
        let raw = std::fs::read_to_string(fixture_dir().join(format!("{name}.json")))
            .expect("read fixture");
        let fixture: Fixture = serde_json::from_str(&raw).expect("parse fixture");
        let svg = render_fixture(fixture);
        let raster = super::raster::rasterize(&svg, 2.0).expect("rasterize");
        std::fs::write(out.join(format!("{name}.png")), raster.png).expect("write preview");
    }
}

/// The fixture the DOM contract lock is built on.
pub(crate) const CONTRACT_FIXTURE: &str = "contract";

#[test]
fn contract_facts_golden() {
    // The other half of this lock lives in
    // apps/desktop/e2e/workbench-spreadsheet-render-contract.spec.ts, which
    // seeds the SAME fixture into the Tauri mock, mounts the REAL React
    // grid, and asserts `getComputedStyle` for every cell equals the
    // records written here.
    //
    // Why a committed file rather than a live call: the e2e harness runs
    // Playwright against the Vite dev server with every Tauri command
    // mocked (apps/desktop/playwright.config.ts) — there is no Rust
    // process to ask. A new IPC command would be answered by the mock, so
    // the test would compare the DOM against the mock and prove nothing.
    // Handing the renderer's own output across as an artifact keeps the
    // comparison honest and works in the frontend-only CI job.
    let raw = std::fs::read_to_string(fixture_dir().join(format!("{CONTRACT_FIXTURE}.json")))
        .expect("read contract fixture");
    let fixture: Fixture = serde_json::from_str(&raw).expect("parse contract fixture");
    assert!(
        fixture.headers && fixture.gridlines && fixture.auto_color,
        "the contract fixture must keep the grid's real defaults — the DOM has no way to \
         turn headers, gridlines or the AutoColor lens off, so a fixture that does cannot \
         be compared against it"
    );
    assert!(
        fixture.charts.is_empty() && fixture.highlight.is_empty(),
        "charts and highlights are render-only chrome with no DOM counterpart; keep them \
         out of the contract region"
    );

    let grid = GridLayout::build(
        fixture.row_start,
        fixture.row_end,
        fixture.col_start,
        fixture.col_end,
        &fixture.col_widths,
        &fixture.row_heights,
        fixture.headers,
    );
    let cells: Vec<SpreadsheetGridCell> = fixture
        .cells
        .into_iter()
        .map(FixtureCell::into_cell)
        .collect();
    let index: std::collections::HashMap<(u32, u32), &SpreadsheetGridCell> =
        cells.iter().map(|cell| ((cell.r, cell.c), cell)).collect();
    let facts = super::facts::cell_facts(&grid, &index, fixture.auto_color, fixture.gridlines);
    let actual = format!(
        "{}\n",
        serde_json::to_string_pretty(&facts).expect("serialize facts")
    );

    let path = fixture_dir().join(format!("{CONTRACT_FIXTURE}.facts.json"));
    if std::env::var("GLASSWORK_UPDATE_RENDER_GOLDENS").is_ok() {
        std::fs::write(&path, &actual).expect("write contract facts");
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "missing {}: {error} — regenerate with GLASSWORK_UPDATE_RENDER_GOLDENS=1",
            path.display()
        )
    });
    assert_eq!(
        expected,
        actual,
        "the render's per-cell facts changed.\n{}\n\nIf this change is intended, regenerate \
         AND run the e2e contract spec — the React grid must move with it or the two painters \
         have drifted:\n  corepack pnpm --dir apps/desktop e2e workbench-spreadsheet-render-contract",
        first_diff(&expected, &actual)
    );
}
