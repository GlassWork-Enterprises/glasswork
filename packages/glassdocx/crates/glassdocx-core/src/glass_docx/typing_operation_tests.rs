//! The three operations in-document typing compiles to — insert at a caret,
//! split on Enter, join on Backspace — through the full apply, surgical
//! save, reopen and verify path, tracked and untracked.

use super::*;
use crate::glass_docx::{
    across_revisions, unbound, DocxCreateSpec, DocxImageFormat, DocxNewParagraph,
};

fn document(paragraphs: &[(&str, Option<&str>)]) -> DocxDocument {
    DocxDocument::create(&DocxCreateSpec {
        paragraphs: paragraphs
            .iter()
            .map(|(text, style)| DocxNewParagraph {
                text: (*text).into(),
                style: style.map(str::to_string),
            })
            .collect(),
        ..DocxCreateSpec::default()
    })
    .unwrap()
}

fn apply(
    doc: &DocxDocument,
    edit: DocxOperation,
    tracked: bool,
) -> (DocxDocument, DocxEditReceipt) {
    let (edited, receipt) = doc
        .apply(&DocxTransaction {
            base_revision: Some(doc.revision().clone()),
            author: Some("Typist".into()),
            date: Some("2026-09-19T00:00:00Z".into()),
            track_changes: tracked,
            edits: vec![edit],
        })
        .unwrap();
    assert!(
        receipt.verification.passed,
        "{:?}",
        receipt.verification.checks_failed
    );
    assert!(receipt.preservation.untouched_parts_byte_identical);
    (edited, receipt)
}

fn texts(doc: &DocxDocument) -> Vec<String> {
    doc.descriptor().paragraphs.iter().map(run_texts).collect()
}

fn anchor(doc: &DocxDocument, ordinal: usize) -> DocxAnchor {
    doc.descriptor().paragraphs[ordinal].anchor.clone()
}

#[test]
fn typing_inserts_at_the_start_middle_and_end_in_unicode_scalars() {
    let doc = document(&[("Aé🦀Z", None)]);
    for (offset, expected) in [(0, "xyAé🦀Z"), (3, "Aé🦀xyZ"), (4, "Aé🦀Zxy")] {
        let (edited, receipt) = apply(
            &doc,
            DocxOperation::InsertText {
                anchor: anchor(&doc, 0),
                offset,
                text: "xy".into(),
                after_objects: None,
            },
            false,
        );
        assert_eq!(texts(&edited), [expected]);
        // The receipt hands back the paragraph's post-edit identity, which
        // is what lets a live editor keep typing without re-inspecting.
        let left = receipt.steps[0].anchor.as_ref().unwrap();
        assert_eq!(
            left.paragraph_id,
            edited.descriptor().paragraphs[0].anchor.paragraph_id
        );
    }
    let error = doc
        .apply(&DocxTransaction {
            base_revision: Some(doc.revision().clone()),
            author: None,
            date: None,
            track_changes: false,
            edits: vec![DocxOperation::InsertText {
                anchor: anchor(&doc, 0),
                offset: 5,
                text: "x".into(),
                after_objects: None,
            }],
        })
        .unwrap_err();
    assert!(error.contains("exceeds"), "{error}");
}

#[test]
fn typing_into_an_empty_paragraph_creates_its_first_run() {
    let doc = document(&[("", None), ("after", None)]);
    let (edited, _) = apply(
        &doc,
        DocxOperation::InsertText {
            anchor: anchor(&doc, 0),
            offset: 0,
            text: "first words".into(),
            after_objects: None,
        },
        false,
    );
    assert_eq!(texts(&edited), ["first words", "after"]);
}

#[test]
fn tracked_typing_is_one_insertion_and_later_typing_joins_the_authors_own() {
    let doc = document(&[("Hello world", None)]);
    let (first, _) = apply(
        &doc,
        DocxOperation::InsertText {
            anchor: anchor(&doc, 0),
            offset: 5,
            text: " big".into(),
            after_objects: None,
        },
        true,
    );
    assert_eq!(first.descriptor().structure.tracked_change_count, 1);
    // A typo fix INSIDE the pending insertion stays in that one revision.
    let (second, _) = apply(
        &first,
        DocxOperation::InsertText {
            anchor: anchor(&first, 0),
            offset: 7,
            text: "i".into(),
            after_objects: None,
        },
        true,
    );
    assert_eq!(texts(&second), ["Hello biig world"]);
    assert_eq!(second.descriptor().structure.tracked_change_count, 1);
    // Typing at the END of the insertion does not extend it silently:
    // it is its own revision beside it.
    let (third, _) = apply(
        &second,
        DocxOperation::InsertText {
            anchor: anchor(&second, 0),
            offset: 10,
            text: "!".into(),
            after_objects: None,
        },
        true,
    );
    assert_eq!(texts(&third), ["Hello biig! world"]);
    let (rejected, _) = apply(
        &third,
        DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        },
        false,
    );
    assert_eq!(texts(&rejected), ["Hello world"]);
}

#[test]
fn untracked_typing_inside_a_tracked_insertion_is_refused_not_misattributed() {
    let doc = document(&[("Hello world", None)]);
    let (tracked, _) = apply(
        &doc,
        DocxOperation::InsertText {
            anchor: anchor(&doc, 0),
            offset: 5,
            text: " big".into(),
            after_objects: None,
        },
        true,
    );
    let error = tracked
        .apply(&DocxTransaction {
            base_revision: Some(tracked.revision().clone()),
            author: Some("Someone else".into()),
            date: None,
            track_changes: false,
            edits: vec![DocxOperation::InsertText {
                anchor: anchor(&tracked, 0),
                offset: 7,
                text: "x".into(),
                after_objects: None,
            }],
        })
        .unwrap_err();
    assert!(error.contains("tracked insertion"), "{error}");
}

#[test]
fn enter_splits_a_paragraph_and_a_heading_is_followed_by_body_text() {
    let doc = document(&[("Title", Some("Heading1")), ("Body text here", None)]);
    let (split, receipt) = apply(
        &doc,
        DocxOperation::SplitParagraph {
            anchor: anchor(&doc, 1),
            offset: 4,
        },
        false,
    );
    assert_eq!(texts(&split), ["Title", "Body", " text here"]);
    // The receipt names the NEW paragraph: where the caret goes next.
    assert_eq!(
        receipt.steps[0].anchor.as_ref().unwrap().paragraph_id,
        split.descriptor().paragraphs[2].anchor.paragraph_id
    );
    let (after_heading, _) = apply(
        &split,
        DocxOperation::SplitParagraph {
            anchor: anchor(&split, 0),
            offset: 5,
        },
        false,
    );
    assert_eq!(texts(&after_heading), ["Title", "", "Body", " text here"]);
    let paragraphs = &after_heading.descriptor().paragraphs;
    assert_eq!(paragraphs[0].style_id.as_deref(), Some("Heading1"));
    assert_ne!(paragraphs[1].style_id.as_deref(), Some("Heading1"));
}

#[test]
fn backspace_joins_paragraphs_and_tracked_records_the_mark_instead() {
    let doc = document(&[("First", None), ("Second", None), ("Third", None)]);
    let (joined, _) = apply(
        &doc,
        DocxOperation::JoinParagraph {
            anchor: anchor(&doc, 1),
        },
        false,
    );
    assert_eq!(texts(&joined), ["FirstSecond", "Third"]);

    let (tracked, _) = apply(
        &doc,
        DocxOperation::JoinParagraph {
            anchor: anchor(&doc, 2),
        },
        true,
    );
    // Nothing moves until the deletion is accepted.
    assert_eq!(texts(&tracked), ["First", "Second", "Third"]);
    let (accepted, _) = apply(
        &tracked,
        DocxOperation::AcceptChanges {
            scope: None,
            by_author: None,
        },
        false,
    );
    assert_eq!(texts(&accepted), ["First", "SecondThird"]);

    let error = doc
        .apply(&DocxTransaction {
            base_revision: Some(doc.revision().clone()),
            author: None,
            date: None,
            track_changes: false,
            edits: vec![DocxOperation::JoinParagraph {
                anchor: anchor(&doc, 0),
            }],
        })
        .unwrap_err();
    assert!(error.contains("first paragraph"), "{error}");
}

#[test]
fn a_split_then_join_round_trips_the_text() {
    let doc = document(&[("Round trip", None)]);
    let (split, _) = apply(
        &doc,
        DocxOperation::SplitParagraph {
            anchor: anchor(&doc, 0),
            offset: 5,
        },
        false,
    );
    let (joined, _) = apply(
        &split,
        DocxOperation::JoinParagraph {
            anchor: anchor(&split, 1),
        },
        false,
    );
    assert_eq!(texts(&joined), ["Round trip"]);
}

fn nested_textbox() -> DocxDocument {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/nested-textbox.docx");
    DocxDocument::open(std::fs::read(&path).unwrap()).unwrap()
}

fn main_xml(doc: &DocxDocument) -> String {
    doc.package().unwrap().xml(MAIN_PART).unwrap().to_string()
}

fn split_at(doc: &DocxDocument, ordinal: usize, offset: usize) -> DocxOperation {
    DocxOperation::SplitParagraph {
        anchor: anchor(doc, ordinal),
        offset,
    }
}

/// Enter inside a text box: both halves stay in the box under the paragraph
/// holding it, and nothing outside the split paragraph's bytes moves. A
/// tracked split is an inserted mark that accept keeps and reject rejoins.
#[test]
fn enter_inside_a_text_box_splits_within_the_box() {
    let doc = nested_textbox();
    let original = texts(&doc);
    let outer = doc.descriptor().paragraphs[3].clone();
    let source = main_xml(&doc);
    let first = wml::paragraph_spans(&source).unwrap()[1];
    let split_texts = [
        "Before the text box",
        "First",
        " nested paragraph",
        "Second nested paragraph",
        "Outer paragraph before  outer paragraph after",
        "After the text box",
    ];
    for tracked in [false, true] {
        let (split, receipt) = apply(&doc, split_at(&doc, 1, 5), tracked);
        assert_eq!(texts(&split), split_texts);
        let paragraphs = &split.descriptor().paragraphs;
        for inner in &paragraphs[1..4] {
            assert_eq!(inner.parent_paragraph_id, outer.anchor.paragraph_id);
        }
        // The paragraph holding the box reads exactly as before, one on.
        assert_eq!(
            across_revisions(&paragraphs[4]),
            DocxParagraph {
                ordinal: 4,
                ..across_revisions(&outer)
            }
        );
        assert_eq!(
            receipt.steps[0].anchor.as_ref().unwrap().paragraph_id,
            paragraphs[2].anchor.paragraph_id
        );
        let edited = main_xml(&split);
        let halves = wml::paragraph_spans(&edited).unwrap();
        assert_eq!(halves[1].start, first.start);
        assert_eq!(&edited[..first.start], &source[..first.start]);
        assert_eq!(&edited[halves[2].end..], &source[first.end..]);
        assert_eq!(
            paragraphs[1]
                .mark_change
                .as_ref()
                .map(|change| (change.kind.clone(), change.author.as_deref())),
            tracked.then_some((DocxChangeKind::Inserted, Some("Typist")))
        );
        if !tracked {
            continue;
        }
        let accept = DocxOperation::AcceptChanges {
            scope: None,
            by_author: None,
        };
        let (accepted, _) = apply(&split, accept, false);
        assert_eq!(texts(&accepted), split_texts);
        assert_eq!(accepted.descriptor().structure.tracked_change_count, 0);
        let reject = DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        };
        let (rejected, receipt) = apply(&split, reject, false);
        assert_eq!(texts(&rejected), original);
        assert_eq!(
            receipt.steps[0].changes.as_ref().unwrap().merged_paragraphs,
            1
        );
        let rejoined = &rejected.descriptor().paragraphs;
        assert_eq!(rejoined[1].parent_paragraph_id, outer.anchor.paragraph_id);
        assert_eq!(across_revisions(&rejoined[3]), across_revisions(&outer));
        let xml = main_xml(&rejected);
        let span = wml::paragraph_spans(&xml).unwrap()[1];
        assert_eq!(&xml[..span.start], &source[..first.start]);
        assert_eq!(&xml[span.end..], &source[first.end..]);
        // The review panel rejects this one change by its exact identity.
        let (resolved, _) = apply(
            &split,
            DocxOperation::ResolveChange {
                identity: split.descriptor().tracked_changes[0].identity.clone(),
                action: DocxReviewVerb::Reject,
            },
            false,
        );
        assert_eq!(texts(&resolved), original);
    }
}

/// Postorder closes the new text-box paragraph before the paragraph holding
/// the box, so every paragraph from the new one on moves by one: earlier
/// steps of the same transaction follow, and an anchor taken before the
/// split still resolves after it.
#[test]
fn paragraphs_after_a_text_box_split_keep_their_anchors() {
    let doc = nested_textbox();
    let (edited, receipt) = doc
        .apply(&DocxTransaction {
            base_revision: Some(doc.revision().clone()),
            author: Some("Typist".into()),
            date: None,
            track_changes: false,
            edits: vec![
                DocxOperation::SetParagraphText {
                    anchor: anchor(&doc, 2),
                    text: "Second, edited".into(),
                },
                DocxOperation::FormatParagraph {
                    anchor: anchor(&doc, 3),
                    format: DocxParagraphFormat {
                        alignment: Some(DocxAlignment::Center),
                        ..DocxParagraphFormat::default()
                    },
                },
                DocxOperation::SetParagraphText {
                    anchor: anchor(&doc, 4),
                    text: "After, edited".into(),
                },
                split_at(&doc, 1, 5),
            ],
        })
        .unwrap();
    assert!(
        receipt.verification.passed,
        "{:?}",
        receipt.verification.checks_failed
    );
    assert_eq!(
        texts(&edited),
        [
            "Before the text box",
            "First",
            " nested paragraph",
            "Second, edited",
            "Outer paragraph before  outer paragraph after",
            "After, edited",
        ]
    );
    assert_eq!(
        edited.descriptor().paragraphs[4].alignment,
        Some(DocxAlignment::Center)
    );

    // The id is the same one: an anchor from before anchors carried a
    // revision still finds its paragraph after the split.
    let (split, _) = apply(&doc, split_at(&doc, 1, 5), false);
    let (typed, _) = apply(
        &split,
        DocxOperation::InsertText {
            anchor: unbound(&anchor(&doc, 4)),
            offset: 0,
            text: "Then ".into(),
            after_objects: None,
        },
        false,
    );
    assert_eq!(texts(&typed)[5], "Then After the text box");
    assert_eq!(texts(&typed)[4], texts(&doc)[3]);
}

#[test]
fn splitting_the_paragraph_that_holds_a_text_box_is_refused_by_name() {
    let doc = nested_textbox();
    for tracked in [false, true] {
        let error = doc
            .apply(&DocxTransaction {
                base_revision: Some(doc.revision().clone()),
                author: None,
                date: None,
                track_changes: tracked,
                edits: vec![split_at(&doc, 3, 5)],
            })
            .unwrap_err();
        assert!(error.contains("holds a text box"), "{error}");
    }
}

/// Backspace cannot undo Enter in a text box yet: join still refuses there,
/// and the refusal says how a paragraph break made in the box is undone.
#[test]
fn joining_a_text_box_paragraph_refuses_and_names_the_undo() {
    let doc = nested_textbox();
    let (split, _) = apply(&doc, split_at(&doc, 1, 5), false);
    for tracked in [false, true] {
        let error = split
            .apply(&DocxTransaction {
                base_revision: Some(split.revision().clone()),
                author: None,
                date: None,
                track_changes: tracked,
                edits: vec![DocxOperation::JoinParagraph {
                    anchor: anchor(&split, 2),
                }],
            })
            .unwrap_err();
        assert!(
            error.contains("rejecting it when tracked, or by restoring the earlier version"),
            "{error}"
        );
    }
}

fn report() -> DocxDocument {
    DocxDocument::open(include_bytes!("../../fixtures/docx/report.docx").to_vec()).unwrap()
}

fn ordinal_of(doc: &DocxDocument, text: &str) -> usize {
    doc.descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| run_texts(paragraph) == text)
        .unwrap()
        .ordinal
}

/// The `w:p` of the main part that reads `needle`, as written.
fn paragraph_xml(doc: &DocxDocument, needle: &str) -> String {
    let xml = main_xml(doc);
    let at = xml.find(needle).unwrap();
    let start = xml[..at].rfind("<w:p>").unwrap();
    let end = at + xml[at..].find("</w:p>").unwrap() + "</w:p>".len();
    xml[start..end].to_string()
}

fn typed(
    doc: &DocxDocument,
    ordinal: usize,
    offset: usize,
    text: &str,
    after_objects: Option<usize>,
) -> DocxOperation {
    DocxOperation::InsertText {
        anchor: anchor(doc, ordinal),
        offset,
        text: text.into(),
        after_objects,
    }
}

const NOTE_RUN: &str = r#"<w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteReference w:id="1"/></w:r>"#;

/// A note mark is no text, so offset 16 of "Footnoted claim.¹" is both
/// sides of it: `after_objects` says which, as a reader that shows the
/// mark knows. Absent, the old rule stands (before it), so earlier
/// transactions replay to the same bytes.
#[test]
fn typing_beside_a_note_mark_lands_on_the_side_asked_for() {
    let doc = report();
    let ordinal = ordinal_of(&doc, "Footnoted claim.");
    let (after, _) = apply(&doc, typed(&doc, ordinal, 16, " More.", Some(1)), false);
    assert_eq!(
        paragraph_xml(&after, "Footnoted claim."),
        format!(
            r#"<w:p><w:r><w:t>Footnoted claim.</w:t></w:r>{NOTE_RUN}<w:r><w:t xml:space="preserve"> More.</w:t></w:r></w:p>"#
        )
    );
    let before = format!(
        r#"<w:p><w:r><w:t>Footnoted claim.</w:t></w:r><w:r><w:t xml:space="preserve"> More.</w:t></w:r>{NOTE_RUN}</w:p>"#
    );
    for after_objects in [Some(0), None] {
        let (edited, _) = apply(
            &doc,
            typed(&doc, ordinal, 16, " More.", after_objects),
            false,
        );
        assert_eq!(paragraph_xml(&edited, "Footnoted claim."), before);
    }
    // Tracked, the insertion follows the mark too.
    let (tracked, _) = apply(&doc, typed(&doc, ordinal, 16, " More.", Some(1)), true);
    let xml = paragraph_xml(&tracked, "Footnoted claim.");
    let mark = xml.find("footnoteReference").unwrap();
    assert!(xml[mark..].contains("<w:ins "), "{xml}");
    assert!(xml[mark..].contains(" More."), "{xml}");
    // A count the caret does not have is refused, and so is one where no
    // object is.
    for (offset, count, found) in [(16, 2, "the 1 at offset 16"), (3, 0, "the 0 at offset 3")] {
        let error = doc
            .apply(&DocxTransaction {
                base_revision: Some(doc.revision().clone()),
                author: None,
                date: None,
                track_changes: false,
                edits: vec![typed(&doc, ordinal, offset, "x", Some(count))],
            })
            .unwrap_err();
        assert!(error.contains(found), "{error}");
    }
}

/// A picture that is its paragraph's only content: typing before it and
/// after it are one offset, 0, told apart by `after_objects`.
#[test]
fn typing_beside_a_picture_lands_on_the_side_asked_for() {
    let pixels = image::RgbImage::from_fn(4, 3, |x, y| image::Rgb([x as u8 * 50, y as u8, 9]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    pixels
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let doc = document(&[("Before", None)]);
    let (pictured, _) = apply(
        &doc,
        DocxOperation::InsertImage {
            after: None,
            before: None,
            image: DocxImageSpec {
                bytes: bytes.into_inner(),
                format: DocxImageFormat::Png,
                width_twips: 1440,
                height_twips: 1080,
                alt_text: "A tiny picture".into(),
            },
        },
        false,
    );
    let ordinal = pictured.descriptor().paragraphs.len() - 1;
    let sides = |after_objects| {
        let (edited, _) = apply(
            &pictured,
            typed(&pictured, ordinal, 0, "Caption", after_objects),
            false,
        );
        let xml = paragraph_xml(&edited, "Caption");
        xml.find("Caption").unwrap() < xml.find("<w:drawing>").unwrap()
    };
    assert!(sides(Some(0)), "before the picture");
    assert!(!sides(Some(1)), "after the picture");
}

/// A note inserted with Track Changes on sits in its own `w:ins`; typing
/// after its mark goes after that insertion, never into it.
#[test]
fn typing_after_a_tracked_note_mark_goes_after_its_insertion() {
    let doc = document(&[("Claim.", None)]);
    let (noted, _) = apply(
        &doc,
        DocxOperation::InsertNote {
            kind: DocxNoteKind::Footnote,
            anchor: anchor(&doc, 0),
            offset: 6,
            text: "Source.".into(),
        },
        true,
    );
    for tracked in [false, true] {
        let (edited, _) = apply(&noted, typed(&noted, 0, 6, " More.", Some(1)), tracked);
        let xml = paragraph_xml(&edited, "Claim.");
        let mark = xml.find("footnoteReference").unwrap();
        let closed = mark + xml[mark..].find("</w:ins>").unwrap();
        assert!(xml.find(" More.").unwrap() > closed, "{xml}");
        assert_eq!(
            run_texts(&edited.descriptor().paragraphs[0]),
            "Claim. More."
        );
    }
}

/// The core splits between a paragraph's top-level children, so a tracked
/// insertion or link holding text past the caret goes to the second
/// paragraph whole, a note mark opening it included: the reader refuses
/// that Enter by name. One ending at the caret stays in the first.
#[test]
fn a_split_after_a_contained_note_mark_moves_or_keeps_its_container_whole() {
    let doc = DocxDocument::open(
        include_bytes!("../../fixtures/docx/contained-note-marks.docx").to_vec(),
    )
    .unwrap();
    for (text, head, mark_stays) in [
        (
            "Tracked claim. Typed in the same revision.",
            "Tracked claim.",
            false,
        ),
        ("Linked claim. See the sources.", "Linked claim.", false),
        (
            "Inserted claim. Plain text after it.",
            "Inserted claim.",
            true,
        ),
    ] {
        let ordinal = ordinal_of(&doc, text);
        let offset = head.chars().count();
        let (split, _) = apply(&doc, split_at(&doc, ordinal, offset), false);
        let first = paragraph_xml(&split, head);
        assert_eq!(first.contains("footnoteReference"), mark_stays, "{first}");
        assert_eq!(
            run_texts(&split.descriptor().paragraphs[ordinal]),
            head,
            "{text}"
        );
    }
}

/// Typing in a header or footer takes the same operations as the body,
/// verified on reopen, and a paragraph added or removed there moves the
/// ordinals of the parts after it (the footer), not the body's.
#[test]
fn typing_operations_address_header_and_footer_paragraphs() {
    let doc = document(&[("Body", None)]);
    let header = |text: &str, lines: Vec<String>, kind| DocxOperation::SetHeaderFooter {
        kind,
        text: text.into(),
        page_number: false,
        alignment: None,
        variant: DocxHeaderFooterVariant::Default,
        section: None,
        lines,
        page_count: false,
    };
    let (framed, _) = apply(
        &doc,
        header(
            "",
            vec!["Quarterly report".into(), "Draft".into()],
            DocxHeaderFooterKind::Header,
        ),
        false,
    );
    let (framed, _) = apply(
        &framed,
        header("Confidential", Vec::new(), DocxHeaderFooterKind::Footer),
        false,
    );
    let part_texts = |doc: &DocxDocument, kind: DocxPartKind| -> Vec<String> {
        doc.descriptor()
            .paragraphs
            .iter()
            .filter(|paragraph| paragraph.part_kind == kind)
            .map(run_texts)
            .collect()
    };
    let at = |doc: &DocxDocument, text: &str| ordinal_of(doc, text);
    for tracked in [false, true] {
        let (typed_in, _) = apply(
            &framed,
            typed(&framed, at(&framed, "Quarterly report"), 9, " sales", None),
            tracked,
        );
        assert_eq!(
            part_texts(&typed_in, DocxPartKind::Header),
            ["Quarterly sales report", "Draft"]
        );
        let (replaced, _) = apply(
            &framed,
            DocxOperation::ReplaceTextRange {
                anchor: anchor(&framed, at(&framed, "Draft")),
                start: 0,
                end: 5,
                expected_text: "Draft".into(),
                text: "Final".into(),
            },
            tracked,
        );
        assert_eq!(
            part_texts(&replaced, DocxPartKind::Header)[1..],
            [if tracked { "DraftFinal" } else { "Final" }]
        );
        let (split, _) = apply(
            &framed,
            split_at(&framed, at(&framed, "Quarterly report"), 9),
            tracked,
        );
        assert_eq!(
            part_texts(&split, DocxPartKind::Header),
            ["Quarterly", " report", "Draft"]
        );
        assert_eq!(part_texts(&split, DocxPartKind::Footer), ["Confidential"]);
        assert_eq!(part_texts(&split, DocxPartKind::MainDocument), ["Body"]);
    }
    let (joined, _) = apply(
        &framed,
        DocxOperation::JoinParagraph {
            anchor: anchor(&framed, at(&framed, "Draft")),
        },
        false,
    );
    assert_eq!(
        part_texts(&joined, DocxPartKind::Header),
        ["Quarterly reportDraft"]
    );
    assert_eq!(part_texts(&joined, DocxPartKind::Footer), ["Confidential"]);
    // Tracked, the header's mark is recorded as deleted, and accepting it
    // joins the two there.
    let (tracked, _) = apply(
        &framed,
        DocxOperation::JoinParagraph {
            anchor: anchor(&framed, at(&framed, "Draft")),
        },
        true,
    );
    assert_eq!(
        part_texts(&tracked, DocxPartKind::Header),
        ["Quarterly report", "Draft"]
    );
    let (accepted, _) = apply(
        &tracked,
        DocxOperation::AcceptChanges {
            scope: None,
            by_author: None,
        },
        false,
    );
    assert_eq!(
        part_texts(&accepted, DocxPartKind::Header),
        ["Quarterly reportDraft"]
    );
    assert_eq!(
        part_texts(&accepted, DocxPartKind::Footer),
        ["Confidential"]
    );
    let (typed_in, _) = apply(
        &framed,
        typed(&framed, at(&framed, "Confidential"), 12, " draft", None),
        false,
    );
    assert_eq!(
        part_texts(&typed_in, DocxPartKind::Footer),
        ["Confidential draft"]
    );
}

/// A carriage return (`w:cr`) is a line break (ECMA-376 17.3.3.4), so a run
/// holding one takes typing, a one-character delete, Enter and formatting
/// at every offset, tracked and untracked, as a run holding a `w:br` does.
/// The return keeps its own bytes: no save writes a `w:br` for it, and only
/// deleting it removes it (tracked, it moves into the deletion).
#[test]
fn a_carriage_return_takes_every_typing_edit_and_keeps_its_bytes() {
    let created = document(&[("placeholder", None)]);
    let xml = main_xml(&created);
    let (start, end) = (
        xml.find("<w:body>").unwrap() + "<w:body>".len(),
        xml.find("<w:sectPr").unwrap(),
    );
    let body = concat!(
        r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Alpha</w:t><w:cr/><w:t>Bravo</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:t>One</w:t></w:r><w:r><w:cr/></w:r><w:r><w:t>Two</w:t></w:r></w:p>"#,
    );
    let patches = PartPatches::from([(
        MAIN_PART.to_string(),
        Some(format!("{}{body}{}", &xml[..start], &xml[end..]).into_bytes()),
    )]);
    let doc = DocxDocument::open(package::save_patched(created.source_bytes(), &patches).unwrap())
        .unwrap();
    let original = texts(&doc);
    assert_eq!(original, ["Alpha\nBravo", "One\nTwo"]);
    let returns = |edited: &DocxDocument, count: usize| {
        let xml = main_xml(edited);
        assert_eq!(xml.matches("<w:cr/>").count(), count, "{xml}");
        assert!(!xml.contains("<w:br"), "{xml}");
    };
    for tracked in [false, true] {
        for (ordinal, text) in original.iter().enumerate() {
            let chars: Vec<char> = text.chars().collect();
            let with = |at: usize, inserted: &str, removed: usize| -> String {
                let mut chars = chars.clone();
                chars.splice(at..at + removed, inserted.chars());
                chars.into_iter().collect()
            };
            for offset in 0..=chars.len() {
                let (edited, _) = apply(&doc, typed(&doc, ordinal, offset, "X", None), tracked);
                assert_eq!(texts(&edited)[ordinal], with(offset, "X", 0));
                returns(&edited, 2);
                let (edited, _) = apply(&doc, split_at(&doc, ordinal, offset), tracked);
                if !tracked {
                    let head: String = chars[..offset].iter().collect();
                    let tail: String = chars[offset..].iter().collect();
                    assert_eq!(texts(&edited)[ordinal..ordinal + 2], [head, tail]);
                }
                returns(&edited, 2);
            }
            for (at, &character) in chars.iter().enumerate() {
                let (edited, _) = apply(
                    &doc,
                    DocxOperation::ReplaceTextRange {
                        anchor: anchor(&doc, ordinal),
                        start: at,
                        end: at + 1,
                        expected_text: character.to_string(),
                        text: String::new(),
                    },
                    tracked,
                );
                if !tracked {
                    assert_eq!(texts(&edited)[ordinal], with(at, "", 1));
                }
                returns(&edited, if tracked || character != '\n' { 2 } else { 1 });
                let (edited, _) = apply(
                    &doc,
                    DocxOperation::FormatTextRange {
                        anchor: anchor(&doc, ordinal),
                        start: at,
                        end: at + 1,
                        expected_text: character.to_string(),
                        format: DocxRunFormat {
                            italic: Some(true),
                            ..DocxRunFormat::default()
                        },
                    },
                    tracked,
                );
                assert_eq!(texts(&edited), original);
                returns(&edited, 2);
            }
        }
    }
}

const PTAB: &str = r#"<w:ptab w:relativeTo="margin" w:alignment="right" w:leader="none"/>"#;

/// A non-breaking hyphen, a soft hyphen and a positional tab each occupy
/// one Unicode scalar, matching visible selection and search offsets. LibreOffice writes one
/// inside the text run, Word at the start of the run after it; a run holding
/// one beside text refused every edit inside it, and GlassWork's reader lost
/// the typing. `(paragraph, element, its offset, its name, whether Enter at
/// it leaves it in the first paragraph)`.
fn character_token_cases() -> [(String, &'static str, usize, &'static str, bool); 5] {
    [
        // LibreOffice's shapes.
        (
            r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Form 10</w:t><w:noBreakHyphen/><w:t>K</w:t></w:r></w:p>"#.into(),
            "<w:noBreakHyphen/>",
            7,
            "a non-breaking hyphen",
            false,
        ),
        (
            "<w:p><w:r><w:t>co</w:t><w:softHyphen/><w:t>op</w:t></w:r></w:p>".into(),
            "<w:softHyphen/>",
            2,
            "a soft hyphen",
            false,
        ),
        (
            format!("<w:p><w:r><w:t>L</w:t>{PTAB}<w:t>R</w:t></w:r></w:p>"),
            PTAB,
            1,
            "a positional tab",
            false,
        ),
        // Word's shape, and a run holding only the element, which Enter has
        // always left with the text before it.
        (
            "<w:p><w:r><w:t>10</w:t></w:r><w:r><w:noBreakHyphen/><w:t>Kx</w:t></w:r></w:p>".into(),
            "<w:noBreakHyphen/>",
            2,
            "a non-breaking hyphen",
            false,
        ),
        (
            "<w:p><w:r><w:t>ab</w:t></w:r><w:r><w:softHyphen/></w:r><w:r><w:t>cd</w:t></w:r></w:p>"
                .into(),
            "<w:softHyphen/>",
            2,
            "a soft hyphen",
            false,
        ),
    ]
}

fn character_token_document() -> DocxDocument {
    let created = document(&[("placeholder", None)]);
    let xml = main_xml(&created);
    let (start, end) = (
        xml.find("<w:body>").unwrap() + "<w:body>".len(),
        xml.find("<w:sectPr").unwrap(),
    );
    let body: String = character_token_cases().map(|case| case.0).concat();
    let patches = PartPatches::from([(
        MAIN_PART.to_string(),
        Some(format!("{}{body}{}", &xml[..start], &xml[end..]).into_bytes()),
    )]);
    DocxDocument::open(package::save_patched(created.source_bytes(), &patches).unwrap()).unwrap()
}

fn paragraph_at(doc: &DocxDocument, ordinal: usize) -> String {
    let xml = main_xml(doc);
    let span = wml::paragraph_spans(&xml).unwrap()[ordinal];
    xml[span.start..span.end].to_string()
}

/// Every offset includes the control character's own position. Splitting
/// keeps its bytes; selecting that character deletes or formats exactly it,
/// tracked and untracked, through save, reopen and independent verification.
#[test]
fn character_token_elements_take_every_typing_edit_and_keep_their_bytes() {
    let doc = character_token_document();
    let original = texts(&doc);
    assert_eq!(
        original,
        [
            "Form 10\u{2011}K",
            "co\u{ad}op",
            "L\tR",
            "10\u{2011}Kx",
            "ab\u{ad}cd"
        ]
    );
    for tracked in [false, true] {
        for (ordinal, (_, element, at, held, enter_keeps_left)) in
            character_token_cases().into_iter().enumerate()
        {
            let kept = count_of(&doc, element);
            let chars: Vec<char> = original[ordinal].chars().collect();
            let with = |at: usize, inserted: &str, removed: usize| -> String {
                let mut chars = chars.clone();
                chars.splice(at..at + removed, inserted.chars());
                chars.into_iter().collect()
            };
            for offset in 0..=chars.len() {
                let (edited, _) = apply(&doc, typed(&doc, ordinal, offset, "X", None), tracked);
                assert_eq!(texts(&edited)[ordinal], with(offset, "X", 0));
                assert_eq!(count_of(&edited, element), kept, "{}", main_xml(&edited));
                if offset == at {
                    let written = paragraph_at(&edited, ordinal);
                    let (typed_at, element_at) = (
                        written.find("<w:t>X</w:t>").unwrap(),
                        written.find(element).unwrap(),
                    );
                    assert!(typed_at < element_at, "{held}: {written}");
                }
                let (edited, _) = apply(&doc, split_at(&doc, ordinal, offset), tracked);
                assert_eq!(count_of(&edited, element), kept, "{}", main_xml(&edited));
                if !tracked {
                    let head: String = chars[..offset].iter().collect();
                    let tail: String = chars[offset..].iter().collect();
                    assert_eq!(texts(&edited)[ordinal..ordinal + 2], [head, tail]);
                    if offset == at {
                        let first = paragraph_at(&edited, ordinal).contains(element);
                        assert_eq!(first, enter_keeps_left, "{held}: {}", main_xml(&edited));
                    }
                }
            }
            for (start, &character) in chars.iter().enumerate() {
                let (edited, receipt) = apply(
                    &doc,
                    DocxOperation::ReplaceTextRange {
                        anchor: anchor(&doc, ordinal),
                        start,
                        end: start + 1,
                        expected_text: character.to_string(),
                        text: String::new(),
                    },
                    tracked,
                );
                if !tracked {
                    assert_eq!(texts(&edited)[ordinal], with(start, "", 1));
                }
                assert_eq!(
                    count_of(&edited, element),
                    kept - usize::from(!tracked && start == at),
                    "{}",
                    main_xml(&edited)
                );
                assert_eq!(
                    !receipt.steps[0].warnings.is_empty(),
                    element == PTAB && start == at,
                    "{:?}",
                    receipt.steps
                );
                let (edited, _) = apply(
                    &doc,
                    DocxOperation::FormatTextRange {
                        anchor: anchor(&doc, ordinal),
                        start,
                        end: start + 1,
                        expected_text: character.to_string(),
                        format: DocxRunFormat {
                            italic: Some(true),
                            ..DocxRunFormat::default()
                        },
                    },
                    tracked,
                );
                assert_eq!(texts(&edited), original);
                assert_eq!(count_of(&edited, element), kept, "{}", main_xml(&edited));
            }
            // Up to the element and from it: the range's edges leave it, even
            // where the range takes all of a run's text (Word's "Kx").
            for (start, end) in [(0, at), (at + 1, chars.len())] {
                let (edited, receipt) = apply(
                    &doc,
                    DocxOperation::ReplaceTextRange {
                        anchor: anchor(&doc, ordinal),
                        start,
                        end,
                        expected_text: chars[start..end].iter().collect(),
                        text: String::new(),
                    },
                    tracked,
                );
                assert_eq!(count_of(&edited, element), kept, "{}", main_xml(&edited));
                assert!(receipt.steps[0].warnings.is_empty(), "{:?}", receipt.steps);
                // Formatting leaves it as Word does: italic "Kx" keeps the
                // hyphen before it upright.
                let (edited, _) = apply(
                    &doc,
                    DocxOperation::FormatTextRange {
                        anchor: anchor(&doc, ordinal),
                        start,
                        end,
                        expected_text: chars[start..end].iter().collect(),
                        format: DocxRunFormat {
                            italic: Some(true),
                            ..DocxRunFormat::default()
                        },
                    },
                    tracked,
                );
                let written = paragraph_at(&edited, ordinal);
                let element_at = written.find(element).unwrap();
                let run_start = written[..element_at].rfind("<w:r").unwrap();
                let run_end = element_at + written[element_at..].find("</w:r>").unwrap();
                assert!(
                    !written[run_start..run_end].contains("<w:i/>"),
                    "{held}: {written}"
                );
            }
            // Across the element: it goes with the text.
            let (start, end) = (at.saturating_sub(1), (at + 1).min(chars.len()));
            let (edited, receipt) = apply(
                &doc,
                DocxOperation::ReplaceTextRange {
                    anchor: anchor(&doc, ordinal),
                    start,
                    end,
                    expected_text: chars[start..end].iter().collect(),
                    text: "Y".into(),
                },
                tracked,
            );
            assert!(texts(&edited)[ordinal].contains('Y'));
            let gone = if tracked { "marked deleted" } else { "removed" };
            let expected_warnings = if element == PTAB {
                vec![format!("{held} inside the range was {gone} with its text")]
            } else {
                Vec::new()
            };
            assert_eq!(receipt.steps[0].warnings, expected_warnings);
            assert_eq!(count_of(&edited, element), kept - usize::from(!tracked));
            if tracked {
                let written = paragraph_at(&edited, ordinal);
                let element_at = written.find(element).unwrap();
                let open = written[..element_at].rfind("<w:del ").unwrap();
                assert!(!written[open..element_at].contains("</w:del>"), "{written}");
            }
        }
    }
}

/// Find and Replace uses the same visible scalar text as character edits.
#[test]
fn replace_all_matches_visible_character_tokens_without_concatenating_across_them() {
    let doc = character_token_document();
    let replace = |find: &str| {
        doc.apply(&DocxTransaction {
            base_revision: Some(doc.revision().clone()),
            author: None,
            date: None,
            track_changes: false,
            edits: vec![DocxOperation::ReplaceAllText {
                find: find.into(),
                replace: "#".into(),
                match_case: true,
                whole_word: false,
                scope: None,
                max_replacements: None,
            }],
        })
    };
    let (edited, receipt) = replace("Form").unwrap();
    assert_eq!(texts(&edited)[0], "# 10\u{2011}K");
    assert_eq!(count_of(&edited, "<w:noBreakHyphen/>"), 2);
    assert!(receipt.steps[0].warnings.is_empty(), "{:?}", receipt.steps);
    assert!(
        replace("0K").is_err(),
        "invisible concatenation is no match"
    );
    let (edited, receipt) = replace("10\u{2011}K").unwrap();
    assert_eq!(texts(&edited)[0], "Form #");
    assert!(receipt.verification.passed);
    assert_eq!(receipt.steps[0].replacements.as_ref().unwrap().replaced, 2);
}

fn count_of(doc: &DocxDocument, element: &str) -> usize {
    main_xml(doc).matches(element).count()
}

/// A run containing only a character token is counted and selected like
/// every other text run, including tracked deletion verification.
#[test]
fn a_run_range_rewrite_takes_a_character_token_run_between_its_runs() {
    let doc = character_token_document();
    for tracked in [false, true] {
        let (edited, receipt) = apply(
            &doc,
            DocxOperation::SetParagraphText {
                anchor: DocxAnchor {
                    run_start: Some(0),
                    run_end: Some(3),
                    ..anchor(&doc, 4)
                },
                text: "Z".into(),
            },
            tracked,
        );
        assert!(receipt.steps[0].warnings.is_empty());
        assert_eq!(
            count_of(&edited, "<w:softHyphen/>"),
            2 - usize::from(!tracked)
        );
    }
}

#[test]
fn character_token_offsets_reject_anchors_from_the_old_text_contract() {
    let doc = character_token_document();
    let inspected = anchor(&doc, 0);
    assert_eq!(inspected.text_version, Some(2));
    let mut old = inspected.clone();
    old.text_version = None;
    let tx = |anchor| DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        author: None,
        date: None,
        track_changes: false,
        edits: vec![DocxOperation::InsertText {
            anchor,
            offset: 7,
            text: "X".into(),
            after_objects: None,
        }],
    };
    let error = doc.apply(&tx(old)).unwrap_err();
    assert!(error.contains("text_version"), "{error}");
    let (edited, receipt) = doc.apply(&tx(inspected)).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(texts(&edited)[0], "Form 10X\u{2011}K");
}

/// A positional tab inside its text run (LibreOffice's shape) and in a run
/// of its own between two text runs.
fn positional_tab_paragraphs() -> [String; 2] {
    [
        format!("<w:p><w:r><w:t>L</w:t>{PTAB}<w:t>R</w:t></w:r></w:p>"),
        format!("<w:p><w:r><w:t>L</w:t></w:r><w:r>{PTAB}</w:r><w:r><w:t>R</w:t></w:r></w:p>"),
    ]
}

/// Two controls: a tab in a run with a symbol, which no whole-paragraph edit
/// takes, and in a run with a footnote reference, which a deletion keeps
/// outside it.
fn positional_tab_controls() -> [String; 2] {
    [
        format!(
            r#"<w:p><w:r><w:t>S</w:t>{PTAB}<w:sym w:font="Symbol" w:char="F0B7"/></w:r></w:p>"#
        ),
        format!(
            r#"<w:p><w:r><w:t>N</w:t></w:r><w:r>{PTAB}<w:footnoteReference w:id="2"/></w:r></w:p>"#
        ),
    ]
}

/// `report.docx` with each middle group between "Start k" and "End k": each
/// of [`positional_tab_paragraphs`], both together, then each control; and a
/// table whose rows hold "Header", both tab paragraphs and "Plain row".
fn positional_tab_document() -> DocxDocument {
    let source = report();
    let [inside, alone] = positional_tab_paragraphs();
    let [symbol, reference] = positional_tab_controls();
    let middles = [
        vec![inside.clone()],
        vec![alone.clone()],
        vec![inside.clone(), alone.clone()],
        vec![symbol],
        vec![reference],
    ];
    let mut body = String::new();
    for (k, paragraphs) in middles.iter().enumerate() {
        body.push_str(&format!(
            "<w:p><w:r><w:t>Start {k}</w:t></w:r></w:p>{}<w:p><w:r><w:t>End {k}</w:t></w:r></w:p>",
            paragraphs.concat()
        ));
    }
    let rows: String = [
        "<w:p><w:r><w:t>Header</w:t></w:r></w:p>",
        &inside,
        &alone,
        "<w:p><w:r><w:t>Plain row</w:t></w:r></w:p>",
    ]
    .iter()
    .map(|paragraph| {
        format!(r#"<w:tr><w:tc><w:tcPr><w:tcW w:w="4000" w:type="dxa"/></w:tcPr>{paragraph}</w:tc></w:tr>"#)
    })
    .collect();
    body.push_str(&format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/></w:tblPr><w:tblGrid><w:gridCol w:w="4000"/></w:tblGrid>{rows}</w:tbl><w:p><w:r><w:t>After the table</w:t></w:r></w:p>"#
    ));
    let xml = main_xml(&source);
    let at = xml.rfind("<w:sectPr").unwrap();
    let notes = source
        .package()
        .unwrap()
        .xml("word/footnotes.xml")
        .unwrap()
        .replace(
            "</w:footnotes>",
            r#"<w:footnote w:id="2"><w:p><w:r><w:t>Probe note</w:t></w:r></w:p></w:footnote></w:footnotes>"#,
        );
    let patches = PartPatches::from([
        (
            MAIN_PART.to_string(),
            Some(format!("{}{body}{}", &xml[..at], &xml[at..]).into_bytes()),
        ),
        ("word/footnotes.xml".to_string(), Some(notes.into_bytes())),
    ]);
    DocxDocument::open(package::save_patched(source.source_bytes(), &patches).unwrap()).unwrap()
}

/// The main part without its `w:del` elements (a deleted paragraph mark's
/// `<w:del .../>` holds nothing).
fn outside_deletions(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    while let Some(at) = rest.find("<w:del ") {
        let tag_end = at + rest[at..].find('>').unwrap() + 1;
        if rest[..tag_end].ends_with("/>") {
            out.push_str(&rest[..tag_end]);
            rest = &rest[tag_end..];
        } else {
            out.push_str(&rest[..at]);
            let close = tag_end + rest[tag_end..].find("</w:del>").unwrap() + "</w:del>".len();
            rest = &rest[close..];
        }
    }
    out.push_str(rest);
    out
}

fn refusal(doc: &DocxDocument, edit: DocxOperation, tracked: bool) -> String {
    doc.apply(&DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        author: Some("Typist".into()),
        date: Some("2026-09-19T00:00:00Z".into()),
        track_changes: tracked,
        edits: vec![edit],
    })
    .unwrap_err()
}

/// A paragraph holding a positional tab goes whole, tab and all: as a middle
/// paragraph of a span (what GlassWork's reader sends for a delete across
/// paragraphs), by `delete_paragraph`, and with its table row or table.
/// Untracked the tab leaves the document; tracked it stays inside the
/// `w:del`. A span says so, as a run-range rewrite over a tab does; a
/// deletion, which names the whole paragraph, does not, as an untracked one
/// never did. Beside a symbol or a reference in its run the paragraph still
/// refuses, and `set_paragraph_text` still refuses it.
#[test]
fn a_whole_paragraph_delete_takes_its_positional_tab() {
    let doc = positional_tab_document();
    let original = texts(&doc);
    let before = count_of(&doc, PTAB);
    // Untracked, `taken` tabs left the document; tracked, every tab is still
    // there and exactly those moved into a deletion.
    let took = |edited: &DocxDocument, taken: usize, tracked: bool| {
        let xml = main_xml(edited);
        if tracked {
            assert_eq!(xml.matches(PTAB).count(), before, "{xml}");
            assert_eq!(
                outside_deletions(&xml).matches(PTAB).count(),
                before - taken,
                "{xml}"
            );
        } else {
            assert_eq!(xml.matches(PTAB).count(), before - taken, "{xml}");
        }
    };
    let span = |k: usize, middles: usize, start: usize, end: usize, text: &str| {
        let first = ordinal_of(&doc, &format!("Start {k}"));
        let last = first + middles + 1;
        let selected: Vec<String> = std::iter::once(original[first][start..].to_string())
            .chain(original[first + 1..last].iter().cloned())
            .chain(std::iter::once(original[last][..end].to_string()))
            .collect();
        DocxOperation::ReplaceTextSpan {
            start: DocxTextPoint {
                anchor: anchor(&doc, first),
                offset: start,
            },
            end: DocxTextPoint {
                anchor: anchor(&doc, last),
                offset: end,
            },
            expected_text: selected.join("\n"),
            text: text.into(),
        }
    };
    let header = ordinal_of(&doc, "Header");
    let table = |row: usize, action: DocxTableAction| DocxOperation::EditTable {
        anchor: anchor(&doc, header + row),
        action,
    };
    assert_eq!(original[ordinal_of(&doc, "Start 0") + 1], "L\tR");
    for tracked in [false, true] {
        let gone = if tracked { "marked deleted" } else { "removed" };
        for (k, middles) in [1, 1, 2].into_iter().enumerate() {
            let warnings: Vec<String> = (0..middles)
                .map(|n| {
                    format!(
                        "a positional tab in paragraph {} of the span was {gone} with its text",
                        n + 2
                    )
                })
                .collect();
            // Inside "Start k" and "End k", typing over it, and only the
            // middle paragraphs with the marks around them.
            for (start, end, text) in [(2, 2, ""), (2, 2, "Z"), (7, 0, "")] {
                let (edited, receipt) = apply(&doc, span(k, middles, start, end, text), tracked);
                assert_eq!(receipt.steps[0].warnings, warnings, "{k}");
                took(&edited, middles, tracked);
                if !tracked {
                    let (head, tail) = (format!("Start {k}"), format!("End {k}"));
                    let first = ordinal_of(&doc, &head);
                    assert_eq!(
                        texts(&edited)[first],
                        format!("{}{text}{}", &head[..start], &tail[end..])
                    );
                }
            }
            if middles == 1 {
                let middle = ordinal_of(&doc, &format!("Start {k}")) + 1;
                let (edited, receipt) = apply(
                    &doc,
                    DocxOperation::DeleteParagraph {
                        anchor: anchor(&doc, middle),
                    },
                    tracked,
                );
                assert!(receipt.steps[0].warnings.is_empty(), "{:?}", receipt.steps);
                took(&edited, 1, tracked);
                // A whole-paragraph rewrite has no range to place it by.
                let error = refusal(
                    &doc,
                    DocxOperation::SetParagraphText {
                        anchor: anchor(&doc, middle),
                        text: "Y".into(),
                    },
                    tracked,
                );
                assert!(error.contains("a positional tab"), "{error}");
            }
        }
        for row in [1, 2] {
            let (edited, receipt) = apply(
                &doc,
                table(row, DocxTableAction::DeleteRows { count: 1 }),
                tracked,
            );
            assert!(receipt.steps[0]
                .warnings
                .iter()
                .all(|w| !w.contains(" with its text")));
            took(&edited, 1, tracked);
        }
        let (edited, receipt) = apply(&doc, table(0, DocxTableAction::DeleteTable {}), tracked);
        assert!(receipt.steps[0]
            .warnings
            .iter()
            .all(|w| !w.contains(" with its text")));
        took(&edited, 2, tracked);

        // The controls refuse, by the symbol and by the tab.
        for (k, held) in [(3, "a symbol"), (4, "a positional tab")] {
            for edit in [span(k, 1, 2, 2, ""), span(k, 1, 7, 0, "")] {
                let error = refusal(&doc, edit, tracked);
                assert!(
                    error.contains(&format!("of the span holds {held}"))
                        || error.contains(&format!("the paragraph contains {held}")),
                    "{error}"
                );
            }
            if tracked {
                let middle = ordinal_of(&doc, &format!("Start {k}")) + 1;
                let error = refusal(
                    &doc,
                    DocxOperation::DeleteParagraph {
                        anchor: anchor(&doc, middle),
                    },
                    true,
                );
                assert!(
                    error.contains(&format!("the paragraph contains {held}")),
                    "{error}"
                );
            }
        }
    }
}
