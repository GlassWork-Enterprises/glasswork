use super::*;
use crate::glass_docx::{DocxCreateSpec, DocxNewParagraph};

fn document() -> DocxDocument {
    DocxDocument::create(&DocxCreateSpec {
        paragraphs: vec![DocxNewParagraph {
            text: "Start é🦀 middle end".into(),
            style: None,
        }],
        ..DocxCreateSpec::default()
    })
    .unwrap()
}

fn transaction(doc: &DocxDocument, edit: DocxOperation, tracked: bool) -> DocxTransaction {
    DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        author: Some("Reviewer".into()),
        date: Some("2026-09-18T00:00:00Z".into()),
        track_changes: tracked,
        edits: vec![edit],
    }
}

#[test]
fn exact_unicode_replacement_is_reopened_and_tracked_review_restores_the_original() {
    for tracked in [false, true] {
        let doc = document();
        let original = doc.revision().clone();
        let tx = transaction(
            &doc,
            DocxOperation::ReplaceTextRange {
                anchor: doc.descriptor().paragraphs[0].anchor.clone(),
                start: 6,
                end: 8,
                expected_text: "é🦀".into(),
                text: "updated".into(),
            },
            tracked,
        );
        let (edited, receipt) = doc.apply(&tx).unwrap();
        assert!(
            receipt.verification.passed,
            "{:?}",
            receipt.verification.checks_failed
        );
        assert!(receipt.preservation.untouched_parts_byte_identical);
        assert_eq!(doc.revision(), &original);
        let text = run_texts(&edited.descriptor().paragraphs[0]);
        assert_eq!(
            text,
            if tracked {
                "Start é🦀updated middle end"
            } else {
                "Start updated middle end"
            }
        );
        if tracked {
            let (rejected, receipt) = edited
                .apply(&transaction(
                    &edited,
                    DocxOperation::RejectChanges {
                        scope: None,
                        by_author: None,
                    },
                    false,
                ))
                .unwrap();
            assert!(receipt.verification.passed);
            assert_eq!(
                run_texts(&rejected.descriptor().paragraphs[0]),
                "Start é🦀 middle end"
            );
        }
    }
}

#[test]
fn exact_comment_preserves_text_and_verifies_selected_run_bounds() {
    let doc = document();
    let tx = transaction(
        &doc,
        DocxOperation::AddCommentTextRange {
            anchor: doc.descriptor().paragraphs[0].anchor.clone(),
            start: 6,
            end: 8,
            expected_text: "é🦀".into(),
            text: "Keep these characters".into(),
        },
        false,
    );
    let (edited, receipt) = doc.apply(&tx).unwrap();
    assert!(
        receipt.verification.passed,
        "{:?}",
        receipt.verification.checks_failed
    );
    let paragraph = &edited.descriptor().paragraphs[0];
    let anchor = receipt.steps[0].anchor.as_ref().unwrap();
    assert_eq!(
        paragraph.runs[anchor.run_start.unwrap()..anchor.run_end.unwrap()]
            .iter()
            .map(|run| run.text.as_str())
            .collect::<String>(),
        "é🦀"
    );
    assert_eq!(run_texts(paragraph), "Start é🦀 middle end");
    assert_eq!(
        edited.descriptor().comments[0].text,
        "Keep these characters"
    );
}

#[test]
fn character_operations_require_revision_identity_and_exact_expected_text() {
    let doc = document();
    let anchor = doc.descriptor().paragraphs[0].anchor.clone();
    let edit = DocxOperation::ReplaceTextRange {
        anchor: anchor.clone(),
        start: 6,
        end: 8,
        expected_text: "é🦀".into(),
        text: "new".into(),
    };
    let mut tx = transaction(&doc, edit, false);
    tx.base_revision = None;
    assert!(doc
        .apply(&tx)
        .err()
        .unwrap()
        .contains("require base_revision"));
    tx.base_revision = Some(doc.revision().clone());
    if let DocxOperation::ReplaceTextRange { expected_text, .. } = &mut tx.edits[0] {
        *expected_text = "wrong".into();
    }
    assert!(doc
        .apply(&tx)
        .err()
        .unwrap()
        .contains("is not the text at [6, 8)"));
    for invalid in [
        DocxAnchor {
            paragraph_id: None,
            ..anchor.clone()
        },
        DocxAnchor {
            run_start: Some(0),
            run_end: Some(1),
            ..anchor
        },
    ] {
        tx.edits = vec![DocxOperation::ReplaceTextRange {
            anchor: invalid,
            start: 6,
            end: 8,
            expected_text: "é🦀".into(),
            text: "new".into(),
        }];
        assert!(doc.apply(&tx).is_err());
    }
}

#[test]
fn a_later_edit_sees_an_earlier_page_break_and_is_told_its_offsets() {
    // Live L32 (run_843158f8): a page break at offset 0, then a format over
    // the paragraph's original offsets. The break is one scalar and leaves
    // the generated id unchanged, so the anchor resolves and the range is
    // one scalar short of the text it was meant to select.
    let doc = document();
    let anchor = doc.descriptor().paragraphs[0].anchor.clone();
    let tx = DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        author: None,
        date: None,
        track_changes: false,
        edits: vec![
            DocxOperation::InsertBreak {
                anchor: anchor.clone(),
                offset: 0,
                kind: DocxBreakKind::Page,
            },
            DocxOperation::FormatTextRange {
                anchor,
                start: 0,
                end: 19,
                expected_text: "Start é🦀 middle end".into(),
                format: DocxRunFormat {
                    bold: Some(true),
                    ..DocxRunFormat::default()
                },
            },
        ],
    };
    let refusal = doc.apply(&tx).unwrap_err();
    assert!(
        refusal.starts_with("edit 2 of 2 (format_text_range)"),
        "{refusal}"
    );
    assert!(refusal.contains("[1, 20)"), "{refusal}");
    assert!(
        !refusal.contains("inspect the paragraph again"),
        "{refusal}"
    );
}

#[test]
fn a_refused_range_names_where_its_expected_text_is() {
    // U+2011 is one scalar that models miscount (live run_9fd2ad73).
    let doc = DocxDocument::create(&DocxCreateSpec {
        paragraphs: vec![DocxNewParagraph {
            text: "The company filed its Form 10\u{2011}K today.".into(),
            style: None,
        }],
        ..DocxCreateSpec::default()
    })
    .unwrap();
    let refusal = |start: usize, end: usize, expected: &str| {
        let edit = DocxOperation::ReplaceTextRange {
            anchor: doc.descriptor().paragraphs[0].anchor.clone(),
            start,
            end,
            expected_text: expected.into(),
            text: "Q".into(),
        };
        doc.apply(&transaction(&doc, edit, false)).unwrap_err()
    };
    let one = refusal(29, 30, "K");
    assert!(
        one.contains(r#"is not the text at [29, 30), which is "\u2011""#),
        "{one}"
    );
    assert!(one.contains("it occurs at [30, 31)"), "{one}");
    assert!(refusal(26, 30, "10\u{2011}K").contains("[27, 31)"));
    // An ASCII hyphen typed for U+2011 must not read the same as the text.
    let ascii = refusal(27, 31, "10-K");
    assert!(
        ascii.contains(r#""10-K" is not the text at [27, 31), which is "10\u2011K""#),
        "{ascii}"
    );
    assert!(refusal(0, 1, "o").contains("it occurs 3 times"));
}
