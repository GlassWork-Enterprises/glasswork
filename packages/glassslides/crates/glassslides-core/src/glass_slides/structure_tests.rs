//! `delete_slide` and `move_slide` on the real corpus: slide order, the
//! parts a deletion removes and retains, refusals, sections and replay.
use super::*;
use crate::opc_package::{save_patched, PartPatches};

pub(super) const REPORT: &[u8] = include_bytes!("../../fixtures/slides/report.pptx");
pub(super) const REORDERED: &[u8] = include_bytes!("../../fixtures/slides/reordered.pptx");
pub(super) const SLIDE_1: &str = "ppt/slides/slide1.xml";
pub(super) const SLIDE_2: &str = "ppt/slides/slide2.xml";

pub(super) fn apply(
    source: &[u8],
    edits: Vec<SlidesOperation>,
) -> Result<(SlidesDocument, SlidesEditReceipt), SlidesError> {
    let document = SlidesDocument::open(source.to_vec()).unwrap();
    document.apply(&SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: Some("Structure test".into()),
        edits,
    })
}

pub(super) fn delete(part: &str) -> SlidesOperation {
    SlidesOperation::DeleteSlide { part: part.into() }
}

fn move_after(part: &str, after: Option<&str>) -> SlidesOperation {
    SlidesOperation::MoveSlide {
        part: part.into(),
        after: after.map(str::to_owned),
    }
}

pub(super) fn order(document: &SlidesDocument) -> Vec<&str> {
    document
        .descriptor
        .slides
        .iter()
        .map(|slide| slide.part.as_str())
        .collect()
}

pub(super) fn names(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

/// `source` with each `(part, find, replace)` applied once.
pub(super) fn patched(source: &[u8], rewrites: &[(&str, &str, &str)]) -> Vec<u8> {
    let package = Package::open(source, LIMITS).unwrap();
    let mut patches = PartPatches::new();
    for (part, find, replace) in rewrites {
        let xml = patches
            .get(*part)
            .and_then(|bytes: &Option<Vec<u8>>| bytes.clone())
            .map(|bytes| String::from_utf8(bytes).unwrap())
            .unwrap_or_else(|| package.xml(part).unwrap().to_owned());
        assert_eq!(
            xml.matches(find).count(),
            1,
            "{find} must occur once in {part}"
        );
        patches.insert(
            (*part).into(),
            Some(xml.replace(find, replace).into_bytes()),
        );
    }
    save_patched(source, &patches).unwrap()
}

/// REPORT with slide 256 in section "Intro" and slide 257 in "Detail", in
/// the extension PowerPoint writes.
pub(super) fn sectioned(first: &str, second: &str) -> Vec<u8> {
    let sections = format!(
        r#"<p:extLst><p:ext uri="{{521415D9-36F7-43E2-AB2F-B90AF26B5E84}}"><p14:sectionLst xmlns:p14="http://schemas.microsoft.com/office/powerpoint/2010/main"><p14:section name="Intro" id="{{8E3A1B52-1D0C-4A57-9F1E-2B3C4D5E6F70}}"><p14:sldIdLst>{first}</p14:sldIdLst></p14:section><p14:section name="Detail" id="{{8E3A1B52-1D0C-4A57-9F1E-2B3C4D5E6F71}}"><p14:sldIdLst>{second}</p14:sldIdLst></p14:section></p14:sectionLst></p:ext></p:extLst></p:presentation>"#
    );
    patched(
        REPORT,
        &[("ppt/presentation.xml", "</p:presentation>", &sections)],
    )
}

pub(super) fn section_ids(document: &SlidesDocument) -> Vec<Vec<String>> {
    let package = Package::open(document.source_bytes(), LIMITS).unwrap();
    let root = xml::parse(package.xml("ppt/presentation.xml").unwrap()).unwrap();
    root.descendants("section")
        .map(|section| {
            section
                .descendants("sldId")
                .map(|entry| entry.attr("id").unwrap().to_owned())
                .collect()
        })
        .collect()
}

pub(super) fn assert_refused(
    result: Result<(SlidesDocument, SlidesEditReceipt), SlidesError>,
    quoted: &str,
) {
    let error = result.unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::RefusedEdit, "{error:?}");
    assert!(
        error.message.contains(quoted),
        "refusal must quote {quoted}: {error:?}"
    );
}

#[test]
fn deleting_a_slide_removes_it_its_notes_and_their_wiring_only() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let (deleted, receipt) = apply(REPORT, vec![delete(SLIDE_2)]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(order(&deleted), [SLIDE_1]);
    // The surviving slide is untouched, anchors and all.
    assert_eq!(deleted.descriptor.slides[0], source.descriptor.slides[0]);
    let preservation = &receipt.preservation;
    assert_eq!(
        preservation.parts_removed,
        names(&[
            "ppt/notesSlides/_rels/notesSlide2.xml.rels",
            "ppt/notesSlides/notesSlide2.xml",
            "ppt/slides/_rels/slide2.xml.rels",
            SLIDE_2,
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
    assert!(preservation.parts_added.is_empty());
    assert!(preservation.untouched_parts_byte_identical);
    assert_eq!(receipt.removed_slides, [SLIDE_2]);
    assert_eq!(receipt.slide_order, Some(names(&[SLIDE_1])));
    // The layout and notes master it used stay referenced by the master and
    // the presentation, so nothing is left unreferenced.
    assert!(receipt.retained_unreferenced_parts.is_empty());
    assert_eq!(receipt.before.len(), 1);
    assert_eq!(receipt.before[0].part, SLIDE_2);
    assert!(receipt.after.is_empty());
    let package = Package::open(deleted.source_bytes(), LIMITS).unwrap();
    let presentation = package.xml("ppt/presentation.xml").unwrap();
    assert!(presentation.contains(r#"<p:sldIdLst><p:sldId id="256" r:id="rId7"/></p:sldIdLst>"#));
    let rels = package.xml("ppt/_rels/presentation.xml.rels").unwrap();
    assert!(!rels.contains("rId9") && !rels.contains("slide2.xml"));
    let types = package.xml("[Content_Types].xml").unwrap();
    assert!(!types.contains("/ppt/slides/slide2.xml") && !types.contains("notesSlide2.xml"));
    assert!(types.contains("/ppt/slides/slide1.xml") && types.contains("notesSlide1.xml"));
}

#[test]
fn deleted_slide_media_is_retained_byte_identical_and_reported_unreferenced() {
    let (deleted, receipt) = apply(REPORT, vec![delete(SLIDE_1)]).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(order(&deleted), [SLIDE_2]);
    assert_eq!(
        receipt.retained_unreferenced_parts,
        ["ppt/media/image1.png"]
    );
    let source = Package::open(REPORT, LIMITS).unwrap();
    let output = Package::open(deleted.source_bytes(), LIMITS).unwrap();
    assert_eq!(
        output.part("ppt/media/image1.png"),
        source.part("ppt/media/image1.png")
    );
    assert!(receipt
        .verification
        .checks
        .iter()
        .any(|check| check.contains("ppt/media/image1.png")));
}

#[test]
fn deleted_slide_parts_reached_only_through_its_own_parts_are_reported_too() {
    // Slide 1 uses a chart whose own relationship reaches an embedded
    // workbook; nothing links to the chart but slide 1.
    const CHART: &str = "ppt/charts/chart1.xml";
    const WORKBOOK: &str = "ppt/embeddings/Microsoft_Excel_Worksheet1.xlsx";
    let chart = r#"<Relationship Id="rId90" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="../charts/chart1.xml"/></Relationships>"#;
    let deck = patched(
        REPORT,
        &[(
            "ppt/slides/_rels/slide1.xml.rels",
            "</Relationships>",
            chart,
        )],
    );
    let added = PartPatches::from([
        (
            CHART.to_owned(),
            Some(br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"/>"#.to_vec()),
        ),
        (
            "ppt/charts/_rels/chart1.xml.rels".to_owned(),
            Some(br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/package" Target="../embeddings/Microsoft_Excel_Worksheet1.xlsx"/></Relationships>"#.to_vec()),
        ),
        (WORKBOOK.to_owned(), Some(b"workbook bytes".to_vec())),
    ]);
    let deck = save_patched(&deck, &added).unwrap();
    let (_, receipt) = apply(&deck, vec![delete(SLIDE_1)]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(
        receipt.retained_unreferenced_parts,
        [CHART, WORKBOOK, "ppt/media/image1.png"]
    );
    // While slide 2 still uses the chart, the chart and its workbook stay
    // live; only the picture slide 1 alone used is reported.
    let shared = chart.replace("rId90", "rId91");
    let deck = patched(
        &deck,
        &[(
            "ppt/slides/_rels/slide2.xml.rels",
            "</Relationships>",
            &shared,
        )],
    );
    let (_, receipt) = apply(&deck, vec![delete(SLIDE_1)]).unwrap();
    assert_eq!(
        receipt.retained_unreferenced_parts,
        ["ppt/media/image1.png"]
    );
}

#[test]
fn an_absolute_uri_without_external_mode_does_not_block_deletes_but_an_escape_does() {
    // A hyperlink to a web address that lacks TargetMode="External" names no
    // part in the package, so it cannot reach the slide being deleted.
    let web = r#"<Relationship Id="rId99" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/"/></Relationships>"#;
    let deck = patched(
        REPORT,
        &[("ppt/slides/_rels/slide1.xml.rels", "</Relationships>", web)],
    );
    for part in [SLIDE_1, SLIDE_2] {
        let (_, receipt) = apply(&deck, vec![delete(part)]).unwrap();
        assert!(receipt.verification.passed, "{part}: {receipt:?}");
    }
    // A relative target that climbs out of the package could name anything:
    // deletes refuse and name the relationship.
    let escape = web.replace("https://example.com/", "../../../outside.xml");
    let deck = patched(
        REPORT,
        &[(
            "ppt/slides/_rels/slide1.xml.rels",
            "</Relationships>",
            &escape,
        )],
    );
    assert_refused(
        apply(&deck, vec![delete(SLIDE_2)]),
        "ppt/slides/_rels/slide1.xml.rels relationship rId99",
    );
}

#[test]
fn delete_refuses_the_last_slide_atomically() {
    assert_refused(
        apply(REPORT, vec![delete(SLIDE_2), delete(SLIDE_1)]),
        "last slide",
    );
    let error = apply(REPORT, vec![delete("ppt/slides/slide9.xml")]).unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor);
}

#[test]
fn delete_refuses_a_slide_in_a_custom_show() {
    let deck = patched(
        REPORT,
        &[(
            "ppt/presentation.xml",
            "<p:defaultTextStyle>",
            r#"<p:custShowLst><p:custShow name="Board" id="0"><p:sldLst><p:sld r:id="rId9"/></p:sldLst></p:custShow></p:custShowLst><p:defaultTextStyle>"#,
        )],
    );
    assert_refused(apply(&deck, vec![delete(SLIDE_2)]), "custom show");
    // The other slide is not in the show.
    assert!(
        apply(&deck, vec![delete(SLIDE_1)])
            .unwrap()
            .1
            .verification
            .passed
    );
}

#[test]
fn delete_refuses_a_slide_another_part_links_to() {
    let jump = r#"<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slide2.xml"/></Relationships>"#;
    let deck = patched(
        REPORT,
        &[("ppt/slides/_rels/slide1.xml.rels", "</Relationships>", jump)],
    );
    assert_refused(
        apply(&deck, vec![delete(SLIDE_2)]),
        "ppt/slides/slide1.xml links to ppt/slides/slide2.xml",
    );
    // A notes slide shared with another slide is not this slide's to remove.
    let shared = r#"<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide2.xml"/></Relationships>"#;
    let deck = patched(
        REPORT,
        &[(
            "ppt/slides/_rels/slide1.xml.rels",
            "</Relationships>",
            shared,
        )],
    );
    assert_refused(
        apply(&deck, vec![delete(SLIDE_2)]),
        "links to ppt/notesSlides/notesSlide2.xml",
    );
}

#[test]
fn moving_a_slide_rewrites_only_the_slide_list_and_keeps_anchors() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    for operation in [
        move_after(SLIDE_2, None),
        move_after(SLIDE_1, Some(SLIDE_2)),
    ] {
        let (moved, receipt) = apply(REPORT, vec![operation]).unwrap();
        assert!(receipt.verification.passed, "{:?}", receipt.verification);
        assert_eq!(order(&moved), [SLIDE_2, SLIDE_1]);
        assert_eq!(receipt.slide_order, Some(names(&[SLIDE_2, SLIDE_1])));
        assert_eq!(receipt.preservation.parts_patched, ["ppt/presentation.xml"]);
        assert!(receipt.preservation.parts_removed.is_empty());
        assert!(receipt.preservation.untouched_parts_byte_identical);
        assert!(receipt.removed_slides.is_empty());
        for slide in &moved.descriptor.slides {
            let before = source
                .descriptor
                .slides
                .iter()
                .find(|s| s.part == slide.part);
            assert_eq!(Some(slide), before);
        }
        let package = Package::open(moved.source_bytes(), LIMITS).unwrap();
        assert!(package.xml("ppt/presentation.xml").unwrap().contains(
            r#"<p:sldIdLst><p:sldId id="257" r:id="rId9"/><p:sldId id="256" r:id="rId7"/></p:sldIdLst>"#
        ));
    }
}

#[test]
fn reordered_deck_moves_and_deletes_by_part_not_position() {
    // Presentation order is slide2, slide1 independent of part names.
    let (moved, receipt) = apply(REORDERED, vec![move_after(SLIDE_2, Some(SLIDE_1))]).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(order(&moved), [SLIDE_1, SLIDE_2]);
    let (deleted, receipt) =
        apply(REORDERED, vec![move_after(SLIDE_1, None), delete(SLIDE_2)]).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(order(&deleted), [SLIDE_1]);
    assert_eq!(receipt.removed_slides, [SLIDE_2]);
    // The moved slide survives, so it is reported in `after` too.
    assert_eq!(
        receipt
            .after
            .iter()
            .map(|slide| slide.part.as_str())
            .collect::<Vec<_>>(),
        [SLIDE_1]
    );
}

#[test]
fn a_slide_moved_then_deleted_in_one_transaction_is_reported_in_before_only() {
    let (deleted, receipt) =
        apply(REPORT, vec![move_after(SLIDE_2, None), delete(SLIDE_2)]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(order(&deleted), [SLIDE_1]);
    assert_eq!(receipt.removed_slides, [SLIDE_2]);
    assert_eq!(receipt.slide_order, Some(names(&[SLIDE_1])));
    let parts = |slides: &[Slide]| {
        slides
            .iter()
            .map(|slide| slide.part.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(parts(&receipt.before), [SLIDE_2]);
    assert!(receipt.after.is_empty(), "{:?}", parts(&receipt.after));
}

#[test]
fn move_to_its_own_position_is_a_noop_and_bad_targets_refuse() {
    let (_, receipt) = apply(REPORT, vec![move_after(SLIDE_1, None)]).unwrap();
    assert!(!receipt.verification.passed);
    assert!(receipt.verification.checks[0].contains("changed nothing"));
    let (_, receipt) = apply(REPORT, vec![move_after(SLIDE_2, Some(SLIDE_1))]).unwrap();
    assert!(!receipt.verification.passed);
    assert_refused(
        apply(REPORT, vec![move_after(SLIDE_1, Some(SLIDE_1))]),
        "after itself",
    );
    let error = apply(
        REPORT,
        vec![move_after(SLIDE_1, Some("ppt/slides/slide9.xml"))],
    )
    .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor);
    // A move then its inverse nets to the source: nothing to deliver.
    let (_, receipt) = apply(
        REPORT,
        vec![move_after(SLIDE_2, None), move_after(SLIDE_1, None)],
    )
    .unwrap();
    assert!(!receipt.verification.passed);
}

#[test]
fn sectioned_decks_open_and_keep_sections_in_slide_order() {
    let intro = r#"<p14:sldId id="256"/>"#;
    let detail = r#"<p14:sldId id="257"/>"#;
    let deck = sectioned(intro, detail);
    // The section list's p14:sldId entries are not slides.
    let document = SlidesDocument::open(deck.clone()).unwrap();
    assert_eq!(order(&document), [SLIDE_1, SLIDE_2]);

    let (moved, receipt) = apply(&deck, vec![move_after(SLIDE_2, None)]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(order(&moved), [SLIDE_2, SLIDE_1]);
    // Moved first, the slide joins the first slide's section.
    assert_eq!(section_ids(&moved), [vec!["257", "256"], vec![]]);

    let (moved, _) = apply(&deck, vec![move_after(SLIDE_1, Some(SLIDE_2))]).unwrap();
    assert_eq!(section_ids(&moved), [vec![], vec!["257", "256"]]);

    let (deleted, receipt) = apply(&deck, vec![delete(SLIDE_1)]).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(
        section_ids(&deleted),
        [Vec::<String>::new(), names(&["257"])]
    );

    // Sections that disagree with the slide order cannot place a move.
    let disordered = sectioned(detail, intro);
    assert_refused(
        apply(&disordered, vec![move_after(SLIDE_2, None)]),
        "sections do not list its slides in slide order",
    );
}

#[test]
fn structure_transactions_replay_to_identical_bytes() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let transaction = SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: Some("Structure test".into()),
        edits: vec![move_after(SLIDE_2, None), delete(SLIDE_1)],
    };
    let (first, receipt) = document.apply(&transaction).unwrap();
    let (second, _) = document.apply(&transaction).unwrap();
    assert_eq!(first.source_bytes(), second.source_bytes());
    let replayed =
        verify_slides_transaction(REPORT.to_vec(), &transaction, first.source_bytes()).unwrap();
    assert_eq!(replayed.output_revision, receipt.output_revision);
    // Receipts from before these fields existed still deserialize.
    let mut wire = serde_json::to_value(&receipt).unwrap();
    for field in [
        "removed_slides",
        "created_slides",
        "retained_unreferenced_parts",
        "slide_order",
        "layout_remap",
    ] {
        wire.as_object_mut().unwrap().remove(field);
    }
    let old: SlidesEditReceipt = serde_json::from_value(wire).unwrap();
    assert!(old.removed_slides.is_empty() && old.slide_order.is_none());
    assert!(old.created_slides.is_empty() && old.layout_remap.is_empty());
}
