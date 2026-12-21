//! Chart goldens, and the proofs that make them worth having.
//!
//! Same convention as `spreadsheet::render::golden`: the committed artifact
//! is the SVG STRING, because a failure here is meant to be READ. A pixel
//! diff says "1,412 pixels changed"; this says which mark moved.
//!
//! Regenerate after an intentional change:
//!
//! ```text
//! GLASSWORK_UPDATE_RENDER_GOLDENS=1 cargo test --lib chart_render
//! ```
//!
//! and READ the diff before committing it.
//!
//! # These tests need a browser
//!
//! Unlike the sheet rasterizer, this pipeline cannot run without Chromium —
//! that is the price of never writing a second chart implementation. On a
//! machine with no browser they REPORT that they were skipped rather than
//! passing quietly. Set `GLASSWORK_REQUIRE_CHROMIUM=1` (CI, once a browser
//! is provisioned) to turn the skip into a failure; the contract lives in
//! `headless::test_support`, shared with the print and PDF tests.

use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;

use super::*;

/// Can the resolved browser actually start?
///
/// Memoized: the answer cannot change inside one test process, and paying a
/// launch per test would add seconds to the suite. Matches on
/// `HeadlessError::Launch` rather than reading the message, which is why that
/// variant exists.
fn probe_launch() -> Result<(), String> {
    use std::sync::OnceLock;
    static PROBE: OnceLock<Result<(), String>> = OnceLock::new();
    PROBE
        .get_or_init(|| {
            // A builder name nothing registers. If the browser boots, this
            // comes back as an evaluation failure — which is a PASS for this
            // probe: the browser answered. Only a launch failure means the
            // environment has no usable browser.
            match build_spec("__glasswork_launch_probe__", &[]) {
                Ok(_) => Ok(()),
                Err(headless::HeadlessError::Launch(detail)) => Err(detail),
                Err(headless::HeadlessError::Unavailable(status)) => Err(status.detail()),
                Err(_) => Ok(()),
            }
        })
        .clone()
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("chart")
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    /// Why this fixture exists. Printed on failure so the diff is readable
    /// without opening the JSON.
    what: String,
    width_px: u32,
    height_px: u32,
    /// A named page builder plus its arguments — the spreadsheet path,
    /// which exercises `vegaLiteSpecFromChart` itself.
    #[serde(default)]
    builder: Option<String>,
    #[serde(default)]
    args: Vec<Value>,
    /// A finished Vega-Lite spec — the path a deck or a document will take.
    #[serde(default)]
    vega_lite: Option<Value>,
    /// Numbers that MUST appear in the drawn output. The assertion that
    /// makes a chart image worth sending: the picture agrees with the
    /// values, checkable without vision.
    #[serde(default)]
    plotted_values: Vec<f64>,
}

/// Whether a browser is available, and what to do when it is not.
///
/// Returns false to skip. Deliberately loud: a chart test that silently
/// passes on a machine with no browser is a test that has stopped testing.
fn browser_available(test: &str) -> bool {
    let status = chromium_status();
    if status.executable().is_some() {
        // A resolved path is not a usable browser. GitHub's Linux runners
        // have carried a Chromium that resolves fine and then dies during
        // its own startup — `Check failed: !loaded_locale.empty()`, thrown
        // by ChromeMainDelegate::PreSandboxStartup before any of our code
        // runs — so these tests failed for four straight commits on a
        // condition this guard was written to catch and could not see.
        //
        // Probe once per process. A browser that cannot boot is the same
        // situation as a missing one, and it gets the same loud skip;
        // GLASSWORK_REQUIRE_CHROMIUM=1 still turns it into a failure
        // wherever a browser is genuinely provisioned.
        match probe_launch() {
            Ok(()) => return true,
            Err(detail) => {
                headless::test_support::skip_without_chromium(
                    test,
                    &format!("A Chromium resolved but will not launch: {detail}"),
                );
                return false;
            }
        }
    }
    headless::test_support::skip_without_chromium(
        test,
        &format!(
            "{} Set {} to a Chromium binary.",
            status.detail(),
            crate::headless::chromium::EXECUTABLE_ENV
        ),
    );
    false
}

fn fixture_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(fixture_dir())
        .expect("fixtures/chart exists")
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            // `?` cannot cross into the `then` closure — it returns String,
            // not Option<String>. Resolve the stem first, then gate on it.
            let stem = path.file_stem()?.to_str()?.to_string();
            (path.extension()?.to_str()? == "json").then_some(stem)
        })
        .collect();
    names.sort();
    names
}

fn spec_for(fixture: &Fixture, name: &str) -> Value {
    match (&fixture.builder, &fixture.vega_lite) {
        (Some(builder), _) => build_spec(builder, &fixture.args)
            .unwrap_or_else(|error| panic!("{name}: building the spec failed: {error}")),
        (None, Some(spec)) => spec.clone(),
        (None, None) => panic!("{name}: fixture has neither `builder` nor `vegaLite`"),
    }
}

fn render_fixture(fixture: &Fixture, name: &str) -> RenderedChart {
    let spec = spec_for(fixture, name);
    render(
        &spec,
        &ChartRenderOptions {
            width_px: fixture.width_px,
            height_px: fixture.height_px,
            ..Default::default()
        },
    )
}

#[test]
fn svg_goldens() {
    if !browser_available("svg_goldens") {
        return;
    }
    let update = std::env::var("GLASSWORK_UPDATE_RENDER_GOLDENS").is_ok();
    let names = fixture_names();
    assert!(!names.is_empty(), "no chart fixtures found");
    let mut failures: Vec<String> = Vec::new();

    for name in &names {
        let raw = std::fs::read_to_string(fixture_dir().join(format!("{name}.json")))
            .expect("read fixture");
        let fixture: Fixture = serde_json::from_str(&raw)
            .unwrap_or_else(|error| panic!("parse fixture {name}: {error}"));
        let rendered = render_fixture(&fixture, name);
        assert!(
            rendered.rendered,
            "{name}: render failed: {}",
            rendered.detail.unwrap_or_default()
        );
        let actual = rendered.svg.expect("a rendered chart carries its SVG");
        let svg_path = fixture_dir().join(format!("{name}.svg"));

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
                "{name} ({}):\n{}",
                fixture.what,
                first_diff(&expected, &actual)
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "Chart SVG goldens drifted. READ every line below before regenerating with \
         GLASSWORK_UPDATE_RENDER_GOLDENS=1 — an unread golden update tests nothing. A change here \
         means the chart the AGENT sees moved, so check whether the chart the USER sees moved \
         too.\n\n{}",
        failures.join("\n\n")
    );
}

/// The differing lines, which is the whole value of an SVG golden.
fn first_diff(expected: &str, actual: &str) -> String {
    let expected: Vec<&str> = expected.lines().collect();
    let actual: Vec<&str> = actual.lines().collect();
    let mut out = Vec::new();
    for index in 0..expected.len().max(actual.len()) {
        let (left, right) = (expected.get(index), actual.get(index));
        if left != right {
            out.push(format!(
                "  line {}:\n    golden: {}\n    actual: {}",
                index + 1,
                left.unwrap_or(&"<missing>"),
                right.unwrap_or(&"<missing>")
            ));
            if out.len() >= 8 {
                out.push("  ... (truncated)".to_string());
                break;
            }
        }
    }
    if out.is_empty() {
        out.push("  identical line-by-line but not byte-identical (trailing newline?)".to_string());
    }
    out.join("\n")
}

#[test]
fn the_drawn_chart_carries_the_numbers_it_was_given() {
    // THE CORRECTNESS CONSTRAINT. A chart image is only worth sending if
    // the picture agrees with the numbers the agent can already read. Vega
    // labels every mark with the values it encoded, so this is answerable
    // from the markup — no vision, no pixel comparison.
    if !browser_available("the_drawn_chart_carries_the_numbers_it_was_given") {
        return;
    }
    for name in fixture_names() {
        let raw = std::fs::read_to_string(fixture_dir().join(format!("{name}.json")))
            .expect("read fixture");
        let fixture: Fixture = serde_json::from_str(&raw).expect("parse fixture");
        if fixture.plotted_values.is_empty() {
            continue;
        }
        let rendered = render_fixture(&fixture, &name);
        let svg = rendered.svg.expect("rendered");
        let drawn = plotted_numbers(&svg);
        assert!(
            !drawn.is_empty(),
            "{name}: the drawn chart labels no marks at all, so nothing about it is checkable"
        );
        for value in &fixture.plotted_values {
            assert!(
                drawn.iter().any(|drawn| (drawn - value).abs() < 1e-9),
                "{name}: the fixture binds {value} to the chart, but the drawn marks carry \
                 {drawn:?} — the picture does not agree with the numbers"
            );
        }
    }
}

#[test]
fn the_page_draws_with_the_bundled_face_and_no_host_font() {
    // The single difference between goldens that hold on CI and goldens
    // that fail on whichever machine happens to have a font installed. If
    // Inter had not loaded, the two probe measurements would fall back to
    // the SAME default font and come out equal.
    if !browser_available("the_page_draws_with_the_bundled_face_and_no_host_font") {
        return;
    }
    let probe = font_probe().expect("the probe runs");
    let families: Vec<String> =
        serde_json::from_value(probe["families"].clone()).expect("families");
    assert_eq!(
        families,
        vec![CHART_FONT_FAMILY.to_string(), CHART_FONT_FAMILY.to_string()],
        "the page must know exactly the two bundled Inter faces and nothing else"
    );
    let bundled = probe["bundledWidth"].as_f64().expect("bundled width");
    let fallback = probe["fallbackWidth"].as_f64().expect("fallback width");
    assert!(bundled > 0.0);
    assert!(
        (bundled - fallback).abs() > 0.5,
        "text measures identically in '{CHART_FONT_FAMILY}' ({bundled}) and in a font that does \
         not exist ({fallback}) — the bundled face did not load and the host's default is being \
         measured instead"
    );
}

#[test]
fn a_reused_page_renders_identically_every_time() {
    // The page is created once and reused, so a render that left state
    // behind — vega's global clip/gradient id counters are the obvious one
    // — would make every golden depend on how many charts preceded it.
    if !browser_available("a_reused_page_renders_identically_every_time") {
        return;
    }
    let names = fixture_names();
    let first = names.first().expect("at least one fixture");
    let raw =
        std::fs::read_to_string(fixture_dir().join(format!("{first}.json"))).expect("read fixture");
    let fixture: Fixture = serde_json::from_str(&raw).expect("parse fixture");

    let before = render_fixture(&fixture, first).svg.expect("rendered");
    for other in names.iter().skip(1) {
        let raw = std::fs::read_to_string(fixture_dir().join(format!("{other}.json")))
            .expect("read fixture");
        let other_fixture: Fixture = serde_json::from_str(&raw).expect("parse fixture");
        let _ = render_fixture(&other_fixture, other);
    }
    let after = render_fixture(&fixture, first).svg.expect("rendered");
    assert_eq!(
        before, after,
        "the same spec drew differently after other charts were rendered on the same page"
    );
}

#[test]
fn a_rasterized_chart_reaches_real_png_bytes() {
    if !browser_available("a_rasterized_chart_reaches_real_png_bytes") {
        return;
    }
    let names = fixture_names();
    let name = names.first().expect("at least one fixture");
    let raw =
        std::fs::read_to_string(fixture_dir().join(format!("{name}.json"))).expect("read fixture");
    let fixture: Fixture = serde_json::from_str(&raw).expect("parse fixture");
    let spec = spec_for(&fixture, name);
    let dir = std::env::temp_dir().join("glasswork_chart_render_test");
    let rendered = render(
        &spec,
        &ChartRenderOptions {
            width_px: fixture.width_px,
            height_px: fixture.height_px,
            output_dir: Some(dir.clone()),
            file_stem: "golden_chart".to_string(),
            ..Default::default()
        },
    );
    assert!(rendered.rendered, "{:?}", rendered.detail);
    let path = rendered.png_path.expect("a PNG was requested");
    let bytes = std::fs::read(&path).expect("the PNG exists");
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(bytes.len(), rendered.bytes);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_spec_vega_rejects_degrades_instead_of_erroring() {
    // Degrade, never block: a broken spec must come back as a typed
    // "not rendered" with a reason, so the caller still draws its placement
    // box and the agent still gets a picture of where the chart sits.
    if !browser_available("a_spec_vega_rejects_degrades_instead_of_erroring") {
        return;
    }
    let rendered = render(
        &serde_json::json!({"mark": "definitely-not-a-mark"}),
        &ChartRenderOptions::default(),
    );
    assert!(!rendered.rendered);
    assert_eq!(rendered.status, ChartRenderStatus::RenderFailed);
    assert!(rendered.detail.is_some_and(|detail| !detail.is_empty()));
}

#[test]
fn an_unknown_spec_builder_names_the_ones_that_exist() {
    if !browser_available("an_unknown_spec_builder_names_the_ones_that_exist") {
        return;
    }
    let error = build_spec("noSuchBuilder", &[]).expect_err("unknown builder fails");
    assert!(
        error.to_string().contains("vegaLiteSpecFromChart"),
        "the error must list the builders the page exposes: {error}"
    );
}

#[test]
fn options_carry_no_substrate() {
    // The seam is the point. `ChartRenderOptions` describes a BOX and a
    // FILE, and nothing about where the spec came from. A `model_id` here
    // would mean the spreadsheet had leaked below the seam and a deck could
    // no longer call this unchanged.
    let debug = format!("{:?}", ChartRenderOptions::default());
    for leaked in ["model", "sheet", "cell", "range", "slide", "document"] {
        assert!(
            !debug.to_lowercase().contains(leaked),
            "ChartRenderOptions mentions '{leaked}': {debug}"
        );
    }
}

#[test]
fn the_png_cap_matches_the_one_the_attach_step_enforces() {
    // If the producer's cap were the larger of the two, a chart would
    // "succeed" and then be silently dropped on the way to the model.
    assert_eq!(
        ChartRenderOptions::default().png_cap_bytes,
        crate::spreadsheet::render::raster::PNG_CAP_BYTES
    );
}

/// Rasterize every committed golden so a human can LOOK at it.
///
/// Not decoration. An SVG diff tells you which attribute moved; it does not
/// tell you the waterfall's running total now lands in the wrong place, or
/// that a chart drew one column right — the slice-2 bug that was caught by
/// eyeballing a fixture PNG and by nothing else. Run this after
/// regenerating goldens, before believing them:
///
/// ```text
/// cargo test --lib chart_render::tests::eyeball -- --ignored --nocapture
/// ```
#[test]
#[ignore = "writes a PNG for a human to look at"]
fn eyeball_the_goldens() {
    let dir = std::env::temp_dir().join("glasswork_chart_eyeball");
    std::fs::create_dir_all(&dir).expect("dir");
    for name in fixture_names() {
        let svg = std::fs::read_to_string(fixture_dir().join(format!("{name}.svg")))
            .expect("golden exists");
        let raster = crate::spreadsheet::render::raster::rasterize(&svg, 2.0).expect("rasterizes");
        let path = dir.join(format!("{name}.png"));
        std::fs::write(&path, &raster.png).expect("write");
        println!("{}", path.display());
    }
}
