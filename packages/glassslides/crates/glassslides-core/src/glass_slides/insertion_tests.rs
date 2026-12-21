//! `insert_slide` and `duplicate_slide` on the real corpus and the creation
//! template: placement, inherited boxes on the slide, the parts added,
//! shared media and copied notes, refusals, sections and replay.
use super::parts::{next_part_name, next_slide_id, relative_target};
use super::structure_tests::{
    apply, assert_refused, delete, names, order, patched, section_ids, sectioned, REORDERED,
    REPORT, SLIDE_1, SLIDE_2,
};
use super::*;

const SLIDE_3: &str = "ppt/slides/slide3.xml";
const SLIDE_4: &str = "ppt/slides/slide4.xml";
const NOTES_3: &str = "ppt/notesSlides/notesSlide3.xml";
const TITLE_AND_CONTENT: &str = "ppt/slideLayouts/slideLayout2.xml";
const TITLE_ONLY: &str = "ppt/slideLayouts/slideLayout6.xml";
const BLANK: &str = "ppt/slideLayouts/slideLayout7.xml";

fn insert(
    layout_part: &str,
    after: Option<&str>,
    title: Option<&str>,
    body: &[&str],
    notes: Option<&str>,
) -> SlidesOperation {
    SlidesOperation::InsertSlide {
        layout_part: layout_part.into(),
        after: after.map(str::to_owned),
        title: title.map(str::to_owned),
        body: body.iter().map(|line| (*line).to_owned()).collect(),
        notes: notes.map(str::to_owned),
    }
}

fn duplicate(part: &str, after: Option<&str>) -> SlidesOperation {
    SlidesOperation::DuplicateSlide {
        part: part.into(),
        after: after.map(str::to_owned),
    }
}

fn slide<'a>(document: &'a SlidesDocument, part: &str) -> &'a Slide {
    document
        .descriptor
        .slides
        .iter()
        .find(|slide| slide.part == part)
        .unwrap_or_else(|| panic!("{part} is not listed"))
}

fn xml_of(document: &SlidesDocument, part: &str) -> String {
    Package::open(document.source_bytes(), LIMITS)
        .unwrap()
        .xml(part)
        .unwrap()
        .to_owned()
}

/// Every object on `slide` has a box, unrotated, inside the slide. Written
/// here from the descriptor's numbers, not with the core's own check.
fn assert_on_the_slide(document: &SlidesDocument, slide: &Slide) {
    let (width, height) = (document.descriptor.width, document.descriptor.height);
    for shape in &slide.shapes {
        let rect = shape
            .rect
            .unwrap_or_else(|| panic!("{} has no box", shape.name));
        assert_eq!(rect.rotation, 0.0, "{}", shape.name);
        let inside = rect.x >= 0.0
            && rect.y >= 0.0
            && rect.x + rect.width <= width + 1e-6
            && rect.y + rect.height <= height + 1e-6;
        assert!(
            inside,
            "{} of {} at {rect:?} leaves the {width} × {height} slide",
            shape.name, slide.part
        );
    }
}

#[test]
fn inserting_a_title_only_slide_after_slide_one_inherits_the_master_title_box() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let (inserted, receipt) = apply(
        REPORT,
        vec![insert(
            TITLE_ONLY,
            Some(SLIDE_1),
            Some("Appendix"),
            &[],
            Some("Appendix notes"),
        )],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(order(&inserted), [SLIDE_1, SLIDE_3, SLIDE_2]);
    let new = slide(&inserted, SLIDE_3);
    assert_eq!(new.layout_part.as_deref(), Some(TITLE_ONLY));
    assert_eq!(new.title, "Appendix");
    assert_eq!(new.shapes.len(), 1);
    let title = &new.shapes[0];
    assert_eq!(title.placeholder.as_deref(), Some("title:0"));
    assert_eq!(title.anchor.shape_id, "2");
    assert!(title.editable_text);
    // report.pptx's Title Only layout gives its title no box, so the master
    // title's applies: off 457200/274638, ext 8229600×1143000 EMU.
    assert_eq!(title.geometry_source, Some(SlideGeometrySource::Master));
    assert_eq!(
        title.rect,
        Some(SlideRect {
            x: 457_200.0 / 12_700.0,
            y: 274_638.0 / 12_700.0,
            width: 8_229_600.0 / 12_700.0,
            height: 1_143_000.0 / 12_700.0,
            rotation: 0.0,
        })
    );
    assert_on_the_slide(&inserted, new);
    assert_eq!(new.notes_part.as_deref(), Some(NOTES_3));
    assert_eq!(new.notes, "Appendix notes");
    // The slides that were there are untouched, anchors and all.
    for part in [SLIDE_1, SLIDE_2] {
        assert_eq!(slide(&inserted, part), slide(&source, part));
    }
    let preservation = &receipt.preservation;
    assert_eq!(
        preservation.parts_added,
        names(&[
            "ppt/notesSlides/_rels/notesSlide3.xml.rels",
            NOTES_3,
            "ppt/slides/_rels/slide3.xml.rels",
            SLIDE_3,
        ])
    );
    assert_eq!(
        preservation.parts_patched,
        names(&[
            "[Content_Types].xml",
            "ppt/_rels/presentation.xml.rels",
            "ppt/presentation.xml",
        ])
    );
    assert!(preservation.parts_removed.is_empty());
    assert!(preservation.untouched_parts_byte_identical);
    assert_eq!(receipt.created_slides, [SLIDE_3]);
    assert!(receipt.removed_slides.is_empty());
    assert_eq!(
        receipt.slide_order,
        Some(names(&[SLIDE_1, SLIDE_3, SLIDE_2]))
    );
    assert!(receipt.before.is_empty());
    assert_eq!(receipt.after.len(), 1);
    assert_eq!(receipt.after[0].part, SLIDE_3);
    let presentation = xml_of(&inserted, "ppt/presentation.xml");
    assert!(presentation.contains(
        r#"<p:sldIdLst><p:sldId id="256" r:id="rId7"/><p:sldId id="258" r:id="rId10"/><p:sldId id="257" r:id="rId9"/></p:sldIdLst>"#
    ));
    assert!(xml_of(&inserted, "ppt/_rels/presentation.xml.rels").contains(
        r#"<Relationship Id="rId10" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide3.xml"/></Relationships>"#
    ));
    let types = xml_of(&inserted, "[Content_Types].xml");
    for part in [SLIDE_3, NOTES_3] {
        assert!(types.contains(&format!(r#"PartName="/{part}""#)), "{part}");
    }
    let rels = xml_of(&inserted, "ppt/slides/_rels/slide3.xml.rels");
    assert!(rels.contains(r#"Target="../slideLayouts/slideLayout6.xml""#));
    assert!(rels.contains(r#"Target="../notesSlides/notesSlide3.xml""#));
    let notes_rels = xml_of(&inserted, "ppt/notesSlides/_rels/notesSlide3.xml.rels");
    assert!(notes_rels.contains(r#"Target="../notesMasters/notesMaster1.xml""#));
    assert!(notes_rels.contains(r#"Target="../slides/slide3.xml""#));
    // The new notes body is an ordinary notes body: set_notes edits it.
    let (renoted, receipt) = apply(
        inserted.source_bytes(),
        vec![SlidesOperation::SetNotes {
            part: SLIDE_3.into(),
            text: "Rewritten".into(),
        }],
    )
    .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(slide(&renoted, SLIDE_3).notes, "Rewritten");
}

#[test]
fn inserting_from_every_created_deck_layout_keeps_every_placeholder_on_the_slide() {
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Created".into(),
        bullets: vec!["First".into()],
        notes: vec![],
    }])
    .unwrap();
    let layouts = &created.descriptor.layouts;
    assert_eq!(layouts.len(), 11);
    for layout in layouts {
        let (inserted, receipt) = apply(
            created.source_bytes(),
            vec![insert(&layout.part, Some(SLIDE_1), None, &[], None)],
        )
        .unwrap_or_else(|error| panic!("{} ({}): {error:?}", layout.name, layout.part));
        assert!(receipt.verification.passed, "{}", layout.name);
        let new = slide(&inserted, "ppt/slides/slide2.xml");
        assert_eq!(new.layout_part.as_deref(), Some(layout.part.as_str()));
        assert_on_the_slide(&inserted, new);
        // Date, footer and slide number placeholders are not instantiated.
        assert!(new.shapes.iter().all(|shape| {
            let kind = shape.placeholder.as_deref().unwrap().split(':').next();
            !matches!(kind, Some("dt" | "ftr" | "sldNum"))
        }));
        assert!(new.notes_part.is_none());
    }
    let placeholders = |layout: &str| {
        let (inserted, _) = apply(
            created.source_bytes(),
            vec![insert(layout, None, None, &[], None)],
        )
        .unwrap();
        inserted.descriptor.slides[0]
            .shapes
            .iter()
            .map(|shape| shape.placeholder.clone().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(placeholders(TITLE_AND_CONTENT), ["title:0", "obj:1"]);
    assert_eq!(
        placeholders("ppt/slideLayouts/slideLayout9.xml"),
        ["title:0", "pic:1", "body:2"]
    );
    assert!(placeholders(BLANK).is_empty());

    // Title, bullets and notes land in the title and content placeholders.
    let (inserted, receipt) = apply(
        created.source_bytes(),
        vec![insert(
            TITLE_AND_CONTENT,
            Some(SLIDE_1),
            Some("Revenue & margin"),
            &["Up 12%", "", "Cash <strong>"],
            Some(""),
        )],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let new = slide(&inserted, "ppt/slides/slide2.xml");
    assert_eq!(new.shapes[0].text(), "Revenue & margin");
    assert_eq!(new.shapes[1].text(), "Up 12%\n\nCash <strong>");
    assert_eq!(new.shapes[1].paragraphs.len(), 3);
    // Empty notes still add a notes part, so the notes can be edited later.
    assert_eq!(
        new.notes_part.as_deref(),
        Some("ppt/notesSlides/notesSlide2.xml")
    );
    assert_eq!(new.notes, "");
    assert_on_the_slide(&inserted, new);
}

#[test]
fn inserting_a_layout_whose_inherited_box_leaves_the_slide_refuses_atomically() {
    // report.pptx keeps python-pptx's 4:3 master in a 16:9 deck on purpose:
    // the master body ends near 482 pt on the 405 pt slide, and Title and
    // Content's content placeholder inherits it.
    for edits in [
        vec![insert(TITLE_AND_CONTENT, Some(SLIDE_1), None, &[], None)],
        vec![
            SlidesOperation::MoveSlide {
                part: SLIDE_2.into(),
                after: None,
            },
            insert(TITLE_AND_CONTENT, None, Some("Title"), &["Body"], Some("")),
        ],
    ] {
        assert_refused(
            apply(REPORT, edits),
            "its obj:1 placeholder inherits a box from the slide master that spans (36.0, 126.0) to (684.0, 482.4) pt, outside the 720.0 × 405.0 pt slide",
        );
    }
}

#[test]
fn insert_refuses_text_its_layout_cannot_hold_and_a_blank_layout_adds_an_empty_slide() {
    assert_refused(
        apply(REPORT, vec![insert(BLANK, None, Some("Title"), &[], None)]),
        "has no title placeholder",
    );
    assert_refused(
        apply(
            REPORT,
            vec![insert(TITLE_ONLY, None, None, &["Body"], None)],
        ),
        "has no body, content or subtitle placeholder",
    );
    assert_refused(
        apply(
            REPORT,
            vec![insert(
                "ppt/slideMasters/slideMaster1.xml",
                None,
                None,
                &[],
                None,
            )],
        ),
        "existing slideLayouts part",
    );
    let error = apply(
        REPORT,
        vec![insert(
            TITLE_ONLY,
            Some("ppt/slides/slide9.xml"),
            None,
            &[],
            None,
        )],
    )
    .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor);
    assert_refused(
        apply(
            REPORT,
            vec![insert(TITLE_ONLY, None, Some("a\u{7}b"), &[], None)],
        ),
        "control characters",
    );
    let (inserted, receipt) = apply(REPORT, vec![insert(BLANK, None, None, &[], None)]).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(order(&inserted), [SLIDE_3, SLIDE_1, SLIDE_2]);
    let new = slide(&inserted, SLIDE_3);
    assert!(new.shapes.is_empty());
    assert_eq!(new.title, "Slide 258");
}

#[test]
fn duplicating_a_slide_shares_its_media_and_copies_its_notes() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let (copied, receipt) = apply(REPORT, vec![duplicate(SLIDE_1, Some(SLIDE_1))]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(order(&copied), [SLIDE_1, SLIDE_3, SLIDE_2]);
    let original = slide(&source, SLIDE_1);
    let copy = slide(&copied, SLIDE_3);
    assert_eq!(copy.id, "258");
    assert_eq!(copy.title, original.title);
    assert_eq!(copy.notes, original.notes);
    assert_eq!(copy.notes_part.as_deref(), Some(NOTES_3));
    assert_eq!(copy.shapes.len(), original.shapes.len());
    for (copied_shape, shape) in copy.shapes.iter().zip(&original.shapes) {
        assert_eq!(copied_shape.anchor.part, SLIDE_3);
        assert_eq!(copied_shape.anchor.shape_id, shape.anchor.shape_id);
        assert_eq!(copied_shape.rect, shape.rect);
        assert_eq!(copied_shape.text(), shape.text());
        assert_eq!(copied_shape.media_part, shape.media_part);
    }
    // The picture is shared, not copied.
    let picture = copy
        .shapes
        .iter()
        .find(|shape| shape.kind == "image")
        .unwrap();
    assert_eq!(picture.media_part.as_deref(), Some("ppt/media/image1.png"));
    assert!(picture.image_data_url.is_some());
    assert_eq!(slide(&copied, SLIDE_1), original);
    assert_eq!(
        receipt.preservation.parts_added,
        names(&[
            "ppt/notesSlides/_rels/notesSlide3.xml.rels",
            NOTES_3,
            "ppt/slides/_rels/slide3.xml.rels",
            SLIDE_3,
        ])
    );
    assert_eq!(
        receipt.preservation.parts_patched,
        names(&[
            "[Content_Types].xml",
            "ppt/_rels/presentation.xml.rels",
            "ppt/presentation.xml",
        ])
    );
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert_eq!(receipt.created_slides, [SLIDE_3]);
    // The slide and notes XML are copied byte for byte; only the rels that
    // name the owned notes and slide point at the copies.
    assert_eq!(xml_of(&copied, SLIDE_3), xml_of(&source, SLIDE_1));
    assert_eq!(
        xml_of(&copied, NOTES_3),
        xml_of(&source, "ppt/notesSlides/notesSlide1.xml")
    );
    let rels = xml_of(&copied, "ppt/slides/_rels/slide3.xml.rels");
    assert!(rels.contains(r#"Target="../slideLayouts/slideLayout2.xml""#));
    assert!(rels.contains(r#"Target="../media/image1.png""#));
    assert!(rels.contains(r#"Target="../notesSlides/notesSlide3.xml""#));
    assert!(!rels.contains("notesSlide1.xml"));
    let notes_rels = xml_of(&copied, "ppt/notesSlides/_rels/notesSlide3.xml.rels");
    assert!(notes_rels.contains(r#"Target="../slides/slide3.xml""#));
    assert!(!notes_rels.contains("slide1.xml"));
    // The copy keeps the picture in use: deleting the original reports
    // nothing unreferenced.
    let (deleted, receipt) = apply(copied.source_bytes(), vec![delete(SLIDE_1)]).unwrap();
    assert!(receipt.verification.passed);
    assert!(receipt.retained_unreferenced_parts.is_empty());
    assert!(slide(&deleted, SLIDE_3).shapes[3].image_data_url.is_some());
}

#[test]
fn duplicating_a_slide_with_an_external_link_and_no_notes_part() {
    let without_notes = patched(
        REPORT,
        &[(
            "ppt/slides/_rels/slide2.xml.rels",
            r#"<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide2.xml"/>"#,
            "",
        )],
    );
    let (copied, receipt) = apply(&without_notes, vec![duplicate(SLIDE_2, None)]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(order(&copied), [SLIDE_3, SLIDE_1, SLIDE_2]);
    let copy = slide(&copied, SLIDE_3);
    assert!(copy.notes_part.is_none());
    assert_eq!(copy.title, "Table and link");
    assert!(xml_of(&copied, "ppt/slides/_rels/slide3.xml.rels")
        .contains(r#"Target="https://example.com/report" TargetMode="External""#));
    assert_eq!(
        receipt.preservation.parts_added,
        names(&["ppt/slides/_rels/slide3.xml.rels", SLIDE_3])
    );
}

#[test]
fn a_duplicated_slide_that_jumps_to_itself_jumps_to_the_copy() {
    // Slide 1 links to itself and to slide 2.
    let jumps = patched(
        REPORT,
        &[(
            "ppt/slides/_rels/slide1.xml.rels",
            "</Relationships>",
            r#"<Relationship Id="rId90" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slide1.xml"/><Relationship Id="rId91" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slide2.xml"/></Relationships>"#,
        )],
    );
    let (copied, receipt) = apply(&jumps, vec![duplicate(SLIDE_1, None)]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let target = |part: &str, id: &str| {
        let rels = xml::parse(&xml_of(&copied, part)).unwrap();
        rels.children
            .iter()
            .find(|node| node.attr("Id") == Some(id))
            .and_then(|node| node.attr("Target"))
            .unwrap()
            .to_owned()
    };
    assert_eq!(
        target("ppt/slides/_rels/slide3.xml.rels", "rId90"),
        "slide3.xml"
    );
    assert_eq!(
        target("ppt/slides/_rels/slide3.xml.rels", "rId91"),
        "slide2.xml"
    );
    // The source keeps its own jump.
    assert_eq!(
        target("ppt/slides/_rels/slide1.xml.rels", "rId90"),
        "slide1.xml"
    );
}

#[test]
fn duplicate_refuses_a_slide_with_a_part_that_belongs_to_one_slide() {
    for (kind, target) in [
        ("chart", "../charts/chart1.xml"),
        ("comments", "../comments/comment1.xml"),
        ("tags", "../tags/tag1.xml"),
    ] {
        let relationship = format!(
            r#"<Relationship Id="rId90" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/></Relationships>"#
        );
        let deck = patched(
            REPORT,
            &[(
                "ppt/slides/_rels/slide1.xml.rels",
                "</Relationships>",
                &relationship,
            )],
        );
        // Refused alone and as the second edit of a transaction: nothing is
        // written either way.
        for edits in [
            vec![duplicate(SLIDE_1, None)],
            vec![delete(SLIDE_2), duplicate(SLIDE_1, None)],
        ] {
            assert_refused(
                apply(&deck, edits),
                &format!("ppt/slides/slide1.xml has a {kind} relationship (rId90)"),
            );
        }
    }
}

#[test]
fn added_slides_join_the_section_of_the_slide_they_follow() {
    let intro = r#"<p14:sldId id="256"/>"#;
    let detail = r#"<p14:sldId id="257"/>"#;
    let deck = sectioned(intro, detail);
    let (inserted, receipt) = apply(
        &deck,
        vec![insert(
            TITLE_ONLY,
            Some(SLIDE_1),
            Some("Intro two"),
            &[],
            None,
        )],
    )
    .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(
        section_ids(&inserted),
        [names(&["256", "258"]), names(&["257"])]
    );
    let (copied, _) = apply(&deck, vec![duplicate(SLIDE_2, Some(SLIDE_2))]).unwrap();
    assert_eq!(
        section_ids(&copied),
        [names(&["256"]), names(&["257", "258"])]
    );
    // Placed first, a slide joins the first section.
    let (copied, _) = apply(&deck, vec![duplicate(SLIDE_2, None)]).unwrap();
    assert_eq!(
        section_ids(&copied),
        [names(&["258", "256"]), names(&["257"])]
    );
    assert_refused(
        apply(&sectioned(detail, intro), vec![duplicate(SLIDE_1, None)]),
        "sections do not list its slides in slide order",
    );
}

#[test]
fn a_slide_added_then_deleted_in_one_transaction_nets_to_nothing() {
    let (_, receipt) = apply(
        REPORT,
        vec![
            insert(TITLE_ONLY, Some(SLIDE_1), Some("Draft"), &[], Some("n")),
            delete(SLIDE_3),
        ],
    )
    .unwrap();
    assert!(!receipt.verification.passed);
    assert!(receipt.verification.checks[0].contains("changed nothing"));
    assert!(receipt.created_slides.is_empty() && receipt.removed_slides.is_empty());
    assert!(receipt.preservation.parts_added.is_empty());
}

#[test]
fn new_part_names_are_never_reused_within_a_transaction() {
    // Deleting slide 2 frees slide2.xml and notesSlide2.xml, but the copy
    // takes the next number past them, so no name means two slides in one
    // receipt.
    let (copied, receipt) = apply(
        REPORT,
        vec![
            delete(SLIDE_2),
            duplicate(SLIDE_1, None),
            duplicate(SLIDE_1, Some(SLIDE_1)),
        ],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(order(&copied), [SLIDE_3, SLIDE_1, SLIDE_4]);
    assert_eq!(receipt.removed_slides, [SLIDE_2]);
    assert_eq!(receipt.created_slides, [SLIDE_3, SLIDE_4]);
    assert_eq!(slide(&copied, SLIDE_3).notes_part.as_deref(), Some(NOTES_3));
    assert_eq!(
        slide(&copied, SLIDE_4).notes_part.as_deref(),
        Some("ppt/notesSlides/notesSlide4.xml")
    );
    // Slide ids need only be unique in the output's slide list, so the
    // deleted slide's 257 is free again; part names, which anchors use, are
    // not reused.
    assert_eq!(
        (
            slide(&copied, SLIDE_3).id.as_str(),
            slide(&copied, SLIDE_4).id.as_str()
        ),
        ("257", "258")
    );
}

#[test]
fn reordered_deck_insertions_keep_existing_anchors_stable() {
    let source = SlidesDocument::open(REORDERED.to_vec()).unwrap();
    // Presentation order is slide2, slide1: after the first listed slide.
    let first = source.descriptor.slides[0].part.clone();
    let (inserted, receipt) = apply(
        REORDERED,
        vec![
            insert(TITLE_ONLY, Some(&first), Some("Between"), &[], None),
            duplicate(&first, None),
        ],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(order(&inserted), [SLIDE_4, SLIDE_2, SLIDE_3, SLIDE_1]);
    for existing in &source.descriptor.slides {
        assert_eq!(slide(&inserted, &existing.part), existing);
    }
}

#[test]
fn insertion_transactions_replay_to_identical_bytes() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let transaction = SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: Some("Insertion test".into()),
        edits: vec![
            insert(
                TITLE_ONLY,
                Some(SLIDE_2),
                Some("Close"),
                &[],
                Some("Thanks"),
            ),
            duplicate(SLIDE_1, Some(SLIDE_1)),
        ],
    };
    let (first, receipt) = document.apply(&transaction).unwrap();
    let (second, _) = document.apply(&transaction).unwrap();
    assert_eq!(first.source_bytes(), second.source_bytes());
    let replayed =
        verify_slides_transaction(REPORT.to_vec(), &transaction, first.source_bytes()).unwrap();
    assert_eq!(replayed.output_revision, receipt.output_revision);
    // The wire form round-trips, and receipts from before created_slides
    // existed still deserialize.
    let wire = serde_json::to_value(&transaction).unwrap();
    assert_eq!(wire["edits"][0]["op"], "insert_slide");
    assert_eq!(wire["edits"][1]["op"], "duplicate_slide");
    let parsed: SlidesTransaction = serde_json::from_value(serde_json::json!({
        "base_revision": document.revision(),
        "edits": [{"op": "insert_slide", "layout_part": TITLE_ONLY}, {"op": "duplicate_slide", "part": SLIDE_1}],
    }))
    .unwrap();
    assert!(matches!(
        &parsed.edits[0],
        SlidesOperation::InsertSlide { after: None, title: None, notes: None, body, .. } if body.is_empty()
    ));
    let mut old = serde_json::to_value(&receipt).unwrap();
    old.as_object_mut().unwrap().remove("created_slides");
    let old: SlidesEditReceipt = serde_json::from_value(old).unwrap();
    assert!(old.created_slides.is_empty());
}

#[test]
fn new_names_ids_and_targets_follow_the_package() {
    let taken = [
        "ppt/slides/slide1.xml",
        "ppt/slides/_rels/slide7.xml.rels",
        "PPT/SLIDES/SLIDE4.XML",
        "ppt/slides/slideLayout9.xml",
        "ppt/other/slide12.xml",
    ];
    assert_eq!(
        next_part_name(taken, "ppt/slides", "slide"),
        "ppt/slides/slide8.xml"
    );
    assert_eq!(
        next_part_name([], "ppt/notesSlides", "notesSlide"),
        "ppt/notesSlides/notesSlide1.xml"
    );
    for (from, to) in [
        ("ppt/presentation.xml", "ppt/slides/slide3.xml"),
        ("ppt/slides/slide3.xml", "ppt/slideLayouts/slideLayout2.xml"),
        ("ppt/slides/slide3.xml", "ppt/slides/slide1.xml"),
        ("ppt/notesSlides/notesSlide3.xml", "ppt/slides/slide3.xml"),
        ("ppt/a/b/c.xml", "d.xml"),
    ] {
        let target = relative_target(from, to);
        assert_eq!(xml::resolve_part(from, &target).unwrap(), to, "{target}");
    }
    let entries = |ids: &[&str]| -> Vec<xml::Element> {
        ids.iter()
            .map(|id| xml::parse(&format!(r#"<sldId id="{id}"/>"#)).unwrap())
            .collect()
    };
    let next = |ids: &[&str]| next_slide_id(&entries(ids).iter().collect::<Vec<_>>());
    assert_eq!(next(&[]).unwrap(), 256);
    assert_eq!(next(&["3", "not a number"]).unwrap(), 256);
    assert_eq!(next(&["256", "300"]).unwrap(), 301);
    assert_eq!(next(&["2147483646"]).unwrap(), 2_147_483_647);
    assert_eq!(
        next(&["2147483647"]).unwrap_err().kind,
        SlidesErrorKind::RefusedEdit
    );
}
