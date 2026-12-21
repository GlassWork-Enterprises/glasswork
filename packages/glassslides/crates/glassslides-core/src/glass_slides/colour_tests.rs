//! Text colours resolved through the inheritance chain, the shape style and
//! the theme (`inherit.rs`, `colour.rs`), shape fills from a shape style,
//! and the warning that names colours the reader does not resolve. The
//! expected colours are LibreOffice 26.8's readings of the same decks;
//! PowerPoint is unverified.
use super::inherit_tests::{after, export, report, shape, Rewrite, MASTER, REPORT, SLIDE, SLIDE2};
use super::*;
use SlideTextColorSource::{
    Bullet, Hyperlink, Layout, Master, Paragraph, Presentation, Run, Shape, Style, Unresolved,
};

const LAYOUT: &str = "ppt/slideLayouts/slideLayout2.xml";
const PRESENTATION: &str = "ppt/presentation.xml";

/// Colour and source of the first run of a paragraph.
fn coloured(shape: &SlideShape, paragraph: usize) -> (&str, SlideTextColorSource) {
    let run = &shape.paragraphs[paragraph].runs[0];
    (run.color.as_str(), run.color_source)
}

/// A text box named `name` in row `index` of the slide: `style` goes after
/// its shape properties, `list` in its list style, `paragraph` as the
/// paragraph's properties and `run` in the run's.
fn text_box(index: u32, name: &str, [style, list, paragraph, run]: [&str; 4]) -> String {
    let (x, y) = (
        228_600 + (index / 10) * 4_457_700,
        228_600 + (index % 10) * 457_200,
    );
    let run = if run.is_empty() {
        String::new()
    } else {
        format!("<a:rPr lang=\"en-US\">{run}</a:rPr>")
    };
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id=\"{}\" name=\"{name}\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"{x}\" y=\"{y}\"/><a:ext cx=\"4114800\" cy=\"400050\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr>{style}<p:txBody><a:bodyPr/><a:lstStyle>{list}</a:lstStyle><a:p>{paragraph}<a:r>{run}<a:t>{name}</a:t></a:r></a:p></p:txBody></p:sp>",
        100 + index
    )
}

fn solid(colour: &str) -> String {
    format!("<a:solidFill>{colour}</a:solidFill>")
}

/// A shape style whose font reference names `colour`.
fn font_style(colour: &str) -> String {
    format!("<p:style><a:lnRef idx=\"0\"><a:schemeClr val=\"accent1\"/></a:lnRef><a:fillRef idx=\"0\"><a:schemeClr val=\"accent1\"/></a:fillRef><a:effectRef idx=\"0\"><a:schemeClr val=\"accent1\"/></a:effectRef><a:fontRef idx=\"minor\">{colour}</a:fontRef></p:style>")
}

fn with_objects(source: &str, objects: &str) -> String {
    source.replacen("</p:spTree>", &format!("{objects}</p:spTree>"), 1)
}

/// report.pptx itself: the title and body take the master's `tx1` (black),
/// the rounded rectangle its shape style's `lt1` (white), and the linked
/// run the theme's hyperlink colour, where each run used to show the
/// #111827 stand-in. The table's style would colour its cells, and it is
/// not applied, so they stay unresolved; no object warns.
#[test]
fn report_text_colours_resolve_through_the_master_style_and_hyperlink() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    assert!(document.descriptor.capabilities.resolved_typography);
    let title = shape(&document, 0, "Title 1");
    assert_eq!(coloured(title, 0), ("#000000", Master));
    let body = shape(&document, 0, "Content Placeholder 2");
    assert_eq!(coloured(body, 0), ("#000000", Master));
    assert_eq!(coloured(body, 1), ("#000000", Master));
    let rectangle = shape(&document, 0, "Rounded Rectangle 3");
    assert_eq!(coloured(rectangle, 0), ("#FFFFFF", Style));
    let link = shape(&document, 1, "TextBox 3");
    assert_eq!(coloured(link, 0), ("#0000FF", Hyperlink));
    let table = shape(&document, 1, "Table 2");
    let cells: Vec<_> = table
        .table
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .flat_map(|row| &row.cells)
        .map(coloured_cell)
        .collect();
    assert_eq!(cells, [(UNRESOLVED_TEXT_COLOR, Unresolved); 4]);
    for slide in &document.descriptor.slides {
        for shape in &slide.shapes {
            assert!(
                !shape.warnings.iter().any(|warning| is_text_colour(warning)),
                "{:?}",
                shape.warnings
            );
        }
    }
    // The preview draws each run in its colour.
    let svg = document.render(0).unwrap().svg;
    assert!(svg.contains("fill=\"#FFFFFF\">Retained<"), "{svg}");
    assert!(!svg.contains(UNRESOLVED_TEXT_COLOR), "{svg}");
    // A created deck's text resolves too.
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Created".into(),
        bullets: vec!["Body".into()],
        notes: Vec::new(),
    }])
    .unwrap();
    let runs = created.descriptor.slides[0]
        .shapes
        .iter()
        .flat_map(|shape| &shape.paragraphs)
        .flat_map(|paragraph| &paragraph.runs);
    for run in runs {
        assert_ne!(run.color_source, Unresolved, "{run:?}");
    }
}

fn coloured_cell(cell: &SlideTableCell) -> (&str, SlideTextColorSource) {
    let run = &cell.paragraphs[0].runs[0];
    (run.color.as_str(), run.color_source)
}

fn is_text_colour(warning: &str) -> bool {
    warning.contains("text whose colour the preview does not resolve")
}

/// The nearest level with a fill decides, in the size chain's order, with
/// the shape style's font colour between the shape's own list style and
/// the layout: a run, its paragraph and the list style beat the style,
/// which beats the master's other style, as LibreOffice reads them. With
/// `GLASSSLIDES_PREVIEW_OUTPUT` set, writes `colour-style.pptx` for
/// `libreoffice_format_probe.py`.
#[test]
fn each_colour_level_overrides_the_ones_below_it() {
    // Body paragraph 2 of slide 1, "Cash generation improved", at level 1.
    let paragraph_colour = |rewrites: &[Rewrite]| {
        let document = report(rewrites);
        let run = &shape(&document, 0, "Content Placeholder 2").paragraphs[1].runs[0];
        (run.color.clone(), run.color_source)
    };
    let fill = |level: &str, colour: &str| {
        format!(
            "<a:{level}><a:defRPr><a:solidFill><a:srgbClr val=\"{colour}\"/></a:solidFill></a:defRPr></a:{level}>"
        )
    };
    let own_list = |source: &str| {
        source.replace(
            r#"<a:lstStyle/><a:p><a:r><a:rPr sz="2400"/>"#,
            &format!(
                r#"<a:lstStyle>{}</a:lstStyle><a:p><a:r><a:rPr sz="2400"/>"#,
                fill("lvl1pPr", "000003")
            ),
        )
    };
    let paragraph = |source: &str| {
        source.replace(
            "<a:p><a:r><a:t>Cash",
            r#"<a:p><a:pPr><a:defRPr><a:solidFill><a:srgbClr val="000002"/></a:solidFill></a:defRPr></a:pPr><a:r><a:t>Cash"#,
        )
    };
    let run = |source: &str| {
        source.replace(
            "<a:r><a:t>Cash",
            r#"<a:r><a:rPr><a:solidFill><a:srgbClr val="000001"/></a:solidFill></a:rPr><a:t>Cash"#,
        )
    };
    let layout = |source: &str| {
        after(
            source,
            r#"<p:ph idx="1"/>"#,
            "<a:lstStyle/>",
            &format!("<a:lstStyle>{}</a:lstStyle>", fill("lvl1pPr", "000004")),
        )
    };
    let master_placeholder = |source: &str| {
        after(
            source,
            r#"<p:ph type="body" idx="1"/>"#,
            "<a:lstStyle/>",
            &format!("<a:lstStyle>{}</a:lstStyle>", fill("lvl1pPr", "000005")),
        )
    };
    let body_style =
        r#"<a:defRPr sz="3200" kern="1200"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill>"#;
    let no_body_colour =
        |source: &str| source.replacen(body_style, r#"<a:defRPr sz="3200" kern="1200">"#, 1);
    let presentation_colour = |source: &str| {
        source.replacen(
            r#"<a:solidFill><a:schemeClr val="tx1"/></a:solidFill>"#,
            r#"<a:solidFill><a:srgbClr val="000006"/></a:solidFill>"#,
            1,
        )
    };
    let no_presentation_colour = |source: &str| {
        source.replacen(
            r#"<a:solidFill><a:schemeClr val="tx1"/></a:solidFill>"#,
            "",
            1,
        )
    };

    assert_eq!(paragraph_colour(&[]), ("#000000".into(), Master));
    assert_eq!(
        paragraph_colour(&[
            (MASTER, &no_body_colour),
            (PRESENTATION, &presentation_colour)
        ]),
        ("#000006".into(), Presentation)
    );
    assert_eq!(
        paragraph_colour(&[
            (MASTER, &no_body_colour),
            (PRESENTATION, &no_presentation_colour)
        ]),
        (UNRESOLVED_TEXT_COLOR.into(), Unresolved)
    );
    assert_eq!(
        paragraph_colour(&[(MASTER, &master_placeholder)]),
        ("#000005".into(), Master)
    );
    assert_eq!(
        paragraph_colour(&[(MASTER, &master_placeholder), (LAYOUT, &layout)]),
        ("#000004".into(), Layout)
    );
    assert_eq!(
        paragraph_colour(&[(LAYOUT, &layout), (SLIDE, &own_list)]),
        ("#000003".into(), Shape)
    );
    assert_eq!(
        paragraph_colour(&[(SLIDE, &own_list), (SLIDE, &paragraph)]),
        ("#000002".into(), Paragraph)
    );
    assert_eq!(
        paragraph_colour(&[(SLIDE, &paragraph), (SLIDE, &run)]),
        ("#000001".into(), Run)
    );

    // The shape style's font colour, on a text box with no placeholder.
    let accent2 = r#"<a:schemeClr val="accent2"/>"#;
    let boxes = [
        (
            "Style",
            [
                font_style(accent2),
                String::new(),
                String::new(),
                String::new(),
            ],
        ),
        (
            "Style under the list",
            [
                font_style(accent2),
                fill("lvl1pPr", "00B050"),
                String::new(),
                String::new(),
            ],
        ),
        (
            "Style under the paragraph",
            [
                font_style(accent2),
                String::new(),
                format!(
                    "<a:pPr><a:defRPr>{}</a:defRPr></a:pPr>",
                    solid(r#"<a:srgbClr val="7030A0"/>"#)
                ),
                String::new(),
            ],
        ),
        (
            "Style under the run",
            [
                font_style(accent2),
                String::new(),
                String::new(),
                solid(r#"<a:srgbClr val="FF00FF"/>"#),
            ],
        ),
        (
            "Plain",
            [String::new(), String::new(), String::new(), String::new()],
        ),
    ];
    let objects: String = boxes
        .iter()
        .enumerate()
        .map(|(index, (name, [style, list, paragraph, run]))| {
            text_box(index as u32, name, [style, list, paragraph, run])
        })
        .collect();
    let document = report(&[(SLIDE, &|source| with_objects(source, &objects))]);
    export("colour-style.pptx", &document);
    let colour = |name| coloured(shape(&document, 0, name), 0);
    assert_eq!(colour("Style"), ("#C0504D", Style));
    assert_eq!(colour("Style under the list"), ("#00B050", Shape));
    assert_eq!(colour("Style under the paragraph"), ("#7030A0", Paragraph));
    assert_eq!(colour("Style under the run"), ("#FF00FF", Run));
    assert_eq!(colour("Plain"), ("#000000", Master));
}

/// Theme colours through the colour map, and the `lumMod`, `lumOff`, `tint`
/// and `shade` transforms, give the colours LibreOffice reads for the same
/// runs; a colour model or transform the reader does not apply leaves the
/// run unresolved, and one warning per object names why. With
/// `GLASSSLIDES_PREVIEW_OUTPUT` set, writes `colour-text.pptx` for
/// `libreoffice_format_probe.py` and `libreoffice_shape_probe.py`.
#[test]
fn theme_colours_and_transforms_match_libreoffice() {
    let scheme = |slot: &str, transforms: &str| {
        solid(&format!(
            "<a:schemeClr val=\"{slot}\">{transforms}</a:schemeClr>"
        ))
    };
    let srgb = |value: &str, transforms: &str| {
        solid(&format!(
            "<a:srgbClr val=\"{value}\">{transforms}</a:srgbClr>"
        ))
    };
    let runs = [
        ("Tint", scheme("accent1", r#"<a:tint val="50000"/>"#)),
        ("Shade", scheme("accent1", r#"<a:shade val="50000"/>"#)),
        ("Darker", scheme("accent1", r#"<a:lumMod val="75000"/>"#)),
        (
            "Tint then darker",
            scheme("accent2", r#"<a:tint val="60000"/><a:lumMod val="90000"/>"#),
        ),
        (
            "Darker then tint",
            srgb("1E5A96", r#"<a:lumMod val="50000"/><a:tint val="40000"/>"#),
        ),
        ("Shaded sRGB", srgb("C0504D", r#"<a:shade val="25000"/>"#)),
        ("Half dark", srgb("1F4E79", r#"<a:lumMod val="50000"/>"#)),
        ("Text 2", scheme("tx2", "")),
        ("Saturated", scheme("accent1", r#"<a:satMod val="200000"/>"#)),
        ("Preset", solid(r#"<a:prstClr val="red"/>"#)),
        (
            "Gradient",
            r#"<a:gradFill><a:gsLst><a:gs pos="0"><a:srgbClr val="FF0000"/></a:gs></a:gsLst></a:gradFill>"#.into(),
        ),
    ];
    let mut objects: String = runs
        .iter()
        .enumerate()
        .map(|(index, (name, run))| text_box(index as u32, name, ["", "", "", run]))
        .collect();
    // Shape fills from a shape style's `fillRef`: idx 1 is the theme's solid
    // fill in the reference's colour; a fill of the shape's own wins.
    let styled = |index: u32, name: &str, own: &str, reference: &str| {
        text_box(index, name, ["", "", "", ""])
            .replace("<p:cNvSpPr txBox=\"1\"/>", "<p:cNvSpPr/>")
            .replace(
                "<a:avLst/></a:prstGeom></p:spPr>",
                &format!("<a:avLst/></a:prstGeom>{own}</p:spPr><p:style><a:lnRef idx=\"0\"><a:schemeClr val=\"accent1\"/></a:lnRef>{reference}<a:effectRef idx=\"0\"><a:schemeClr val=\"accent1\"/></a:effectRef><a:fontRef idx=\"minor\"><a:schemeClr val=\"lt1\"/></a:fontRef></p:style>"),
            )
    };
    let accent2 = r#"<a:fillRef idx="1"><a:schemeClr val="accent2"/></a:fillRef>"#;
    objects.push_str(&styled(11, "Style fill", "", accent2));
    objects.push_str(&styled(12, "Own fill", "<a:noFill/>", accent2));
    objects.push_str(&styled(
        13,
        "Gradient style fill",
        "",
        r#"<a:fillRef idx="2"><a:schemeClr val="accent2"/></a:fillRef>"#,
    ));
    let document = report(&[(SLIDE, &|source| with_objects(source, &objects))]);
    export("colour-text.pptx", &document);
    let colour = |name| coloured(shape(&document, 0, name), 0);
    // LibreOffice's readings (format probe).
    assert_eq!(colour("Tint"), ("#C2CCE1", Run));
    assert_eq!(colour("Shade"), ("#3A5F8B", Run));
    assert_eq!(colour("Darker"), ("#376092", Run));
    assert_eq!(colour("Tint then darker"), ("#D09797", Run));
    assert_eq!(colour("Darker then tint"), ("#CCCDCF", Run));
    assert_eq!(colour("Shaded sRGB"), ("#692B2A", Run));
    assert_eq!(colour("Half dark"), ("#0F273D", Run));
    assert_eq!(colour("Text 2"), ("#1F497D", Run));
    for (name, reason) in [
        ("Saturated", "the colour transform satMod is not applied"),
        ("Preset", "prstClr colours are not resolved"),
        ("Gradient", "gradient text fills are not drawn"),
    ] {
        let shape = shape(&document, 0, name);
        assert_eq!(coloured(shape, 0), (UNRESOLVED_TEXT_COLOR, Unresolved));
        assert_eq!(
            shape.warnings,
            [format!(
                "'{name}' has text whose colour the preview does not resolve ({reason}); it previews in #111827"
            )]
        );
    }
    // Fills (shape probe) and the white text over them.
    let fill = |name| shape(&document, 0, name).fill.as_deref();
    assert_eq!(fill("Style fill"), Some("#C0504D"));
    assert_eq!(
        coloured(shape(&document, 0, "Style fill"), 0),
        ("#FFFFFF", Style)
    );
    assert_eq!(fill("Own fill"), None);
    assert!(shape(&document, 0, "Own fill").warnings.is_empty());
    assert_eq!(fill("Gradient style fill"), None);
    assert_eq!(
        shape(&document, 0, "Gradient style fill").warnings,
        ["Gradient style fill's fill from its shape style is not drawn (its shape style names a gradient, which only backgrounds draw)"]
    );
}

/// A slide's own colour map remaps its text's theme colours: with `tx1`
/// mapped to light 1, slide 2's title turns white. A link keeps the theme's
/// hyperlink colour unless it carries the Office 2018 extension saying it
/// takes the run's; a bullet's own `buClr` resolves like text. With
/// `GLASSSLIDES_PREVIEW_OUTPUT` set, writes `colour-map.pptx` for
/// `libreoffice_format_probe.py`.
#[test]
fn colour_maps_links_and_bullets_resolve_through_the_theme() {
    let inverted = |source: &str| {
        source.replace(
            "<a:masterClrMapping/>",
            r#"<a:overrideClrMapping bg1="dk1" tx1="lt1" bg2="dk2" tx2="lt2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>"#,
        )
    };
    let document = report(&[(SLIDE2, &inverted)]);
    export("colour-map.pptx", &document);
    assert_eq!(
        coloured(shape(&document, 1, "Title 1"), 0),
        ("#FFFFFF", Master)
    );
    assert_eq!(
        coloured(shape(&document, 1, "TextBox 3"), 0),
        ("#0000FF", Hyperlink)
    );
    // Slide 1 keeps the master's map.
    assert_eq!(
        coloured(shape(&document, 0, "Title 1"), 0),
        ("#000000", Master)
    );

    let own_colour = |extension: &'static str| {
        move |source: &str| {
            source.replace(
                r#"<a:rPr><a:hlinkClick r:id="rId2"/></a:rPr>"#,
                &format!(r#"<a:rPr><a:solidFill><a:srgbClr val="C00000"/></a:solidFill><a:hlinkClick r:id="rId2">{extension}</a:hlinkClick></a:rPr>"#),
            )
        }
    };
    let unmarked = report(&[(SLIDE2, &own_colour(""))]);
    assert_eq!(
        coloured(shape(&unmarked, 1, "TextBox 3"), 0),
        ("#0000FF", Hyperlink)
    );
    let marked = report(&[(
        SLIDE2,
        &own_colour(
            r#"<a:extLst><a:ext uri="{A12FA001-AC4F-418D-AE19-62706E023703}"><ahyp:hlinkClr xmlns:ahyp="http://schemas.microsoft.com/office/drawing/2018/hyperlinkcolor" val="tx"/></a:ext></a:extLst>"#,
        ),
    )]);
    assert_eq!(
        coloured(shape(&marked, 1, "TextBox 3"), 0),
        ("#C00000", Run)
    );

    let bulleted = report(&[(SLIDE, &|source: &str| {
        source.replace(
            "<a:p><a:r><a:t>Cash",
            r#"<a:p><a:pPr><a:buClr><a:schemeClr val="accent2"><a:shade val="50000"/></a:schemeClr></a:buClr></a:pPr><a:r><a:t>Cash"#,
        )
    })]);
    let body = shape(&bulleted, 0, "Content Placeholder 2");
    let mark = body.paragraphs[1].mark.as_ref().unwrap();
    assert_eq!(
        (mark.color.as_str(), mark.color_source),
        ("#8E3B38", Bullet)
    );
    // The first paragraph's mark follows its run.
    let mark = body.paragraphs[0].mark.as_ref().unwrap();
    assert_eq!(
        (mark.color.as_str(), mark.color_source),
        ("#000000", Master)
    );
}

/// A text colour the reader cannot resolve is unresolved, drawn in the
/// stand-in and named in one warning. `set_text_format` gives every run a
/// colour of its own, which removes the warning, and still verifies; a table
/// cell edit whose rewritten text drops the colour does too.
#[test]
fn recolouring_unresolved_text_removes_its_warning_and_verifies() {
    let saturated = r#"<a:solidFill><a:schemeClr val="accent1"><a:satMod val="200000"/></a:schemeClr></a:solidFill>"#;
    let rectangle = |source: &str| {
        source.replace(
            "<a:r><a:t>Retained geometry",
            &format!("<a:r><a:rPr>{saturated}</a:rPr><a:t>Retained geometry"),
        )
    };
    let cell = |source: &str| {
        source.replace(
            "<a:r><a:t>Revenue</a:t></a:r>",
            &format!("<a:r><a:t>Revenue</a:t></a:r><a:r><a:rPr>{saturated}</a:rPr><a:t> total</a:t></a:r>"),
        )
    };
    let document = report(&[(SLIDE, &rectangle), (SLIDE2, &cell)]);
    let anchor = shape(&document, 0, "Rounded Rectangle 3").anchor.clone();
    let before = document.shape(&anchor).unwrap();
    assert_eq!(coloured(before, 0), (UNRESOLVED_TEXT_COLOR, Unresolved));
    assert!(before
        .warnings
        .iter()
        .any(|warning| is_text_colour(warning)));
    let svg = document.render(0).unwrap().svg;
    assert!(svg.contains("fill=\"#111827\">Retained<"), "{svg}");

    let transaction = |edits| SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: Some("Colour test".into()),
        edits,
    };
    let recolour = transaction(vec![SlidesOperation::SetTextFormat {
        anchor: anchor.clone(),
        bold: None,
        italic: None,
        color: Some("#1F4E79".into()),
        alignment: None,
    }]);
    let (recoloured, receipt) = document.apply(&recolour).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let after = recoloured.shape(&anchor).unwrap();
    assert_eq!(coloured(after, 0), ("#1F4E79", Run));
    assert!(!after.warnings.iter().any(|warning| is_text_colour(warning)));

    let table = shape(&document, 1, "Table 2");
    assert!(table.warnings.iter().any(|warning| is_text_colour(warning)));
    let rewrite = transaction(vec![SlidesOperation::SetTableCellText {
        anchor: table.anchor.clone(),
        row: 1,
        column: 0,
        text: "Sales".into(),
    }]);
    let (rewritten, receipt) = document.apply(&rewrite).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let table = rewritten.shape(&table.anchor).unwrap();
    assert!(!table.warnings.iter().any(|warning| is_text_colour(warning)));
}

/// A table without a style lets its cells' text inherit the master's
/// colour; a cell's own colour wins over a table style's.
#[test]
fn table_text_resolves_unless_an_unapplied_table_style_would_colour_it() {
    let unstyled = |source: &str| {
        source.replace(
            "<a:tableStyleId>{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}</a:tableStyleId>",
            "",
        )
    };
    let own = |source: &str| {
        source.replace(
            "<a:r><a:t>Metric",
            r#"<a:r><a:rPr><a:solidFill><a:srgbClr val="00B050"/></a:solidFill></a:rPr><a:t>Metric"#,
        )
    };
    let cells = |document: &SlidesDocument| -> Vec<(String, SlideTextColorSource)> {
        shape(document, 1, "Table 2")
            .table
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .flat_map(|row| &row.cells)
            .map(|cell| {
                let (colour, source) = coloured_cell(cell);
                (colour.to_owned(), source)
            })
            .collect()
    };
    let plain = cells(&report(&[(SLIDE2, &unstyled)]));
    assert_eq!(plain, vec![("#000000".to_owned(), Master); 4]);
    let styled = cells(&report(&[(SLIDE2, &own)]));
    assert_eq!(styled[0], ("#00B050".to_owned(), Run));
    assert_eq!(styled[1], (UNRESOLVED_TEXT_COLOR.to_owned(), Unresolved));
}
