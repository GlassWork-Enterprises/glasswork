//! `set_layout` placeholder remapping and `reset_placeholders` on the real
//! corpus and the creation template: which placeholders keep their box,
//! which follow the new layout, what the receipt lists, and replay.
use super::structure_tests::{apply, assert_refused, patched, REPORT, SLIDE_1};
use super::*;

const SLIDE_2: &str = "ppt/slides/slide2.xml";
const TITLE_AND_CONTENT: &str = "ppt/slideLayouts/slideLayout2.xml";
const SECTION_HEADER: &str = "ppt/slideLayouts/slideLayout3.xml";
const TITLE_ONLY: &str = "ppt/slideLayouts/slideLayout6.xml";

fn set_layout(part: &str, layout_part: &str) -> SlidesOperation {
    SlidesOperation::SetLayout {
        part: part.into(),
        layout_part: layout_part.into(),
    }
}

fn reset(part: &str) -> SlidesOperation {
    SlidesOperation::ResetPlaceholders { part: part.into() }
}

/// A one-slide created deck with a Section Header slide inserted after it,
/// so `SLIDE_2`'s title and body inherit that layout's boxes.
fn with_section_header() -> Vec<u8> {
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Created".into(),
        bullets: vec!["First point".into()],
        notes: Vec::new(),
    }])
    .unwrap();
    let (inserted, receipt) = apply(
        created.source_bytes(),
        vec![SlidesOperation::InsertSlide {
            layout_part: SECTION_HEADER.into(),
            after: Some(SLIDE_1.into()),
            title: Some("Section".into()),
            body: vec!["Section summary".into()],
            notes: None,
        }],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    inserted.source_bytes().to_vec()
}

fn shape<'a>(document: &'a SlidesDocument, part: &str, name: &str) -> &'a SlideShape {
    document
        .descriptor
        .slides
        .iter()
        .find(|slide| slide.part == part)
        .and_then(|slide| slide.shapes.iter().find(|shape| shape.name == name))
        .unwrap_or_else(|| panic!("{part} has no {name}"))
}

fn emu_box(x: i64, y: i64, cx: i64, cy: i64) -> SlideRect {
    SlideRect {
        x: x as f64 / 12700.0,
        y: y as f64 / 12700.0,
        width: cx as f64 / 12700.0,
        height: cy as f64 / 12700.0,
        rotation: 0.0,
    }
}

fn remap(part: &str, shape_id: &str, matched: bool, materialized: bool) -> SlidesPlaceholderRemap {
    SlidesPlaceholderRemap {
        anchor: SlidesAnchor {
            part: part.into(),
            shape_id: shape_id.into(),
        },
        matched,
        materialized_geometry: materialized,
    }
}

fn slide_xml(document: &SlidesDocument, part: &str) -> String {
    Package::open(document.source_bytes(), LIMITS)
        .unwrap()
        .xml(part)
        .unwrap()
        .to_owned()
}

/// Replaying the recorded transaction on its base reproduces the output.
fn assert_replays(base: &[u8], edits: Vec<SlidesOperation>, output: &SlidesDocument) {
    let document = SlidesDocument::open(base.to_vec()).unwrap();
    let transaction = SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: Some("Structure test".into()),
        edits,
    };
    verify_slides_transaction(base.to_vec(), &transaction, output.source_bytes()).unwrap();
}

#[test]
fn rebinding_report_slide_one_to_title_only_lists_its_body_as_unmatched() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let edits = vec![set_layout(SLIDE_1, TITLE_ONLY)];
    let (rebound, receipt) = apply(REPORT, edits.clone()).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    // Title matches Title Only's title; the idx 1 body has no slot there.
    // Both already carry their own boxes, so nothing is materialized.
    assert_eq!(
        receipt.layout_remap,
        [
            remap(SLIDE_1, "2", true, false),
            remap(SLIDE_1, "3", false, false)
        ]
    );
    assert!(
        receipt.verification.checks[0].contains(
            "ppt/slideLayouts/slideLayout6.xml has no slot for Content Placeholder 2: each keeps its position"
        ),
        "{:?}",
        receipt.verification.checks
    );
    for name in ["Title 1", "Content Placeholder 2", "Rounded Rectangle 3"] {
        let (before, after) = (
            shape(&source, SLIDE_1, name),
            shape(&rebound, SLIDE_1, name),
        );
        assert_eq!(after.rect, before.rect, "{name}");
        assert_eq!(after.geometry_source, Some(SlideGeometrySource::Explicit));
    }
    // Only the layout relationship changed.
    assert_eq!(slide_xml(&rebound, SLIDE_1), slide_xml(&source, SLIDE_1));
    assert_eq!(
        receipt.preservation.parts_patched,
        ["ppt/slides/_rels/slide1.xml.rels"]
    );
    assert_replays(REPORT, edits, &rebound);
}

#[test]
fn rebinding_keeps_an_inherited_box_the_new_layout_has_no_slot_for() {
    let base = with_section_header();
    let source = SlidesDocument::open(base.clone()).unwrap();
    let body = shape(&source, SLIDE_2, "Text Placeholder 2");
    let section_body = emu_box(722313, 2180035, 7772400, 1125140);
    assert_eq!(body.rect, Some(section_body));
    assert_eq!(body.geometry_source, Some(SlideGeometrySource::Layout));

    let edits = vec![set_layout(SLIDE_2, TITLE_ONLY)];
    let (rebound, receipt) = apply(&base, edits.clone()).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(
        receipt.layout_remap,
        [
            remap(SLIDE_2, "2", true, false),
            remap(SLIDE_2, "3", false, true)
        ]
    );
    // Without its own box the orphaned body would fall to the master body.
    let body = shape(&rebound, SLIDE_2, "Text Placeholder 2");
    assert_eq!(body.rect, Some(section_body));
    assert_ne!(body.rect, Some(emu_box(457200, 1200150, 8229600, 3394472)));
    assert_eq!(body.geometry_source, Some(SlideGeometrySource::Explicit));
    assert!(slide_xml(&rebound, SLIDE_2).contains(
        r#"<p:spPr><a:xfrm><a:off x="722313" y="2180035"/><a:ext cx="7772400" cy="1125140"/></a:xfrm></p:spPr>"#
    ));
    // The matched title follows Title Only, whose title inherits the master's.
    let title = shape(&rebound, SLIDE_2, "Title 1");
    assert_eq!(title.rect, Some(emu_box(457200, 205979, 8229600, 857250)));
    assert_eq!(title.geometry_source, Some(SlideGeometrySource::Master));
    // The text keeps its words; its inherited style now comes from the master.
    assert_eq!(body.text(), "Section summary");
    assert!(receipt.verification.checks.iter().any(
        |check| check.contains("the box Text Placeholder 2 inherited is now its own transform")
    ));
    assert_replays(&base, edits, &rebound);
}

#[test]
fn rebinding_copies_an_inherited_rotation_and_flip_into_the_kept_box() {
    let base = with_section_header();
    let base = patched(
        &base,
        &[(
            SECTION_HEADER,
            r#"<a:xfrm><a:off x="722313" y="2180035"/>"#,
            r#"<a:xfrm rot="600000" flipH="1"><a:off x="722313" y="2180035"/>"#,
        )],
    );
    let source = SlidesDocument::open(base.clone()).unwrap();
    assert_eq!(
        shape(&source, SLIDE_2, "Text Placeholder 2")
            .rect
            .unwrap()
            .rotation,
        10.0
    );
    let (rebound, receipt) = apply(&base, vec![set_layout(SLIDE_2, TITLE_ONLY)]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(slide_xml(&rebound, SLIDE_2)
        .contains(r#"<a:xfrm rot="600000" flipH="1"><a:off x="722313" y="2180035"/>"#));
    let body = shape(&rebound, SLIDE_2, "Text Placeholder 2");
    assert_eq!(
        body.rect,
        shape(&source, SLIDE_2, "Text Placeholder 2").rect
    );
}

#[test]
fn reset_placeholders_restores_the_inherited_box_a_geometry_edit_pinned() {
    let base = with_section_header();
    let source = SlidesDocument::open(base.clone()).unwrap();
    let title = shape(&source, SLIDE_2, "Title 1").clone();
    let pinned_at = SlideRect {
        x: 100.0,
        ..title.rect.unwrap()
    };
    let (pinned, _) = apply(
        &base,
        vec![SlidesOperation::SetGeometry {
            anchor: title.anchor.clone(),
            rect: pinned_at,
        }],
    )
    .unwrap();
    assert_eq!(
        shape(&pinned, SLIDE_2, "Title 1").geometry_source,
        Some(SlideGeometrySource::Explicit)
    );

    let edits = vec![reset(SLIDE_2)];
    let (reset_deck, receipt) = apply(pinned.source_bytes(), edits.clone()).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(
        receipt.verification.checks[0].contains(
            "Title 1 now follows ppt/slideLayouts/slideLayout3.xml; text and its formatting are untouched"
        ),
        "{:?}",
        receipt.verification.checks
    );
    // The reset slide is the inserted one again, shape for shape.
    assert_eq!(
        reset_deck.descriptor.slides[1].shapes,
        source.descriptor.slides[1].shapes
    );
    assert_replays(pinned.source_bytes(), edits, &reset_deck);
}

#[test]
fn reset_placeholders_on_the_created_slide_keeps_its_text_and_formatting() {
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Created".into(),
        bullets: vec!["First point".into(), "Second point".into()],
        notes: Vec::new(),
    }])
    .unwrap();
    let (reset_deck, receipt) = apply(created.source_bytes(), vec![reset(SLIDE_1)]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let before = &created.descriptor.slides[0];
    let after = &reset_deck.descriptor.slides[0];
    for (before, after) in before.shapes.iter().zip(&after.shapes) {
        assert_eq!(before.geometry_source, Some(SlideGeometrySource::Explicit));
        // Title and Content has no boxes of its own: both follow the master.
        assert_eq!(after.geometry_source, Some(SlideGeometrySource::Master));
        assert_eq!(after.paragraphs, before.paragraphs, "{}", before.name);
    }
    assert_eq!(
        after.shapes[1].rect,
        Some(emu_box(457200, 1200150, 8229600, 3394472))
    );
    let xml = slide_xml(&reset_deck, SLIDE_1);
    assert!(!xml.contains("xfrm"), "{xml}");
    // Only the transforms went: the text bodies are byte-identical.
    let bodies = |xml: &str| -> Vec<String> {
        xml.split("<p:txBody>")
            .skip(1)
            .map(|rest| rest.split("</p:txBody>").next().unwrap().to_owned())
            .collect()
    };
    assert_eq!(bodies(&xml), bodies(&slide_xml(&created, SLIDE_1)));
}

#[test]
fn reset_keeps_the_box_of_a_placeholder_its_layout_has_no_slot_for() {
    let base = with_section_header();
    let (rebound, _) = apply(&base, vec![set_layout(SLIDE_2, TITLE_ONLY)]).unwrap();
    // The kept body has its own box but no slot in Title Only, and the
    // title has no box of its own: the reset refuses and says why.
    assert_refused(
        apply(rebound.source_bytes(), vec![reset(SLIDE_2)]),
        "Nothing on ppt/slides/slide2.xml can follow its layout again: Text Placeholder 2 has no slot in ppt/slideLayouts/slideLayout6.xml and keeps its box",
    );
    // Back on a layout with a slot for it, the body can follow it again.
    let (back, receipt) = apply(
        rebound.source_bytes(),
        vec![set_layout(SLIDE_2, TITLE_AND_CONTENT), reset(SLIDE_2)],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let body = shape(&back, SLIDE_2, "Text Placeholder 2");
    assert_eq!(body.geometry_source, Some(SlideGeometrySource::Master));
    assert_eq!(body.rect, Some(emu_box(457200, 1200150, 8229600, 3394472)));
}

#[test]
fn reset_refuses_a_box_that_would_leave_the_slide() {
    // report.pptx keeps a 4:3 master in a 16:9 deck: slide 1's body would
    // inherit a master body ending at 482.4 pt on the 405 pt slide.
    assert_refused(
        apply(REPORT, vec![reset(SLIDE_1)]),
        "Cannot reset ppt/slides/slide1.xml: its obj:1 placeholder inherits a box from the slide master that spans (36.0, 126.0) to (684.0, 482.4) pt, outside the 720.0 × 405.0 pt slide",
    );
}

#[test]
fn reset_on_a_slide_whose_placeholders_already_inherit_changes_nothing() {
    // report.pptx slide 2's title already inherits the master title.
    let (_, receipt) = apply(REPORT, vec![reset(SLIDE_2)]).unwrap();
    assert!(!receipt.verification.passed);
    assert!(receipt.preservation.parts_patched.is_empty());
}

#[test]
fn reset_keeps_the_box_of_a_picture_placeholder() {
    // A picture in the created slide's idx 1 slot: resetting it would
    // stretch the picture to the master's body box, so it keeps its own.
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Created".into(),
        bullets: vec!["First point".into()],
        notes: Vec::new(),
    }])
    .unwrap();
    let picture = r#"<p:pic><p:nvPicPr><p:cNvPr id="9" name="Picture 8"/><p:cNvPicPr/><p:nvPr><p:ph type="pic" idx="1"/></p:nvPr></p:nvPicPr><p:blipFill/><p:spPr><a:xfrm><a:off x="1270000" y="1270000"/><a:ext cx="1270000" cy="635000"/></a:xfrm></p:spPr></p:pic></p:spTree>"#;
    let base = patched(created.source_bytes(), &[(SLIDE_1, "</p:spTree>", picture)]);
    let (reset_deck, receipt) = apply(&base, vec![reset(SLIDE_1)]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let picture = shape(&reset_deck, SLIDE_1, "Picture 8");
    assert_eq!(picture.geometry_source, Some(SlideGeometrySource::Explicit));
    assert_eq!(
        picture.rect,
        Some(emu_box(1270000, 1270000, 1270000, 635000))
    );
    // The body in the same slot is reset, and the check names the kept one.
    assert_eq!(
        shape(&reset_deck, SLIDE_1, "Content Placeholder 2").geometry_source,
        Some(SlideGeometrySource::Master)
    );
    assert!(
        receipt.verification.checks[0].contains(
            "Picture 8 is a picture, which would stretch to another shape's box and keeps its box"
        ),
        "{:?}",
        receipt.verification.checks
    );
    // With only the picture left holding a box, the reset refuses.
    assert_refused(
        apply(reset_deck.source_bytes(), vec![reset(SLIDE_1)]),
        "Nothing on ppt/slides/slide1.xml can follow its layout again: Picture 8 is a picture",
    );
}

#[test]
fn rebinding_refuses_a_layout_that_would_move_a_placeholder_off_the_slide() {
    // report.pptx keeps a 4:3 Section Header in a 16:9 deck: slide 2's
    // title would follow its title box down to 454.2 pt on the 405 pt slide.
    assert_refused(
        apply(REPORT, vec![set_layout(SLIDE_2, SECTION_HEADER)]),
        "Cannot bind ppt/slides/slide2.xml to ppt/slideLayouts/slideLayout3.xml: its title:0 placeholder inherits a box from the slide layout that spans (56.9, 347.0) to (668.9, 454.2) pt, outside the 720.0 × 405.0 pt slide",
    );
    // Title and Content, like its current Title Only, gives the title the
    // master's box, which lies on the slide.
    let (rebound, receipt) = apply(REPORT, vec![set_layout(SLIDE_2, TITLE_AND_CONTENT)]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(
        shape(&rebound, SLIDE_2, "Title 1").geometry_source,
        Some(SlideGeometrySource::Master)
    );
}

/// The layout inventory names every layout's placeholder slots, labelled
/// like slide placeholders, so a model picks `set_layout` and `insert_slide`
/// targets knowing what each holds. Expected slots read from report.pptx's
/// layout XML with a regex, independent of the core's parser.
#[test]
fn layout_inventory_lists_every_layout_with_its_placeholder_slots() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let layouts = &document.descriptor().layouts;
    assert_eq!(layouts.len(), 11);
    let slots = |part: &str| {
        let layout = layouts.iter().find(|layout| layout.part == part).unwrap();
        (layout.name.as_str(), layout.placeholders.clone())
    };
    let footer = ["dt:10", "ftr:11", "sldNum:12"];
    let with_footer = |slots: &[&str]| -> Vec<String> {
        slots
            .iter()
            .chain(&footer)
            .map(|slot| slot.to_string())
            .collect()
    };
    assert_eq!(
        slots("ppt/slideLayouts/slideLayout1.xml"),
        ("Title Slide", with_footer(&["ctrTitle:0", "subTitle:1"]))
    );
    assert_eq!(
        slots(TITLE_AND_CONTENT),
        ("Title and Content", with_footer(&["title:0", "obj:1"]))
    );
    assert_eq!(
        slots("ppt/slideLayouts/slideLayout5.xml"),
        (
            "Comparison",
            with_footer(&["title:0", "body:1", "obj:2", "body:3", "obj:4"])
        )
    );
    assert_eq!(slots(TITLE_ONLY), ("Title Only", with_footer(&["title:0"])));
    assert_eq!(
        slots("ppt/slideLayouts/slideLayout7.xml"),
        ("Blank", with_footer(&[]))
    );
    // A slide placeholder's label names a slot of the layout it follows.
    let slide = &document.descriptor().slides[1];
    let (_, layout_slots) = slots(slide.layout_part.as_deref().unwrap());
    let title = slide.shapes[0].placeholder.as_deref().unwrap();
    assert!(layout_slots.iter().any(|slot| slot == title), "{title}");
}
