//! `replace_text_span` against Word for Mac's saves of the same edits
//! (`fixtures/docx/native-word/span-type.docx`, `span-tracked-type.docx`,
//! `span-tracked-delete.docx`, `span-delete.docx`): the joined paragraph,
//! the tracked shape, accept and reject of both writers' output, the
//! ordinal shift for earlier steps, and every refusal by name.

use quick_xml::events::Event;
use quick_xml::Reader;

use super::super::package::{self, PartPatches};
use super::super::{
    DocxAnchor, DocxCreateSpec, DocxDocument, DocxEditReceipt, DocxFirstPageHeader,
    DocxNewParagraph, DocxOperation, DocxTextPoint, DocxTransaction,
};

const MAIN: &str = "word/document.xml";
const SECTION: &str = r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr>"#;
/// The oracle's source: the first paragraph centred with its mark bold, the
/// third right-aligned and indented with its mark italic.
const ALPHA: &str = r#"<w:p><w:pPr><w:spacing w:after="240"/><w:jc w:val="center"/><w:rPr><w:b/></w:rPr></w:pPr><w:r><w:t>Alpha paragraph text.</w:t></w:r></w:p>"#;
const BRAVO: &str = r#"<w:p><w:r><w:t>Bravo paragraph text.</w:t></w:r></w:p>"#;
const CHARLIE: &str = r#"<w:p><w:pPr><w:ind w:left="720"/><w:jc w:val="right"/><w:rPr><w:i/></w:rPr></w:pPr><w:r><w:t>Charlie paragraph text.</w:t></w:r></w:p>"#;
const DELTA: &str = r#"<w:p><w:r><w:t>Delta paragraph text.</w:t></w:r></w:p>"#;
const ALPHA_PROPERTIES: &str =
    r#"<w:pPr><w:spacing w:after="240"/><w:jc w:val="center"/><w:rPr><w:b/></w:rPr></w:pPr>"#;
const CHARLIE_PROPERTIES: &str =
    r#"<w:pPr><w:ind w:left="720"/><w:jc w:val="right"/><w:rPr><w:i/></w:rPr></w:pPr>"#;
/// What Word left on the joined paragraph: Alpha's properties, Charlie's mark.
const JOINED_PROPERTIES: &str =
    r#"<w:pPr><w:spacing w:after="240"/><w:jc w:val="center"/><w:rPr><w:i/></w:rPr></w:pPr>"#;

fn created(paragraphs: &[&str]) -> DocxDocument {
    DocxDocument::create(&DocxCreateSpec {
        paragraphs: paragraphs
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

fn fixture(name: &str) -> DocxDocument {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/docx")
        .join(name);
    DocxDocument::open(std::fs::read(path).unwrap()).unwrap()
}

fn xml(doc: &DocxDocument) -> String {
    doc.package().unwrap().xml(MAIN).unwrap().to_string()
}

fn with_body(body: &str) -> DocxDocument {
    let doc = created(&["placeholder"]);
    let xml = xml(&doc);
    let start = xml.find("<w:body>").unwrap() + "<w:body>".len();
    let end = xml.find("</w:body>").unwrap();
    let patches: PartPatches = [(
        MAIN.to_string(),
        Some(format!("{}{body}{SECTION}{}", &xml[..start], &xml[end..]).into_bytes()),
    )]
    .into_iter()
    .collect();
    DocxDocument::open(package::save_patched(doc.source_bytes(), &patches).unwrap()).unwrap()
}

fn source() -> DocxDocument {
    with_body(&[ALPHA, BRAVO, CHARLIE, DELTA].concat())
}

fn transaction(doc: &DocxDocument, edits: Vec<DocxOperation>, tracked: bool) -> DocxTransaction {
    DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        author: Some("GlassWork QA".into()),
        date: Some("2026-09-30T14:32:00Z".into()),
        track_changes: tracked,
        edits,
    }
}

fn applied(
    doc: &DocxDocument,
    edits: Vec<DocxOperation>,
    tracked: bool,
) -> (DocxDocument, DocxEditReceipt) {
    let (edited, receipt) = doc.apply(&transaction(doc, edits, tracked)).unwrap();
    assert!(
        receipt.verification.passed,
        "{:?}",
        receipt.verification.checks_failed
    );
    assert!(receipt.preservation.untouched_parts_byte_identical);
    (edited, receipt)
}

fn refused(doc: &DocxDocument, edit: DocxOperation, tracked: bool) -> String {
    doc.apply(&transaction(doc, vec![edit], tracked))
        .unwrap_err()
}

fn main_paragraphs(doc: &DocxDocument) -> Vec<&super::super::DocxParagraph> {
    doc.descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == MAIN)
        .collect()
}

fn anchor(doc: &DocxDocument, ordinal: usize) -> DocxAnchor {
    main_paragraphs(doc)[ordinal].anchor.clone()
}

fn texts(doc: &DocxDocument) -> Vec<String> {
    main_paragraphs(doc)
        .iter()
        .map(|paragraph| paragraph.runs.iter().map(|run| run.text.as_str()).collect())
        .collect()
}

fn span(
    doc: &DocxDocument,
    (first, from): (usize, usize),
    (last, to): (usize, usize),
    expected_text: &str,
    text: &str,
) -> DocxOperation {
    DocxOperation::ReplaceTextSpan {
        start: DocxTextPoint {
            anchor: anchor(doc, first),
            offset: from,
        },
        end: DocxTextPoint {
            anchor: anchor(doc, last),
            offset: to,
        },
        expected_text: expected_text.into(),
        text: text.into(),
    }
}

/// Mid-"Alpha" (after "Alpha ") to mid-"Charlie" (after "Charlie "), the
/// oracle's selection.
fn oracle_span(doc: &DocxDocument, text: &str) -> DocxOperation {
    span(
        doc,
        (0, 6),
        (2, 8),
        "paragraph text.\nBravo paragraph text.\nCharlie ",
        text,
    )
}

/// Drop what differs between two writers of the same markup: revision
/// ids, authors, dates and Word's editing-session ids.
fn normalized(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(at) = rest.find(' ') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let name_end = rest
            .find("=\"")
            .filter(|end| !rest[1..*end].contains([' ', '>', '<']));
        match name_end {
            Some(name_end) => {
                let name = &rest[1..name_end];
                let value_end = name_end + 2 + rest[name_end + 2..].find('"').unwrap() + 1;
                if !(matches!(name, "w:id" | "w:author" | "w:date" | "w16du:dateUtc")
                    || name.starts_with("w:rsid"))
                {
                    out.push_str(&rest[..value_end]);
                }
                rest = &rest[value_end..];
            }
            None => {
                out.push(' ');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Each main paragraph's `w:pPr`, normalized ("" without one).
fn properties(doc: &DocxDocument) -> Vec<String> {
    let xml = xml(doc);
    super::super::wml::paragraph_spans(&xml)
        .unwrap()
        .iter()
        .map(|span| {
            super::super::wml::properties_of(&xml[span.start..span.end])
                .unwrap()
                .map(|properties| normalized(&properties))
                .unwrap_or_default()
        })
        .collect()
}

/// Each main paragraph's runs, text and revision elements, in order.
fn skeletons(doc: &DocxDocument) -> Vec<String> {
    let xml = xml(doc);
    super::super::wml::paragraph_spans(&xml)
        .unwrap()
        .iter()
        .map(|span| skeleton(&xml[span.start..span.end]))
        .collect()
}

fn skeleton(xml: &str) -> String {
    const KEPT: [&str; 7] = ["p", "r", "t", "delText", "ins", "del", "pPrChange"];
    let mut reader = Reader::from_str(xml);
    let mut out = String::new();
    let mut open: Vec<bool> = Vec::new();
    loop {
        match reader.read_event().unwrap() {
            Event::Start(element) => {
                let name = String::from_utf8_lossy(element.local_name().as_ref()).into_owned();
                let kept = KEPT.contains(&name.as_str());
                if kept {
                    out.push_str(&format!("{name}["));
                }
                open.push(kept);
            }
            Event::Empty(element) => {
                let name = String::from_utf8_lossy(element.local_name().as_ref()).into_owned();
                if KEPT.contains(&name.as_str()) {
                    out.push_str(&format!("{name}[]"));
                }
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) if open.last() == Some(&true) => {
                out.push_str(&crate::glass_docx::event_text(&event).unwrap());
            }
            Event::End(_) => {
                if open.pop().unwrap_or(false) {
                    out.push(']');
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    out
}

fn review(doc: &DocxDocument, accept: bool) -> DocxDocument {
    let edit = if accept {
        DocxOperation::AcceptChanges {
            scope: None,
            by_author: None,
        }
    } else {
        DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        }
    };
    applied(doc, vec![edit], false).0
}

const ORIGINAL: [&str; 4] = [
    "Alpha paragraph text.",
    "Bravo paragraph text.",
    "Charlie paragraph text.",
    "Delta paragraph text.",
];

#[test]
fn typing_over_three_paragraphs_joins_them_as_word_does() {
    let source = source();
    let (edited, receipt) = applied(&source, vec![oracle_span(&source, "x")], false);
    assert_eq!(
        texts(&edited),
        ["Alpha xparagraph text.", "Delta paragraph text."]
    );
    assert_eq!(properties(&edited)[0], JOINED_PROPERTIES);
    let word = fixture("native-word/span-type.docx");
    assert_eq!(texts(&edited), texts(&word));
    assert_eq!(properties(&edited), properties(&word));
    let step = &receipt.steps[0];
    assert_eq!(step.op, "replace_text_span");
    assert!(step.verified && !step.tracked, "{step:?}");
    assert!(
        step.detail
            .contains(r#"reads "Alpha xparagraph text." with the first paragraph's formatting"#),
        "{}",
        step.detail
    );
    assert_eq!(
        step.anchor.as_ref().unwrap().paragraph_id,
        anchor(&edited, 0).paragraph_id
    );
}

#[test]
fn replaces_across_two_and_four_paragraphs_and_at_the_edges() {
    let source = source();
    // Two adjacent paragraphs: Bravo's tail and Charlie's head.
    let (two, _) = applied(
        &source,
        vec![span(
            &source,
            (1, 5),
            (2, 7),
            " paragraph text.\nCharlie",
            " and",
        )],
        false,
    );
    assert_eq!(
        texts(&two),
        [ORIGINAL[0], "Bravo and paragraph text.", ORIGINAL[3]]
    );
    // Bravo had no properties; Charlie's mark (italic) survives.
    assert_eq!(properties(&two)[1], "<w:pPr><w:rPr><w:i/></w:rPr></w:pPr>");
    // Four paragraphs, deleted without typing.
    let (four, _) = applied(
        &source,
        vec![span(
            &source,
            (0, 6),
            (3, 6),
            "paragraph text.\nBravo paragraph text.\nCharlie paragraph text.\nDelta ",
            "",
        )],
        false,
    );
    assert_eq!(texts(&four), ["Alpha paragraph text."]);
    assert_eq!(
        properties(&four)[0],
        r#"<w:pPr><w:spacing w:after="240"/><w:jc w:val="center"/></w:pPr>"#
    );
    // From the end of one paragraph to the start of the next: typing
    // between them joins them with the text at the seam.
    let (seam, _) = applied(
        &source,
        vec![span(&source, (0, 21), (1, 0), "\n", "; ")],
        false,
    );
    assert_eq!(
        texts(&seam)[0],
        "Alpha paragraph text.; Bravo paragraph text."
    );
    // Whole paragraphs, start to end.
    let (whole, _) = applied(
        &source,
        vec![span(
            &source,
            (1, 0),
            (2, 23),
            "Bravo paragraph text.\nCharlie paragraph text.",
            "Replaced",
        )],
        false,
    );
    assert_eq!(texts(&whole), [ORIGINAL[0], "Replaced", ORIGINAL[3]]);
}

#[test]
fn tracked_typing_is_word_shape_and_resolves_either_way() {
    let source = source();
    let (edited, receipt) = applied(&source, vec![oracle_span(&source, "x")], true);
    let step = &receipt.steps[0];
    assert!(step.verified && step.tracked, "{step:?}");
    assert_eq!(
        texts(&edited)[..3],
        [
            "Alpha paragraph text.",
            "Bravo paragraph text.",
            "Charlie xparagraph text."
        ]
    );
    let word = fixture("native-word/span-tracked-type.docx");
    // Word split the untouched fourth paragraph's run in two (its own
    // editing-session bookkeeping); the span's three paragraphs agree.
    assert_eq!(skeletons(&edited)[..3], skeletons(&word)[..3]);
    assert_eq!(properties(&edited), properties(&word));
    assert_eq!(
        edited.descriptor().structure.tracked_change_count,
        word.descriptor().structure.tracked_change_count
    );
    // The receipt's anchor is the paragraph the caret ends in.
    assert_eq!(
        step.anchor.as_ref().unwrap().paragraph_id,
        anchor(&edited, 2).paragraph_id
    );
    for doc in [&edited, &word] {
        let accepted = review(doc, true);
        assert_eq!(
            texts(&accepted),
            ["Alpha xparagraph text.", "Delta paragraph text."]
        );
        assert_eq!(properties(&accepted)[0], JOINED_PROPERTIES);
        let rejected = review(doc, false);
        assert_eq!(texts(&rejected), ORIGINAL);
        // The resolver leaves the emptied mark properties of the middle
        // paragraph behind (Word drops them), as it does for any rejected
        // mark deletion; they format nothing.
        assert_eq!(
            properties(&rejected)[..3],
            [
                ALPHA_PROPERTIES.to_string(),
                "<w:pPr><w:rPr></w:rPr></w:pPr>".to_string(),
                CHARLIE_PROPERTIES.to_string()
            ]
        );
    }
    // Accepting gives what the untracked edit writes.
    let (untracked, _) = applied(&source, vec![oracle_span(&source, "x")], false);
    let accepted = review(&edited, true);
    assert_eq!(texts(&accepted), texts(&untracked));
    assert_eq!(properties(&accepted), properties(&untracked));
}

#[test]
fn tracked_deletion_resolves_as_words_backspace_does() {
    let source = source();
    let (edited, _) = applied(&source, vec![oracle_span(&source, "")], true);
    let word = fixture("native-word/span-tracked-delete.docx");
    // Word also restyled the deleted middle paragraph with a formatting
    // change of its own; the core leaves it as typing does. The text,
    // revisions and the last paragraph agree.
    let (ours, theirs) = (properties(&edited), properties(&word));
    assert_eq!((&ours[0], &ours[2]), (&theirs[0], &theirs[2]));
    let without_changes = |doc: &DocxDocument| {
        skeletons(doc)[..3]
            .iter()
            .map(|paragraph| paragraph.replace("pPrChange[]", ""))
            .collect::<Vec<_>>()
    };
    assert_eq!(without_changes(&edited), without_changes(&word));
    for doc in [&edited, &word] {
        let accepted = review(doc, true);
        assert_eq!(
            texts(&accepted),
            ["Alpha paragraph text.", "Delta paragraph text."]
        );
        assert_eq!(properties(&accepted)[0], JOINED_PROPERTIES);
        assert_eq!(texts(&review(doc, false)), ORIGINAL);
    }
}

#[test]
fn words_untracked_backspace_keeps_the_last_paragraph_which_the_operation_joins() {
    // The difference the module documents: Word's Backspace over this
    // selection kept "paragraph text." a paragraph of its own.
    let word = fixture("native-word/span-delete.docx");
    assert_eq!(
        texts(&word),
        ["Alpha ", "paragraph text.", "Delta paragraph text."]
    );
    let source = source();
    let (edited, _) = applied(&source, vec![oracle_span(&source, "")], false);
    assert_eq!(
        texts(&edited),
        ["Alpha paragraph text.", "Delta paragraph text."]
    );
}

#[test]
fn an_earlier_step_follows_the_paragraphs_a_span_removes() {
    let source = source();
    let delta = DocxOperation::SetParagraphText {
        anchor: anchor(&source, 3),
        text: "Delta changed.".into(),
    };
    let (edited, receipt) = applied(&source, vec![delta, oracle_span(&source, "x")], false);
    assert_eq!(texts(&edited), ["Alpha xparagraph text.", "Delta changed."]);
    assert!(receipt.steps.iter().all(|step| step.verified));
    // A step on a paragraph the span removes cannot be verified: refused
    // by name, not read off the survivor.
    let bravo = DocxOperation::SetParagraphText {
        anchor: anchor(&source, 1),
        text: "Bravo changed.".into(),
    };
    let edits = vec![bravo, oracle_span(&source, "x")];
    let refused_step = source.apply(&transaction(&source, edits, false));
    // Bravo's rewrite changed the text the span guards, so the span refuses.
    assert!(refused_step
        .unwrap_err()
        .contains("is not the text the span selects"));
    // A step on the tail of a paragraph the span joins away keeps its text
    // but is not there to read: its check fails by name.
    let bold = DocxOperation::FormatTextRange {
        anchor: anchor(&source, 2),
        start: 8,
        end: 23,
        expected_text: "paragraph text.".into(),
        format: super::super::DocxRunFormat {
            bold: Some(true),
            ..Default::default()
        },
    };
    let (_, receipt) = source
        .apply(&transaction(
            &source,
            vec![bold, oracle_span(&source, "x")],
            false,
        ))
        .unwrap();
    assert!(!receipt.verification.passed);
    assert!(
        receipt.verification.checks_failed[0].contains("was removed by step 2"),
        "{:?}",
        receipt.verification.checks_failed
    );
}

#[test]
fn a_tracked_span_keeps_a_middle_note_reference_and_untracked_refuses_it() {
    let middle = r#"<w:p><w:r><w:t>Bravo</w:t></w:r><w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteReference w:id="1"/></w:r><w:r><w:t> text.</w:t></w:r></w:p>"#;
    let doc = with_body(&[ALPHA, middle, CHARLIE].concat());
    let error = refused(
        &doc,
        oracle_span(&doc, "x").with_expected("paragraph text.\nBravo text.\nCharlie "),
        false,
    );
    assert!(error.contains("footnote reference (1)"), "{error}");
    let (edited, _) = applied(
        &doc,
        vec![oracle_span(&doc, "x").with_expected("paragraph text.\nBravo text.\nCharlie ")],
        true,
    );
    assert!(xml(&edited).contains(r#"<w:footnoteReference w:id="1"/>"#));
}

trait Expected {
    fn with_expected(self, text: &str) -> Self;
}

impl Expected for DocxOperation {
    fn with_expected(mut self, text: &str) -> Self {
        if let DocxOperation::ReplaceTextSpan { expected_text, .. } = &mut self {
            *expected_text = text.into();
        }
        self
    }
}

#[test]
fn refuses_each_case_by_name() {
    let source = source();
    let cases: Vec<(DocxOperation, &str)> = vec![
        (
            span(&source, (1, 0), (1, 5), "Bravo", "x"),
            "use replace_text_range",
        ),
        (
            span(&source, (2, 0), (1, 5), "", "x"),
            "start must be in a paragraph before its end",
        ),
        (
            oracle_span(&source, "x").with_expected("paragraph text.\nBravo\nCharlie "),
            "is not the text the span selects",
        ),
        (oracle_span(&source, "x\ny"), "holds no line break"),
        (span(&source, (0, 6), (2, 99), "", "x"), "exceed"),
    ];
    for (edit, reason) in cases {
        let error = refused(&source, edit, false);
        assert!(error.contains(reason), "{reason}: {error}");
    }
    // A span must be addressed with a source revision.
    let mut unguarded = transaction(&source, vec![oracle_span(&source, "x")], false);
    unguarded.base_revision = None;
    assert!(source
        .apply(&unguarded)
        .unwrap_err()
        .contains("require base_revision"));
    // Different parts.
    let header = DocxDocument::create(&DocxCreateSpec {
        paragraphs: vec![DocxNewParagraph {
            text: "Body".into(),
            style: None,
        }],
        first_page_header: Some(DocxFirstPageHeader {
            text: Some("Cover".into()),
            image: None,
        }),
        ..DocxCreateSpec::default()
    })
    .unwrap();
    let in_header = header
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.anchor.part != MAIN)
        .unwrap()
        .anchor
        .clone();
    let across = DocxOperation::ReplaceTextSpan {
        start: DocxTextPoint {
            anchor: in_header.clone(),
            offset: 0,
        },
        end: DocxTextPoint {
            anchor: anchor(&header, 0),
            offset: 0,
        },
        expected_text: "Cover\n".into(),
        text: String::new(),
    };
    assert!(refused(&header, across, false).contains("a span stays in one part"));
}

#[test]
fn refuses_what_a_join_would_lose() {
    let marked = r#"<w:p><w:pPr><w:rPr><w:ins w:id="9" w:author="Other"/></w:rPr></w:pPr><w:r><w:t>Bravo paragraph text.</w:t></w:r></w:p>"#;
    let section = format!(
        r#"<w:p><w:pPr>{SECTION}</w:pPr><w:r><w:t>Bravo paragraph text.</w:t></w:r></w:p>"#
    );
    let changed = r#"<w:p><w:pPr><w:jc w:val="right"/><w:pPrChange w:id="9" w:author="Other"><w:pPr/></w:pPrChange></w:pPr><w:r><w:t>Charlie paragraph text.</w:t></w:r></w:p>"#;
    let broken = r#"<w:p><w:r><w:t>Bravo paragraph</w:t></w:r><w:r><w:br w:type="page"/></w:r><w:r><w:t> text.</w:t></w:r></w:p>"#;
    let commented = r#"<w:p><w:commentRangeStart w:id="0"/><w:r><w:t>Bravo paragraph text.</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r></w:p>"#;
    let cases: Vec<(String, &str, bool)> = vec![
        (
            [ALPHA, marked, CHARLIE].concat(),
            "has a tracked paragraph mark",
            false,
        ),
        ([ALPHA, &section, CHARLIE].concat(), "ends a section", false),
        (
            [ALPHA, BRAVO, changed].concat(),
            "has a tracked formatting change",
            false,
        ),
        (
            [ALPHA, broken, CHARLIE].concat(),
            "holds a page break",
            false,
        ),
        (
            [ALPHA, broken, CHARLIE].concat(),
            "cannot be expressed as a tracked deletion",
            true,
        ),
        (
            [ALPHA, commented, CHARLIE].concat(),
            "comment reference (0)",
            false,
        ),
        (
            format!("{ALPHA}<w:bookmarkStart w:id=\"1\" w:name=\"b\"/>{BRAVO}{CHARLIE}"),
            "not directly adjacent",
            false,
        ),
        (
            [
                ALPHA,
                r#"<w:tbl><w:tr><w:tc><w:p><w:r><w:t>Cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
                CHARLIE,
            ]
            .concat(),
            "is in a table cell",
            false,
        ),
    ];
    for (body, reason, tracked) in cases {
        let doc = with_body(&body);
        let texts = texts(&doc);
        let middle = texts[1..texts.len() - 1].join("\n");
        let expected = format!("paragraph text.\n{middle}\nCharlie ");
        let error = refused(
            &doc,
            oracle_span(&doc, "x").with_expected(&expected),
            tracked,
        );
        assert!(error.contains(reason), "{reason}: {error}");
    }
    let boxed = fixture("nested-textbox.docx");
    let error = refused(
        &boxed,
        span(&boxed, (0, 0), (4, 0), "Before the text box\nFirst nested paragraph\nSecond nested paragraph\nOuter paragraph before  outer paragraph \n", ""),
        false,
    );
    assert!(error.contains("in or holds a text box"), "{error}");
}

#[test]
fn tracked_spans_over_two_and_four_paragraphs_resolve_to_the_untracked_edit_or_the_original() {
    let source = source();
    let two = || span(&source, (1, 5), (2, 7), " paragraph text.\nCharlie", " and");
    let four = || {
        span(
            &source,
            (0, 6),
            (3, 6),
            "paragraph text.\nBravo paragraph text.\nCharlie paragraph text.\nDelta ",
            "",
        )
    };
    // Two paragraphs, no middle: the text lands after the last one's head.
    let (tracked_two, receipt) = applied(&source, vec![two()], true);
    assert!(receipt.steps[0].verified && receipt.steps[0].tracked);
    assert_eq!(
        texts(&tracked_two),
        [
            ORIGINAL[0],
            ORIGINAL[1],
            "Charlie and paragraph text.",
            ORIGINAL[3]
        ]
    );
    // Four paragraphs, two middles, nothing typed.
    let (tracked_four, receipt) = applied(&source, vec![four()], true);
    assert!(receipt.steps[0].verified && receipt.steps[0].tracked);
    assert_eq!(texts(&tracked_four), ORIGINAL);
    for (tracked, edit) in [(&tracked_two, two()), (&tracked_four, four())] {
        let (untracked, _) = applied(&source, vec![edit], false);
        let accepted = review(tracked, true);
        assert_eq!(texts(&accepted), texts(&untracked));
        assert_eq!(properties(&accepted), properties(&untracked));
        assert_eq!(texts(&review(tracked, false)), ORIGINAL);
    }
}

/// `doc` with its main part rewritten by `patch`, reopened.
fn patched(doc: &DocxDocument, patch: impl Fn(&str) -> String) -> DocxDocument {
    let patches: PartPatches = [(MAIN.to_string(), Some(patch(&xml(doc)).into_bytes()))]
        .into_iter()
        .collect();
    DocxDocument::open(package::save_patched(doc.source_bytes(), &patches).unwrap()).unwrap()
}

/// The oracle span's expectation, applied untracked or as `author`.
fn expectation(doc: &DocxDocument, text: &str, author: Option<&str>) -> super::Expectation {
    let actor = author.map(|author| super::wml::Actor {
        author,
        date: Some("2026-09-30T14:32:00Z"),
    });
    let mut next_id = 1000;
    super::apply(
        &xml(doc),
        doc.descriptor(),
        super::End {
            part_ordinal: 0,
            offset: 6,
        },
        super::End {
            part_ordinal: 2,
            offset: 8,
        },
        "paragraph text.\nBravo paragraph text.\nCharlie ",
        text,
        actor.as_ref().map(|actor| (actor, &mut next_id)),
    )
    .unwrap()
    .expectation
}

fn checked(expectation: &super::Expectation, reopened: &DocxDocument) -> (bool, String) {
    let (passed, _, detail) = super::check(expectation, reopened.descriptor(), &reopened.package());
    (passed, detail)
}

#[test]
fn the_check_names_what_a_reopened_document_contradicts() {
    let source = source();
    // Untracked: the joined text and the body's paragraph count.
    let joined = expectation(&source, "x", None);
    let (edited, _) = applied(&source, vec![oracle_span(&source, "x")], false);
    assert!(checked(&joined, &edited).0);
    let (other_text, _) = applied(&source, vec![oracle_span(&source, "y")], false);
    let (passed, detail) = checked(&joined, &other_text);
    assert!(
        !passed && detail.contains(r#"reads "Alpha yparagraph text.""#),
        "{detail}"
    );
    let extra = patched(&edited, |xml| {
        xml.replacen(
            "<w:sectPr",
            "<w:p><w:r><w:t>Extra</w:t></w:r></w:p><w:sectPr",
            1,
        )
    });
    let (passed, detail) = checked(&joined, &extra);
    assert!(
        !passed && detail.contains("the body has 3 paragraphs, 2 expected"),
        "{detail}"
    );

    // Tracked: every paragraph's attribution, its mark and the last one's
    // formatting change, each by the step's author.
    let tracked = expectation(&source, "x", Some("GlassWork QA"));
    let (edited, _) = applied(&source, vec![oracle_span(&source, "x")], true);
    assert!(
        checked(&tracked, &edited).0,
        "{}",
        checked(&tracked, &edited).1
    );
    let (passed, detail) = checked(&expectation(&source, "x", Some("Someone else")), &edited);
    assert!(!passed);
    for named in [
        "paragraph 1's selected text is not one deletion by Someone else",
        "paragraph 2's mark is not deleted by Someone else",
        "paragraph 3's typed text is not an insertion by Someone else",
        "does not keep its own formatting in a change by Someone else",
    ] {
        assert!(detail.contains(named), "{named}: {detail}");
    }
    // The insertion alone by someone else.
    let insertion = patched(&edited, |xml| {
        let at = xml.find("<w:ins ").unwrap();
        let end = at + xml[at..].find('>').unwrap();
        format!(
            "{}{}{}",
            &xml[..at],
            xml[at..end].replace("GlassWork QA", "Someone else"),
            &xml[end..]
        )
    });
    let (passed, detail) = checked(&tracked, &insertion);
    assert!(
        !passed && detail == "paragraph 3's typed text is not an insertion by GlassWork QA",
        "{detail}"
    );
    // The first paragraph's mark kept: its deletion is the first `w:del`,
    // an empty one inside its properties.
    let mark = patched(&edited, |xml| {
        let at = xml.find("<w:del ").unwrap();
        let end = at + xml[at..].find("/>").unwrap() + 2;
        assert_eq!(xml[at..end].matches('<').count(), 1, "an empty w:del");
        format!("{}{}", &xml[..at], &xml[end..])
    });
    let (passed, detail) = checked(&tracked, &mark);
    assert!(
        !passed && detail == "paragraph 1's mark is not deleted by GlassWork QA",
        "{detail}"
    );
    // The last paragraph's formatting change dropped.
    let change = patched(&edited, |xml| {
        let at = xml.find("<w:pPrChange").unwrap();
        let end = at + xml[at..].find("</w:pPrChange>").unwrap() + "</w:pPrChange>".len();
        format!("{}{}", &xml[..at], &xml[end..])
    });
    let (passed, detail) = checked(&tracked, &change);
    assert!(
        !passed
            && detail.starts_with(
                "the last paragraph does not keep its own formatting in a change by GlassWork QA"
            ),
        "{detail}"
    );
    // A paragraph added inside the span: the paragraphs read out of place.
    let added = patched(&edited, |xml| {
        let at = super::super::wml::paragraph_spans(xml).unwrap()[0].end;
        format!(
            "{}<w:p><w:r><w:t>Extra</w:t></w:r></w:p>{}",
            &xml[..at],
            &xml[at..]
        )
    });
    let (passed, detail) = checked(&tracked, &added);
    assert!(
        !passed && detail.contains(r#"paragraph 2 reads "Extra""#),
        "{detail}"
    );
}

#[test]
fn a_later_step_that_adds_or_removes_paragraphs_leaves_the_span_and_join_checks_true() {
    let source = source();
    let split = DocxOperation::SplitParagraph {
        anchor: anchor(&source, 3),
        offset: 5,
    };
    for tracked in [false, true] {
        let (edited, receipt) = applied(
            &source,
            vec![oracle_span(&source, "x"), split.clone()],
            tracked,
        );
        assert!(receipt.steps.iter().all(|step| step.verified));
        let count = if tracked { 5 } else { 3 };
        assert_eq!(texts(&edited).len(), count);
    }
    let delete = DocxOperation::DeleteParagraph {
        anchor: anchor(&source, 3),
    };
    let (edited, _) = applied(&source, vec![oracle_span(&source, "x"), delete], false);
    assert_eq!(texts(&edited), ["Alpha xparagraph text."]);
    // join_paragraph's count follows the same way.
    let join = DocxOperation::JoinParagraph {
        anchor: anchor(&source, 1),
    };
    let (joined, _) = applied(&source, vec![join, split.clone()], false);
    assert_eq!(
        texts(&joined),
        [
            "Alpha paragraph text.Bravo paragraph text.",
            ORIGINAL[2],
            "Delta",
            " paragraph text."
        ]
    );
    // A paragraph added inside a tracked span: the span's paragraphs are
    // no longer where it wrote them, and its check says so by name.
    let inside = DocxOperation::InsertParagraph {
        after: Some(anchor(&source, 0)),
        text: "Inserted".into(),
        style: None,
    };
    let (_, receipt) = source
        .apply(&transaction(
            &source,
            vec![oracle_span(&source, "x"), inside],
            true,
        ))
        .unwrap();
    assert!(!receipt.verification.passed);
    assert!(
        receipt.verification.checks_failed[0].contains("which the span reads, was added by step 2"),
        "{:?}",
        receipt.verification.checks_failed
    );
}

#[test]
fn an_untracked_span_keeps_at_the_join_a_range_it_cuts_open() {
    // "across" runs from Alpha into Bravo, "inside" lies in Bravo, "after"
    // runs from Bravo into Charlie; a comment range ends in Bravo.
    let alpha = r#"<w:p><w:bookmarkStart w:id="1" w:name="across"/><w:commentRangeStart w:id="7"/><w:r><w:t>Alpha paragraph text.</w:t></w:r></w:p>"#;
    let bravo = r#"<w:p><w:bookmarkStart w:id="2" w:name="inside"/><w:r><w:t>Bravo</w:t></w:r><w:bookmarkEnd w:id="2"/><w:bookmarkEnd w:id="1"/><w:commentRangeEnd w:id="7"/><w:r><w:t> paragraph text.</w:t></w:r><w:bookmarkStart w:id="3" w:name="after"/></w:p>"#;
    let charlie =
        r#"<w:p><w:r><w:t>Charlie paragraph text.</w:t></w:r><w:bookmarkEnd w:id="3"/></w:p>"#;
    let doc = with_body(&[alpha, bravo, charlie, DELTA].concat());
    let (edited, _) = applied(&doc, vec![oracle_span(&doc, "x")], false);
    assert_eq!(
        texts(&edited),
        ["Alpha xparagraph text.", "Delta paragraph text."]
    );
    let xml = xml(&edited);
    let spans = super::super::wml::paragraph_spans(&xml).unwrap();
    let joined = &xml[spans[0].start..spans[0].end];
    // Each cut-open end sits where the span joined, after the typed text.
    assert!(
        joined.contains(r#"x</w:t></w:r><w:bookmarkEnd w:id="1"/><w:commentRangeEnd w:id="7"/><w:bookmarkStart w:id="3" w:name="after"/>"#),
        "{joined}"
    );
    assert!(!xml.contains(r#"w:name="inside""#) && !xml.contains(r#"<w:bookmarkEnd w:id="2"/>"#));
    assert_eq!(main_paragraphs(&edited)[0].bookmarks, ["across", "after"]);
}
