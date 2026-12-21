//! `insert_formatted_text` through the full apply, surgical save, reopen and
//! verify path, tracked and untracked.

use super::*;
use crate::glass_docx::{
    DocxCreateSpec, DocxDocument, DocxEditReceipt, DocxNewParagraph, DocxOperation, DocxTransaction,
};

const MAIN_PART: &str = "word/document.xml";

fn document(texts: &[&str]) -> DocxDocument {
    DocxDocument::create(&DocxCreateSpec {
        paragraphs: texts
            .iter()
            .map(|text| DocxNewParagraph {
                text: (*text).into(),
                style: None,
            })
            .collect(),
        ..DocxCreateSpec::default()
    })
    .unwrap()
}

fn transaction(doc: &DocxDocument, edits: Vec<DocxOperation>, tracked: bool) -> DocxTransaction {
    DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        author: Some("Paster".into()),
        date: Some("2026-09-30T00:00:00Z".into()),
        track_changes: tracked,
        edits,
    }
}

fn apply(
    doc: &DocxDocument,
    edit: DocxOperation,
    tracked: bool,
) -> (DocxDocument, DocxEditReceipt) {
    let (edited, receipt) = doc.apply(&transaction(doc, vec![edit], tracked)).unwrap();
    assert!(
        receipt.verification.passed,
        "{:?}",
        receipt.verification.checks_failed
    );
    assert!(receipt.preservation.untouched_parts_byte_identical);
    (edited, receipt)
}

fn refused(doc: &DocxDocument, edit: DocxOperation) -> String {
    doc.apply(&transaction(doc, vec![edit], false)).unwrap_err()
}

fn run(text: &str, format: DocxRunFormat) -> DocxTextRun {
    DocxTextRun {
        text: text.into(),
        format,
    }
}

fn bold() -> DocxRunFormat {
    DocxRunFormat {
        bold: Some(true),
        ..DocxRunFormat::default()
    }
}

fn italic() -> DocxRunFormat {
    DocxRunFormat {
        italic: Some(true),
        ..DocxRunFormat::default()
    }
}

/// `<b>a</b> b <i>c</i>`, then underlined and struck text, as a paste
/// sends it.
fn pasted() -> Vec<DocxTextRun> {
    vec![
        run("a", bold()),
        run(" b ", DocxRunFormat::default()),
        run("c", italic()),
        run(
            "d",
            DocxRunFormat {
                underline: Some(true),
                ..DocxRunFormat::default()
            },
        ),
        run(
            "e",
            DocxRunFormat {
                strike: Some(true),
                ..DocxRunFormat::default()
            },
        ),
    ]
}

fn paste(
    doc: &DocxDocument,
    ordinal: usize,
    offset: usize,
    runs: Vec<DocxTextRun>,
    after_objects: Option<usize>,
) -> DocxOperation {
    DocxOperation::InsertFormattedText {
        anchor: doc.descriptor().paragraphs[ordinal].anchor.clone(),
        offset,
        runs,
        after_objects,
    }
}

fn texts(doc: &DocxDocument) -> Vec<String> {
    doc.descriptor()
        .paragraphs
        .iter()
        .map(|paragraph| paragraph.runs.iter().map(|run| run.text.as_str()).collect())
        .collect()
}

/// The first `w:p` of the main part, as written.
fn first_paragraph_xml(doc: &DocxDocument) -> String {
    let package = doc.package().unwrap();
    let xml = package.xml(MAIN_PART).unwrap();
    let span = wml::paragraph_spans(xml).unwrap()[0];
    xml[span.start..span.end].to_string()
}

/// "Hello world" in dark blue 14 pt, so the caret's face is visible in
/// every pasted run.
fn faced() -> DocxDocument {
    let doc = document(&["Hello world", "After"]);
    let (faced, _) = apply(
        &doc,
        DocxOperation::FormatTextRange {
            anchor: doc.descriptor().paragraphs[0].anchor.clone(),
            start: 0,
            end: 11,
            expected_text: "Hello world".into(),
            format: DocxRunFormat {
                color: Some("1F4E79".into()),
                font_size_half_points: Some(28),
                ..DocxRunFormat::default()
            },
        },
        false,
    );
    faced
}

const FACE: &str = r#"<w:color w:val="1F4E79"/><w:sz w:val="28"/><w:szCs w:val="28"/>"#;

#[test]
fn insert_formatted_text_writes_each_run_in_the_carets_face_with_its_own_format() {
    let doc = faced();
    let (edited, receipt) = apply(&doc, paste(&doc, 0, 6, pasted(), None), false);
    assert_eq!(texts(&edited), ["Hello a b cdeworld", "After"]);
    // The run the caret split keeps its properties and its text element's
    // attributes on both sides; each pasted
    // run is the face with its format placed in schema order.
    assert_eq!(
        first_paragraph_xml(&edited),
        format!(
            r#"<w:p><w:r><w:rPr>{FACE}</w:rPr><w:t xml:space="preserve">Hello </w:t></w:r><w:r><w:rPr><w:b/>{FACE}</w:rPr><w:t>a</w:t></w:r><w:r><w:rPr>{FACE}</w:rPr><w:t xml:space="preserve"> b </w:t></w:r><w:r><w:rPr><w:i/>{FACE}</w:rPr><w:t>c</w:t></w:r><w:r><w:rPr>{FACE}<w:u w:val="single"/></w:rPr><w:t>d</w:t></w:r><w:r><w:rPr><w:strike/>{FACE}</w:rPr><w:t>e</w:t></w:r><w:r><w:rPr>{FACE}</w:rPr><w:t xml:space="preserve">world</w:t></w:r></w:p>"#
        )
    );
    let runs = &edited.descriptor().paragraphs[0].runs;
    let flags: Vec<_> = runs
        .iter()
        .map(|run| (run.bold, run.italic, run.underline, run.strike))
        .collect();
    assert_eq!(
        flags,
        [
            (false, false, false, false),
            (true, false, false, false),
            (false, false, false, false),
            (false, true, false, false),
            (false, false, true, false),
            (false, false, false, true),
            (false, false, false, false),
        ]
    );
    assert!(
        runs.iter()
            .all(|run| run.color.as_deref() == Some("1F4E79")
                && run.font_size_half_points == Some(28))
    );
    let step = &receipt.steps[0];
    assert_eq!(step.op, "insert_formatted_text");
    assert!(!step.tracked);
    let anchor = step.anchor.as_ref().unwrap();
    assert_eq!((anchor.run_start, anchor.run_end), (Some(1), Some(6)));
    assert!(
        step.detail.contains("5 of the 5 pasted runs"),
        "{}",
        step.detail
    );
}

/// A property the format sets replaces the face's, and one it switches off
/// is written off, so it overrides what the caret's text had.
#[test]
fn a_format_replaces_and_switches_off_what_the_face_had() {
    let doc = faced();
    let (edited, _) = apply(
        &doc,
        paste(
            &doc,
            0,
            5,
            vec![run(
                "!",
                DocxRunFormat {
                    color: Some("c00000".into()),
                    bold: Some(false),
                    ..DocxRunFormat::default()
                },
            )],
            None,
        ),
        false,
    );
    let pasted = &edited.descriptor().paragraphs[0].runs[1];
    assert_eq!(pasted.text, "!");
    assert_eq!(pasted.color.as_deref(), Some("C00000"));
    assert_eq!(pasted.font_size_half_points, Some(28));
    assert!(first_paragraph_xml(&edited).contains(
        r#"<w:r><w:rPr><w:b w:val="0"/><w:color w:val="C00000"/><w:sz w:val="28"/><w:szCs w:val="28"/></w:rPr><w:t>!</w:t></w:r>"#
    ));
}

/// Tracked, one insertion holds every run and no formatting change is
/// recorded for new text: accepting keeps the formats, rejecting removes
/// the paste whole.
#[test]
fn tracked_formatted_text_is_one_insertion_that_accepts_and_rejects_whole() {
    let doc = document(&["Hello world"]);
    let (tracked, receipt) = apply(&doc, paste(&doc, 0, 6, pasted(), None), true);
    assert!(receipt.steps[0].tracked);
    assert!(
        receipt.steps[0].detail.contains("each inserted by Paster"),
        "{}",
        receipt.steps[0].detail
    );
    assert_eq!(tracked.descriptor().structure.tracked_change_count, 1);
    let xml = first_paragraph_xml(&tracked);
    assert_eq!(xml.matches("<w:ins ").count(), 1, "{xml}");
    assert!(!xml.contains("rPrChange"), "{xml}");
    assert!(xml.contains(
        r#"<w:r><w:rPr><w:b/></w:rPr><w:t>a</w:t></w:r><w:r><w:t xml:space="preserve"> b </w:t></w:r><w:r><w:rPr><w:i/></w:rPr><w:t>c</w:t></w:r>"#
    ), "{xml}");

    let review = |verb: fn(Option<DocxAnchor>, Option<String>) -> DocxOperation| {
        apply(&tracked, verb(None, None), false).0
    };
    let accepted = review(|scope, by_author| DocxOperation::AcceptChanges { scope, by_author });
    assert_eq!(texts(&accepted), ["Hello a b cdeworld"]);
    assert_eq!(accepted.descriptor().structure.tracked_change_count, 0);
    let runs = &accepted.descriptor().paragraphs[0].runs;
    assert!(runs[1].bold && runs[3].italic && runs[4].underline && runs[5].strike);
    let rejected = review(|scope, by_author| DocxOperation::RejectChanges { scope, by_author });
    assert_eq!(texts(&rejected), ["Hello world"]);
    assert_eq!(rejected.descriptor().structure.tracked_change_count, 0);
}

/// A note mark is no text, so `after_objects` says which side of it the
/// paste goes, as for `insert_text`.
#[test]
fn a_paste_beside_a_note_mark_lands_on_the_side_asked_for() {
    let doc =
        DocxDocument::open(include_bytes!("../../fixtures/docx/report.docx").to_vec()).unwrap();
    let ordinal = doc
        .descriptor()
        .paragraphs
        .iter()
        .position(|paragraph| paragraph.text == "Footnoted claim.")
        .unwrap();
    let (edited, _) = apply(
        &doc,
        paste(&doc, ordinal, 16, vec![run(" More.", bold())], Some(1)),
        false,
    );
    let xml = edited
        .package()
        .unwrap()
        .xml(MAIN_PART)
        .unwrap()
        .to_string();
    assert!(xml.contains(
        r#"<w:footnoteReference w:id="1"/></w:r><w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve"> More.</w:t></w:r>"#
    ), "{xml}");
    let error = refused(
        &doc,
        paste(&doc, ordinal, 16, vec![run(" More.", bold())], Some(2)),
    );
    assert!(error.contains("after_objects 2"), "{error}");
}

/// Both copies of a text box Word saved twice take the same paste.
#[test]
fn a_paste_reaches_both_copies_of_a_twice_saved_text_box() {
    let doc = DocxDocument::open(
        include_bytes!("../../fixtures/docx/alternatecontent-textbox.docx").to_vec(),
    )
    .unwrap();
    let (edited, receipt) = apply(
        &doc,
        paste(&doc, 2, 0, vec![run("Q3: ", bold())], None),
        false,
    );
    let paragraphs = &edited.descriptor().paragraphs;
    assert!(
        paragraphs[2].text.starts_with("Q3: Revenue"),
        "{}",
        paragraphs[2].text
    );
    assert_eq!(paragraphs[2].runs, paragraphs[6].runs);
    assert!(paragraphs[6].runs[0].bold);
    assert_eq!(receipt.verification.checks_run, 4);
}

#[test]
fn insert_formatted_text_refuses_what_it_would_not_write_as_asked() {
    let doc = document(&["Hello world"]);
    let cases: Vec<(Vec<DocxTextRun>, &str)> = vec![
        (Vec::new(), "1 to 200 runs; got 0"),
        (
            vec![run("x", DocxRunFormat::default()); MAX_RUNS + 1],
            "1 to 200 runs; got 201",
        ),
        (
            vec![run("a", bold()), run("", italic())],
            "run 2 has no text",
        ),
        (
            vec![run("a\u{85}b", bold())],
            "run 1 holds a control character",
        ),
        (
            vec![run(&"x".repeat(MAX_CHARS + 1), DocxRunFormat::default())],
            "at most 20000 characters",
        ),
        (
            vec![run(
                "a",
                DocxRunFormat {
                    color: Some("red".into()),
                    ..DocxRunFormat::default()
                },
            )],
            "run 1: color must be",
        ),
    ];
    for (runs, expected) in cases {
        let error = refused(&doc, paste(&doc, 0, 5, runs, None));
        assert!(error.contains(expected), "{expected}: {error}");
    }
    // Tabs and line breaks are text; 200 runs and 20,000 characters fit.
    let (edited, _) = apply(
        &doc,
        paste(&doc, 0, 5, vec![run("\tone\ntwo", bold())], None),
        false,
    );
    assert_eq!(texts(&edited), ["Hello\tone\ntwo world"]);
    let most = vec![run(&"y".repeat(100), italic()); MAX_RUNS];
    let (edited, _) = apply(&doc, paste(&doc, 0, 0, most, None), false);
    assert_eq!(edited.descriptor().paragraphs[0].runs.len(), MAX_RUNS + 1);
    // Offsets are character offsets: a paragraph identity and a revision.
    let mut unguarded = transaction(&doc, vec![paste(&doc, 0, 5, pasted(), None)], false);
    unguarded.base_revision = None;
    assert!(doc
        .apply(&unguarded)
        .unwrap_err()
        .contains("require base_revision"));
    let error = refused(&doc, paste(&doc, 0, 12, pasted(), None));
    assert!(error.contains("exceeds"), "{error}");
}

/// The check reads each pasted run back: a run that lost its format, its
/// attribution or its place fails it.
#[test]
fn the_check_fails_a_run_that_does_not_read_as_pasted() {
    let doc = document(&["Hello world"]);
    let (edited, _) = apply(&doc, paste(&doc, 0, 6, pasted(), None), false);
    let expectation = |runs: Vec<DocxTextRun>, author: Option<&str>, run_index| Expectation {
        part: MAIN_PART.into(),
        part_ordinal: 0,
        run_index,
        full_text: "Hello a b cdeworld".into(),
        runs,
        author: author.map(str::to_string),
    };
    let reopened = edited.descriptor();
    assert!(check(&expectation(pasted(), None, 1), reopened).0);
    let mut unbolded = pasted();
    unbolded[0].format = italic();
    // Every run reads as pasted, but the paragraph does not read with the
    // paste at the caret.
    let misread = Expectation {
        full_text: "Hello a b cdeworld!".into(),
        ..expectation(pasted(), None, 1)
    };
    for (wrong, why) in [
        (expectation(unbolded, None, 1), "a format the run lacks"),
        (
            expectation(pasted(), Some("Paster"), 1),
            "an author on untracked text",
        ),
        (expectation(pasted(), None, 2), "the wrong first run"),
        (misread, "a paragraph that reads otherwise"),
    ] {
        let (passed, _, detail) = check(&wrong, reopened);
        assert!(!passed, "{why}: {detail}");
    }
}
