use super::*;
use crate::glass_slides::{SlideRect, SlidesOperation, SlidesTextAlignment, SlidesTransaction};
use std::io::{Read, Write};

const REPORT: &[u8] = include_bytes!("../fixtures/slides/report.pptx");
const TEMPLATE: &[u8] = include_bytes!("../fixtures/slides/template.pptx");

fn open(bytes: &[u8]) -> SlidesDocument {
    SlidesDocument::open(bytes.to_vec()).unwrap()
}

fn ready() -> ChromiumStatus {
    ChromiumStatus::Ready {
        path: "/test/chromium".into(),
        source: "pinned-download",
        revision: chromium::PINNED_REVISION,
    }
}

fn line(element: &str, core_width: f64) -> MeasuredLine {
    MeasuredLine {
        element: element.into(),
        shape_id: "3".into(),
        line: 0,
        core_width,
    }
}

fn drawn(length: f64, trailing_letter_spacing: f64) -> Option<BrowserLine> {
    Some(BrowserLine {
        length,
        trailing_letter_spacing,
    })
}

/// The page script's answer for `lines` of `document`'s slide, each line
/// `offset` points wider than the core measured it, with every one of the
/// render's faces loaded.
fn answer(document: &SlidesDocument, slide: usize, offset: f64) -> Value {
    let render = document.render(slide).unwrap();
    let (lines, _) = measured_lines(document, slide, &render).unwrap();
    let widths: serde_json::Map<String, Value> = lines
        .iter()
        .map(|line| {
            (
                line.element.clone(),
                serde_json::json!([line.core_width + offset, 0]),
            )
        })
        .collect();
    serde_json::json!({
        "ok": true,
        "faces": render.faces.len(),
        "loaded": render.faces.len(),
        "lines": widths,
    })
}

/// Unit: a line within the tolerance agrees, one past it does not, the
/// letter spacing CSS adds after the last character is taken off the
/// browser's length first, and a line the browser did not draw compares
/// as 0 wide.
#[test]
fn comparison_takes_off_trailing_letter_spacing_and_flags_lines_past_the_tolerance() {
    let lines = [
        line("shape-1-line-0", 100.0),
        line("shape-1-line-1", 100.0),
        line("shape-1-line-2", 100.0),
        line("shape-1-line-3", 80.0),
        line("shape-1-line-4", 50.0),
    ];
    let browser = BTreeMap::from([
        ("shape-1-line-0".to_string(), drawn(100.49, 0.0)),
        ("shape-1-line-1".to_string(), drawn(101.5, 1.5)),
        ("shape-1-line-2".to_string(), drawn(99.4, 0.0)),
        ("shape-1-line-3".to_string(), None),
    ]);
    let deltas = compare(&lines, &browser);
    let widths: Vec<f64> = deltas.iter().map(|delta| delta.browser_width).collect();
    assert_eq!(widths, [100.49, 100.0, 99.4, 0.0, 0.0]);
    let over: Vec<bool> = deltas
        .iter()
        .map(|delta| delta.delta.abs() > TOLERANCE_PT)
        .collect();
    assert_eq!(over, [false, false, true, true, true]);
    assert!((deltas[2].delta + 0.6).abs() < 1e-9, "{deltas:?}");
    assert_eq!(deltas[3].delta, -80.0);
}

/// Acceptance: with no browser installed the report is stale, names why,
/// and never calls the browser, so no test downloads one.
#[test]
fn with_no_browser_the_report_is_stale_and_the_browser_is_never_called() {
    let document = open(REPORT);
    for status in [
        ChromiumStatus::NotInstalled {
            revision: chromium::PINNED_REVISION,
            approx_mb: chromium::APPROX_DOWNLOAD_MB,
        },
        ChromiumStatus::Downloading {
            revision: chromium::PINNED_REVISION,
            approx_mb: chromium::APPROX_DOWNLOAD_MB,
        },
        ChromiumStatus::Failed {
            detail: "connection reset".into(),
        },
    ] {
        let report = check_with(
            prepare(&document, 0).unwrap(),
            || status.clone(),
            |_| panic!("a browser that is not ready must not be called"),
        );
        assert_eq!(report.status, SlidesOracleStatus::Stale, "{report:?}");
        assert!(report.detail.contains(&status.detail()), "{report:?}");
        assert_eq!(report.lines_compared, 0);
        assert!(report.deltas.is_empty());
        assert_eq!(report.chromium_source, None);
        assert_eq!(report.chromium_revision, chromium::PINNED_REVISION);
        assert_eq!(report.tolerance_pt, TOLERANCE_PT);
    }
}

/// A browser that fails, times out, or measures in a face it did not load
/// computes nothing: stale, never agree.
#[test]
fn a_browser_that_fails_or_misses_a_face_is_stale() {
    let document = open(REPORT);
    let faces = document.render(0).unwrap().faces.len();
    assert!(faces > 0);
    let failures: [Box<dyn Fn() -> Result<Value, HeadlessError>>; 4] = [
        Box::new(|| Err(HeadlessError::TimedOut("no answer within 30s".into()))),
        Box::new(|| Err(HeadlessError::Launch("could not launch Chromium".into()))),
        Box::new(|| {
            Ok(
                serde_json::json!({"ok": false, "error": "the browser could not parse the slide SVG"}),
            )
        }),
        Box::new(move || {
            let mut answer = answer(&open(REPORT), 0, 0.0);
            answer["loaded"] = serde_json::json!(faces - 1);
            Ok(answer)
        }),
    ];
    for failure in failures {
        let report = check_with(prepare(&document, 0).unwrap(), ready, |_| failure());
        assert_eq!(report.status, SlidesOracleStatus::Stale, "{report:?}");
        assert!(report.detail.starts_with("Not checked"), "{report:?}");
        assert!(report.deltas.is_empty());
        assert_eq!(report.chromium_source.as_deref(), Some("pinned-download"));
    }
}

/// A slide without text the preview measures has nothing to compare: it
/// is stale without asking the browser.
#[test]
fn a_slide_without_measured_text_is_stale_without_asking_the_browser() {
    let document = open(REPORT);
    let (next, _) = document
        .apply(&SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::InsertSlide {
                layout_part: "ppt/slideLayouts/slideLayout7.xml".into(),
                after: None,
                title: None,
                body: Vec::new(),
                notes: None,
            }],
        })
        .unwrap();
    assert!(next.render(0).unwrap().text_fit.is_empty());
    let report = check_with(
        prepare(&next, 0).unwrap(),
        || panic!("nothing to compare, so the browser is not even resolved"),
        |_| panic!("nothing to compare, so no browser call"),
    );
    assert_eq!(report.status, SlidesOracleStatus::Stale);
    assert!(report.detail.contains("nothing to compare"), "{report:?}");
}

/// Acceptance: a browser whose lines match the core's within the tolerance
/// agrees, and one 0.6 pt off on every line disagrees, listing each line.
#[test]
fn matching_browser_lines_agree_and_lines_off_by_more_than_the_tolerance_disagree() {
    let document = open(REPORT);
    let render = document.render(0).unwrap();
    let (lines, skipped) = measured_lines(&document, 0, &render).unwrap();
    assert!(lines.len() >= 3, "{lines:?}");
    let agree = check_with(prepare(&document, 0).unwrap(), ready, |expression| {
        for line in &lines {
            assert!(expression.contains(&format!("\"{}\"", line.element)));
        }
        Ok(answer(&document, 0, 0.2))
    });
    assert_eq!(agree.status, SlidesOracleStatus::Agree, "{agree:?}");
    assert_eq!(agree.lines_compared as usize, lines.len());
    assert_eq!(agree.objects_skipped, skipped);
    assert!(agree
        .deltas
        .iter()
        .all(|delta| (delta.delta - 0.2).abs() < 1e-9));
    assert!(agree.detail.contains("within 0.5 pt"), "{agree:?}");
    assert!(agree.detail.contains("PowerPoint's layout is not checked"));

    let disagree = check_with(prepare(&document, 0).unwrap(), ready, |_| {
        Ok(answer(&document, 0, 0.6))
    });
    assert_eq!(
        disagree.status,
        SlidesOracleStatus::Disagree,
        "{disagree:?}"
    );
    assert_eq!(disagree.deltas.len(), lines.len());
    assert!(disagree.detail.contains(&format!("{} differ", lines.len())));
}

/// Text whose fit the preview does not measure is never compared: a
/// vertical text box (`unsupported_layout`) and one a bundled face cannot
/// draw (`unmeasured_glyphs`) contribute no line, are counted in
/// `objects_skipped` and named in the detail, so a fallback face's width is
/// never reported as the browser disagreeing.
#[test]
fn text_whose_fit_is_not_measured_is_left_out_and_counted() {
    for (replacement, status) in [
        (
            (
                "<a:bodyPr rtlCol=\"0\" anchor=\"ctr\"/>",
                "<a:bodyPr rtlCol=\"0\" anchor=\"ctr\" vert=\"vert\"/>",
            ),
            SlideTextFitStatus::UnsupportedLayout,
        ),
        (
            ("<a:t>Retained geometry</a:t>", "<a:t>季度收入增长</a:t>"),
            SlideTextFitStatus::UnmeasuredGlyphs,
        ),
    ] {
        let document = open(&patched(REPORT, "ppt/slides/slide1.xml", &[replacement]));
        let render = document.render(0).unwrap();
        let fit = render
            .text_fit
            .iter()
            .find(|fit| fit.shape_id == "4")
            .unwrap();
        assert_eq!(fit.status, status, "{fit:?}");
        assert!(fit.line_widths.iter().any(|width| *width > 0.0), "{fit:?}");
        let index = document.descriptor().slides[0]
            .shapes
            .iter()
            .position(|shape| shape.anchor.shape_id == "4")
            .unwrap();
        let drawn = format!("id=\"shape-{index}-line-0\"");
        assert!(render.svg.contains(&drawn), "{status:?} draws no {drawn}");
        let (lines, skipped) = measured_lines(&document, 0, &render).unwrap();
        assert_eq!(skipped, 1, "{status:?}");
        let prefix = format!("shape-{index}-line-");
        assert!(
            lines.iter().all(|line| !line.element.starts_with(&prefix)),
            "{status:?} compared {lines:?}"
        );
        assert!(!lines.is_empty(), "{status:?}");
        let report = check_with(prepare(&document, 0).unwrap(), ready, |_| {
            Ok(answer(&document, 0, 0.0))
        });
        assert_eq!(report.status, SlidesOracleStatus::Agree, "{report:?}");
        assert_eq!(report.objects_skipped, 1, "{report:?}");
        assert_eq!(report.lines_compared as usize, lines.len());
        assert!(
            report
                .detail
                .contains("1 text object whose fit the preview does not measure was left out"),
            "{report:?}"
        );
    }
}

/// An operator's binary (`GLASSWORK_CHROMIUM_PATH`) can be any version, so
/// the report never names the pinned revision as the one that ran.
#[test]
fn an_operator_supplied_browser_is_not_reported_as_the_pinned_revision() {
    let document = open(REPORT);
    let report = check_with(
        prepare(&document, 0).unwrap(),
        || ChromiumStatus::Ready {
            path: "/opt/chromium".into(),
            source: "env-override",
            revision: chromium::PINNED_REVISION,
        },
        |_| Ok(answer(&document, 0, 0.0)),
    );
    assert_eq!(report.status, SlidesOracleStatus::Agree, "{report:?}");
    assert_eq!(report.chromium_source.as_deref(), Some("env-override"));
    assert!(
        report
            .detail
            .starts_with("An operator-supplied Chromium (revision not verified) laid out"),
        "{report:?}"
    );
    assert!(
        !report
            .detail
            .contains(&chromium::PINNED_REVISION.to_string()),
        "{report:?}"
    );
    let pinned = check_with(prepare(&document, 0).unwrap(), ready, |_| {
        Ok(answer(&document, 0, 0.0))
    });
    assert!(
        pinned.detail.starts_with(&format!(
            "Chromium {} (pinned-download) laid out",
            chromium::PINNED_REVISION
        )),
        "{pinned:?}"
    );
}

/// The pairing the check rests on: on every slide of the host corpus, each
/// text object the render draws lines up with its fit report entry and
/// slide object, every compared line is a `<text>` the SVG draws exactly
/// once, and the line widths are as many as the lines, the widest being
/// `measured_width`.
#[test]
fn every_corpus_slide_pairs_its_drawn_lines_with_the_fit_report() {
    let mut compared = 0;
    for bytes in [REPORT, TEMPLATE] {
        let document = open(bytes);
        for slide in 0..document.descriptor().slides.len() {
            let render = document.render(slide).unwrap();
            for fit in &render.text_fit {
                assert_eq!(fit.line_widths.len(), fit.lines as usize, "{fit:?}");
                let widest = fit.line_widths.iter().copied().fold(0.0, f64::max);
                assert_eq!(widest, fit.measured_width, "{fit:?}");
            }
            let (lines, _) = measured_lines(&document, slide, &render).unwrap();
            for line in &lines {
                assert_eq!(
                    render
                        .svg
                        .matches(&format!("id=\"{}\"", line.element))
                        .count(),
                    1,
                    "{}",
                    line.element
                );
            }
            compared += lines.len();
        }
    }
    assert!(compared >= 3, "compared only {compared} lines");
}

/// A fit report the SVG does not line up with is refused, not paired by
/// guesswork.
#[test]
fn a_render_whose_text_does_not_line_up_with_its_fit_report_is_refused() {
    let document = open(REPORT);
    let mut render = document.render(0).unwrap();
    render.text_fit[0].shape_id = "999".into();
    assert!(measured_lines(&document, 0, &render)
        .unwrap_err()
        .contains("cannot pair them"));
    let mut render = document.render(0).unwrap();
    render.text_fit.pop();
    assert!(measured_lines(&document, 0, &render).is_err());
}

/// The script carries the SVG and ids as JSON string literals, so quotes,
/// backslashes and line separators in slide text cannot end them early.
#[test]
fn the_page_script_quotes_the_svg_and_ids_as_json() {
    let svg = "<svg><text id=\"a\">\"quoted\" \\ back\u{2028}sep</text></svg>";
    let script = expression(svg, &["shape-0-line-0"]);
    assert!(script.ends_with(&format!(
        "({}, [\"shape-0-line-0\"])",
        serde_json::to_string(svg).unwrap()
    )));
}

/// Rewrite `part` of the package `bytes` by `replacements`, each of which
/// must match once.
fn patched(bytes: &[u8], part: &str, replacements: &[(&str, &str)]) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut output = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).unwrap();
        let name = file.name().unwrap().into_owned();
        let mut content = Vec::new();
        file.read_to_end(&mut content).unwrap();
        if name == part {
            let mut text = String::from_utf8(content).unwrap();
            for (from, to) in replacements {
                assert_eq!(text.matches(from).count(), 1, "{from}");
                text = text.replace(from, to);
            }
            content = text.into_bytes();
        }
        output
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        output.write_all(&content).unwrap();
    }
    output.finish().unwrap().into_inner()
}

/// Opt-in: the real comparison in the pinned Chromium, which must already
/// be installed (this never downloads it). Every corpus slide, plus report
/// slide 1 with letter spacing and a wrapped, bold, justified text box.
///
/// ```text
/// cargo test --lib glass_slides_oracle -- --ignored --nocapture
/// ```
#[test]
#[ignore = "needs the pinned Chromium installed; never downloads it"]
fn the_pinned_chromium_agrees_with_the_preview_layout() {
    let status = chromium::resolve(false);
    assert!(
        status.executable().is_some(),
        "install the pinned Chromium first: {}",
        status.detail()
    );
    let spaced = open(&patched(
        REPORT,
        "ppt/slides/slide1.xml",
        &[("<a:rPr sz=\"2400\"/>", "<a:rPr sz=\"2400\" spc=\"150\"/>")],
    ));
    let words = "Quarterly revenue grew twelve percent while cash generation improved; \
                 AVATAR To Wa. Q3 2026 margins held as the team kept costs flat and \
                 shipped two products ahead of plan.";
    let (with_box, receipt) = spaced
        .apply(&SlidesTransaction {
            base_revision: spaced.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::InsertTextBox {
                part: "ppt/slides/slide1.xml".into(),
                rect: SlideRect {
                    x: 40.0,
                    y: 200.0,
                    width: 260.0,
                    height: 180.0,
                    rotation: 0.0,
                },
                text: words.into(),
                font_size: Some(14.0),
            }],
        })
        .unwrap();
    let anchor = receipt.created_shapes[0].clone();
    let (formatted, _) = with_box
        .apply(&SlidesTransaction {
            base_revision: with_box.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::SetTextFormat {
                anchor,
                bold: Some(true),
                italic: None,
                color: None,
                alignment: Some(SlidesTextAlignment::Justify),
            }],
        })
        .unwrap();
    let mut decks = vec![open(REPORT), open(TEMPLATE)];
    decks.push(formatted);
    let mut lines = 0;
    for document in &decks {
        for slide in 0..document.descriptor().slides.len() {
            let report = check(prepare(document, slide).unwrap(), || status.clone());
            println!("{}", serde_json::to_string(&report).unwrap());
            assert_ne!(report.status, SlidesOracleStatus::Disagree, "{report:#?}");
            lines += report.lines_compared;
        }
    }
    let last = check(prepare(decks.last().unwrap(), 0).unwrap(), || status);
    assert_eq!(last.status, SlidesOracleStatus::Agree, "{last:#?}");
    assert!(last.lines_compared >= 6, "{last:#?}");
    assert!(lines >= 10, "compared only {lines} lines");
}
