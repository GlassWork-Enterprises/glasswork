//! Text XML 1.0 cannot hold, and a carriage return, is refused by name before
//! anything is written, in every free-text field of every operation, the
//! transaction's author and date, and a new document's spec; C1 controls and
//! DEL still write as before.

use super::super::package::{self, PartPatches};
use super::super::wml::forbidden_xml_char;
use crate::glass_docx::{
    DocxAnchor, DocxCreateSpec, DocxDocument, DocxFieldSpec, DocxFirstPageHeader,
    DocxHeaderFooterKind, DocxImageFormat, DocxImageSpec, DocxNewParagraph, DocxNoteKind,
    DocxOperation, DocxRunFormat, DocxTableSpec, DocxTextPoint, DocxTextRun, DocxTransaction,
};

const MAIN: &str = "word/document.xml";

fn document(paragraphs: &[&str]) -> DocxDocument {
    DocxDocument::create(&spec(paragraphs)).unwrap()
}

fn spec(paragraphs: &[&str]) -> DocxCreateSpec {
    DocxCreateSpec {
        paragraphs: paragraphs
            .iter()
            .map(|text| DocxNewParagraph {
                text: (*text).into(),
                style: None,
            })
            .collect(),
        ..DocxCreateSpec::default()
    }
}

fn anchor(doc: &DocxDocument, ordinal: usize) -> DocxAnchor {
    doc.descriptor().paragraphs[ordinal].anchor.clone()
}

fn transaction(doc: &DocxDocument, edits: Vec<DocxOperation>) -> DocxTransaction {
    DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        track_changes: false,
        author: Some("GlassWork QA".into()),
        date: Some("2026-10-01T09:00:00Z".into()),
        edits,
    }
}

fn texts(doc: &DocxDocument) -> Vec<String> {
    doc.descriptor()
        .paragraphs
        .iter()
        .map(|paragraph| paragraph.text.clone())
        .collect()
}

fn image(alt_text: &str) -> DocxImageSpec {
    DocxImageSpec {
        bytes: Vec::new(),
        format: DocxImageFormat::Png,
        width_twips: 1440,
        height_twips: 1440,
        alt_text: alt_text.into(),
    }
}

#[test]
fn the_predicate_is_xml_1_0_char() {
    for forbidden in [
        '\u{0}', '\u{8}', '\u{b}', '\u{c}', '\u{e}', '\u{1f}', '\u{fffe}', '\u{ffff}',
    ] {
        assert_eq!(
            forbidden_xml_char(&format!("a{forbidden}b")),
            Some(forbidden),
            "U+{:04X}",
            u32::from(forbidden)
        );
    }
    for legal in [
        '\t',
        '\n',
        '\r',
        ' ',
        '\u{7f}',
        '\u{80}',
        '\u{85}',
        '\u{9f}',
        '\u{d7ff}',
        '\u{e000}',
        '\u{fffd}',
        '\u{10000}',
        '\u{10ffff}',
    ] {
        assert_eq!(
            forbidden_xml_char(&format!("a{legal}b")),
            None,
            "U+{:04X}",
            u32::from(legal)
        );
    }
}

/// One edit per free-text field, `bad` placed in that field alone, and the
/// field path the refusal must name.
fn every_field(doc: &DocxDocument, bad: &str) -> Vec<(DocxOperation, &'static str)> {
    let first = anchor(doc, 0);
    let second = anchor(doc, 1);
    let with = |text: &str| format!("x{text}y");
    let run = |text: &str, font: Option<&str>| DocxTextRun {
        text: text.into(),
        format: DocxRunFormat {
            font_family: font.map(str::to_string),
            ..DocxRunFormat::default()
        },
    };
    vec![
        (
            DocxOperation::SetParagraphText {
                anchor: first.clone(),
                text: with(bad),
            },
            "text",
        ),
        (
            DocxOperation::ReplaceTextRange {
                anchor: first.clone(),
                start: 0,
                end: 5,
                expected_text: "Alpha".into(),
                text: with(bad),
            },
            "text",
        ),
        (
            DocxOperation::ReplaceAllText {
                find: "Alpha".into(),
                replace: with(bad),
                match_case: false,
                whole_word: false,
                scope: None,
                max_replacements: None,
            },
            "replace",
        ),
        (
            DocxOperation::ReplaceTextSpan {
                start: DocxTextPoint {
                    anchor: first.clone(),
                    offset: 5,
                },
                end: DocxTextPoint {
                    anchor: second.clone(),
                    offset: 5,
                },
                expected_text: " text.\nBravo".into(),
                text: with(bad),
            },
            "text",
        ),
        (
            DocxOperation::InsertText {
                anchor: first.clone(),
                offset: 5,
                text: with(bad),
                after_objects: None,
            },
            "text",
        ),
        (
            DocxOperation::InsertFormattedText {
                anchor: first.clone(),
                offset: 5,
                runs: vec![run("ok", None), run(&with(bad), None)],
                after_objects: None,
            },
            "runs[1].text",
        ),
        (
            DocxOperation::InsertFormattedText {
                anchor: first.clone(),
                offset: 5,
                runs: vec![run("ok", Some(&with(bad)))],
                after_objects: None,
            },
            "runs[0].format.font_family",
        ),
        (
            DocxOperation::FormatTextRange {
                anchor: first.clone(),
                start: 0,
                end: 5,
                expected_text: "Alpha".into(),
                format: DocxRunFormat {
                    font_family: Some(with(bad)),
                    ..DocxRunFormat::default()
                },
            },
            "format.font_family",
        ),
        (
            DocxOperation::InsertImage {
                after: None,
                before: None,
                image: image(&with(bad)),
            },
            "image.alt_text",
        ),
        (
            DocxOperation::ReplaceImage {
                anchor: first.clone(),
                image: image(&with(bad)),
                placement_index: None,
            },
            "image.alt_text",
        ),
        (
            DocxOperation::SetHeaderFooterImage {
                kind: DocxHeaderFooterKind::Header,
                variant: Default::default(),
                section: None,
                image: image(&with(bad)),
            },
            "image.alt_text",
        ),
        (
            DocxOperation::SetImageProperties {
                anchor: first.clone(),
                placement_index: 0,
                size_twips: None,
                alt_text: Some(with(bad)),
                offset_twips: None,
            },
            "alt_text",
        ),
        (
            DocxOperation::InsertHyperlink {
                anchor: first.clone(),
                start: 0,
                end: 5,
                expected_text: "Alpha".into(),
                url: format!("https://example.com/{}", with(bad)),
            },
            "url",
        ),
        (
            DocxOperation::InsertNote {
                kind: DocxNoteKind::Footnote,
                anchor: first.clone(),
                offset: 5,
                text: with(bad),
            },
            "text",
        ),
        (
            DocxOperation::InsertField {
                anchor: first.clone(),
                offset: 5,
                field: DocxFieldSpec::Date {
                    format: format!("yyyy'{}'", with(bad)),
                    result: "2026".into(),
                },
            },
            "field.format",
        ),
        (
            DocxOperation::InsertField {
                anchor: first.clone(),
                offset: 5,
                field: DocxFieldSpec::Date {
                    format: "yyyy".into(),
                    result: with(bad),
                },
            },
            "field.result",
        ),
        (
            DocxOperation::SetHeaderFooter {
                kind: DocxHeaderFooterKind::Footer,
                text: with(bad),
                page_number: false,
                alignment: None,
                variant: Default::default(),
                section: None,
                lines: Vec::new(),
                page_count: false,
            },
            "text",
        ),
        (
            DocxOperation::SetHeaderFooter {
                kind: DocxHeaderFooterKind::Footer,
                text: String::new(),
                page_number: false,
                alignment: None,
                variant: Default::default(),
                section: None,
                lines: vec!["ok".into(), with(bad)],
                page_count: false,
            },
            "lines[1]",
        ),
        (
            DocxOperation::InsertParagraph {
                after: Some(first.clone()),
                text: with(bad),
                style: None,
            },
            "text",
        ),
        (
            DocxOperation::InsertTable {
                after: Some(first.clone()),
                table: DocxTableSpec {
                    rows: vec![vec!["a".into(), "b".into()], vec!["c".into(), with(bad)]],
                    header_rows: 0,
                    column_widths_twips: None,
                },
            },
            "table.rows[1][1]",
        ),
        (
            DocxOperation::AddComment {
                anchor: first.clone(),
                text: with(bad),
            },
            "text",
        ),
        (
            DocxOperation::AddCommentTextRange {
                anchor: first,
                start: 0,
                end: 5,
                expected_text: "Alpha".into(),
                text: with(bad),
            },
            "text",
        ),
        (
            DocxOperation::ReplyComment {
                parent_id: "0".into(),
                text: with(bad),
            },
            "text",
        ),
    ]
}

#[test]
fn every_free_text_field_refuses_what_xml_cannot_hold_by_name() {
    let doc = document(&["Alpha text.", "Bravo text."]);
    for (bad, code) in [("\u{1}", "U+0001"), ("\u{ffff}", "U+FFFF")] {
        for (edit, field) in every_field(&doc, bad) {
            let name = format!("{edit:?}");
            let error = doc.apply(&transaction(&doc, vec![edit])).unwrap_err();
            let expected = format!("{field} holds {code}, a character XML 1.0 cannot hold");
            assert!(error.contains(&expected), "{name}\n{error}");
            assert!(error.starts_with("edit 1 of 1 ("), "{error}");
        }
    }
}

/// XML holds a raw CR, but every XML reader turns it into a line feed that
/// Word and LibreOffice show and save as a space (contract version 21).
#[test]
fn every_free_text_field_refuses_a_carriage_return_by_name() {
    let doc = document(&["Alpha text.", "Bravo text."]);
    for bad in ["\r", "\r\n"] {
        for (edit, field) in every_field(&doc, bad) {
            let expected = format!(
                "edit 1 of 1 ({}): {field} holds a carriage return (U+000D), which Word and \
                 LibreOffice show and save as a space",
                edit.name()
            );
            let error = doc.apply(&transaction(&doc, vec![edit])).unwrap_err();
            assert!(error.starts_with(&expected), "{error}");
        }
    }
}

#[test]
fn a_refusal_names_the_edit_and_writes_nothing() {
    let doc = document(&["Alpha text.", "Bravo text."]);
    let edits = vec![
        DocxOperation::InsertText {
            anchor: anchor(&doc, 0),
            offset: 0,
            text: "Fine. ".into(),
            after_objects: None,
        },
        DocxOperation::InsertText {
            anchor: anchor(&doc, 1),
            offset: 0,
            text: "Bad\u{b}".into(),
            after_objects: None,
        },
    ];
    let error = doc.apply(&transaction(&doc, edits)).unwrap_err();
    assert!(
        error.starts_with("edit 2 of 2 (insert_text): text holds U+000B"),
        "{error}"
    );
}

#[test]
fn the_author_and_date_must_be_xml_text_even_when_unwritten() {
    let doc = document(&["Alpha text."]);
    let edit = || DocxOperation::InsertText {
        anchor: anchor(&doc, 0),
        offset: 0,
        text: "Fine. ".into(),
        after_objects: None,
    };
    for track_changes in [true, false] {
        let mut author = transaction(&doc, vec![edit()]);
        author.track_changes = track_changes;
        author.author = Some("Reviewer\u{1}".into());
        let error = doc.apply(&author).unwrap_err();
        assert!(error.starts_with("author holds U+0001"), "{error}");
        let mut date = transaction(&doc, vec![edit()]);
        date.track_changes = track_changes;
        date.date = Some("2026-10-01\u{ffff}".into());
        let error = doc.apply(&date).unwrap_err();
        assert!(error.starts_with("date holds U+FFFF"), "{error}");
        let mut author = transaction(&doc, vec![edit()]);
        author.track_changes = track_changes;
        author.author = Some("Reviewer\r".into());
        let error = doc.apply(&author).unwrap_err();
        assert!(
            error.starts_with("author holds a carriage return"),
            "{error}"
        );
    }
}

#[test]
fn a_new_document_refuses_what_xml_cannot_hold_by_name() {
    let header = |text: &str| DocxFirstPageHeader {
        text: Some(text.into()),
        image: None,
    };
    let cases = |bad: &str| -> Vec<(DocxCreateSpec, &str)> {
        vec![
            (
                DocxCreateSpec {
                    title: Some(format!("Title{bad}")),
                    ..spec(&["ok"])
                },
                "title",
            ),
            (
                DocxCreateSpec {
                    creator: Some(format!("Creator{bad}")),
                    ..spec(&["ok"])
                },
                "creator",
            ),
            (
                DocxCreateSpec {
                    created: Some(format!("2026{bad}")),
                    ..spec(&["ok"])
                },
                "created",
            ),
            (spec(&["ok", &format!("bad{bad}")]), "paragraphs[1].text"),
            (
                DocxCreateSpec {
                    first_page_header: Some(header(&format!("Header{bad}"))),
                    ..spec(&["ok"])
                },
                "first_page_header.text",
            ),
        ]
    };
    for (bad, refusal) in [("\u{1}", "holds U+0001"), ("\r", "holds a carriage return")] {
        for (spec, field) in cases(bad) {
            let error = DocxDocument::create(&spec).unwrap_err();
            assert!(
                error.starts_with(&format!("{field} {refusal}")),
                "{field}: {error}"
            );
        }
    }
}

/// C1 controls and DEL are legal XML 1.0 and readers keep them: the older
/// operations keep writing them, so a row written before the check replays
/// to the same bytes.
#[test]
fn legal_controls_still_write_through_the_older_operations() {
    let doc = document(&["Alpha text.", "Bravo text."]);
    let legal = "\u{85}\u{92}\u{7f}";
    let edits = vec![
        DocxOperation::InsertText {
            anchor: anchor(&doc, 0),
            offset: 5,
            text: legal.into(),
            after_objects: None,
        },
        DocxOperation::SetParagraphText {
            anchor: anchor(&doc, 1),
            text: format!("Bravo{legal}"),
        },
    ];
    let (edited, receipt) = doc.apply(&transaction(&doc, edits)).unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    assert_eq!(
        texts(&edited),
        [format!("Alpha{legal} text."), format!("Bravo{legal}")]
    );
    let xml = edited.package().unwrap().xml(MAIN).unwrap().to_string();
    assert_eq!(forbidden_xml_char(&xml), None);
}

/// A document an older build already wrote U+0001 or a carriage return into
/// stays repairable: `expected_text` is matched against the document, never
/// written.
#[test]
fn a_matched_field_may_name_a_character_an_older_build_wrote() {
    for written in ["\u{1}", "\r"] {
        let doc = document(&["placeholder"]);
        let xml = doc.package().unwrap().xml(MAIN).unwrap().to_string();
        let corrupt = xml.replace("placeholder", &format!("Bad{written}text"));
        let patches: PartPatches = [(MAIN.to_string(), Some(corrupt.into_bytes()))]
            .into_iter()
            .collect();
        let doc = DocxDocument::open(package::save_patched(doc.source_bytes(), &patches).unwrap())
            .unwrap();
        assert_eq!(texts(&doc), [format!("Bad{written}text")]);
        let edit = DocxOperation::ReplaceTextRange {
            anchor: anchor(&doc, 0),
            start: 3,
            end: 4,
            expected_text: written.into(),
            text: " ".into(),
        };
        let (repaired, receipt) = doc.apply(&transaction(&doc, vec![edit])).unwrap();
        assert!(receipt.verification.passed, "{receipt:?}");
        assert_eq!(texts(&repaired), ["Bad text"]);
    }
}
