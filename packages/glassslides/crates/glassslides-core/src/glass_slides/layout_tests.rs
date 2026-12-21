//! Preview text layout (`layout.rs`, drawn by `render.rs`): wrapping, line
//! breaks, insets, anchor, alignment, margins, and the faces a fit names.
use super::inherit_tests::{export, report, shape, SLIDE};
use super::*;

/// report.pptx with a text box added to slide 1. `cx` and `cy` are EMU,
/// `body` is its `a:bodyPr` and `paragraphs` its `a:p` elements.
pub(super) fn text_box(cx: i64, cy: i64, body: &str, paragraphs: &str) -> SlidesDocument {
    let add = |source: &str| {
        source.replace(
            "</p:spTree>",
            &format!(
                r#"<p:sp><p:nvSpPr><p:cNvPr id="90" name="Box"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="457200"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody>{body}<a:lstStyle/>{paragraphs}</p:txBody></p:sp></p:spTree>"#
            ),
        )
    };
    report(&[(SLIDE, &add)])
}

/// A paragraph of one run, `properties` inside its `a:rPr`.
pub(super) fn paragraph(properties: &str, text: &str) -> String {
    format!("<a:p><a:r><a:rPr lang=\"en-US\" {properties}/><a:t>{text}</a:t></a:r></a:p>")
}

#[derive(Debug)]
pub(super) struct Line {
    pub(super) x: f64,
    pub(super) baseline: f64,
    pub(super) width: f64,
    pub(super) text: String,
}

pub(super) fn lines(document: &SlidesDocument, name: &str) -> Vec<Line> {
    let shape = shape(document, 0, name);
    layout::layout_text(shape, &shape.rect.unwrap())
        .unwrap()
        .lines
        .iter()
        .map(|line| Line {
            x: line.x,
            baseline: line.baseline,
            width: line.width,
            text: line.spans.iter().map(|span| span.text.as_str()).collect(),
        })
        .collect()
}

pub(super) fn shape_index(document: &SlidesDocument, name: &str) -> usize {
    document.descriptor.slides[0]
        .shapes
        .iter()
        .position(|shape| shape.name == name)
        .unwrap()
}

pub(super) fn fit(document: &SlidesDocument, name: &str) -> SlideTextFit {
    let id = &shape(document, 0, name).anchor.shape_id;
    document
        .render(0)
        .unwrap()
        .text_fit
        .into_iter()
        .find(|fit| &fit.shape_id == id)
        .unwrap()
}

/// Two inches: 144 pt, 129.6 pt inside the default insets.
pub(super) const TWO_INCHES: i64 = 1_828_800;

pub(super) const SIXTY_WORDS: &str = "Revenue grew in every region this quarter as new contracts \
    started and renewals held steady across the largest accounts while costs \
    stayed flat so operating margin widened by two points and cash generation \
    improved enough to fund the planned expansion without new debt leaving the \
    balance sheet stronger than at any point in the last five years overall \
    for all";

#[test]
fn a_long_paragraph_wraps_inside_its_frame_and_fits() {
    assert_eq!(SIXTY_WORDS.split_whitespace().count(), 60);
    let body = paragraph("sz=\"1200\"", SIXTY_WORDS);
    let document = text_box(TWO_INCHES, 5_486_400, "<a:bodyPr wrap=\"square\"/>", &body);
    export("text-layout-sixty-words.pptx", &document);
    let laid_out = lines(&document, "Box");
    let fit = fit(&document, "Box");
    println!("{} lines: {laid_out:#?}", laid_out.len());
    assert_eq!(fit.status, SlideTextFitStatus::FitsPreview, "{fit:?}");
    assert_eq!(fit.lines, 17);
    assert_eq!(laid_out.len(), 17);
    let room = 144.0 - 14.4;
    for line in &laid_out {
        assert!(line.width <= room, "{line:?} is wider than {room}");
        assert!(!line.text.ends_with(' ') && !line.text.starts_with(' '));
        assert!((line.x - 7.2).abs() < 1e-9, "left-aligned at the inset");
    }
    // The lines keep every word, in order, and step down by one line height.
    let joined: Vec<_> = laid_out.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(
        joined.join(" ").split_whitespace().collect::<Vec<_>>(),
        SIXTY_WORDS.split_whitespace().collect::<Vec<_>>()
    );
    for pair in laid_out.windows(2) {
        assert!((pair[1].baseline - pair[0].baseline - 14.4).abs() < 1e-9);
    }
    // Carlito stands in for the theme's Calibri with the same widths.
    assert_eq!(
        fit.measuring_faces,
        vec![SlideMeasuringFace {
            face: "Carlito".into(),
            source_family: "Calibri".into(),
            metrics: SlideFaceMetrics::MetricCompatible,
        }]
    );
    // Drawn on one line, as the preview did before it wrapped, the same text
    // overflows the frame.
    let unwrapped = text_box(TWO_INCHES, 5_486_400, "<a:bodyPr wrap=\"none\"/>", &body);
    let fit = self::fit(&unwrapped, "Box");
    assert_eq!(fit.status, SlideTextFitStatus::Overflow);
    assert_eq!(fit.lines, 1);
    assert!(fit.measured_width > 10.0 * room, "{fit:?}");
}

#[test]
fn a_line_break_starts_a_new_line_and_keeps_text_semantics() {
    let body = "<a:p><a:r><a:rPr lang=\"en-US\" sz=\"2000\"/><a:t>First</a:t></a:r><a:br><a:rPr lang=\"en-US\" sz=\"2000\"/></a:br><a:r><a:rPr lang=\"en-US\" sz=\"2000\"/><a:t>Second</a:t></a:r></a:p>";
    let document = text_box(TWO_INCHES * 2, 1_828_800, "<a:bodyPr/>", body);
    assert_eq!(shape(&document, 0, "Box").text(), "First\nSecond");
    let laid_out = lines(&document, "Box");
    assert_eq!(
        laid_out
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        ["First", "Second"]
    );
    assert!((laid_out[1].baseline - laid_out[0].baseline - 24.0).abs() < 1e-9);
    assert_eq!(fit(&document, "Box").lines, 2);
    let svg = document.render(0).unwrap().svg;
    let index = shape_index(&document, "Box");
    assert!(
        svg.contains(&format!(
            ">First</tspan></text><text id=\"shape-{index}-line-1\""
        )),
        "{svg}"
    );
    // A break that opens a paragraph is kept: it was dropped before.
    let leading = "<a:p><a:br><a:rPr lang=\"en-US\" sz=\"2000\"/></a:br><a:r><a:rPr lang=\"en-US\" sz=\"2000\"/><a:t>After</a:t></a:r></a:p>";
    let document = text_box(TWO_INCHES * 2, 1_828_800, "<a:bodyPr/>", leading);
    assert_eq!(shape(&document, 0, "Box").text(), "\nAfter");
    let laid_out = lines(&document, "Box");
    assert_eq!(
        laid_out
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        ["", "After"]
    );
}

#[test]
fn alignment_places_each_line_inside_the_insets() {
    let words = "Short line";
    let at = |algn: &str| {
        let body = format!(
            "<a:p><a:pPr algn=\"{algn}\"/><a:r><a:rPr lang=\"en-US\" sz=\"1800\"/><a:t>{words}</a:t></a:r></a:p>"
        );
        let document = text_box(TWO_INCHES * 2, 914_400, "<a:bodyPr/>", &body);
        lines(&document, "Box").remove(0)
    };
    let (left, centre, right) = (at("l"), at("ctr"), at("r"));
    let room = 288.0 - 14.4;
    assert!((left.x - 7.2).abs() < 1e-9, "{left:?}");
    assert!(
        (centre.x - (7.2 + (room - centre.width) / 2.0)).abs() < 1e-9,
        "{centre:?}"
    );
    assert!(
        (right.x - (7.2 + room - right.width)).abs() < 1e-9,
        "{right:?}"
    );
    assert!(left.width > 50.0 && left.width == right.width);
    // Justified lines that a wrap ended stretch to the room; the last does not.
    let body = format!(
        "<a:p><a:pPr algn=\"just\"/><a:r><a:rPr lang=\"en-US\" sz=\"1200\"/><a:t>{SIXTY_WORDS}</a:t></a:r></a:p>"
    );
    let document = text_box(TWO_INCHES, 5_486_400, "<a:bodyPr/>", &body);
    let laid_out = lines(&document, "Box");
    let (last, wrapped) = laid_out.split_last().unwrap();
    for line in wrapped {
        assert!((line.width - 129.6).abs() < 1e-9, "{line:?}");
    }
    assert!(last.width < 129.6, "{last:?}");
}

#[test]
fn insets_anchor_and_wrap_come_from_the_body_and_inherit() {
    // report.pptx's title sets no bodyPr attributes: the master title's
    // insets and centre anchor apply.
    let document = SlidesDocument::open(super::inherit_tests::REPORT.to_vec()).unwrap();
    let title = shape(&document, 0, "Title 1");
    assert_eq!(
        title.text_body,
        Some(SlideTextBody {
            left_inset: 7.2,
            top_inset: 3.6,
            right_inset: 7.2,
            bottom_inset: 3.6,
            anchor: SlideTextAnchor::Middle,
            wrap: true,
            horizontal_single_column: true,
            autofit: SlideTextAutofit::ShrinkText,
            font_scale: 100.0,
            line_spacing_reduction: 0.0,
        })
    );
    let rect = title.rect.unwrap();
    let layout = layout::layout_text(title, &rect).unwrap();
    let middle = 3.6 + (rect.height - 7.2 - layout.height) / 2.0;
    // At single spacing the baseline sits the size below the line's top,
    // whatever the face, as LibreOffice draws it.
    assert!((layout.lines[0].baseline - middle - 44.0).abs() < 1e-9);
    // A shape's own attributes win, and anchor b puts the block at the
    // bottom inset.
    let document = text_box(
        TWO_INCHES * 2,
        1_828_800,
        "<a:bodyPr lIns=\"0\" tIns=\"25400\" rIns=\"12700\" bIns=\"127000\" anchor=\"b\"/>",
        &paragraph("sz=\"1000\"", "Bottom"),
    );
    let body = shape(&document, 0, "Box").text_body.clone().unwrap();
    assert_eq!(
        (
            body.left_inset,
            body.top_inset,
            body.right_inset,
            body.bottom_inset
        ),
        (0.0, 2.0, 1.0, 10.0)
    );
    assert_eq!(body.anchor, SlideTextAnchor::Bottom);
    let line = lines(&document, "Box").remove(0);
    assert_eq!(line.x, 0.0);
    let layout_height = 12.0;
    let ascent = line.baseline - (144.0 - 10.0 - layout_height);
    assert!(ascent > 7.0 && ascent < 12.0, "{line:?}");
}

#[test]
fn text_a_preview_face_cannot_draw_is_never_a_fit() {
    let document = text_box(
        TWO_INCHES * 4,
        1_828_800,
        "<a:bodyPr/>",
        &paragraph("sz=\"1800\"", "季度收入增长"),
    );
    let fit = fit(&document, "Box");
    assert_eq!(fit.status, SlideTextFitStatus::UnmeasuredGlyphs, "{fit:?}");
    // A typeface with nothing metric-compatible bundled is measured in
    // Inter and says so.
    let document = text_box(
        TWO_INCHES * 4,
        1_828_800,
        "<a:bodyPr/>",
        "<a:p><a:r><a:rPr lang=\"en-US\" sz=\"1800\"><a:latin typeface=\"Segoe UI\"/></a:rPr><a:t>Sized</a:t></a:r></a:p>",
    );
    let fit = self::fit(&document, "Box");
    assert_eq!(fit.status, SlideTextFitStatus::FitsPreview);
    assert!(fit.measuring_faces.contains(&SlideMeasuringFace {
        face: "Inter".into(),
        source_family: "Segoe UI".into(),
        metrics: SlideFaceMetrics::InterSubstitute,
    }));
    assert_eq!(
        shape(&document, 0, "Box").paragraphs[0].runs[0].family,
        "Inter"
    );
}

#[test]
fn vertical_and_multi_column_text_is_previewed_but_not_measured() {
    for body in ["<a:bodyPr vert=\"vert270\"/>", "<a:bodyPr numCol=\"2\"/>"] {
        let document = text_box(
            TWO_INCHES,
            1_828_800,
            body,
            &paragraph("sz=\"1200\"", "Side"),
        );
        assert_eq!(
            fit(&document, "Box").status,
            SlideTextFitStatus::UnsupportedLayout,
            "{body}"
        );
        assert!(shape(&document, 0, "Box")
            .warnings
            .iter()
            .any(|warning| warning.contains("fit is not measured")));
    }
}

#[test]
fn an_overlong_word_breaks_between_characters_with_a_warning() {
    let document = text_box(
        457_200,
        1_828_800,
        "<a:bodyPr/>",
        &paragraph("sz=\"1800\"", "Incomprehensibilities"),
    );
    let laid_out = lines(&document, "Box");
    assert!(laid_out.len() > 1, "{laid_out:?}");
    assert_eq!(
        laid_out
            .iter()
            .map(|line| line.text.as_str())
            .collect::<String>(),
        "Incomprehensibilities"
    );
    assert!(laid_out.iter().all(|line| line.width <= 36.0 - 14.4));
    assert!(document
        .render(0)
        .unwrap()
        .warnings
        .iter()
        .any(|warning| warning.contains("word wider than its box")));
}

#[test]
fn paragraph_margins_indent_wrapped_lines() {
    let body = format!(
        "<a:p><a:pPr marL=\"457200\" indent=\"-228600\"/><a:r><a:rPr lang=\"en-US\" sz=\"1200\"/><a:t>{SIXTY_WORDS}</a:t></a:r></a:p><a:p><a:endParaRPr lang=\"en-US\" sz=\"4000\"/></a:p>"
    );
    let document = text_box(TWO_INCHES * 2, 5_486_400, "<a:bodyPr/>", &body);
    let box_shape = shape(&document, 0, "Box");
    assert_eq!(
        (
            box_shape.paragraphs[0].margin_left,
            box_shape.paragraphs[0].indent
        ),
        (36.0, -18.0)
    );
    assert_eq!(box_shape.paragraphs[1].end_size, 40.0);
    let laid_out = lines(&document, "Box");
    assert!((laid_out[0].x - (7.2 + 18.0)).abs() < 1e-9);
    assert!((laid_out[1].x - (7.2 + 36.0)).abs() < 1e-9);
    // The empty paragraph is one line at its end mark's 40 pt.
    let layout = layout::layout_text(box_shape, &box_shape.rect.unwrap()).unwrap();
    let text_lines = laid_out.len() - 1;
    assert!((layout.height - (text_lines as f64 * 14.4 + 48.0)).abs() < 1e-9);
}

/// report.pptx's body placeholder inherits the master's level-1 bullet,
/// `marL` 27 pt and `indent` -27 pt. The bullet hangs in the indent and the
/// text starts at the margin: LibreOffice draws both paragraphs at x 70.2 pt
/// on the slide (36 box + 7.2 inset + 27 margin).
#[test]
fn an_inherited_bullet_hangs_and_its_text_starts_at_the_margin() {
    let document = SlidesDocument::open(super::inherit_tests::REPORT.to_vec()).unwrap();
    let body = shape(&document, 0, "Content Placeholder 2");
    for paragraph in &body.paragraphs {
        assert!(paragraph.bulleted, "{paragraph:?}");
        assert_eq!((paragraph.margin_left, paragraph.indent), (27.0, -27.0));
    }
    let rect = body.rect.unwrap();
    let laid_out = lines(&document, "Content Placeholder 2");
    assert_eq!(laid_out.len(), 2, "{laid_out:?}");
    for line in &laid_out {
        assert!((line.x - (7.2 + 27.0)).abs() < 1e-9, "{line:?}");
        assert!((rect.x + line.x - 70.2).abs() < 1e-9, "{line:?}");
    }
    assert_eq!(
        fit(&document, "Content Placeholder 2").status,
        SlideTextFitStatus::FitsPreview
    );
    // The title style sets buNone.
    assert!(!shape(&document, 0, "Title 1").paragraphs[0].bulleted);
    // A paragraph's own buNone wins over the master's bullet, and its first
    // line starts at the indent again.
    let document = report(&[(SLIDE, &|source: &str| {
        source.replacen(
            "<a:p><a:r><a:rPr sz=\"2400\"/>",
            "<a:p><a:pPr><a:buNone/></a:pPr><a:r><a:rPr sz=\"2400\"/>",
            1,
        )
    })]);
    let body = shape(&document, 0, "Content Placeholder 2");
    assert!(!body.paragraphs[0].bulleted && body.paragraphs[1].bulleted);
    let laid_out = lines(&document, "Content Placeholder 2");
    assert!((laid_out[0].x - 7.2).abs() < 1e-9, "{laid_out:?}");
    assert!((laid_out[1].x - 34.2).abs() < 1e-9, "{laid_out:?}");
    // A wrapped bulleted paragraph's first line has the same room as the
    // rest: every line starts at the margin and fits inside it.
    let body = format!(
        "<a:p><a:pPr marL=\"342900\" indent=\"-342900\"><a:buFont typeface=\"Arial\"/><a:buChar char=\"&#8226;\"/></a:pPr><a:r><a:rPr lang=\"en-US\" sz=\"1200\"/><a:t>{SIXTY_WORDS}</a:t></a:r></a:p>"
    );
    let document = text_box(TWO_INCHES, 5_486_400, "<a:bodyPr/>", &body);
    export("text-layout-bullet.pptx", &document);
    let laid_out = lines(&document, "Box");
    println!("{} bulleted lines: {laid_out:#?}", laid_out.len());
    assert!(laid_out.len() > 17, "{laid_out:?}");
    for line in &laid_out {
        assert!((line.x - 34.2).abs() < 1e-9, "{line:?}");
        assert!(line.width <= 144.0 - 14.4 - 27.0, "{line:?}");
    }
    assert_eq!(
        fit(&document, "Box").status,
        SlideTextFitStatus::FitsPreview
    );
}

/// A mark the preview cannot place leaves the fit unmeasured with a
/// warning, never a fit: a picture bullet or a numbering scheme it does
/// not write, whose width is unknown, a number past `MAX_AUTONUMBER`, a
/// bullet or number over `MAX_MARK_CHARS`, a symbol-font character without
/// an equivalent, and a mark that would start left of the box, where
/// LibreOffice moves the whole first line right.
#[test]
fn a_mark_the_preview_cannot_place_leaves_the_fit_unmeasured() {
    let over = "W".repeat(MAX_MARK_CHARS + 1);
    for properties in [
        "marL=\"0\" indent=\"-342900\"><a:buAutoNum type=\"arabicPeriod\"/>".to_owned(),
        "marL=\"342900\" indent=\"-342900\"><a:buBlip><a:blip r:embed=\"rId9\"/></a:buBlip>".into(),
        "marL=\"342900\" indent=\"-342900\"><a:buAutoNum type=\"circleNumDbPlain\"/>".into(),
        "marL=\"342900\" indent=\"-342900\"><a:buAutoNum type=\"arabicPeriod\" startAt=\"32768\"/>".into(),
        format!("marL=\"342900\" indent=\"-342900\"><a:buChar char=\"{over}\"/>"),
        // 391 is sixteen letters, and its period one more.
        "marL=\"342900\" indent=\"-342900\"><a:buAutoNum type=\"alphaUcPeriod\" startAt=\"391\"/>".into(),
        // Wingdings' shadowed box, which Inter cannot draw.
        "marL=\"342900\" indent=\"-342900\"><a:buFont typeface=\"Wingdings\"/><a:buChar char=\"q\"/>".into(),
        // A symbol font by its character set, with no equivalents here.
        "marL=\"342900\" indent=\"-342900\"><a:buFont typeface=\"Wingdings 3\" charset=\"2\"/><a:buChar char=\"}\"/>".into(),
    ] {
        let body = format!(
            "<a:p><a:pPr {properties}</a:pPr><a:r><a:rPr lang=\"en-US\" sz=\"1800\"/><a:t>Numbered</a:t></a:r></a:p>"
        );
        let document = text_box(TWO_INCHES * 2, 914_400, "<a:bodyPr/>", &body);
        let paragraph = &shape(&document, 0, "Box").paragraphs[0];
        assert!(paragraph.bulleted, "{properties}");
        assert_eq!(
            fit(&document, "Box").status,
            SlideTextFitStatus::UnsupportedLayout,
            "{properties}"
        );
        assert!(document
            .render(0)
            .unwrap()
            .warnings
            .iter()
            .any(|warning| warning == &format!("Box has a mark the preview cannot draw (a picture bullet, an unsupported numbering scheme, a symbol-font character without an equivalent, or over {MAX_MARK_CHARS} characters) or a mark left of its box; its fit is not measured")));
    }
    // At the bounds the mark is drawn and measured.
    let at = "W".repeat(MAX_MARK_CHARS);
    for (properties, text) in [
        (
            "<a:buAutoNum type=\"arabicPeriod\" startAt=\"32767\"/>".to_owned(),
            "32767.",
        ),
        (
            format!("<a:buFont typeface=\"Arial\"/><a:buChar char=\"{at}\"/>"),
            at.as_str(),
        ),
        (
            "<a:buAutoNum type=\"alphaUcPeriod\" startAt=\"390\"/>".into(),
            "ZZZZZZZZZZZZZZZ.",
        ),
    ] {
        let body = format!("<a:p><a:pPr marL=\"3657600\" indent=\"-3657600\">{properties}</a:pPr><a:r><a:rPr lang=\"en-US\" sz=\"1800\"/><a:t>Last</a:t></a:r></a:p>");
        let document = text_box(TWO_INCHES * 4, 914_400, "<a:bodyPr/>", &body);
        assert_eq!(
            shape(&document, 0, "Box").paragraphs[0]
                .mark
                .as_ref()
                .map(|mark| mark.text.as_str()),
            Some(text)
        );
        assert_eq!(
            fit(&document, "Box").status,
            SlideTextFitStatus::FitsPreview,
            "{properties}"
        );
    }
    // An empty bulleted paragraph shows no mark and leaves the fit measured.
    let body = format!(
        "{}<a:p><a:pPr marL=\"0\" indent=\"-342900\"><a:buChar char=\"-\"/></a:pPr><a:endParaRPr lang=\"en-US\"/></a:p>",
        paragraph("sz=\"1800\"", "Plain")
    );
    let document = text_box(TWO_INCHES * 2, 914_400, "<a:bodyPr/>", &body);
    let empty = &shape(&document, 0, "Box").paragraphs[1];
    assert!(empty.bulleted && empty.mark.is_none());
    assert_eq!(
        fit(&document, "Box").status,
        SlideTextFitStatus::FitsPreview
    );
}

/// The width of `text` on one line, laid out in an unbounded box.
fn one_line_width(text: &str) -> f64 {
    let document = text_box(
        TWO_INCHES * 4,
        914_400,
        "<a:bodyPr wrap=\"none\"/>",
        &paragraph("sz=\"2000\"", text),
    );
    let laid_out = lines(&document, "Box");
    assert_eq!(laid_out.len(), 1);
    laid_out[0].width
}

/// Lines of `text` in a box whose room is 0.1 pt narrower than the text.
fn lines_just_too_narrow_for(text: &str) -> (Vec<String>, SlideRender) {
    let room = one_line_width(text) - 0.1;
    let width = ((room + 14.4) * 12_700.0).round() as i64;
    let document = text_box(
        width,
        914_400,
        "<a:bodyPr/>",
        &paragraph("sz=\"2000\"", text),
    );
    let texts = lines(&document, "Box")
        .into_iter()
        .map(|line| line.text)
        .collect();
    (texts, document.render(0).unwrap())
}

#[test]
fn a_hyphen_breaks_a_line_except_before_a_digit() {
    let (texts, render) = lines_just_too_narrow_for("well-known");
    assert_eq!(texts, ["well-", "known"]);
    assert!(!render
        .warnings
        .iter()
        .any(|w| w.contains("wider than its box")));
    // A hyphen-minus before a digit is a sign or a range: the line breaks
    // at the space instead, as UAX #14 and LibreOffice do.
    let (texts, _) = lines_just_too_narrow_for("a 10-20");
    assert_eq!(texts, ["a", "10-20"]);
}

#[test]
fn ideographs_wrap_between_characters_without_an_overlong_word() {
    let document = text_box(
        457_200 * 2,
        1_828_800,
        "<a:bodyPr/>",
        &paragraph("sz=\"1800\"", "季度收入增长季度收入增长季度收入增长"),
    );
    let laid_out = lines(&document, "Box");
    assert!(laid_out.len() > 1, "{laid_out:?}");
    assert!(laid_out.iter().all(|line| line.width <= 72.0 - 14.4));
    let render = document.render(0).unwrap();
    assert!(
        !render
            .warnings
            .iter()
            .any(|warning| warning.contains("wider than its box")),
        "{:?}",
        render.warnings
    );
    // The preview faces have no CJK glyphs, so this is still not a fit.
    assert_eq!(
        fit(&document, "Box").status,
        SlideTextFitStatus::UnmeasuredGlyphs
    );
}

/// Checks each drawn line and mark of `name` on slide 1, as resvg lays it
/// out from the SVG, against the layout: its advance box starts at the
/// computed `x` and is as wide as computed, within 0.5 pt. The render's
/// `line_widths` are the computed widths, line for line. Returns how many
/// it checked and the worst difference.
pub(super) fn resvg_draws_the_layout(document: &SlidesDocument, name: &str) -> (usize, f64) {
    let reported = fit(document, name).line_widths;
    let shape = shape(document, 0, name);
    let index = shape_index(document, name);
    let layout = layout::layout_text(shape, &shape.rect.unwrap()).unwrap();
    let computed: Vec<f64> = layout.lines.iter().map(|line| line.width).collect();
    assert_eq!(reported, computed, "the render reports other line widths");
    let svg = document.render(0).unwrap().svg;
    let options = resvg::usvg::Options {
        fontdb: fonts::database(),
        ..Default::default()
    };
    let tree = resvg::usvg::Tree::from_str(&svg, &options).unwrap();
    let mut checked = 0;
    let mut worst: f64 = 0.0;
    for (number, line) in layout.lines.iter().enumerate() {
        let mut drawn = Vec::new();
        if !line.spans.is_empty() {
            let text: String = line.spans.iter().map(|span| span.text.as_str()).collect();
            drawn.push((
                format!("shape-{index}-line-{number}"),
                line.x,
                line.width,
                text,
            ));
        }
        if let Some(mark) = line.mark.as_ref().filter(|mark| !mark.span.text.is_empty()) {
            drawn.push((
                format!("shape-{index}-mark-{number}"),
                mark.x,
                mark.width,
                mark.span.text.clone(),
            ));
        }
        for (id, x, width, text) in drawn {
            let Some(resvg::usvg::Node::Text(node)) = tree.node_by_id(&id) else {
                panic!("{id} is not a text node");
            };
            let bounds = node.bounding_box();
            let (dx, dw) = (
                (f64::from(bounds.x()) - x).abs(),
                (f64::from(bounds.width()) - width).abs(),
            );
            worst = worst.max(dx).max(dw);
            println!("{id}: x {x} width {width} {text:?}");
            assert!(
                dx <= 0.5 && dw <= 0.5,
                "{id}: resvg draws x {} width {}, layout computed x {x} width {width}",
                bounds.x(),
                bounds.width(),
            );
            checked += 1;
        }
    }
    (checked, worst)
}

/// Every drawn line, as resvg lays it out from the SVG, matches the
/// computed line: its advance box starts at the line's `x` and is as wide
/// as the line, within 0.5 pt, for each bundled family, bold, italic,
/// letter spacing, kerning, several runs on a line, and justification,
/// including a no-break space that `word-spacing` stretches.
#[test]
fn resvg_draws_each_line_at_its_computed_position_and_width() {
    let faces = [
        "Calibri",
        "Cambria",
        "Arial",
        "Times New Roman",
        "Courier New",
        "Segoe UI",
    ];
    let mut body = String::new();
    for (index, face) in faces.iter().enumerate() {
        let styles = ["", "b=\"1\"", "i=\"1\"", "b=\"1\" i=\"1\" spc=\"150\""];
        body.push_str(&format!(
            "<a:p><a:pPr algn=\"{}\"/><a:r><a:rPr lang=\"en-US\" sz=\"1400\" {}><a:latin typeface=\"{face}\"/></a:rPr><a:t>AVATAR To Wa. Q3\u{a0}2026 {SIXTY_WORDS} </a:t></a:r><a:r><a:rPr lang=\"en-US\" sz=\"2000\" b=\"1\"><a:latin typeface=\"Calibri\"/></a:rPr><a:t>Tail run</a:t></a:r></a:p>",
            ["l", "ctr", "r", "just", "dist", "l"][index],
            styles[index % styles.len()]
        ));
    }
    let document = text_box(3 * TWO_INCHES, 20 * 914_400, "<a:bodyPr/>", &body);
    export("text-layout-faces.pptx", &document);
    let svg = document.render(0).unwrap().svg;
    // For a browser-engine check of the same lines (see the text-layout
    // evidence).
    if let Ok(directory) = std::env::var("GLASSSLIDES_PREVIEW_OUTPUT") {
        std::fs::write(
            std::path::Path::new(&directory).join("text-layout-faces.svg"),
            &svg,
        )
        .unwrap();
    }
    let (checked, worst) = resvg_draws_the_layout(&document, "Box");
    println!("checked {checked} lines; worst difference {worst} pt");
    assert!(checked > 30, "checked only {checked} lines");
    // Every bundled family was drawn, and only bundled faces were embedded.
    for family in [
        "Carlito",
        "Caladea",
        "Liberation Sans",
        "Liberation Serif",
        "Liberation Mono",
        "Inter",
    ] {
        assert!(svg.contains(&format!("font-family:'{family}'")), "{family}");
    }
}

#[test]
fn every_bundled_face_parses_and_names_its_family() {
    for face in fonts::all() {
        let shaper = face.shaper().expect("bundled face parses");
        // The typographic family (Inter SemiBold's legacy family is
        // "Inter SemiBold"), which fontdb matches first.
        let names: Vec<String> = shaper
            .names()
            .into_iter()
            .filter(|name| {
                matches!(
                    name.name_id,
                    rustybuzz::ttf_parser::name_id::FAMILY
                        | rustybuzz::ttf_parser::name_id::TYPOGRAPHIC_FAMILY
                )
            })
            .filter_map(|name| name.to_string())
            .collect();
        assert!(
            names.iter().any(|name| name == face.family),
            "{} names {names:?}",
            face.family
        );
        assert_eq!(shaper.is_italic(), face.italic, "{}", face.family);
        assert_eq!(shaper.weight().to_number(), face.weight, "{}", face.family);
    }
}

/// Receipts recorded before the layout fields existed still deserialize.
#[test]
fn receipts_from_before_text_layout_fields_still_deserialize() {
    let document = SlidesDocument::open(super::inherit_tests::REPORT.to_vec()).unwrap();
    let title = shape(&document, 0, "Title 1");
    let (_, receipt) = document
        .apply(&SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::SetText {
                anchor: title.anchor.clone(),
                text: "Retitled".into(),
            }],
        })
        .unwrap();
    let mut wire = serde_json::to_value(&receipt).unwrap();
    let mut stripped = 0;
    for state in ["before", "after"] {
        for slide in wire[state].as_array_mut().unwrap() {
            for shape in slide["shapes"].as_array_mut().unwrap() {
                stripped +=
                    usize::from(shape.as_object_mut().unwrap().remove("text_body").is_some());
                for paragraph in shape["paragraphs"].as_array_mut().unwrap() {
                    for field in ["margin_left", "indent", "end_size", "bulleted"] {
                        stripped +=
                            usize::from(paragraph.as_object_mut().unwrap().remove(field).is_some());
                    }
                }
            }
        }
    }
    assert!(stripped > 8, "stripped only {stripped} fields");
    let old: SlidesEditReceipt = serde_json::from_value(wire).unwrap();
    let shape = &old.after[0].shapes[0];
    assert_eq!(shape.text_body, None);
    assert_eq!(
        (
            shape.paragraphs[0].margin_left,
            shape.paragraphs[0].indent,
            shape.paragraphs[0].end_size,
            shape.paragraphs[0].bulleted
        ),
        (0.0, 0.0, 0.0, false)
    );
}
