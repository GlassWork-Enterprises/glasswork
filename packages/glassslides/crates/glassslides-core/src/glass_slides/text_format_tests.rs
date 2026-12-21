//! `set_text_format` on the real corpus: bold, italic, colour and alignment
//! on every run and paragraph, what else stays byte-identical, hyperlinks
//! and fields kept, the no-op rule, fills and outlines, paragraphs without
//! properties, namespaces, refusals and verification.
use super::structure_tests::{apply, assert_refused, REPORT, SLIDE_1, SLIDE_2};
use super::tests::assert_drawing_namespaces;
use super::*;
use crate::opc_package::{self, PartPatches};

fn anchor(part: &str, shape_id: &str) -> SlidesAnchor {
    SlidesAnchor {
        part: part.into(),
        shape_id: shape_id.into(),
    }
}

fn format(
    anchor: SlidesAnchor,
    bold: Option<bool>,
    italic: Option<bool>,
    color: Option<&str>,
    alignment: Option<SlidesTextAlignment>,
) -> SlidesOperation {
    SlidesOperation::SetTextFormat {
        anchor,
        bold,
        italic,
        color: color.map(str::to_owned),
        alignment,
    }
}

/// Every value at once.
fn all(anchor: SlidesAnchor) -> SlidesOperation {
    format(
        anchor,
        Some(true),
        Some(true),
        Some("#1f4e79"),
        Some(SlidesTextAlignment::Center),
    )
}

fn xml_of(document: &SlidesDocument, part: &str) -> String {
    Package::open(document.source_bytes(), LIMITS)
        .unwrap()
        .xml(part)
        .unwrap()
        .to_owned()
}

/// report.pptx with slide `part`'s XML passed through `edit`.
fn report_with(part: &str, edit: impl Fn(&str) -> String) -> Vec<u8> {
    let package = Package::open(REPORT, LIMITS).unwrap();
    let source = package.xml(part).unwrap();
    let edited = edit(source);
    assert_ne!(edited, source, "the fixture edit must apply");
    let patches = PartPatches::from([(part.to_owned(), Some(edited.into_bytes()))]);
    opc_package::save_patched(REPORT, &patches).unwrap()
}

/// The shape's `txBody` as written.
fn body_of(xml: &str, name: &str) -> String {
    let start = xml.find(&format!(r#"name="{name}""#)).unwrap();
    let from = start + xml[start..].find("<p:txBody>").unwrap();
    let to = from + xml[from..].find("</p:txBody>").unwrap();
    xml[from..to].to_owned()
}

#[test]
fn text_format_writes_every_run_paragraph_and_end_mark_of_one_object() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let body = anchor(SLIDE_1, "3");
    let before = source.shape(&body).unwrap().clone();
    let (output, receipt) = apply(REPORT, vec![all(body.clone())]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert_eq!(receipt.preservation.parts_patched, [SLIDE_1]);
    assert!(receipt.created_shapes.is_empty());
    let after = output.shape(&body).unwrap();
    let mut expected = before.clone();
    for paragraph in &mut expected.paragraphs {
        paragraph.alignment = "ctr".into();
        for run in &mut paragraph.runs {
            (run.weight, run.italic, run.color) = (700, true, "#1F4E79".into());
            run.color_source = SlideTextColorSource::Run;
        }
        // The master's bullet has its own face (Arial) but no colour: it
        // takes the first run's colour and keeps its face.
        let mark = paragraph.mark.as_mut().expect("the body inherits bullets");
        (mark.color, mark.color_source) = ("#1F4E79".into(), SlideTextColorSource::Run);
    }
    assert_eq!(after, &expected);
    // Only the body changed; the title, shape and picture are as they were.
    for (was, now) in source.descriptor.slides[0]
        .shapes
        .iter()
        .zip(&output.descriptor.slides[0].shapes)
    {
        if was.anchor != body {
            assert_eq!(was, now);
        }
    }
    let original = xml_of(&source, SLIDE_1);
    let written = xml_of(&output, SLIDE_1);
    assert_eq!(
        body_of(&written, "Content Placeholder 2"),
        r#"<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:pPr algn="ctr"/><a:r><a:rPr b="1" i="1" sz="2400"><a:solidFill><a:srgbClr val="1F4E79"/></a:solidFill></a:rPr><a:t>Revenue increased 12%</a:t></a:r></a:p><a:p><a:pPr algn="ctr"/><a:r><a:rPr b="1" i="1"><a:solidFill><a:srgbClr val="1F4E79"/></a:solidFill></a:rPr><a:t>Cash generation improved</a:t></a:r></a:p>"#
    );
    // Outside the body, the slide is byte for byte as it was.
    let (from, to) = (
        original
            .find(&body_of(&original, "Content Placeholder 2"))
            .unwrap(),
        written
            .find(&body_of(&written, "Content Placeholder 2"))
            .unwrap(),
    );
    assert_eq!(original[..from], written[..to]);
    let tail = |xml: &str, body: &str| xml[xml.find(body).unwrap() + body.len()..].to_owned();
    assert_eq!(
        tail(&original, &body_of(&original, "Content Placeholder 2")),
        tail(&written, &body_of(&written, "Content Placeholder 2"))
    );
    // Replaying the same request changes nothing and ships nothing.
    let (unchanged, receipt) = output
        .apply(&SlidesTransaction {
            base_revision: output.revision().clone(),
            actor: None,
            edits: vec![all(body.clone())],
        })
        .unwrap();
    assert!(!receipt.verification.passed);
    assert_eq!(unchanged.source_bytes(), output.source_bytes());
    // The same transaction on the same source writes the same bytes.
    assert_eq!(
        apply(REPORT, vec![all(body)]).unwrap().0.source_bytes(),
        output.source_bytes()
    );
}

/// Unbolding, upright and left alignment are written too, overriding the
/// inherited values, and each value left out stays as it was.
#[test]
fn values_left_out_stay_and_false_values_are_written() {
    let title = anchor(SLIDE_1, "2");
    let (bold, _) = apply(
        REPORT,
        vec![format(title.clone(), Some(true), None, None, None)],
    )
    .unwrap();
    let (output, receipt) = bold
        .apply(&SlidesTransaction {
            base_revision: bold.revision().clone(),
            actor: None,
            edits: vec![format(
                title.clone(),
                Some(false),
                Some(false),
                None,
                Some(SlidesTextAlignment::Left),
            )],
        })
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(
        body_of(&xml_of(&output, SLIDE_1), "Title 1"),
        r#"<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:pPr algn="l"/><a:r><a:rPr b="0" i="0"/><a:t>Quarterly results — actual source</a:t></a:r></a:p>"#
    );
    // Weight and style read as the inherited ones did; the master centres
    // titles, so the written left alignment overrides it; the colour was
    // never asked for, so it stays the reader's fallback.
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let mut expected = source.shape(&title).unwrap().clone();
    assert_eq!(expected.paragraphs[0].alignment, "ctr");
    expected.paragraphs[0].alignment = "l".into();
    assert_eq!(output.shape(&title).unwrap(), &expected);
}

/// The acceptance case: a hyperlink run, a field, a break, a run without
/// properties, a paragraph default with its own typeface and an end mark
/// keep everything but the requested values.
#[test]
fn text_format_keeps_a_hyperlink_run_fields_and_other_properties() {
    let paragraph = r#"<a:p><a:pPr algn="ctr" marL="0"><a:defRPr sz="1800" b="1"><a:latin typeface="Arial"/></a:defRPr></a:pPr><a:r><a:rPr lang="en-US" i="0" sz="1200"><a:ln w="3175"><a:solidFill><a:srgbClr val="00FF00"/></a:solidFill></a:ln><a:solidFill><a:srgbClr val="102030"/></a:solidFill><a:latin typeface="Calibri"/><a:hlinkClick r:id="rId2"/></a:rPr><a:t>Source link</a:t></a:r><a:br/><a:fld id="{25A4A3C0-7B7C-4D4B-8090-B9E1A40023F5}" type="slidenum"><a:rPr lang="en-US"/><a:t>2</a:t></a:fld><a:r><a:t xml:space="preserve"> tail</a:t></a:r><a:endParaRPr lang="en-US" sz="1400"/></a:p>"#;
    let bytes = report_with(SLIDE_2, |xml| {
        xml.replace(
            r#"<a:p><a:r><a:rPr><a:hlinkClick r:id="rId2"/></a:rPr><a:t>Source link</a:t></a:r></a:p>"#,
            paragraph,
        )
    });
    let document = SlidesDocument::open(bytes.clone()).unwrap();
    let linked = anchor(SLIDE_2, "4");
    let before = document.shape(&linked).unwrap().clone();
    assert!(!before.editable_text, "set_text still refuses this object");
    let (output, receipt) = apply(
        &bytes,
        vec![format(
            linked.clone(),
            Some(true),
            Some(true),
            Some("#C00000"),
            Some(SlidesTextAlignment::Right),
        )],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(receipt.preservation.parts_patched, [SLIDE_2]);
    let written = body_of(&xml_of(&output, SLIDE_2), "TextBox 3");
    assert_eq!(
        written,
        r#"<p:txBody><a:bodyPr wrap="none"><a:spAutoFit/></a:bodyPr><a:lstStyle/><a:p><a:pPr algn="r" marL="0"><a:defRPr b="1" i="1" sz="1800"><a:solidFill><a:srgbClr val="C00000"/></a:solidFill><a:latin typeface="Arial"/></a:defRPr></a:pPr><a:r><a:rPr b="1" i="1" lang="en-US" sz="1200"><a:ln w="3175"><a:solidFill><a:srgbClr val="00FF00"/></a:solidFill></a:ln><a:solidFill><a:srgbClr val="C00000"/></a:solidFill><a:latin typeface="Calibri"/><a:hlinkClick r:id="rId2"><a:extLst><a:ext uri="{A12FA001-AC4F-418D-AE19-62706E023703}"><ahyp:hlinkClr xmlns:ahyp="http://schemas.microsoft.com/office/drawing/2018/hyperlinkcolor" val="tx"/></a:ext></a:extLst></a:hlinkClick></a:rPr><a:t>Source link</a:t></a:r><a:br><a:rPr b="1" i="1"><a:solidFill><a:srgbClr val="C00000"/></a:solidFill></a:rPr></a:br><a:fld id="{25A4A3C0-7B7C-4D4B-8090-B9E1A40023F5}" type="slidenum"><a:rPr b="1" i="1" lang="en-US"><a:solidFill><a:srgbClr val="C00000"/></a:solidFill></a:rPr><a:t>2</a:t></a:fld><a:r><a:rPr b="1" i="1"><a:solidFill><a:srgbClr val="C00000"/></a:solidFill></a:rPr><a:t xml:space="preserve"> tail</a:t></a:r><a:endParaRPr b="1" i="1" lang="en-US" sz="1400"><a:solidFill><a:srgbClr val="C00000"/></a:solidFill></a:endParaRPr></a:p>"#
    );
    let after = output.shape(&linked).unwrap();
    let mut expected = before.clone();
    expected.paragraphs[0].alignment = "r".into();
    for run in &mut expected.paragraphs[0].runs {
        (run.weight, run.italic, run.color) = (700, true, "#C00000".into());
        run.color_source = SlideTextColorSource::Run;
    }
    assert_eq!(after, &expected);
    assert_eq!(
        after.paragraphs[0].runs[0].hyperlink.as_deref(),
        Some("https://example.com/report")
    );
    assert_drawing_namespaces(
        &xml_of(&output, SLIDE_2),
        &[
            "p",
            "pPr",
            "r",
            "rPr",
            "defRPr",
            "fld",
            "br",
            "endParaRPr",
            "solidFill",
            "srgbClr",
            "extLst",
            "ext",
        ],
    );
    // Replaying the request finds the colour and the link's mark in place.
    let (unchanged, receipt) = output
        .apply(&SlidesTransaction {
            base_revision: output.revision().clone(),
            actor: None,
            edits: vec![format(linked, None, None, Some("#c00000"), None)],
        })
        .unwrap();
    assert!(!receipt.verification.passed);
    assert_eq!(unchanged.source_bytes(), output.source_bytes());
}

/// A colour marks each hyperlink of a coloured element to take the run's
/// colour, which readers otherwise replace with the theme's hyperlink colour:
/// once, whether the fill already matched or the link had other extensions,
/// and replacing a mark naming the hyperlink colour.
#[test]
fn a_colour_marks_linked_text_to_take_it() {
    let mark = r#"<a:ext uri="{A12FA001-AC4F-418D-AE19-62706E023703}"><ahyp:hlinkClr xmlns:ahyp="http://schemas.microsoft.com/office/drawing/2018/hyperlinkcolor" val="tx"/></a:ext>"#;
    let other =
        r#"<a:ext uri="{00000000-0000-0000-0000-000000000001}"><x:y xmlns:x="urn:x"/></a:ext>"#;
    let fill = r#"<a:solidFill><a:srgbClr val="00B050"/></a:solidFill>"#;
    let cases = [
        // The fill already matches; only the link changes.
        (
            format!(r#"<a:rPr lang="en-US">{fill}<a:hlinkClick r:id="rId2"/></a:rPr>"#),
            format!(
                r#"<a:rPr lang="en-US">{fill}<a:hlinkClick r:id="rId2"><a:extLst>{mark}</a:extLst></a:hlinkClick></a:rPr>"#
            ),
        ),
        // Another extension stays first; a hover link is marked too.
        (
            format!(
                r#"<a:rPr><a:hlinkClick r:id="rId2"><a:extLst>{other}</a:extLst></a:hlinkClick><a:hlinkMouseOver r:id="rId2"/></a:rPr>"#
            ),
            format!(
                r#"<a:rPr>{fill}<a:hlinkClick r:id="rId2"><a:extLst>{other}{mark}</a:extLst></a:hlinkClick><a:hlinkMouseOver r:id="rId2"><a:extLst>{mark}</a:extLst></a:hlinkMouseOver></a:rPr>"#
            ),
        ),
        // A mark naming the hyperlink colour is replaced.
        (
            format!(
                r#"<a:rPr><a:hlinkClick r:id="rId2"><a:extLst>{}</a:extLst></a:hlinkClick></a:rPr>"#,
                mark.replace(r#"val="tx""#, r#"val="hlink""#)
            ),
            format!(
                r#"<a:rPr>{fill}<a:hlinkClick r:id="rId2"><a:extLst>{mark}</a:extLst></a:hlinkClick></a:rPr>"#
            ),
        ),
    ];
    let linked = anchor(SLIDE_2, "4");
    let recolour = || format(linked.clone(), None, None, Some("#00B050"), None);
    for (properties, written) in cases {
        let bytes = report_with(SLIDE_2, |xml| {
            xml.replace(r#"<a:rPr><a:hlinkClick r:id="rId2"/></a:rPr>"#, &properties)
        });
        let (output, receipt) = apply(&bytes, vec![recolour()]).unwrap();
        assert!(
            receipt.verification.passed,
            "{properties}: {:?}",
            receipt.verification
        );
        let body = body_of(&xml_of(&output, SLIDE_2), "TextBox 3");
        assert!(body.contains(&written), "{properties} became {body}");
        let run = &output.shape(&linked).unwrap().paragraphs[0].runs[0];
        assert_eq!(run.color, "#00B050");
        assert_eq!(run.hyperlink.as_deref(), Some("https://example.com/report"));
        // Marked once: a replay writes nothing.
        let (unchanged, _) = output
            .apply(&SlidesTransaction {
                base_revision: output.revision().clone(),
                actor: None,
                edits: vec![recolour()],
            })
            .unwrap();
        assert_eq!(unchanged.source_bytes(), output.source_bytes());
    }
    // A link already marked, in another spelling, beside a matching fill:
    // nothing to write, so the mark is not respelled or added twice.
    let bytes = report_with(SLIDE_2, |xml| {
        xml.replace(
            r#"<a:rPr><a:hlinkClick r:id="rId2"/></a:rPr>"#,
            &format!(
                r#"<a:rPr>{fill}<a:hlinkClick r:id="rId2"><a:extLst>{}</a:extLst></a:hlinkClick></a:rPr>"#,
                mark.replace("<ahyp:hlinkClr xmlns:ahyp=", "<h:hlinkClr val=\"tx\" xmlns:h=")
                    .replace(r#" val="tx"/>"#, "/>")
            ),
        )
    });
    let document = SlidesDocument::open(bytes.clone()).unwrap();
    let (unchanged, _) = document
        .apply(&SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: None,
            edits: vec![recolour()],
        })
        .unwrap();
    assert_eq!(unchanged.source_bytes(), bytes);
    // Bold alone leaves the link as it was.
    let (output, _) = apply(
        REPORT,
        vec![format(linked.clone(), Some(true), None, None, None)],
    )
    .unwrap();
    assert!(body_of(&xml_of(&output, SLIDE_2), "TextBox 3")
        .contains(r#"<a:rPr b="1"><a:hlinkClick r:id="rId2"/></a:rPr>"#));
}

/// Inherited values equal to the request are still written; the edit is a
/// no-op only when every element carries every value itself, and an
/// element that does stays byte-identical, attributes unsorted.
#[test]
fn text_format_is_a_no_op_only_when_every_element_carries_each_value() {
    // The paragraph default makes both runs bold, but neither run says so.
    let bytes = report_with(SLIDE_1, |xml| {
        xml.replace(
            r#"<a:p><a:r><a:t>Quarterly results — actual source</a:t></a:r></a:p>"#,
            r#"<a:p><a:pPr algn="ctr"><a:defRPr b="1"/></a:pPr><a:r><a:rPr sz="3200" lang="en-US" b="1" i="0"><a:solidFill><a:srgbClr val="1f4e79"/></a:solidFill></a:rPr><a:t>Quarterly </a:t></a:r><a:r><a:t>results</a:t></a:r></a:p>"#,
        )
    });
    let title = anchor(SLIDE_1, "2");
    let document = SlidesDocument::open(bytes.clone()).unwrap();
    assert!(document.shape(&title).unwrap().paragraphs[0]
        .runs
        .iter()
        .all(fonts::is_bold));
    let request = || {
        format(
            title.clone(),
            Some(true),
            Some(false),
            Some("#1F4E79"),
            Some(SlidesTextAlignment::Center),
        )
    };
    let (output, receipt) = apply(&bytes, vec![request()]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    // The first run and the paragraph already carried every value (the
    // colour in lower case): untouched, attribute order and all. The second
    // run and the default gain what they lacked.
    assert_eq!(
        body_of(&xml_of(&output, SLIDE_1), "Title 1"),
        r#"<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:pPr algn="ctr"><a:defRPr b="1" i="0"><a:solidFill><a:srgbClr val="1F4E79"/></a:solidFill></a:defRPr></a:pPr><a:r><a:rPr sz="3200" lang="en-US" b="1" i="0"><a:solidFill><a:srgbClr val="1f4e79"/></a:solidFill></a:rPr><a:t>Quarterly </a:t></a:r><a:r><a:rPr b="1" i="0"><a:solidFill><a:srgbClr val="1F4E79"/></a:solidFill></a:rPr><a:t>results</a:t></a:r></a:p>"#
    );
    // Now every element carries every value: nothing to write.
    let (unchanged, receipt) = output
        .apply(&SlidesTransaction {
            base_revision: output.revision().clone(),
            actor: None,
            edits: vec![request()],
        })
        .unwrap();
    assert!(!receipt.verification.passed);
    assert_eq!(unchanged.source_bytes(), output.source_bytes());
}

/// A colour replaces whatever fill the element had, removes a second one,
/// and otherwise goes right after the outline, where the schema puts it.
#[test]
fn a_colour_replaces_the_fill_and_follows_the_outline() {
    let cases = [
        (
            r#"<a:rPr lang="en-US"><a:gradFill><a:gsLst/></a:gradFill><a:latin typeface="Arial"/></a:rPr>"#,
            r#"<a:rPr lang="en-US"><a:solidFill><a:srgbClr val="00B050"/></a:solidFill><a:latin typeface="Arial"/></a:rPr>"#,
        ),
        (
            r#"<a:rPr><a:noFill/><a:solidFill><a:schemeClr val="tx1"/></a:solidFill></a:rPr>"#,
            r#"<a:rPr><a:solidFill><a:srgbClr val="00B050"/></a:solidFill></a:rPr>"#,
        ),
        (
            r#"<a:rPr><a:ln><a:noFill/></a:ln><a:effectLst/></a:rPr>"#,
            r#"<a:rPr><a:ln><a:noFill/></a:ln><a:solidFill><a:srgbClr val="00B050"/></a:solidFill><a:effectLst/></a:rPr>"#,
        ),
        (
            r#"<a:rPr><a:solidFill><a:srgbClr val="00B050"><a:alpha val="50000"/></a:srgbClr></a:solidFill></a:rPr>"#,
            r#"<a:rPr><a:solidFill><a:srgbClr val="00B050"/></a:solidFill></a:rPr>"#,
        ),
        (
            r#"<a:rPr lang="en-US"/>"#,
            r#"<a:rPr lang="en-US"><a:solidFill><a:srgbClr val="00B050"/></a:solidFill></a:rPr>"#,
        ),
    ];
    for (properties, written) in cases {
        let bytes = report_with(SLIDE_1, |xml| {
            xml.replace(
                "<a:r><a:t>Quarterly results",
                &format!("<a:r>{properties}<a:t>Quarterly results"),
            )
        });
        let (output, receipt) = apply(
            &bytes,
            vec![format(
                anchor(SLIDE_1, "2"),
                None,
                None,
                Some("#00b050"),
                None,
            )],
        )
        .unwrap();
        assert!(
            receipt.verification.passed,
            "{properties}: {:?}",
            receipt.verification
        );
        let body = body_of(&xml_of(&output, SLIDE_1), "Title 1");
        assert!(body.contains(written), "{properties} became {body}");
        let title = output.shape(&anchor(SLIDE_1, "2")).unwrap();
        assert_eq!(title.paragraphs[0].runs[0].color, "#00B050");
    }
}

/// Alignment gives a paragraph without properties its own, first, and an
/// empty paragraph gains them too; the default namespace is kept.
#[test]
fn alignment_adds_paragraph_properties_and_keeps_the_default_namespace() {
    let uri = "http://schemas.openxmlformats.org/drawingml/2006/main";
    let bytes = report_with(SLIDE_1, |xml| {
        xml.replace(
            r#"<a:p><a:r><a:t>Cash generation improved</a:t></a:r></a:p>"#,
            r#"<a:p/><a:p><a:r><a:t>Cash generation improved</a:t></a:r></a:p>"#,
        )
        .replace(&format!("xmlns:a=\"{uri}\""), &format!("xmlns=\"{uri}\""))
        .replace("<a:", "<")
        .replace("</a:", "</")
    });
    let body = anchor(SLIDE_1, "3");
    let (output, receipt) = apply(
        &bytes,
        vec![format(
            body.clone(),
            Some(true),
            None,
            None,
            Some(SlidesTextAlignment::Justify),
        )],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let xml = xml_of(&output, SLIDE_1);
    assert!(
        xml.contains(r#"<p><pPr algn="just"/><r><rPr b="1" sz="2400"/><t>Revenue increased 12%</t></r></p><p><pPr algn="just"/></p><p><pPr algn="just"/><r><rPr b="1"/><t>Cash generation improved</t></r></p>"#),
        "{xml}"
    );
    assert_drawing_namespaces(&xml, &["p", "pPr", "r", "rPr", "t"]);
    let shape = output.shape(&body).unwrap();
    assert_eq!(shape.paragraphs.len(), 3);
    assert!(shape.paragraphs.iter().all(|p| p.alignment == "just"));
}

#[test]
fn text_format_refuses_invalid_requests_atomically() {
    let title = anchor(SLIDE_1, "2");
    for (edits, quoted) in [
        (
            vec![format(title.clone(), None, None, None, None)],
            "at least one of bold, italic, color or alignment",
        ),
        (
            vec![format(title.clone(), None, None, Some("navy"), None)],
            "#RRGGBB",
        ),
        (
            vec![format(title.clone(), None, None, Some("#1F4E7"), None)],
            "#RRGGBB",
        ),
        // A picture and a table have no runs to format.
        (
            vec![format(anchor(SLIDE_1, "5"), Some(true), None, None, None)],
            "supported text object with text runs",
        ),
        (
            vec![format(anchor(SLIDE_2, "3"), Some(true), None, None, None)],
            "supported text object with text runs",
        ),
        // A valid edit first: the whole transaction refuses.
        (
            vec![
                format(title.clone(), Some(true), None, None, None),
                format(title.clone(), None, Some(true), Some("#12345G"), None),
            ],
            "#RRGGBB",
        ),
    ] {
        assert_refused(apply(REPORT, edits), quoted);
    }
    // A shape added without text has an empty paragraph and no run.
    let empty = SlidesOperation::InsertShape {
        part: SLIDE_1.into(),
        rect: SlideRect {
            x: 72.0,
            y: 72.0,
            width: 100.0,
            height: 50.0,
            rotation: 0.0,
        },
        geometry: SlidesPresetGeometry::Rect,
        fill: None,
        text: None,
    };
    assert_refused(
        apply(
            REPORT,
            vec![
                empty,
                format(anchor(SLIDE_1, "6"), Some(true), None, None, None),
            ],
        ),
        "supported text object with text runs",
    );
    // Content the rewrite cannot place values in refuses rather than skips.
    let bytes = report_with(SLIDE_1, |xml| {
        xml.replace(
            "<a:r><a:t>Quarterly results — actual source</a:t></a:r>",
            r#"<a:r><a:t>Quarterly results — actual source</a:t></a:r><a14:m xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"/>"#,
        )
    });
    assert_refused(
        apply(
            &bytes,
            vec![format(title.clone(), Some(true), None, None, None)],
        ),
        "Unsupported text paragraph content",
    );
    // Alignment alone touches only the paragraph's pPr, so it applies and
    // the content stays.
    let (output, receipt) = apply(
        &bytes,
        vec![format(
            title,
            None,
            None,
            None,
            Some(SlidesTextAlignment::Right),
        )],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(body_of(&xml_of(&output, SLIDE_1), "Title 1").contains(
        r#"<a:p><a:pPr algn="r"/><a:r><a:t>Quarterly results — actual source</a:t></a:r><a14:m xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"/></a:p>"#
    ));
    // The wire enum refuses unknown alignments and fields.
    for json in [
        r#"{"op":"set_text_format","anchor":{"part":"ppt/slides/slide1.xml","shape_id":"2"},"alignment":"distributed"}"#,
        r#"{"op":"set_text_format","anchor":{"part":"ppt/slides/slide1.xml","shape_id":"2"},"underline":true}"#,
    ] {
        assert!(
            serde_json::from_str::<SlidesOperation>(json).is_err(),
            "{json}"
        );
    }
}
