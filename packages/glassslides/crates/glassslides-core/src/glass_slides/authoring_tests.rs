//! `insert_text_box` and `insert_shape` on the real corpus and a created
//! deck: the object added on top, its id, box, fill and text, what else
//! stays byte-identical, refusals, ids a transaction freed, the shape
//! tree's extension list, the slide's own prefixes, and replay.
use super::structure_tests::{apply, assert_refused, REPORT, SLIDE_1, SLIDE_2};
use super::*;
use crate::opc_package::{self, PartPatches};

fn rect(x: f64, y: f64, width: f64, height: f64) -> SlideRect {
    SlideRect {
        x,
        y,
        width,
        height,
        rotation: 0.0,
    }
}

fn text_box(part: &str, text: &str, font_size: Option<f64>) -> SlidesOperation {
    SlidesOperation::InsertTextBox {
        part: part.into(),
        rect: rect(72.0, 300.0, 288.0, 60.0),
        text: text.into(),
        font_size,
    }
}

fn shape(
    part: &str,
    geometry: SlidesPresetGeometry,
    fill: Option<&str>,
    text: Option<&str>,
) -> SlidesOperation {
    SlidesOperation::InsertShape {
        part: part.into(),
        rect: rect(400.0, 250.0, 180.0, 90.0),
        geometry,
        fill: fill.map(str::to_owned),
        text: text.map(str::to_owned),
    }
}

fn anchor(part: &str, shape_id: &str) -> SlidesAnchor {
    SlidesAnchor {
        part: part.into(),
        shape_id: shape_id.into(),
    }
}

fn slide<'a>(document: &'a SlidesDocument, part: &str) -> &'a Slide {
    document
        .descriptor
        .slides
        .iter()
        .find(|slide| slide.part == part)
        .unwrap()
}

fn xml_of(document: &SlidesDocument, part: &str) -> String {
    Package::open(document.source_bytes(), LIMITS)
        .unwrap()
        .xml(part)
        .unwrap()
        .to_owned()
}

/// `source` with each `(part, xml)` replacing that part whole.
fn replaced(source: &[u8], parts: &[(&str, String)]) -> Vec<u8> {
    let patches: PartPatches = parts
        .iter()
        .map(|(part, xml)| ((*part).to_owned(), Some(xml.clone().into_bytes())))
        .collect();
    opc_package::save_patched(source, &patches).unwrap()
}

#[test]
fn a_text_box_on_report_slide_one_is_added_on_top_with_the_next_id() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let (output, receipt) = apply(
        REPORT,
        vec![text_box(
            SLIDE_1,
            "Callout & note\n\nThird line",
            Some(20.0),
        )],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    // Report slide 1's ids run 1 (the tree) to 5 (the picture).
    assert_eq!(receipt.created_shapes, [anchor(SLIDE_1, "6")]);
    assert_eq!(receipt.preservation.parts_patched, [SLIDE_1]);
    assert!(receipt.preservation.parts_added.is_empty());
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert!(receipt.created_slides.is_empty() && receipt.slide_order.is_none());
    // Reopened from the saved bytes alone, the other objects are as they were.
    let reopened = SlidesDocument::open(output.source_bytes().to_vec()).unwrap();
    let (before, after) = (slide(&source, SLIDE_1), slide(&reopened, SLIDE_1));
    assert_eq!(after.shapes.len(), before.shapes.len() + 1);
    assert_eq!(
        &after.shapes[..before.shapes.len()],
        before.shapes.as_slice()
    );
    assert_eq!(after.title, before.title);
    let added = after.shapes.last().unwrap();
    assert_eq!(added.anchor, anchor(SLIDE_1, "6"));
    assert_eq!(added.name, "TextBox 6");
    assert_eq!(
        (added.kind.as_str(), added.geometry.as_str()),
        ("text", "rect")
    );
    assert_eq!(added.rect, Some(rect(72.0, 300.0, 288.0, 60.0)));
    assert_eq!(added.geometry_source, Some(SlideGeometrySource::Explicit));
    assert!(added.editable_text && added.geometry_editable);
    assert!(added.placeholder.is_none() && added.fill.is_none());
    assert_eq!(added.text(), "Callout & note\n\nThird line");
    for paragraph in &added.paragraphs {
        assert_eq!(paragraph.end_size, 20.0);
        for run in &paragraph.runs {
            assert_eq!(
                (run.size, run.size_source),
                (20.0, SlideTextSizeSource::Run)
            );
        }
    }
    let body = added.text_body.as_ref().unwrap();
    assert!(body.wrap);
    assert_eq!(body.autofit, SlideTextAutofit::None);
    // The object is the last in the tree: on top of everything else.
    let xml = xml_of(&reopened, SLIDE_1);
    let tree_end = xml.find("</p:spTree>").unwrap();
    let added_at = xml.find(r#"<p:cNvPr id="6" name="TextBox 6"/>"#).unwrap();
    assert!(xml[..added_at].contains("</p:pic>") && added_at < tree_end);
    assert!(xml[added_at..tree_end].contains(r#"<p:cNvSpPr txBox="1"/>"#));
    assert!(xml[added_at..tree_end].contains("<a:noFill/>"));
    // Every run and end mark carries the size, so setting it again is a no-op.
    let (_, again) = apply(
        output.source_bytes(),
        vec![SlidesOperation::SetFontSize {
            anchor: anchor(SLIDE_1, "6"),
            font_size: 20.0,
        }],
    )
    .unwrap();
    assert!(!again.verification.passed);
}

#[test]
fn a_text_box_without_a_size_inherits_the_deck_default() {
    let (output, receipt) = apply(REPORT, vec![text_box(SLIDE_2, "Plain", None)]).unwrap();
    // Slide 2 holds ids 1 to 4.
    assert_eq!(receipt.created_shapes, [anchor(SLIDE_2, "5")]);
    let added = output.shape(&anchor(SLIDE_2, "5")).unwrap();
    assert_eq!(added.name, "TextBox 5");
    let run = &added.paragraphs[0].runs[0];
    assert_ne!(run.size_source, SlideTextSizeSource::Run);
    let xml = xml_of(&output, SLIDE_2);
    let added = &xml[xml.find(r#"name="TextBox 5""#).unwrap()..];
    assert!(!added.contains("<a:rPr") && !added.contains("sz="));
}

#[test]
fn each_preset_shape_is_filled_centred_and_named_for_its_outline() {
    for (geometry, preset, name) in [
        (SlidesPresetGeometry::Rect, "rect", "Rectangle 6"),
        (
            SlidesPresetGeometry::RoundRect,
            "roundRect",
            "Rounded Rectangle 6",
        ),
        (SlidesPresetGeometry::Ellipse, "ellipse", "Oval 6"),
    ] {
        let (output, receipt) = apply(
            REPORT,
            vec![shape(
                SLIDE_1,
                geometry,
                Some("#1f4e79"),
                Some("Key\npoint"),
            )],
        )
        .unwrap();
        assert!(receipt.verification.passed);
        let added = output.shape(&anchor(SLIDE_1, "6")).unwrap();
        assert_eq!(added.name, name);
        assert_eq!(added.geometry, preset);
        assert_eq!(added.fill.as_deref(), Some("#1F4E79"));
        assert_eq!(added.kind, "text");
        assert_eq!(added.opaque_kind, None);
        assert_eq!(added.text(), "Key\npoint");
        assert_eq!(
            added.text_body.as_ref().unwrap().anchor,
            SlideTextAnchor::Middle
        );
        assert!(added.paragraphs.iter().all(|p| p.alignment == "ctr"));
        let xml = xml_of(&output, SLIDE_1);
        let at = xml.find(&format!(r#"name="{name}""#)).unwrap();
        assert!(xml[at..].contains(r#"<a:solidFill><a:srgbClr val="1F4E79"/></a:solidFill>"#));
        // No outline and no shape style: nothing an editor draws that the
        // preview does not.
        assert!(!xml[at..].contains("<a:ln") && !xml[at..].contains("<p:style>"));
        // The preview draws the outline and fill it reads back.
        let render = output.render(0).unwrap();
        let drawn = match preset {
            "ellipse" => r##"<ellipse cx="90" cy="45" rx="90" ry="45" fill="#1F4E79"/>"##,
            "roundRect" => r##"<rect width="180" height="90" rx="8" fill="#1F4E79"/>"##,
            _ => r##"<rect width="180" height="90" rx="0" fill="#1F4E79"/>"##,
        };
        assert!(render.svg.contains(drawn), "{preset} not drawn");
    }
}

#[test]
fn a_shape_without_a_fill_takes_the_theme_accent_and_keeps_a_body_set_text_can_fill() {
    // One transaction: add an empty oval, then write into it by the anchor
    // the insertion gives it.
    let (output, receipt) = apply(
        REPORT,
        vec![
            shape(SLIDE_1, SlidesPresetGeometry::Ellipse, None, None),
            SlidesOperation::SetText {
                anchor: anchor(SLIDE_1, "6"),
                text: "Filled later".into(),
            },
        ],
    )
    .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(receipt.created_shapes, [anchor(SLIDE_1, "6")]);
    let added = output.shape(&anchor(SLIDE_1, "6")).unwrap();
    // report.pptx's theme accent 1 is 4F81BD.
    assert_eq!(added.fill.as_deref(), Some("#4F81BD"));
    assert_eq!(added.text(), "Filled later");
    assert!(xml_of(&output, SLIDE_1).contains(r#"<a:schemeClr val="accent1"/>"#));
}

#[test]
fn several_insertions_take_unique_ids_in_the_order_they_were_added() {
    let (output, receipt) = apply(
        REPORT,
        vec![
            text_box(SLIDE_1, "One", None),
            shape(SLIDE_1, SlidesPresetGeometry::Rect, Some("#FFC000"), None),
            text_box(SLIDE_2, "Two", Some(14.0)),
            text_box(SLIDE_1, "Three", None),
        ],
    )
    .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(
        receipt.created_shapes,
        [
            anchor(SLIDE_1, "6"),
            anchor(SLIDE_1, "7"),
            anchor(SLIDE_2, "5"),
            anchor(SLIDE_1, "8"),
        ]
    );
    let names: Vec<_> = slide(&output, SLIDE_1).shapes[4..]
        .iter()
        .map(|shape| shape.name.as_str())
        .collect();
    assert_eq!(names, ["TextBox 6", "Rectangle 7", "TextBox 8"]);
    assert_eq!(receipt.preservation.parts_patched, [SLIDE_1, SLIDE_2]);
    // The receipt's before and after hold both touched slides.
    assert_eq!(receipt.before.len(), 2);
    assert_eq!(receipt.after.len(), 2);
}

#[test]
fn an_id_the_transaction_freed_is_not_handed_to_a_new_object() {
    // Deleting the picture (id 5, the highest) frees 5; the text box takes 6.
    let (output, receipt) = apply(
        REPORT,
        vec![
            SlidesOperation::DeleteShape {
                anchor: anchor(SLIDE_1, "5"),
            },
            text_box(SLIDE_1, "After the picture", None),
        ],
    )
    .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(receipt.created_shapes, [anchor(SLIDE_1, "6")]);
    assert!(output.shape(&anchor(SLIDE_1, "5")).is_err());
}

#[test]
fn an_object_added_then_deleted_nets_to_nothing_and_is_not_listed() {
    let (_, receipt) = apply(
        REPORT,
        vec![
            text_box(SLIDE_1, "Brief", None),
            SlidesOperation::DeleteShape {
                anchor: anchor(SLIDE_1, "6"),
            },
        ],
    )
    .unwrap();
    assert!(!receipt.verification.passed, "{receipt:?}");
    assert!(receipt.created_shapes.is_empty());
    // A second object after the first was deleted is listed once.
    let (_, receipt) = apply(
        REPORT,
        vec![
            text_box(SLIDE_1, "Brief", None),
            SlidesOperation::DeleteShape {
                anchor: anchor(SLIDE_1, "6"),
            },
            text_box(SLIDE_1, "Kept", None),
        ],
    )
    .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(receipt.created_shapes, [anchor(SLIDE_1, "6")]);
    // An object on a slide the transaction then deletes is not listed.
    let (_, receipt) = apply(
        REPORT,
        vec![
            text_box(SLIDE_2, "Gone", None),
            SlidesOperation::DeleteSlide {
                part: SLIDE_2.into(),
            },
        ],
    )
    .unwrap();
    assert!(receipt.created_shapes.is_empty());
    assert_eq!(receipt.removed_slides, [SLIDE_2]);
}

#[test]
fn an_animation_reference_to_a_missing_shape_is_never_reused() {
    // A timing tree still naming shape 41, which the slide no longer holds.
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let xml = xml_of(&source, SLIDE_1).replace(
        "</p:cSld>",
        "</p:cSld><p:timing><p:tnLst><p:par><p:cTn id=\"1\"><p:childTnLst><p:set><p:cBhvr><p:cTn id=\"2\"/><p:tgtEl><p:spTgt spid=\"41\"/></p:tgtEl></p:cBhvr></p:set></p:childTnLst></p:cTn></p:par></p:tnLst></p:timing>",
    );
    let animated = replaced(REPORT, &[(SLIDE_1, xml)]);
    let (output, receipt) = apply(&animated, vec![text_box(SLIDE_1, "Safe", None)]).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(receipt.created_shapes, [anchor(SLIDE_1, "42")]);
    // The timing tree is untouched.
    assert!(xml_of(&output, SLIDE_1).contains("<p:spTgt spid=\"41\"/>"));
}

#[test]
fn a_new_object_goes_before_the_tree_extensions_and_uses_the_slide_prefixes() {
    // Slide 2 respelled with DrawingML as `d:` and an extension list closing
    // its shape tree.
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let respelled = xml_of(&source, SLIDE_2)
        .replace("xmlns:a=", "xmlns:d=")
        .replace("<a:", "<d:")
        .replace("</a:", "</d:")
        .replace(
            "</p:spTree>",
            "<p:extLst><p:ext uri=\"{test}\"/></p:extLst></p:spTree>",
        );
    let deck = replaced(REPORT, &[(SLIDE_2, respelled)]);
    let (output, receipt) = apply(
        &deck,
        vec![shape(
            SLIDE_2,
            SlidesPresetGeometry::RoundRect,
            Some("#00B050"),
            Some("Go"),
        )],
    )
    .unwrap();
    assert!(receipt.verification.passed);
    let xml = xml_of(&output, SLIDE_2);
    let added = xml.find(r#"name="Rounded Rectangle 5""#).unwrap();
    let extensions = xml.find("<p:extLst>").unwrap();
    assert!(
        added < extensions
            && xml[extensions..]
                .starts_with("<p:extLst><p:ext uri=\"{test}\"/></p:extLst></p:spTree>")
    );
    assert!(
        !xml.contains("<a:") && xml[added..extensions].contains("<d:prstGeom prst=\"roundRect\">")
    );
    assert_eq!(
        output.shape(&anchor(SLIDE_2, "5")).unwrap().rect,
        Some(rect(400.0, 250.0, 180.0, 90.0))
    );
}

#[test]
fn invalid_insertions_refuse_the_whole_transaction() {
    let off_slide = SlidesOperation::InsertTextBox {
        part: SLIDE_1.into(),
        rect: rect(600.0, 10.0, 200.0, 40.0),
        text: "Too far".into(),
        font_size: None,
    };
    let refusals = [
        (text_box(SLIDE_1, "", None), "A text box needs text"),
        (off_slide, "A new object must lie on the slide: its box spans (600.0, 10.0) to (800.0, 50.0) pt, outside the 720.0 × 405.0 pt slide"),
        (
            SlidesOperation::InsertShape {
                part: SLIDE_1.into(),
                rect: rect(10.0, 10.0, 0.0, 40.0),
                geometry: SlidesPresetGeometry::Rect,
                fill: None,
                text: None,
            },
            "positive size",
        ),
        (
            shape(SLIDE_1, SlidesPresetGeometry::Rect, Some("blue"), None),
            "#RRGGBB",
        ),
        (
            shape(SLIDE_1, SlidesPresetGeometry::Rect, Some("#12345"), None),
            "#RRGGBB",
        ),
        (text_box(SLIDE_1, "Tiny", Some(0.5)), "Font size must be"),
        (text_box(SLIDE_1, "Bell\u{7}", None), "control characters"),
        (text_box(SLIDE_1, "Not \u{FFFE}", None), "U+FFFE or U+FFFF"),
    ];
    for (operation, quoted) in refusals {
        // A valid insertion first: the refusal still writes nothing.
        assert_refused(
            apply(REPORT, vec![text_box(SLIDE_1, "Valid", None), operation]),
            quoted,
        );
    }
    let error = apply(
        REPORT,
        vec![text_box("ppt/slides/slide9.xml", "Nowhere", None)],
    )
    .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor);
}

#[test]
fn authoring_on_a_created_deck_uses_its_theme() {
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Created".into(),
        bullets: vec!["One".into()],
        notes: Vec::new(),
    }])
    .unwrap();
    let part = created.descriptor().slides[0].part.clone();
    let (output, receipt) = apply(
        created.source_bytes(),
        vec![
            shape(&part, SlidesPresetGeometry::Rect, None, Some("Boxed")),
            text_box(&part, "Note", Some(12.0)),
        ],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    assert_eq!(receipt.created_shapes.len(), 2);
    let slide = slide(&output, &part);
    assert!(slide
        .shapes
        .iter()
        .rev()
        .take(2)
        .all(|shape| shape.rect.is_some()));
    assert!(slide.shapes[slide.shapes.len() - 2].fill.is_some());
}

#[test]
fn authoring_transactions_replay_to_identical_bytes_and_parse_from_minimal_json() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let transaction = SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: Some("Authoring test".into()),
        edits: vec![
            text_box(SLIDE_1, "Replayed", Some(18.5)),
            shape(
                SLIDE_2,
                SlidesPresetGeometry::RoundRect,
                Some("#C00000"),
                None,
            ),
        ],
    };
    let (first, receipt) = document.apply(&transaction).unwrap();
    let (second, _) = document.apply(&transaction).unwrap();
    assert_eq!(first.source_bytes(), second.source_bytes());
    let replayed =
        verify_slides_transaction(REPORT.to_vec(), &transaction, first.source_bytes()).unwrap();
    assert_eq!(replayed.output_revision, receipt.output_revision);
    let wire = serde_json::to_value(&transaction).unwrap();
    assert_eq!(wire["edits"][0]["op"], "insert_text_box");
    assert_eq!(wire["edits"][1]["op"], "insert_shape");
    assert_eq!(wire["edits"][1]["geometry"], "round_rect");
    let rect = serde_json::json!({"x": 10, "y": 10, "width": 100, "height": 50, "rotation": 0});
    let parsed: SlidesTransaction = serde_json::from_value(serde_json::json!({
        "base_revision": document.revision(),
        "edits": [
            {"op": "insert_text_box", "part": SLIDE_1, "rect": rect, "text": "t"},
            {"op": "insert_shape", "part": SLIDE_1, "rect": rect, "geometry": "ellipse"},
        ],
    }))
    .unwrap();
    assert!(matches!(
        &parsed.edits[..],
        [
            SlidesOperation::InsertTextBox {
                font_size: None,
                ..
            },
            SlidesOperation::InsertShape {
                fill: None,
                text: None,
                geometry: SlidesPresetGeometry::Ellipse,
                ..
            }
        ]
    ));
    // An unknown outline is refused at the wire.
    assert!(serde_json::from_value::<SlidesOperation>(serde_json::json!(
        {"op": "insert_shape", "part": SLIDE_1, "rect": rect, "geometry": "star5"}
    ))
    .is_err());
    // Receipts from before created_shapes existed still deserialize.
    let mut old = serde_json::to_value(&receipt).unwrap();
    old.as_object_mut().unwrap().remove("created_shapes");
    let old: SlidesEditReceipt = serde_json::from_value(old).unwrap();
    assert!(old.created_shapes.is_empty());
}
