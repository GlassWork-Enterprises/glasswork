//! The breadth corpus in `fixtures/slides/`: the decks
//! `examples/generate_breadth` writes regenerate byte for byte, and each
//! opens, reads as its object class, and keeps the parts that hold that
//! class byte-identical through an edit. LibreOffice's save of
//! `reordered.pptx` shows which anchors survive a third-party save.
#[path = "../../examples/generate_breadth/decks.rs"]
mod decks;

use super::structure_tests::{apply, assert_refused, order, section_ids};
use super::*;
use std::path::PathBuf;

/// Decks in the corpus the generator does not write: python-pptx's two
/// (`generate.py`) and LibreOffice's save of one of them.
const CAPTURED: [&str; 3] = [
    "reordered.libreoffice.pptx",
    "reordered.pptx",
    "report.pptx",
];
const DECK_EXTENSIONS: [&str; 3] = ["pptx", "pptm", "potx"];
const SLIDE_1: &str = "ppt/slides/slide1.xml";

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/slides")
}

fn bytes(name: &str) -> Vec<u8> {
    let path = fixture_dir().join(name);
    std::fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn open(name: &str) -> SlidesDocument {
    SlidesDocument::open(bytes(name)).unwrap_or_else(|error| panic!("open {name}: {error:?}"))
}

fn anchor(part: &str, id: &str) -> SlidesAnchor {
    SlidesAnchor {
        part: part.into(),
        shape_id: id.into(),
    }
}

fn shape<'a>(document: &'a SlidesDocument, id: &str) -> &'a SlideShape {
    document.shape(&anchor(SLIDE_1, id)).unwrap()
}

fn titles(document: &SlidesDocument) -> Vec<&str> {
    document
        .descriptor()
        .slides
        .iter()
        .map(|slide| slide.title.as_str())
        .collect()
}

/// `edits` on `name`, which must verify and patch only `patched`, keeping
/// every other part byte-identical and the package's part list unchanged.
fn edit_preserving(
    name: &str,
    edits: Vec<SlidesOperation>,
    patched: &[&str],
) -> (SlidesDocument, SlidesEditReceipt) {
    let (edited, receipt) =
        apply(&bytes(name), edits).unwrap_or_else(|error| panic!("edit {name}: {error:?}"));
    assert!(
        receipt.verification.passed,
        "{name}: {:?}",
        receipt.verification
    );
    let preservation = &receipt.preservation;
    assert!(
        preservation.untouched_parts_byte_identical,
        "{name}: {:?}",
        preservation.mismatched_parts
    );
    assert!(preservation.parts_added.is_empty() && preservation.parts_removed.is_empty());
    assert_eq!(preservation.parts_patched, patched, "{name}");
    (edited, receipt)
}

fn set_text(part: &str, id: &str, text: &str) -> SlidesOperation {
    SlidesOperation::SetText {
        anchor: anchor(part, id),
        text: text.into(),
    }
}

/// The title of slide 1 rewritten: only that slide's part changes.
fn retitle(name: &str) -> SlidesDocument {
    edit_preserving(name, vec![set_text(SLIDE_1, "2", "Edited")], &[SLIDE_1]).0
}

fn part_bytes(document: &SlidesDocument, part: &str) -> Vec<u8> {
    Package::open(document.source_bytes(), LIMITS)
        .unwrap()
        .part(part)
        .unwrap_or_else(|| panic!("no part {part}"))
        .to_vec()
}

fn opaque(document: &SlidesDocument, id: &str) -> Option<SlidesOpaqueKind> {
    let shape = shape(document, id);
    assert_eq!(
        shape.kind == "retained_opaque",
        shape.opaque_kind.is_some(),
        "{shape:?}"
    );
    shape.opaque_kind
}

#[test]
fn the_breadth_corpus_regenerates_byte_for_byte_and_lists_every_deck() {
    let generated = decks::all();
    for (name, built) in &generated {
        assert!(
            bytes(name) == *built,
            "fixtures/slides/{name} differs from what examples/generate_breadth builds; \
             regenerate both copies with the command in its main.rs"
        );
    }
    let mut listed: Vec<String> = std::fs::read_dir(fixture_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.rsplit_once('.')
                .is_some_and(|(_, extension)| DECK_EXTENSIONS.contains(&extension))
        })
        .collect();
    listed.sort();
    let mut expected: Vec<String> = generated
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .chain(CAPTURED.iter().map(|name| (*name).to_owned()))
        .collect();
    expected.sort();
    assert_eq!(listed, expected, "a deck is neither generated nor captured");
}

#[test]
fn native_chart_frames_stay_retained_charts_and_move_without_touching_their_parts() {
    let document = open("charts.pptx");
    for id in ["3", "4"] {
        assert_eq!(opaque(&document, id), Some(SlidesOpaqueKind::Chart));
        let chart = shape(&document, id);
        assert!(chart.geometry_editable && chart.chart.is_none());
        // Chart text lives in the chart part, which the reader does not read.
        assert_eq!(chart.retained_text, "");
    }
    let mut rect = shape(&document, "4").rect.unwrap();
    rect.y += 36.0;
    let (moved, _) = edit_preserving(
        "charts.pptx",
        vec![SlidesOperation::SetGeometry {
            anchor: anchor(SLIDE_1, "4"),
            rect,
        }],
        &[SLIDE_1],
    );
    assert_eq!(shape(&moved, "4").rect, Some(rect));
    assert_eq!(opaque(&moved, "4"), Some(SlidesOpaqueKind::Chart));
    retitle("charts.pptx");
}

#[test]
fn corpus_groups_connectors_mirrors_and_turns_read_as_drawn() {
    let document = open("groups-connectors.pptx");
    let group = shape(&document, "3");
    assert_eq!(group.kind, "group");
    let members: Vec<&str> = group
        .members
        .iter()
        .map(|member| member.name.as_str())
        .collect();
    assert_eq!(members, ["Step One", "Step Two"]);
    let mirrored = shape(&document, "6");
    assert!(mirrored.flip_h && !mirrored.flip_v && mirrored.editable_text);
    assert_eq!(shape(&document, "7").rect.unwrap().rotation, 45.0);
    assert_eq!(opaque(&document, "8"), Some(SlidesOpaqueKind::Connector));
    let (edited, _) = edit_preserving(
        "groups-connectors.pptx",
        vec![set_text(SLIDE_1, "6", "Still mirrored")],
        &[SLIDE_1],
    );
    assert!(shape(&edited, "6").flip_h);
    assert_eq!(opaque(&edited, "8"), Some(SlidesOpaqueKind::Connector));
}

#[test]
fn corpus_placeholders_inherit_boxes_scheme_colours_spacing_and_autofit() {
    let document = open("inherited.pptx");
    for id in ["2", "3"] {
        let placeholder = shape(&document, id);
        assert!(placeholder.rect.is_some());
        assert_ne!(
            placeholder.geometry_source,
            Some(SlideGeometrySource::Explicit)
        );
    }
    let body = shape(&document, "3");
    let text_body = body.text_body.as_ref().unwrap();
    assert_eq!(text_body.autofit, SlideTextAutofit::ShrinkText);
    assert_eq!(
        (text_body.font_scale, text_body.line_spacing_reduction),
        (85.0, 10.0)
    );
    let [bullet, broken, second, long] = body.paragraphs.as_slice() else {
        panic!("four body paragraphs: {:?}", body.paragraphs);
    };
    assert!(bullet.bulleted);
    assert_eq!(bullet.line_spacing.value, 90.0);
    assert_eq!(bullet.line_spacing.unit, SlideSpacingUnit::Percent);
    let accent = &bullet.runs[0];
    assert_eq!(accent.color_source, SlideTextColorSource::Run);
    // The template theme's accent2.
    assert_eq!(accent.color, "#C0504D");
    let broken: String = broken.runs.iter().map(|run| run.text.as_str()).collect();
    assert_eq!(broken, "First line\nafter a line break");
    assert_eq!(second.space_before.value, 12.0);
    assert_eq!(second.space_before.unit, SlideSpacingUnit::Points);
    assert!(second.margin_left > bullet.margin_left);
    assert!(long.runs[0].text.starts_with("A long paragraph wraps"));
    // Sizes come from the master's body style, never an invented default.
    assert!(body
        .paragraphs
        .iter()
        .flat_map(|paragraph| &paragraph.runs)
        .all(|run| run.size_source == SlideTextSizeSource::Master));
    retitle("inherited.pptx");
}

#[test]
fn corpus_sections_follow_a_slide_move() {
    let source = bytes("sections.pptx");
    let document = open("sections.pptx");
    assert_eq!(
        titles(&document),
        ["Introduction", "Detail one", "Detail two"]
    );
    assert_eq!(section_ids(&document), [vec!["256"], vec!["257", "258"]]);
    let (moved, receipt) = apply(
        &source,
        vec![SlidesOperation::MoveSlide {
            part: "ppt/slides/slide3.xml".into(),
            after: None,
        }],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(
        order(&moved),
        ["ppt/slides/slide3.xml", SLIDE_1, "ppt/slides/slide2.xml"]
    );
    // Moved first, the slide joins the first section.
    assert_eq!(section_ids(&moved), [vec!["258", "256"], vec!["257"]]);
    retitle("sections.pptx");
}

#[test]
fn an_animated_corpus_slide_refuses_deletes_and_keeps_its_timing_through_a_text_edit() {
    let source = bytes("animations.pptx");
    assert_refused(
        apply(
            &source,
            vec![SlidesOperation::DeleteShape {
                anchor: anchor(SLIDE_1, "3"),
            }],
        ),
        "animated slides",
    );
    let (edited, _) = edit_preserving(
        "animations.pptx",
        vec![set_text(SLIDE_1, "3", "Still appears on click")],
        &[SLIDE_1],
    );
    let timing = |document: &SlidesDocument| {
        let xml = String::from_utf8(part_bytes(document, SLIDE_1)).unwrap();
        let start = xml.find("<p:transition").unwrap();
        let end = xml.find("</p:timing>").unwrap();
        xml[start..end].to_owned()
    };
    assert_eq!(timing(&edited), timing(&open("animations.pptx")));
    assert_eq!(shape(&edited, "3").text(), "Still appears on click");
}

#[test]
fn corpus_media_are_retained_video_and_audio_showing_their_poster() {
    let document = open("media.pptx");
    for (id, kind) in [
        ("3", SlidesOpaqueKind::Video),
        ("4", SlidesOpaqueKind::Audio),
    ] {
        assert_eq!(opaque(&document, id), Some(kind));
        let media = shape(&document, id);
        assert_eq!(media.media_part.as_deref(), Some("ppt/media/image1.png"));
        assert!(media.image_data_url.is_some(), "{id} shows its poster");
    }
    let edited = retitle("media.pptx");
    for part in ["ppt/media/media1.mp4", "ppt/media/media2.m4a"] {
        assert_eq!(part_bytes(&edited, part), part_bytes(&document, part));
    }
}

#[test]
fn corpus_smartart_and_ole_frames_are_retained_on_a_slide_without_text() {
    let document = open("ole-smartart.pptx");
    assert_eq!(opaque(&document, "2"), Some(SlidesOpaqueKind::SmartArt));
    assert_eq!(opaque(&document, "3"), Some(SlidesOpaqueKind::OleObject));
    // Neither the diagram's data part nor the object is read for text.
    let slide = &document.descriptor().slides[0];
    assert!(slide
        .shapes
        .iter()
        .all(|shape| !shape.editable_text && shape.retained_text.is_empty()));
    let mut rect = shape(&document, "3").rect.unwrap();
    rect.x -= 72.0;
    edit_preserving(
        "ole-smartart.pptx",
        vec![SlidesOperation::SetGeometry {
            anchor: anchor(SLIDE_1, "3"),
            rect,
        }],
        &[SLIDE_1],
    );
}

#[test]
fn corpus_comments_read_with_authors_replies_status_and_anchors() {
    let legacy = open("comments-legacy.pptx");
    let [comment] = legacy.descriptor().slides[0].comments.as_slice() else {
        panic!("one legacy comment thread");
    };
    assert_eq!(comment.format, SlideCommentFormat::Legacy);
    assert_eq!(comment.author.as_deref(), Some("Ada Reviewer"));
    assert_eq!(comment.text, "Check the quarter totals.");
    assert_eq!(comment.replies.len(), 1);
    assert_eq!(comment.replies[0].author.as_deref(), Some("Bo Editor"));
    retitle("comments-legacy.pptx");

    let modern = open("comments-modern.pptx");
    let [on_slide, on_title] = modern.descriptor().slides[0].comments.as_slice() else {
        panic!("two modern comments");
    };
    assert_eq!(on_slide.format, SlideCommentFormat::Modern);
    assert_eq!(on_slide.anchor, None);
    assert_eq!(
        on_slide.replies[0].text,
        "Totals checked against the model."
    );
    assert_eq!(on_title.anchor, Some(anchor(SLIDE_1, "2")));
    assert_eq!(on_title.status, Some(SlideCommentStatus::Resolved));
    let edited = retitle("comments-modern.pptx");
    assert_eq!(edited.descriptor().slides[0].comments.len(), 2);
}

#[test]
fn corpus_cjk_and_right_to_left_text_reads_searches_and_edits_exactly() {
    let document = open("cjk-rtl.pptx");
    assert_eq!(titles(&document), ["四半期の見通し"]);
    let body = shape(&document, "3");
    assert_eq!(
        body.text(),
        "季度收入增长了百分之十二。\n분기 매출이 증가했습니다.\nارتفعت الإيرادات الفصلية.\nההכנסות הרבעוניות עלו."
    );
    let alignments: Vec<&str> = body
        .paragraphs
        .iter()
        .map(|paragraph| paragraph.alignment.as_str())
        .collect();
    assert_eq!(alignments, ["l", "l", "r", "r"]);
    let hits = document.search("收入", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].anchor, anchor(SLIDE_1, "3"));
    // No bundled face has CJK or Arabic glyphs, and the preview lays every
    // run out in its Latin face, so neither object's fit is measured.
    let fits = document.render(0).unwrap().text_fit;
    assert_eq!(fits.len(), 2);
    assert!(
        fits.iter()
            .all(|fit| fit.status == SlideTextFitStatus::UnmeasuredGlyphs),
        "{fits:?}"
    );
    let (edited, _) = edit_preserving(
        "cjk-rtl.pptx",
        vec![set_text(SLIDE_1, "2", "第二四半期 — الربع الثاني")],
        &[SLIDE_1],
    );
    let reopened = SlidesDocument::open(edited.source_bytes().to_vec()).unwrap();
    assert_eq!(titles(&reopened), ["第二四半期 — الربع الثاني"]);
}

#[test]
fn the_300_slide_corpus_deck_opens_in_order_and_edits_one_slide() {
    let document = open("large-deck.pptx");
    let expected: Vec<String> = (1..=decks::LARGE_DECK_SLIDES)
        .map(|number| format!("Slide {number}"))
        .collect();
    assert_eq!(titles(&document), expected);
    let last = format!("ppt/slides/slide{}.xml", decks::LARGE_DECK_SLIDES);
    let hits = document.search(&format!("Slide {}", decks::LARGE_DECK_SLIDES), 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].slide_index, decks::LARGE_DECK_SLIDES - 1);
    let (edited, _) = edit_preserving(
        "large-deck.pptx",
        vec![set_text(&last, "2", "Last slide")],
        &[last.as_str()],
    );
    assert_eq!(
        edited.descriptor().slides[decks::LARGE_DECK_SLIDES - 1].title,
        "Last slide"
    );
}

#[test]
fn template_and_macro_wired_corpus_decks_keep_their_format_through_an_edit() {
    let template = open("template.potx");
    assert_eq!(template.format(), Some(SlidesFormat::Potx));
    assert!(!template.descriptor().has_macros);
    assert_eq!(retitle("template.potx").format(), Some(SlidesFormat::Potx));

    let wired = open("macro-wired.pptm");
    assert_eq!(wired.format(), Some(SlidesFormat::Pptm));
    let descriptor = wired.descriptor();
    assert!(descriptor.has_macros);
    assert_eq!(
        descriptor.macros.vba_relationship.as_deref(),
        Some("ppt/vbaProject.bin")
    );
    let edited = retitle("macro-wired.pptm");
    assert_eq!(edited.format(), Some(SlidesFormat::Pptm));
    assert!(edited.descriptor().has_macros);
    assert_eq!(
        part_bytes(&edited, "ppt/vbaProject.bin"),
        part_bytes(&wired, "ppt/vbaProject.bin")
    );
}

#[test]
fn a_corpus_embedded_font_is_retained_and_its_text_names_the_face_it_asked_for() {
    let document = open("embedded-font.pptx");
    let run = &shape(&document, "2").paragraphs[0].runs[0];
    assert_eq!(run.source_family, "Glass Display");
    // No bundled face matches it: the preview measures it in Inter.
    assert_eq!(run.family, "Inter");
    let edited = retitle("embedded-font.pptx");
    assert_eq!(
        part_bytes(&edited, "ppt/fonts/font1.fntdata"),
        part_bytes(&document, "ppt/fonts/font1.fntdata")
    );
}

#[test]
fn a_libreoffice_save_keeps_slide_text_but_no_object_anchor() {
    // reordered.pptx lists slide2.xml first. LibreOffice 26.8 saved it with
    // its slides renamed into presentation order, every object renumbered
    // and placeholders renamed (README, libreoffice_resave_probe.py).
    let source = open("reordered.pptx");
    let saved = open("reordered.libreoffice.pptx");
    assert_eq!(titles(&saved), titles(&source));
    assert_eq!(
        order(&source),
        ["ppt/slides/slide2.xml", "ppt/slides/slide1.xml"]
    );
    assert_eq!(
        order(&saved),
        ["ppt/slides/slide1.xml", "ppt/slides/slide2.xml"]
    );
    for (before, after) in source
        .descriptor()
        .slides
        .iter()
        .zip(&saved.descriptor().slides)
    {
        assert_eq!(before.shapes.len(), after.shapes.len());
        for (old, new) in before.shapes.iter().zip(&after.shapes) {
            assert_ne!(old.anchor.shape_id, new.anchor.shape_id);
            assert_eq!(old.text(), new.text());
            // Placeholders are renamed; other objects keep their names.
            if old.placeholder.is_none() {
                assert_eq!(old.name, new.name);
            }
            // The old anchor reaches nothing.
            assert!(saved.shape(&old.anchor).is_err(), "{:?}", old.anchor);
        }
    }
}
