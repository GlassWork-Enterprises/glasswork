//! The browser-engine check of GlassSlides text layout (N1's oracle tier).
//!
//! The core measures each preview line in its bundled faces and draws it at
//! explicit coordinates, so SVG never wraps. This module asks an independent
//! engine, the pinned headless Chromium, to lay out that same SVG and report
//! each drawn line's advance, and compares it with the width the core
//! measured. It checks the preview's measurement only: the lines are in the
//! bundled faces the SVG embeds (Carlito for Calibri and so on), so an
//! agreement says two engines shape those faces alike, never that
//! PowerPoint draws the deck's own typefaces so.
//!
//! What it compares: each line of each of the slide's own text objects
//! whose fit the preview measures (`fits_preview`, `shrunk_by_autofit`,
//! `overflow`), by its `<text>` id `shape-{i}-line-{n}`. Table cells, group
//! and chart members, and master or layout artwork have no fit of their own
//! and are not compared. Only widths are: a line's pitch and baseline do not
//! depend on the face (see the core's layout module), and the SVG places
//! each baseline explicitly, so there is no measured height for a browser to
//! confirm.
//!
//! Never a pass it did not compute: with no browser ready, no measured text
//! on the slide, a browser failure or a bundled face the browser did not
//! load, the report is `stale`, whatever the text.
//!
//! The browser is the hardened shared worker (`crate::headless`): bounded
//! wait, killed and relaunched when it stops answering, never a raw Chrome.
//! The core cannot run a browser, so this lives in the host.
use crate::glass_slides::{SlideRender, SlideTextFitStatus, SlidesDocument};
use crate::headless::{self, chromium, ChromiumStatus, HeadlessError, PageSpec};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// How far, in points, a browser's line may differ from the core's and
/// still agree: the bound the core's own resvg self-check uses.
pub const TOLERANCE_PT: f64 = 0.5;

/// The report's verdict. `stale` means nothing was compared, never a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SlidesOracleStatus {
    /// Every compared line is within `TOLERANCE_PT`.
    Agree,
    /// At least one compared line is not.
    Disagree,
    /// Nothing was compared; `detail` says why.
    Stale,
}

/// One slide's browser-engine check.
#[derive(Debug, Clone, Serialize)]
pub struct SlidesOracleReport {
    pub status: SlidesOracleStatus,
    /// One line saying what was compared, or why nothing was.
    pub detail: String,
    pub slide_index: usize,
    /// The pinned Chromium revision GlassWork downloads and runs. An
    /// operator's binary (`env-override`) is not checked against it.
    pub chromium_revision: u32,
    /// Where the browser that ran came from (`pinned-download`, or
    /// `env-override` for an operator's binary); `None` when none ran.
    pub chromium_source: Option<String>,
    pub tolerance_pt: f64,
    /// Lines compared, which `deltas` lists one by one.
    pub lines_compared: u32,
    /// Text objects whose fit the preview does not measure, left out.
    pub objects_skipped: u32,
    pub deltas: Vec<SlidesOracleDelta>,
}

/// One compared line.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SlidesOracleDelta {
    pub shape_id: String,
    /// The line number within its object, from 0, as the SVG id has it.
    pub line: u32,
    /// The core's measured width, in points.
    pub core_width: f64,
    /// The browser's advance for the drawn line, in points, less the
    /// letter spacing CSS adds after the last character (the core's width
    /// leaves it out). 0 when the browser drew no such line.
    pub browser_width: f64,
    /// `browser_width - core_width`.
    pub delta: f64,
}

/// One line the core measured and drew.
#[derive(Debug, Clone, PartialEq)]
struct MeasuredLine {
    /// The `<text>` element's id.
    element: String,
    shape_id: String,
    line: u32,
    core_width: f64,
}

/// What the browser reported for one line: its computed text length and
/// the letter spacing of its last `<tspan>`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct BrowserLine {
    length: f64,
    trailing_letter_spacing: f64,
}

/// A blank page each check fills with one slide's SVG, then empties.
static ORACLE_PAGE: PageSpec = PageSpec {
    key: "glass-slides-layout-oracle",
    html: oracle_page,
};

fn oracle_page() -> String {
    "<!doctype html><html><head><meta charset=\"utf-8\"></head><body></body></html>".to_string()
}

/// One slide's rendered SVG and the lines the core measured in it, taken
/// from the document so the browser runs without holding it.
pub struct OracleInput {
    slide_index: usize,
    svg: String,
    /// How many bundled faces the SVG embeds.
    faces: usize,
    lines: Vec<MeasuredLine>,
    objects_skipped: u32,
}

/// Render slide `slide_index` of `document` and pair each drawn line with
/// the width the core measured it at. The SVG embeds its faces, so the
/// browser measures the bundled faces the core did, never a system
/// fallback.
pub fn prepare(document: &SlidesDocument, slide_index: usize) -> Result<OracleInput, String> {
    let render = document
        .render(slide_index)
        .map_err(|error| error.to_string())?;
    let (lines, objects_skipped) = measured_lines(document, slide_index, &render)?;
    Ok(OracleInput {
        slide_index,
        faces: render.faces.len(),
        svg: render.svg,
        lines,
        objects_skipped,
    })
}

impl OracleInput {
    /// Whether the slide has measured lines to compare. A slide without them
    /// is always `stale`, without asking the browser; a `stale` report for
    /// one with them means the check could not run.
    pub fn has_lines(&self) -> bool {
        !self.lines.is_empty()
    }
}

/// Check `input` in the browser `probe` resolves. The probe runs only when
/// the slide has measured lines, so a caller whose probe may start the
/// download (`chromium::resolve(true)`) starts it only for a slide there is
/// something to compare on; a caller that must not download passes
/// `chromium::resolve(false)`. Only a `Ready` status reaches the browser.
pub fn check(input: OracleInput, probe: impl FnOnce() -> ChromiumStatus) -> SlidesOracleReport {
    check_with(input, probe, |expression| {
        headless::evaluate_json(&ORACLE_PAGE, expression)
    })
}

/// `check`, with the browser call supplied, so tests reach every path
/// without a browser.
fn check_with(
    input: OracleInput,
    probe: impl FnOnce() -> ChromiumStatus,
    measure: impl FnOnce(String) -> Result<Value, HeadlessError>,
) -> SlidesOracleReport {
    let OracleInput {
        slide_index,
        svg,
        faces,
        lines,
        objects_skipped,
    } = input;
    let report = |status, detail: String, source: Option<&str>| SlidesOracleReport {
        status,
        detail,
        slide_index,
        chromium_revision: chromium::PINNED_REVISION,
        chromium_source: source.map(str::to_owned),
        tolerance_pt: TOLERANCE_PT,
        lines_compared: 0,
        objects_skipped,
        deltas: Vec::new(),
    };
    let stale =
        |detail: String, source: Option<&str>| report(SlidesOracleStatus::Stale, detail, source);
    if lines.is_empty() {
        return stale(
            format!(
                "Slide {} has no text whose fit the preview measures, so there is nothing to compare",
                slide_index + 1
            ),
            None,
        );
    }
    let resolved = probe();
    let ChromiumStatus::Ready { source, .. } = resolved else {
        return stale(
            format!("Not checked in a browser engine: {}", resolved.detail()),
            None,
        );
    };
    let elements: Vec<&str> = lines.iter().map(|line| line.element.as_str()).collect();
    let answer = match measure(expression(&svg, &elements)) {
        Ok(answer) => answer,
        Err(error) => {
            return stale(
                format!("Not checked: the browser engine failed ({error})"),
                Some(source),
            )
        }
    };
    let browser = match browser_lines(&answer, faces) {
        Ok(browser) => browser,
        Err(detail) => return stale(format!("Not checked: {detail}"), Some(source)),
    };
    let deltas = compare(&lines, &browser);
    let widest = deltas
        .iter()
        .map(|delta| delta.delta.abs())
        .fold(0.0, f64::max);
    let over = deltas
        .iter()
        .filter(|delta| delta.delta.abs() > TOLERANCE_PT)
        .count();
    let objects = lines
        .iter()
        .map(|line| line.shape_id.as_str())
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    let (status, verdict) = match over {
        0 => (
            SlidesOracleStatus::Agree,
            format!("every one is within {TOLERANCE_PT} pt of the preview's width"),
        ),
        1 => (
            SlidesOracleStatus::Disagree,
            format!("1 differs from the preview's width by more than {TOLERANCE_PT} pt"),
        ),
        over => (
            SlidesOracleStatus::Disagree,
            format!("{over} differ from the preview's width by more than {TOLERANCE_PT} pt"),
        ),
    };
    let skipped = match objects_skipped {
        0 => String::new(),
        1 => "; 1 text object whose fit the preview does not measure was left out".to_string(),
        count => {
            format!("; {count} text objects whose fit the preview does not measure were left out")
        }
    };
    let browser_name = match source {
        "env-override" => "An operator-supplied Chromium (revision not verified)".to_string(),
        source => format!("Chromium {} ({source})", chromium::PINNED_REVISION),
    };
    let mut report = report(
        status,
        format!(
            "{browser_name} laid out {} of {} in the preview's bundled faces: {verdict} (widest difference {widest:.3} pt){skipped}. PowerPoint's layout is not checked",
            counted(lines.len(), "line"),
            counted(objects, "text object"),
        ),
        Some(source),
    );
    report.lines_compared = u32::try_from(deltas.len()).unwrap_or(u32::MAX);
    report.deltas = deltas;
    report
}

/// "1 line", "3 lines".
fn counted(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// Each line the core measured and drew for the slide's own text objects,
/// with how many text objects were left out because their fit is not
/// measured. The render draws each object's text as `<g id="shape-text-{i}">`
/// for its index `i` among the slide's objects, in the order its fit report
/// lists them; an SVG and fit report that do not line up are refused.
fn measured_lines(
    document: &SlidesDocument,
    slide_index: usize,
    render: &SlideRender,
) -> Result<(Vec<MeasuredLine>, u32), String> {
    const GROUP: &str = "<g id=\"shape-text-";
    let indices: Vec<usize> = render
        .svg
        .match_indices(GROUP)
        .filter_map(|(at, _)| {
            render.svg[at + GROUP.len()..]
                .split('"')
                .next()?
                .parse()
                .ok()
        })
        .collect();
    let shapes = &document
        .descriptor()
        .slides
        .get(slide_index)
        .ok_or("Slide index is outside the deck")?
        .shapes;
    let lined_up = indices.len() == render.text_fit.len()
        && indices.iter().zip(&render.text_fit).all(|(index, fit)| {
            shapes
                .get(*index)
                .is_some_and(|shape| shape.anchor.shape_id == fit.shape_id)
        });
    if !lined_up {
        return Err(format!(
            "The preview of slide {} draws text objects its fit report does not list; the browser check cannot pair them",
            slide_index + 1
        ));
    }
    let mut lines = Vec::new();
    let mut skipped = 0;
    for (index, fit) in indices.into_iter().zip(&render.text_fit) {
        let measured = matches!(
            fit.status,
            SlideTextFitStatus::FitsPreview
                | SlideTextFitStatus::ShrunkByAutofit
                | SlideTextFitStatus::Overflow
        );
        if !measured {
            skipped += 1;
            continue;
        }
        for (number, width) in fit.line_widths.iter().enumerate() {
            // A line with no text draws nothing to measure.
            if *width > 0.0 {
                lines.push(MeasuredLine {
                    element: format!("shape-{index}-line-{number}"),
                    shape_id: fit.shape_id.clone(),
                    line: u32::try_from(number).unwrap_or(u32::MAX),
                    core_width: *width,
                });
            }
        }
    }
    Ok((lines, skipped))
}

/// The page script: put `svg` in the page, wait for its embedded faces,
/// then read each element's computed text length and its last `<tspan>`'s
/// letter spacing, and empty the page. An element the browser did not draw
/// reads `null`.
fn expression(svg: &str, elements: &[&str]) -> String {
    const SCRIPT: &str = r#"(async (source, ids) => {
  document.body.replaceChildren();
  const parsed = new DOMParser().parseFromString(source, 'image/svg+xml');
  if (parsed.getElementsByTagName('parsererror').length) return { ok: false, error: 'the browser could not parse the slide SVG' };
  document.body.appendChild(document.importNode(parsed.documentElement, true));
  const faces = [...document.fonts];
  await Promise.allSettled(faces.map((face) => face.load()));
  await document.fonts.ready;
  const lines = {};
  for (const id of ids) {
    const text = document.getElementById(id);
    const last = text && text.lastElementChild;
    lines[id] = text ? [text.getComputedTextLength(), Number(last ? last.getAttribute('letter-spacing') || 0 : 0)] : null;
  }
  const loaded = faces.filter((face) => face.status === 'loaded').length;
  document.body.replaceChildren();
  return { ok: true, faces: faces.length, loaded, lines };
})"#;
    format!(
        "{SCRIPT}({}, {})",
        serde_json::to_string(svg).expect("a string serializes"),
        serde_json::to_string(elements).expect("strings serialize")
    )
}

/// The browser's lines from the page script's answer, by element id; `None`
/// for an element it did not draw. Refuses an answer from a page that failed
/// or did not load every one of the `faces` the SVG embeds, since its
/// lengths would be a fallback face's.
fn browser_lines(
    answer: &Value,
    faces: usize,
) -> Result<BTreeMap<String, Option<BrowserLine>>, String> {
    if answer["ok"] != Value::Bool(true) {
        return Err(answer["error"]
            .as_str()
            .unwrap_or("the browser page returned no result")
            .to_owned());
    }
    let (registered, loaded) = (answer["faces"].as_u64(), answer["loaded"].as_u64());
    if registered != Some(faces as u64) || loaded != Some(faces as u64) {
        return Err(format!(
            "the browser loaded {} of the {faces} bundled faces the slide embeds, so its widths would be a fallback face's",
            loaded.unwrap_or(0)
        ));
    }
    let lines = answer["lines"]
        .as_object()
        .ok_or("the browser page returned no line widths")?;
    lines
        .iter()
        .map(|(id, value)| {
            let line = match value {
                Value::Null => None,
                Value::Array(pair) => match (
                    pair.first().and_then(Value::as_f64),
                    pair.get(1).and_then(Value::as_f64),
                ) {
                    (Some(length), Some(trailing_letter_spacing)) => Some(BrowserLine {
                        length,
                        trailing_letter_spacing,
                    }),
                    _ => return Err(format!("the browser returned {value} for {id}")),
                },
                _ => return Err(format!("the browser returned {value} for {id}")),
            };
            Ok((id.clone(), line))
        })
        .collect()
}

/// Each core line against the browser's. CSS adds letter spacing after a
/// line's last character too, and the core's width leaves it out, so it is
/// taken off the browser's length. A line the browser did not draw or did
/// not report is compared as 0 wide, a disagreement.
fn compare(
    lines: &[MeasuredLine],
    browser: &BTreeMap<String, Option<BrowserLine>>,
) -> Vec<SlidesOracleDelta> {
    lines
        .iter()
        .map(|line| {
            let browser_width = browser
                .get(&line.element)
                .copied()
                .flatten()
                .map_or(0.0, |drawn| drawn.length - drawn.trailing_letter_spacing);
            SlidesOracleDelta {
                shape_id: line.shape_id.clone(),
                line: line.line,
                core_width: line.core_width,
                browser_width,
                delta: browser_width - line.core_width,
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "glass_slides_oracle_tests.rs"]
mod tests;
