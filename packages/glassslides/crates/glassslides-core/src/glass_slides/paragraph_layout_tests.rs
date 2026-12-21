//! Line and paragraph spacing, stored autofit, and bullet and number marks
//! in the preview layout (`layout.rs`), as parsed (`mod.rs`, `inherit.rs`)
//! and drawn (`render.rs`).
use super::inherit_tests::{export, report, shape, MASTER, REPORT, SLIDE};
use super::layout_tests::{
    fit, lines, paragraph, resvg_draws_the_layout, shape_index, text_box, SIXTY_WORDS, TWO_INCHES,
};
use super::*;

/// A paragraph holding "One", a line break and "Two" at 20 pt, `properties`
/// inside its `a:pPr`.
fn two_lines(properties: &str) -> String {
    let run =
        |text: &str| format!("<a:r><a:rPr lang=\"en-US\" sz=\"2000\"/><a:t>{text}</a:t></a:r>");
    format!(
        "<a:p><a:pPr>{properties}</a:pPr>{}<a:br><a:rPr lang=\"en-US\" sz=\"2000\"/></a:br>{}</a:p>",
        run("One"),
        run("Two")
    )
}

fn spaced(name: &str, value: &str) -> String {
    format!("<a:{name}><a:{value}/></a:{name}>")
}

fn close(left: f64, right: f64) -> bool {
    (left - right).abs() < 1e-9
}

/// Single spacing is 1.2 times the size, and a line's baseline sits the
/// size below its top at single spacing, whatever the face: LibreOffice
/// draws 20 pt Calibri, Arial, Cambria, Times New Roman, Courier New and
/// Segoe UI lines alike. Other spacing changes the pitch, and the room
/// above the text changes with it.
#[test]
fn line_spacing_sets_each_lines_pitch_and_the_room_above_its_text() {
    for (case, (properties, spacing, pitch)) in [
        (
            String::new(),
            SlideSpacing {
                value: 100.0,
                unit: SlideSpacingUnit::Percent,
            },
            24.0,
        ),
        (
            spaced("lnSpc", "spcPct val=\"150000\""),
            SlideSpacing {
                value: 150.0,
                unit: SlideSpacingUnit::Percent,
            },
            36.0,
        ),
        (
            spaced("lnSpc", "spcPct val=\"80000\""),
            SlideSpacing {
                value: 80.0,
                unit: SlideSpacingUnit::Percent,
            },
            19.2,
        ),
        (
            spaced("lnSpc", "spcPts val=\"3000\""),
            SlideSpacing {
                value: 30.0,
                unit: SlideSpacingUnit::Points,
            },
            30.0,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let document = text_box(
            TWO_INCHES * 2,
            TWO_INCHES,
            "<a:bodyPr/>",
            &two_lines(&properties),
        );
        export(&format!("text-spacing-lines-{case}.pptx"), &document);
        assert_eq!(
            shape(&document, 0, "Box").paragraphs[0].line_spacing,
            spacing
        );
        let laid_out = lines(&document, "Box");
        println!("{properties}: {laid_out:?}");
        // The inset, then the line's pitch less the 4 pt below its
        // baseline.
        assert!(
            close(laid_out[0].baseline, 3.6 + pitch - 4.0),
            "{properties}: {laid_out:?}"
        );
        assert!(close(laid_out[1].baseline - laid_out[0].baseline, pitch));
        let layout = layout::layout_text(
            shape(&document, 0, "Box"),
            &shape(&document, 0, "Box").rect.unwrap(),
        )
        .unwrap();
        assert!(close(layout.height, 2.0 * pitch));
    }
    // The percentage form ISO/IEC 29500 Transitional allows reads alike.
    let document = text_box(
        TWO_INCHES * 2,
        TWO_INCHES,
        "<a:bodyPr/>",
        &two_lines(&spaced("lnSpc", "spcPct val=\"80%\"")),
    );
    assert_eq!(
        shape(&document, 0, "Box").paragraphs[0].line_spacing.value,
        80.0
    );
    // Every face lays out the same lines at the same baselines.
    let faces = [
        "Arial",
        "Cambria",
        "Times New Roman",
        "Courier New",
        "Segoe UI",
    ];
    let body: String = faces
        .iter()
        .map(|face| {
            format!("<a:p><a:r><a:rPr lang=\"en-US\" sz=\"2000\"><a:latin typeface=\"{face}\"/></a:rPr><a:t>{face}</a:t></a:r></a:p>")
        })
        .collect();
    let document = text_box(TWO_INCHES * 2, TWO_INCHES * 2, "<a:bodyPr/>", &body);
    export("text-spacing-faces.pptx", &document);
    for (index, line) in lines(&document, "Box").iter().enumerate() {
        assert!(close(line.baseline, 23.6 + 24.0 * index as f64), "{line:?}");
    }
}

/// The first paragraph gets no space before and the last one's space after
/// does not count, as in LibreOffice; a percentage is of the paragraph's
/// largest run size.
#[test]
fn paragraph_spacing_separates_paragraphs_but_not_the_text_from_its_box() {
    let properties = format!(
        "{}{}",
        spaced("spcBef", "spcPts val=\"1200\""),
        spaced("spcAft", "spcPts val=\"600\"")
    );
    let body: String = ["One", "Two", "Three"]
        .iter()
        .map(|text| {
            format!(
                "<a:p><a:pPr>{properties}</a:pPr><a:r><a:rPr lang=\"en-US\" sz=\"2000\"/><a:t>{text}</a:t></a:r></a:p>"
            )
        })
        .collect();
    let document = text_box(TWO_INCHES * 2, TWO_INCHES * 2, "<a:bodyPr/>", &body);
    export("text-spacing-paragraphs.pptx", &document);
    let first = &shape(&document, 0, "Box").paragraphs[0];
    assert_eq!(
        (first.space_before, first.space_after),
        (
            SlideSpacing {
                value: 12.0,
                unit: SlideSpacingUnit::Points
            },
            SlideSpacing {
                value: 6.0,
                unit: SlideSpacingUnit::Points
            }
        )
    );
    let laid_out = lines(&document, "Box");
    let baselines: Vec<f64> = laid_out.iter().map(|line| line.baseline).collect();
    assert!(close(baselines[0], 23.6), "{baselines:?}");
    assert!(close(baselines[1] - baselines[0], 24.0 + 6.0 + 12.0));
    assert!(close(baselines[2] - baselines[1], 42.0));
    let fit = fit(&document, "Box");
    assert!(
        close(fit.measured_height, 3.0 * 24.0 + 2.0 * 18.0),
        "{fit:?}"
    );

    // Bottom-anchored text ends at the inner bottom, the last paragraph's
    // space after left out.
    let after = spaced("spcAft", "spcPts val=\"2000\"");
    let body = format!(
        "{}{}",
        paragraph_with(&after, "One", "sz=\"2000\""),
        paragraph_with(&after, "Two", "sz=\"2000\"")
    );
    let document = text_box(
        TWO_INCHES * 2,
        TWO_INCHES,
        "<a:bodyPr anchor=\"b\"/>",
        &body,
    );
    export("text-spacing-bottom.pptx", &document);
    let laid_out = lines(&document, "Box");
    assert!(
        close(laid_out[1].baseline, 144.0 - 3.6 - 4.0),
        "{laid_out:?}"
    );
    assert!(close(laid_out[1].baseline - laid_out[0].baseline, 44.0));

    // 50 percent of the paragraph's largest size (30 pt), not its first.
    let before = spaced("spcBef", "spcPct val=\"50000\"");
    let body = format!(
        "{}<a:p><a:pPr>{before}</a:pPr><a:r><a:rPr lang=\"en-US\" sz=\"1000\"/><a:t>small </a:t></a:r><a:r><a:rPr lang=\"en-US\" sz=\"3000\"/><a:t>Big</a:t></a:r></a:p>",
        paragraph("sz=\"2000\"", "One")
    );
    let document = text_box(TWO_INCHES * 2, TWO_INCHES, "<a:bodyPr/>", &body);
    export("text-spacing-percent.pptx", &document);
    let laid_out = lines(&document, "Box");
    assert!(
        close(laid_out[1].baseline, 3.6 + 24.0 + 15.0 + 30.0),
        "{laid_out:?}"
    );

    // An empty paragraph is its end mark's line, with its own spacing.
    let before = spaced("spcBef", "spcPts val=\"1000\"");
    let body = format!(
        "{}<a:p><a:pPr>{before}</a:pPr><a:endParaRPr lang=\"en-US\" sz=\"4000\"/></a:p>{}",
        paragraph_with(&before, "A", "sz=\"2000\""),
        paragraph_with(&before, "B", "sz=\"2000\"")
    );
    let document = text_box(TWO_INCHES * 2, TWO_INCHES * 2, "<a:bodyPr/>", &body);
    export("text-spacing-empty.pptx", &document);
    let laid_out = lines(&document, "Box");
    assert!(
        close(laid_out[2].baseline, 3.6 + 24.0 + 10.0 + 48.0 + 10.0 + 20.0),
        "{laid_out:?}"
    );
    // A percentage on an empty paragraph is of its end mark's size: 50
    // percent of 40 pt.
    let half = spaced("spcBef", "spcPct val=\"50000\"");
    let body = format!(
        "{}<a:p><a:pPr>{half}</a:pPr><a:endParaRPr lang=\"en-US\" sz=\"4000\"/></a:p>{}",
        paragraph_with(&before, "A", "sz=\"2000\""),
        paragraph_with(&before, "B", "sz=\"2000\"")
    );
    let document = text_box(TWO_INCHES * 2, TWO_INCHES * 2, "<a:bodyPr/>", &body);
    let laid_out = lines(&document, "Box");
    assert!(
        close(laid_out[2].baseline, 3.6 + 24.0 + 20.0 + 48.0 + 10.0 + 20.0),
        "{laid_out:?}"
    );
}

/// A paragraph of one run, `properties` inside its `a:pPr` and `run` inside
/// its `a:rPr`.
fn paragraph_with(properties: &str, text: &str, run: &str) -> String {
    format!(
        "<a:p><a:pPr>{properties}</a:pPr><a:r><a:rPr lang=\"en-US\" {run}/><a:t>{text}</a:t></a:r></a:p>"
    )
}

/// report.pptx's body placeholder inherits the master body style's 20
/// percent space before: the second paragraph (32 pt, inherited) sits 6.4
/// pt below the first one's line.
#[test]
fn paragraph_spacing_inherits_from_the_master() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let body = shape(&document, 0, "Content Placeholder 2");
    for paragraph in &body.paragraphs {
        assert_eq!(
            paragraph.space_before,
            SlideSpacing {
                value: 20.0,
                unit: SlideSpacingUnit::Percent
            }
        );
        assert_eq!(paragraph.line_spacing.value, 100.0);
    }
    let laid_out = lines(&document, "Content Placeholder 2");
    // 24 pt: 4.8 below its baseline; then 6.4 of spacing; then 32 above
    // the second baseline.
    assert!(
        close(
            laid_out[1].baseline - laid_out[0].baseline,
            4.8 + 6.4 + 32.0
        ),
        "{laid_out:?}"
    );
}

/// `normAutofit` draws at the scale it stores (acceptance: 62.5 percent)
/// and never recomputes it: text that fits at that scale is
/// `shrunk_by_autofit`, and text that does not is `overflow` with a
/// warning. The reduction multiplies line and paragraph spacing.
#[test]
fn stored_autofit_scales_size_and_spacing_and_is_reported() {
    let before = spaced("spcBef", "spcPts val=\"1000\"");
    let body: String = ["One", "Two", "Three"]
        .iter()
        .map(|text| paragraph_with(&before, text, "sz=\"3200\""))
        .collect();
    for scale in ["fontScale=\"62500\"", "fontScale=\"62.5%\""] {
        let document = text_box(
            TWO_INCHES * 2,
            TWO_INCHES,
            &format!("<a:bodyPr><a:normAutofit {scale} lnSpcReduction=\"20000\"/></a:bodyPr>"),
            &body,
        );
        export("text-autofit.pptx", &document);
        let text_body = shape(&document, 0, "Box").text_body.clone().unwrap();
        assert_eq!(
            (
                text_body.autofit,
                text_body.font_scale,
                text_body.line_spacing_reduction
            ),
            (SlideTextAutofit::ShrinkText, 62.5, 20.0),
            "{scale}"
        );
        // Runs keep the deck's size; only the layout scales it.
        assert_eq!(shape(&document, 0, "Box").paragraphs[0].runs[0].size, 32.0);
        let laid_out = lines(&document, "Box");
        // 20 pt at 80 percent of single spacing: a 19.2 pt pitch, taken off
        // the line's bottom, so the baseline sits at the shorter line's
        // bottom, not 20 pt down; and 8 of the 10 pt space before.
        assert!(close(laid_out[0].baseline, 3.6 + 19.2), "{laid_out:?}");
        assert!(close(
            laid_out[1].baseline - laid_out[0].baseline,
            19.2 + 8.0
        ));
        // The same text at 20 pt is as wide.
        let unscaled = text_box(
            TWO_INCHES * 2,
            TWO_INCHES,
            "<a:bodyPr/>",
            &paragraph("sz=\"2000\"", "One"),
        );
        assert!(close(laid_out[0].width, lines(&unscaled, "Box")[0].width));
        let fit = fit(&document, "Box");
        assert_eq!(fit.status, SlideTextFitStatus::ShrunkByAutofit, "{fit:?}");
        assert!(close(fit.measured_height, 3.0 * 19.2 + 2.0 * 8.0));
        let svg = document.render(0).unwrap().svg;
        let index = shape_index(&document, "Box");
        let text = svg
            .split(&format!("<g id=\"shape-text-{index}\">"))
            .nth(1)
            .and_then(|rest| rest.split("</g>").next())
            .unwrap();
        assert_eq!(text.matches("font-size=\"20\"").count(), 3, "{text}");
        assert!(!text.contains("font-size=\"32\""), "{text}");
        let (checked, worst) = resvg_draws_the_layout(&document, "Box");
        assert_eq!(checked, 3);
        println!("autofit {scale}: worst difference {worst} pt");
    }
    // Stored at 100 percent, text that overflows is drawn as stored.
    let body: String = ["One", "Two", "Three", "Four", "Five", "Six"]
        .iter()
        .map(|text| paragraph("sz=\"4000\"", text))
        .collect();
    let document = text_box(
        TWO_INCHES * 2,
        TWO_INCHES,
        "<a:bodyPr><a:normAutofit/></a:bodyPr>",
        &body,
    );
    assert_eq!(fit(&document, "Box").status, SlideTextFitStatus::Overflow);
    assert!(document.render(0).unwrap().warnings.contains(&"Box shrinks text on overflow, but its text overflows at the stored 100% scale; an editor that refits it draws it smaller than this preview".to_owned()));
    let document = text_box(
        TWO_INCHES * 2,
        TWO_INCHES,
        "<a:bodyPr><a:spAutoFit/></a:bodyPr>",
        &body,
    );
    assert_eq!(
        shape(&document, 0, "Box")
            .text_body
            .as_ref()
            .unwrap()
            .autofit,
        SlideTextAutofit::ResizeShape
    );
    assert!(document.render(0).unwrap().warnings.contains(&"Box resizes to fit its text, but its text overflows the stored box; an editor that refits it grows the box".to_owned()));
    // Stored at the scale LibreOffice computes for these six lines (55
    // percent, 20 percent less spacing), the same text fits.
    let document = text_box(
        TWO_INCHES * 3,
        TWO_INCHES,
        "<a:bodyPr><a:normAutofit fontScale=\"55000\" lnSpcReduction=\"20000\"/></a:bodyPr>",
        &body,
    );
    export("text-autofit-refit.pptx", &document);
    let fit = fit(&document, "Box");
    assert_eq!(fit.status, SlideTextFitStatus::ShrunkByAutofit);
    assert!(
        close(fit.measured_height, 6.0 * 22.0 * 1.2 * 0.8),
        "{fit:?}"
    );
    // Away from single spacing the reduction scales the spacing itself:
    // 90 percent lines at LibreOffice's scale for them (62.5 percent, 20
    // percent less spacing) are 25 pt on a 21.6 pt pitch (72 percent of
    // single spacing), the text's bottom on the line's; exact points scale
    // alike.
    for (spacing, pitch, descent) in [
        ("spcPct val=\"90000\"", 21.6, 5.0),
        ("spcPts val=\"2500\"", 20.0, 5.0),
    ] {
        let spacing = spaced("lnSpc", spacing);
        let body: String = ["One", "Two", "Three", "Four", "Five", "Six"]
            .iter()
            .map(|text| paragraph_with(&spacing, text, "sz=\"4000\""))
            .collect();
        let document = text_box(
            TWO_INCHES * 3,
            TWO_INCHES,
            "<a:bodyPr><a:normAutofit fontScale=\"62500\" lnSpcReduction=\"20000\"/></a:bodyPr>",
            &body,
        );
        if pitch == 21.6 {
            export("text-autofit-refit-90.pptx", &document);
        }
        let laid_out = lines(&document, "Box");
        assert!(
            close(laid_out[0].baseline, 3.6 + pitch - descent),
            "{laid_out:?}"
        );
        assert!(close(laid_out[1].baseline - laid_out[0].baseline, pitch));
        assert_eq!(
            self::fit(&document, "Box").status,
            SlideTextFitStatus::ShrunkByAutofit
        );
    }
    // Without autofit an overflow has no autofit warning.
    let document = text_box(TWO_INCHES * 2, TWO_INCHES, "<a:bodyPr/>", &body);
    assert!(!document
        .render(0)
        .unwrap()
        .warnings
        .iter()
        .any(|warning| warning.starts_with("Box ") && warning.contains("refits")));
}

/// report.pptx's title inherits the master's `normAutofit` at 100
/// percent. Its 44 pt line is taller than its 43.2 pt inner box, so at the
/// stored scale it overflows, with the autofit warning; a shape's own
/// `noAutofit` wins over the master's. Text that fits unscaled is not
/// shrunk.
#[test]
fn autofit_inherits_and_an_unscaled_fit_is_not_shrunk() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let title = shape(&document, 0, "Title 1");
    let body = title.text_body.as_ref().unwrap();
    assert_eq!(
        (body.autofit, body.font_scale, body.line_spacing_reduction),
        (SlideTextAutofit::ShrinkText, 100.0, 0.0)
    );
    assert_eq!(
        fit(&document, "Title 1").status,
        SlideTextFitStatus::Overflow
    );
    assert!(document
        .render(0)
        .unwrap()
        .warnings
        .iter()
        .any(|warning| warning.starts_with("Title 1 shrinks text on overflow")));
    let document = report(&[(SLIDE, &|source: &str| {
        source.replacen("<a:bodyPr/>", "<a:bodyPr><a:noAutofit/></a:bodyPr>", 1)
    })]);
    assert_eq!(
        shape(&document, 0, "Title 1")
            .text_body
            .as_ref()
            .unwrap()
            .autofit,
        SlideTextAutofit::None
    );
    let document = text_box(
        TWO_INCHES * 2,
        TWO_INCHES,
        "<a:bodyPr><a:normAutofit/></a:bodyPr>",
        &paragraph("sz=\"2000\"", "Fits"),
    );
    assert_eq!(
        fit(&document, "Box").status,
        SlideTextFitStatus::FitsPreview
    );
}

/// A bullet is drawn as a run in its own typeface, size and colour, and
/// named among the faces the fit was measured with.
#[test]
fn bullets_are_drawn_in_their_own_face_size_and_colour() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let body = shape(&document, 0, "Content Placeholder 2");
    let mark = body.paragraphs[0].mark.clone().unwrap();
    assert_eq!(
        (
            mark.text.as_str(),
            mark.family.as_str(),
            mark.source_family.as_str(),
            mark.size,
            mark.color.as_str(),
            mark.color_source
        ),
        (
            "•",
            "Liberation Sans",
            "Arial",
            24.0,
            "#000000",
            SlideTextColorSource::Master
        )
    );
    let render = document.render(0).unwrap();
    let index = shape_index(&document, "Content Placeholder 2");
    assert!(
        render
            .svg
            .contains(&format!("<text id=\"shape-{index}-mark-0\" x=\"7.2\"")),
        "{}",
        render.svg
    );
    assert!(render.svg.contains("font-family:'Liberation Sans'"));
    let fit = fit(&document, "Content Placeholder 2");
    assert!(fit.measuring_faces.contains(&SlideMeasuringFace {
        face: "Liberation Sans".into(),
        source_family: "Arial".into(),
        metrics: SlideFaceMetrics::MetricCompatible,
    }));
    let (checked, worst) = resvg_draws_the_layout(&document, "Content Placeholder 2");
    assert_eq!(checked, 4, "two lines and two marks");
    println!("report body: worst difference {worst} pt");

    let marked = |bullet: &str, run: &str| {
        let body = format!(
            "<a:p><a:pPr marL=\"342900\" indent=\"-342900\">{bullet}</a:pPr><a:r><a:rPr lang=\"en-US\" sz=\"2000\" {run}/><a:t>Marked</a:t></a:r></a:p>"
        );
        let document = text_box(TWO_INCHES * 2, TWO_INCHES, "<a:bodyPr/>", &body);
        shape(&document, 0, "Box").paragraphs[0]
            .mark
            .clone()
            .unwrap()
    };
    // 150 percent of the text, in the bullet's colour.
    let mark = marked(
        "<a:buClr><a:srgbClr val=\"FF0000\"/></a:buClr><a:buSzPct val=\"150000\"/><a:buFont typeface=\"Arial\"/><a:buChar char=\"&#8226;\"/>",
        "",
    );
    assert_eq!(
        (mark.size, mark.color.as_str(), mark.color_source),
        (30.0, "#FF0000", SlideTextColorSource::Bullet)
    );
    // A theme bullet colour resolves through the colour map and theme.
    let mark = marked(
        "<a:buClr><a:schemeClr val=\"accent2\"><a:lumMod val=\"75000\"/></a:schemeClr></a:buClr><a:buChar char=\"-\"/>",
        "",
    );
    assert_eq!(
        (mark.color.as_str(), mark.color_source),
        ("#953735", SlideTextColorSource::Bullet)
    );
    // Exact points.
    assert_eq!(
        marked("<a:buSzPts val=\"1200\"/><a:buChar char=\"-\"/>", "").size,
        12.0
    );
    // Without buFont the mark follows the text, bold included.
    let mark = marked("<a:buChar char=\"-\"/>", "b=\"1\"");
    assert_eq!(
        (
            mark.family.as_str(),
            mark.source_family.as_str(),
            mark.weight
        ),
        ("Carlito", "Calibri", 700)
    );
    // A theme font resolves.
    let mark = marked(
        "<a:buFont typeface=\"+mj-lt\"/><a:buAutoNum type=\"arabicPeriod\"/>",
        "",
    );
    assert_eq!(
        (mark.text.as_str(), mark.source_family.as_str()),
        ("1.", "Calibri")
    );
}

/// Numbers run per outline level: empty paragraphs neither show nor count
/// one, deeper levels do not interrupt, and any other mark restarts the
/// sequence. A repeated `startAt` continues it, as PowerPoint writes a
/// started list (unverified; LibreOffice restarts at each).
#[test]
fn automatic_numbers_count_per_level() {
    let numbered = |level: &str, scheme: &str, text: &str| {
        format!(
            "<a:p><a:pPr {level} marL=\"342900\" indent=\"-342900\"><a:buAutoNum type=\"{scheme}\"/></a:pPr><a:r><a:rPr lang=\"en-US\" sz=\"1800\"/><a:t>{text}</a:t></a:r></a:p>"
        )
    };
    let body = [
        numbered("", "arabicPeriod", "First"),
        numbered("", "arabicPeriod", "Second"),
        "<a:p><a:pPr marL=\"342900\" indent=\"-342900\"><a:buAutoNum type=\"arabicPeriod\"/></a:pPr><a:endParaRPr lang=\"en-US\" sz=\"1800\"/></a:p>".into(),
        numbered("", "arabicPeriod", "Third"),
        numbered("lvl=\"1\"", "alphaLcParenR", "Sub a"),
        numbered("lvl=\"1\"", "alphaLcParenR", "Sub b"),
        numbered("", "arabicPeriod", "Fourth"),
        numbered("lvl=\"1\"", "alphaLcParenR", "Sub again"),
        "<a:p><a:pPr marL=\"342900\" indent=\"-342900\"><a:buChar char=\"&#8226;\"/></a:pPr><a:r><a:rPr lang=\"en-US\" sz=\"1800\"/><a:t>Bullet</a:t></a:r></a:p>".into(),
        numbered("", "arabicPeriod", "Restarted"),
        numbered("", "romanUcPeriod\" startAt=\"4", "Four"),
        numbered("", "romanUcPeriod\" startAt=\"4", "Five"),
        numbered("", "alphaUcParenBoth\" startAt=\"2", "Bee"),
        numbered("", "arabicParenR\" startAt=\"7", "Seven"),
    ]
    .concat();
    let document = text_box(TWO_INCHES * 3, TWO_INCHES * 4, "<a:bodyPr/>", &body);
    export("text-marks-numbering.pptx", &document);
    let marks: Vec<Option<String>> = shape(&document, 0, "Box")
        .paragraphs
        .iter()
        .map(|paragraph| paragraph.mark.as_ref().map(|mark| mark.text.clone()))
        .collect();
    let expected = [
        Some("1."),
        Some("2."),
        None,
        Some("3."),
        Some("a)"),
        Some("b)"),
        Some("4."),
        Some("a)"),
        Some("•"),
        Some("1."),
        Some("IV."),
        Some("V."),
        Some("(B)"),
        Some("7)"),
    ]
    .map(|mark| mark.map(str::to_owned));
    assert_eq!(marks, expected);
    assert_eq!(
        fit(&document, "Box").status,
        SlideTextFitStatus::FitsPreview
    );
}

#[test]
fn numbers_are_written_in_each_scheme() {
    for (scheme, number, text) in [
        ("arabicPlain", 12, "12"),
        ("arabicPeriod", 3, "3."),
        ("arabicParenBoth", 3, "(3)"),
        ("alphaLcPeriod", 1, "a."),
        ("alphaLcPeriod", 26, "z."),
        ("alphaLcPeriod", 27, "aa."),
        ("alphaUcParenR", 53, "AAA)"),
        ("romanLcParenBoth", 4, "(iv)"),
        ("romanUcPeriod", 1994, "MCMXCIV."),
        ("romanUcPeriod", 3999, "MMMCMXCIX."),
    ] {
        assert_eq!(
            autonumber(scheme, number).as_deref(),
            Some(text),
            "{scheme}"
        );
    }
    for scheme in [
        "arabicDbPeriod",
        "circleNumDbPlain",
        "hebrew2Minus",
        "ea1JpnKorPeriod",
    ] {
        assert_eq!(autonumber(scheme, 1), None, "{scheme}");
    }
}

/// As LibreOffice places them: the mark starts at the lesser of the margin
/// and the first-line indent and the text at the greater, or right after a
/// mark too wide for the gap, which narrows the first line.
#[test]
fn a_mark_places_the_first_line_of_text() {
    let bullet = "<a:buFont typeface=\"Arial\"/><a:buChar char=\"&#8226;\"/>";
    let place = |properties: &str, text: &str| {
        let body = format!(
            "<a:p><a:pPr {properties}</a:pPr><a:r><a:rPr lang=\"en-US\" sz=\"1800\"/><a:t>{text}</a:t></a:r></a:p>"
        );
        let document = text_box(TWO_INCHES * 2, TWO_INCHES, "<a:bodyPr/>", &body);
        export(
            &format!("text-marks-{}.pptx", text.to_lowercase().replace(' ', "-")),
            &document,
        );
        let box_shape = shape(&document, 0, "Box");
        let layout = layout::layout_text(box_shape, &box_shape.rect.unwrap()).unwrap();
        let first = &layout.lines[0];
        let mark = first.mark.as_ref().unwrap();
        (mark.x, mark.width, first.x, fit(&document, "Box").status)
    };
    // 18 pt "•" in Liberation Sans: 0.35 em.
    let (mark_x, width, text_x, status) = place(
        &format!("marL=\"342900\" indent=\"0\">{bullet}"),
        "Zero indent",
    );
    assert!((width - 6.3).abs() < 0.01, "{width}");
    assert!(close(mark_x, 7.2 + 27.0) && close(text_x, mark_x + width));
    assert_eq!(status, SlideTextFitStatus::FitsPreview);
    let (mark_x, _, text_x, _) = place(
        &format!("marL=\"0\" indent=\"228600\">{bullet}"),
        "Positive indent",
    );
    assert!(close(mark_x, 7.2) && close(text_x, 7.2 + 18.0));
    // "W" is wider than a 9 pt hang, and so is "10.".
    let (mark_x, width, text_x, _) = place(
        "marL=\"114300\" indent=\"-114300\"><a:buFont typeface=\"Arial\"/><a:buChar char=\"W\"/>",
        "Wide bullet",
    );
    assert!(width > 9.0 && close(mark_x, 7.2) && close(text_x, 7.2 + width));
    let (_, width, text_x, _) = place(
        "marL=\"114300\" indent=\"-114300\"><a:buAutoNum type=\"arabicPeriod\" startAt=\"10\"/>",
        "Narrow hang",
    );
    assert!(width > 9.0 && close(text_x, 7.2 + width));
    // The wide mark narrows the first line only: every line fits its room.
    let body = format!(
        "<a:p><a:pPr marL=\"114300\" indent=\"-114300\"><a:buFont typeface=\"Arial\"/><a:buChar char=\"W\"/></a:pPr><a:r><a:rPr lang=\"en-US\" sz=\"1200\"/><a:t>{SIXTY_WORDS}</a:t></a:r></a:p>"
    );
    let document = text_box(TWO_INCHES, TWO_INCHES * 3, "<a:bodyPr/>", &body);
    export("text-marks-placement.pptx", &document);
    let laid_out = lines(&document, "Box");
    let room = 144.0 - 14.4;
    assert!(laid_out[0].x > 7.2 + 9.0);
    assert!(laid_out[0].width <= room - (laid_out[0].x - 7.2));
    for line in &laid_out[1..] {
        assert!(
            close(line.x, 7.2 + 9.0) && line.width <= room - 9.0,
            "{line:?}"
        );
    }
    // A centred paragraph's mark moves with its text.
    let body = format!(
        "<a:p><a:pPr marL=\"342900\" indent=\"-342900\" algn=\"ctr\">{bullet}</a:pPr><a:r><a:rPr lang=\"en-US\" sz=\"1800\"/><a:t>Centred</a:t></a:r></a:p>"
    );
    let document = text_box(TWO_INCHES * 2, TWO_INCHES, "<a:bodyPr/>", &body);
    let box_shape = shape(&document, 0, "Box");
    let layout = layout::layout_text(box_shape, &box_shape.rect.unwrap()).unwrap();
    let line = &layout.lines[0];
    assert!(line.x > 7.2 + 27.0 + 50.0);
    assert!(close(line.x - line.mark.as_ref().unwrap().x, 27.0));
    let (checked, worst) = resvg_draws_the_layout(&document, "Box");
    assert_eq!(checked, 2);
    println!("centred: worst difference {worst} pt");
}

/// A symbol-font bullet has no bundled face: it is drawn and measured in
/// Inter as the Unicode equivalent of its code ("§" in Wingdings is a small
/// black square), not as the code itself, and the fit names Inter
/// substitute metrics for it. The private-use alias of a code draws alike,
/// and a symbol font's other characters draw nothing (see
/// `a_mark_the_preview_cannot_place_leaves_the_fit_unmeasured`).
#[test]
fn a_symbol_font_bullet_is_named_as_an_inter_substitute() {
    let marked = |font: &str, code: &str| {
        let body = format!("<a:p><a:pPr marL=\"342900\" indent=\"-342900\"><a:buFont typeface=\"{font}\" charset=\"2\"/><a:buChar char=\"{code}\"/></a:pPr><a:r><a:rPr lang=\"en-US\" sz=\"1800\"/><a:t>Square</a:t></a:r></a:p>");
        text_box(TWO_INCHES * 2, TWO_INCHES, "<a:bodyPr/>", &body)
    };
    for (font, code, drawn) in [
        ("Wingdings", "&#167;", "\u{25AA}"),
        ("Wingdings", "&#xF0A7;", "\u{25AA}"),
        ("Wingdings", "&#252;", "\u{2713}"),
        ("Symbol", "&#183;", "\u{2022}"),
    ] {
        let document = marked(font, code);
        let mark = shape(&document, 0, "Box").paragraphs[0]
            .mark
            .clone()
            .unwrap();
        assert_eq!(
            (mark.text.as_str(), mark.family.as_str()),
            (drawn, "Inter"),
            "{font} {code}"
        );
        let fit = fit(&document, "Box");
        assert_eq!(fit.status, SlideTextFitStatus::FitsPreview, "{font} {code}");
        assert!(fit.measuring_faces.contains(&SlideMeasuringFace {
            face: "Inter".into(),
            source_family: font.into(),
            metrics: SlideFaceMetrics::InterSubstitute,
        }));
    }
    // Every equivalent is drawn in Inter, which has a glyph for it.
    let inter = fonts::face(fonts::SUBSTITUTE_FAMILY, false, false)
        .shaper()
        .unwrap();
    for (font, table) in fonts::SYMBOL_CHARACTERS {
        assert_eq!(fonts::preview_family(font).0, fonts::SUBSTITUTE_FAMILY);
        for (code, drawn) in table {
            assert!(
                inter.glyph_index(*drawn).is_some(),
                "{font} {code:?} draws as {drawn:?}, which Inter lacks"
            );
        }
    }
}

/// Malicious input: a mark is at most `MAX_MARK_CHARS` however long the
/// deck's bullet or number, so a long `buChar` a master's body style gives
/// every body paragraph, or a number restarted high on every other
/// paragraph, cannot multiply into the descriptor.
#[test]
fn a_mark_stays_bounded_however_long_the_deck_writes_it() {
    const PARAGRAPHS: usize = 2_000;
    let with_bullet = |bullet: &str| {
        let master = |source: &str| {
            source.replacen(
                "<a:buChar char=\"\u{2022}\"/>",
                &format!("<a:buChar char=\"{bullet}\"/>"),
                1,
            )
        };
        let slide = |source: &str| {
            let start = source.find("<a:p><a:r><a:rPr sz=\"2400\"/>").unwrap();
            let end = start + source[start..].find("</p:txBody>").unwrap();
            format!(
                "{}{}{}",
                &source[..start],
                "<a:p><a:r><a:t>a</a:t></a:r></a:p>".repeat(PARAGRAPHS),
                &source[end..]
            )
        };
        report(&[(MASTER, &master), (SLIDE, &slide)])
    };
    let descriptor_bytes =
        |document: &SlidesDocument| serde_json::to_string(&document.descriptor()).unwrap().len();
    let one = with_bullet("W");
    let at = with_bullet(&"W".repeat(MAX_MARK_CHARS));
    let long = with_bullet(&"W".repeat(10_000));
    let marks = |document: &SlidesDocument| -> Vec<Option<String>> {
        shape(document, 0, "Content Placeholder 2")
            .paragraphs
            .iter()
            .map(|paragraph| paragraph.mark.as_ref().map(|mark| mark.text.clone()))
            .collect()
    };
    assert_eq!(
        marks(&at),
        vec![Some("W".repeat(MAX_MARK_CHARS)); PARAGRAPHS]
    );
    assert_eq!(marks(&long), vec![None; PARAGRAPHS]);
    // The bound is all a mark adds: fifteen more characters per paragraph at
    // the limit, and a long bullet costs no more than a one-letter one.
    assert_eq!(
        descriptor_bytes(&at) - descriptor_bytes(&one),
        PARAGRAPHS * (MAX_MARK_CHARS - 1)
    );
    assert!(descriptor_bytes(&long) <= descriptor_bytes(&one));
    assert_eq!(
        fit(&long, "Content Placeholder 2").status,
        SlideTextFitStatus::UnsupportedLayout
    );

    // An alphabetic number restarted at the highest start, which writes
    // 1,261 letters, on every other paragraph.
    let body = [
        "<a:p><a:pPr><a:buAutoNum type=\"alphaLcPeriod\" startAt=\"32767\"/></a:pPr><a:r><a:t>a</a:t></a:r></a:p>",
        "<a:p><a:pPr><a:buNone/></a:pPr><a:r><a:t>a</a:t></a:r></a:p>",
    ]
    .concat()
    .repeat(PARAGRAPHS / 2);
    let document = text_box(TWO_INCHES * 2, TWO_INCHES, "<a:bodyPr/>", &body);
    let box_shape = shape(&document, 0, "Box");
    assert_eq!(box_shape.paragraphs.len(), PARAGRAPHS);
    assert!(box_shape
        .paragraphs
        .iter()
        .all(|paragraph| paragraph.mark.is_none()));
}

/// Receipts recorded before the spacing, autofit and mark fields existed
/// still deserialize, with the defaults the layout would read.
#[test]
fn receipts_from_before_spacing_autofit_and_marks_still_deserialize() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let body = shape(&document, 0, "Content Placeholder 2");
    let (_, receipt) = document
        .apply(&SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::SetFontSize {
                anchor: body.anchor.clone(),
                font_size: 20.0,
            }],
        })
        .unwrap();
    let mut wire = serde_json::to_value(&receipt).unwrap();
    let mut stripped = 0;
    for state in ["before", "after"] {
        for slide in wire[state].as_array_mut().unwrap() {
            for shape in slide["shapes"].as_array_mut().unwrap() {
                if let Some(text_body) = shape["text_body"].as_object_mut() {
                    for field in ["autofit", "font_scale", "line_spacing_reduction"] {
                        stripped += usize::from(text_body.remove(field).is_some());
                    }
                }
                for paragraph in shape["paragraphs"].as_array_mut().unwrap() {
                    for field in ["mark", "line_spacing", "space_before", "space_after"] {
                        stripped +=
                            usize::from(paragraph.as_object_mut().unwrap().remove(field).is_some());
                    }
                }
            }
        }
    }
    assert!(stripped > 12, "stripped only {stripped} fields");
    let old: SlidesEditReceipt = serde_json::from_value(wire).unwrap();
    let shape = old.after[0]
        .shapes
        .iter()
        .find(|shape| shape.name == "Content Placeholder 2")
        .unwrap();
    let text_body = shape.text_body.as_ref().unwrap();
    assert_eq!(
        (
            text_body.autofit,
            text_body.font_scale,
            text_body.line_spacing_reduction
        ),
        (SlideTextAutofit::None, 100.0, 0.0)
    );
    let paragraph = &shape.paragraphs[0];
    assert_eq!(paragraph.mark, None);
    assert_eq!(
        (
            paragraph.line_spacing,
            paragraph.space_before,
            paragraph.space_after
        ),
        (
            SlideSpacing {
                value: 100.0,
                unit: SlideSpacingUnit::Percent
            },
            SlideSpacing::default(),
            SlideSpacing::default()
        )
    );
}
