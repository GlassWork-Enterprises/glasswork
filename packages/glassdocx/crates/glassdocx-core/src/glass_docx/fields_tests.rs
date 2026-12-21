//! `insert_field` over created documents, hand-built packages and Word's
//! own fields: what each kind writes and reads back, tracked and not, and
//! what refuses by name.

use super::super::package::{self, PartPatches};
use super::super::{
    DocxAnchor, DocxCreateSpec, DocxDocument, DocxDocumentProperty, DocxEditReceipt, DocxField,
    DocxFieldForm, DocxFieldKind, DocxFieldSpec, DocxNewParagraph, DocxOperation, DocxPartKind,
    DocxTransaction,
};

const MAIN: &str = "word/document.xml";
const CORE: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Fund letter</dc:title><dc:creator>Analyst One</dc:creator><dc:description>Draft &amp; final</dc:description><cp:keywords/></cp:coreProperties>"#;
const APP: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>GlassDocx</Application><Company>Acme Capital</Company><Manager>  </Manager></Properties>"#;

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

fn patched(doc: &DocxDocument, patches: &[(&str, String)]) -> DocxDocument {
    let patches: PartPatches = patches
        .iter()
        .map(|(part, xml)| (part.to_string(), Some(xml.clone().into_bytes())))
        .collect();
    DocxDocument::open(package::save_patched(doc.source_bytes(), &patches).unwrap()).unwrap()
}

fn with_body(doc: &DocxDocument, body: &str) -> DocxDocument {
    let xml = xml(doc, MAIN);
    let start = xml.find("<w:body>").unwrap() + "<w:body>".len();
    let end = xml.find("</w:body>").unwrap();
    patched(
        doc,
        &[(MAIN, format!("{}{body}{}", &xml[..start], &xml[end..]))],
    )
}

/// Two body paragraphs, the second holding bookmark "Target" around
/// "Quarterly results", and the document properties above.
fn source() -> DocxDocument {
    let doc = with_body(
        &created(&["x"]),
        r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">Alpha paragraph text.</w:t></w:r></w:p><w:p><w:r><w:t xml:space="preserve">Bravo </w:t></w:r><w:bookmarkStart w:id="0" w:name="Target"/><w:r><w:t>Quarterly results</w:t></w:r><w:bookmarkEnd w:id="0"/><w:r><w:t xml:space="preserve"> paragraph text.</w:t></w:r></w:p><w:sectPr/>"#,
    );
    patched(
        &doc,
        &[
            ("docProps/core.xml", CORE.into()),
            ("docProps/app.xml", APP.into()),
        ],
    )
}

fn xml(doc: &DocxDocument, part: &str) -> String {
    doc.package().unwrap().xml(part).unwrap().to_string()
}

fn transaction(doc: &DocxDocument, edits: Vec<DocxOperation>, tracked: bool) -> DocxTransaction {
    DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        author: Some("Author".into()),
        date: Some("2026-09-29T00:00:00Z".into()),
        track_changes: tracked,
        edits,
    }
}

fn apply_as(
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

fn refuse(doc: &DocxDocument, edits: Vec<DocxOperation>, tracked: bool) -> String {
    doc.apply(&transaction(doc, edits, tracked)).unwrap_err()
}

fn anchor_of(doc: &DocxDocument, starts: &str) -> DocxAnchor {
    doc.descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.text.starts_with(starts))
        .unwrap_or_else(|| panic!("no paragraph starts {starts:?}"))
        .anchor
        .clone()
}

fn at(doc: &DocxDocument, starts: &str, offset: usize, field: DocxFieldSpec) -> DocxOperation {
    DocxOperation::InsertField {
        anchor: anchor_of(doc, starts),
        offset,
        field,
    }
}

fn date(format: &str, result: &str) -> DocxFieldSpec {
    DocxFieldSpec::Date {
        format: format.into(),
        result: result.into(),
    }
}

fn property(name: DocxDocumentProperty) -> DocxFieldSpec {
    DocxFieldSpec::DocProperty { name }
}

fn reference(bookmark: &str) -> DocxFieldSpec {
    DocxFieldSpec::Ref {
        bookmark: bookmark.into(),
    }
}

fn run_text(doc: &DocxDocument, ordinal: usize) -> String {
    doc.descriptor().paragraphs[ordinal]
        .runs
        .iter()
        .map(|run| run.text.as_str())
        .collect()
}

/// (paragraph, form, kind, instruction, cached result, layout dependent)
type Read = (
    usize,
    DocxFieldForm,
    DocxFieldKind,
    String,
    Option<String>,
    bool,
);

fn read(field: &DocxField) -> Read {
    (
        field.paragraph_ordinal,
        field.form,
        field.kind,
        field.instruction.clone(),
        field.cached_result.clone(),
        field.layout_dependent,
    )
}

/// The `ordinal`th main paragraph's XML.
fn paragraph_xml(doc: &DocxDocument, ordinal: usize) -> String {
    let xml = xml(doc, MAIN);
    let span = super::super::wml::paragraph_spans(&xml).unwrap()[ordinal];
    xml[span.start..span.end].to_string()
}

/// The main paragraph's XML from the run holding its first `w:fldChar` to
/// the end of the run holding its last.
fn field_markup(doc: &DocxDocument, ordinal: usize) -> String {
    let paragraph = paragraph_xml(doc, ordinal);
    let first = paragraph.find("<w:fldChar").unwrap();
    let start = paragraph[..first]
        .rfind("<w:r>")
        .or(paragraph[..first].rfind("<w:r "))
        .unwrap();
    let last = paragraph.rfind("<w:fldChar").unwrap();
    let end = last + paragraph[last..].find("</w:r>").unwrap() + "</w:r>".len();
    paragraph[start..end].to_string()
}

#[test]
fn each_kind_writes_a_complex_field_that_fields_reads_back() {
    use DocxDocumentProperty::{Author, Comments, Company, Title};
    let doc = source();
    let settings = xml(&doc, "word/settings.xml");
    let cases: [(DocxFieldSpec, &str, DocxFieldKind, &str, &str); 6] = [
        (
            date(
                "dddd, MMMM d, yyyy 'at' h:mm am/pm",
                "Tuesday, September 29, 2026 at 9:05 am",
            ),
            r#" DATE \@ "dddd, MMMM d, yyyy 'at' h:mm am/pm" "#,
            DocxFieldKind::Date,
            "Tuesday, September 29, 2026 at 9:05 am",
            r#"DATE \@ "dddd, MMMM d, yyyy 'at' h:mm am/pm""#,
        ),
        (
            property(Title),
            " DOCPROPERTY Title ",
            DocxFieldKind::DocProperty,
            "Fund letter",
            "DOCPROPERTY Title",
        ),
        (
            property(Author),
            " DOCPROPERTY Author ",
            DocxFieldKind::DocProperty,
            "Analyst One",
            "DOCPROPERTY Author",
        ),
        // Escaped in the part, read unescaped.
        (
            property(Comments),
            " DOCPROPERTY Comments ",
            DocxFieldKind::DocProperty,
            "Draft & final",
            "DOCPROPERTY Comments",
        ),
        (
            property(Company),
            " DOCPROPERTY Company ",
            DocxFieldKind::DocProperty,
            "Acme Capital",
            "DOCPROPERTY Company",
        ),
        (
            reference("Target"),
            r" REF Target \h ",
            DocxFieldKind::Ref,
            "Quarterly results",
            r"REF Target \h",
        ),
    ];
    for (field, instruction, kind, result, trimmed) in cases {
        let (edited, receipt) = apply_as(&doc, vec![at(&doc, "Alpha", 6, field.clone())], false);
        // The documented contract: the reader counts the instruction as
        // run text, so the paragraph reads the code, then the result.
        assert_eq!(
            run_text(&edited, 0),
            format!("Alpha {instruction}{result}paragraph text."),
            "{field:?}"
        );
        assert_eq!(
            edited
                .fields()
                .unwrap()
                .iter()
                .map(read)
                .collect::<Vec<_>>(),
            [(
                0,
                DocxFieldForm::Complex,
                kind,
                trimmed.to_string(),
                Some(result.to_string()),
                false
            )]
        );
        // Every run takes the bold face to the left of the caret.
        let markup = field_markup(&edited, 0);
        assert_eq!(
            markup.matches("<w:r><w:rPr><w:b/></w:rPr>").count(),
            5,
            "{markup}"
        );
        assert!(!markup.contains("<w:ins "), "{markup}");
        assert_eq!(
            xml(&edited, "word/settings.xml"),
            settings,
            "no updateFields"
        );
        assert_eq!(receipt.steps[0].warnings.len(), 1);
        assert!(receipt.steps[0].warnings[0].starts_with("Word recalculates this field"));
    }
}

#[test]
fn a_field_lands_at_the_caret_between_runs_at_either_end_and_in_a_table() {
    let doc = with_body(
        &created(&["x"]),
        r#"<w:p><w:r><w:t xml:space="preserve">Dated </w:t></w:r><w:r><w:rPr><w:i/></w:rPr><w:t>here</w:t></w:r></w:p><w:tbl><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:p><w:r><w:t>Cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p></w:p><w:sectPr/>"#,
    );
    let dated = date("yyyy-MM-dd", "2026-09-29");
    let code = r#" DATE \@ "yyyy-MM-dd" "#;
    for (starts, offset, ordinal, expected) in [
        ("Dated", 0, 0, format!("{code}2026-09-29Dated here")),
        ("Dated", 6, 0, format!("Dated {code}2026-09-29here")),
        ("Dated", 10, 0, format!("Dated here{code}2026-09-29")),
        ("Cell", 4, 1, format!("Cell{code}2026-09-29")),
    ] {
        let (edited, _) = apply_as(&doc, vec![at(&doc, starts, offset, dated.clone())], false);
        assert_eq!(run_text(&edited, ordinal), expected);
        assert_eq!(edited.fields().unwrap()[0].paragraph_ordinal, ordinal);
    }
    // An empty paragraph: the runs take its mark's face (none here).
    let empty = doc.descriptor().paragraphs[2].anchor.clone();
    let (edited, _) = apply_as(
        &doc,
        vec![DocxOperation::InsertField {
            anchor: empty,
            offset: 0,
            field: dated,
        }],
        false,
    );
    assert_eq!(run_text(&edited, 2), format!("{code}2026-09-29"));
}

#[test]
fn a_tracked_field_is_one_insertion_that_accepts_and_rejects_whole() {
    let doc = source();
    let (edited, receipt) = apply_as(
        &doc,
        vec![at(&doc, "Alpha", 6, date("M/d/yyyy", "9/29/2026"))],
        true,
    );
    assert!(receipt.steps[0].tracked);
    let paragraph = paragraph_xml(&edited, 0);
    let insertion = paragraph
        .split("<w:ins ")
        .nth(1)
        .unwrap()
        .split("</w:ins>")
        .next()
        .unwrap()
        .to_string();
    assert!(insertion.contains(r#"w:author="Author""#), "{insertion}");
    for kind in ["begin", "separate", "end"] {
        assert!(insertion.contains(&format!(r#"w:fldCharType="{kind}""#)));
    }
    assert!(insertion.contains("9/29/2026"));
    assert_eq!(paragraph.matches("<w:ins ").count(), 1);
    // All five runs, the text-less ones included, are the insertion's.
    let authors: Vec<_> = edited.descriptor().paragraphs[0]
        .runs
        .iter()
        .filter_map(|run| run.change.as_ref())
        .map(|change| change.author.as_deref())
        .collect();
    assert_eq!(authors, [Some("Author"); 5]);

    let resolve = |accept: bool| {
        let edits = vec![if accept {
            DocxOperation::AcceptChanges {
                scope: None,
                by_author: None,
            }
        } else {
            DocxOperation::RejectChanges {
                scope: None,
                by_author: None,
            }
        }];
        apply_as(&edited, edits, false).0
    };
    let rejected = resolve(false);
    assert_eq!(run_text(&rejected, 0), "Alpha paragraph text.");
    assert!(rejected.fields().unwrap().is_empty());
    let accepted = resolve(true);
    assert_eq!(
        accepted
            .fields()
            .unwrap()
            .iter()
            .map(read)
            .collect::<Vec<_>>(),
        [(
            0,
            DocxFieldForm::Complex,
            DocxFieldKind::Date,
            r#"DATE \@ "M/d/yyyy""#.into(),
            Some("9/29/2026".into()),
            false
        )]
    );
    assert!(!xml(&accepted, MAIN).contains("<w:ins "));
}

#[test]
fn insert_field_reads_from_a_wire_row() {
    let doc = source();
    let anchor = serde_json::to_value(anchor_of(&doc, "Alpha")).unwrap();
    for (field, kind) in [
        (
            serde_json::json!({"kind": "date", "format": "d MMMM yyyy", "result": "29 September 2026"}),
            DocxFieldKind::Date,
        ),
        (
            serde_json::json!({"kind": "doc_property", "name": "company"}),
            DocxFieldKind::DocProperty,
        ),
        (
            serde_json::json!({"kind": "ref", "bookmark": "Target"}),
            DocxFieldKind::Ref,
        ),
    ] {
        let row = serde_json::json!({"op": "insert_field", "anchor": anchor, "offset": 0, "field": field});
        let edit: DocxOperation = serde_json::from_value(row.clone()).unwrap();
        assert_eq!(serde_json::to_value(&edit).unwrap(), row);
        let (edited, _) = apply_as(&doc, vec![edit], false);
        assert_eq!(edited.fields().unwrap()[0].kind, kind);
    }
}

#[test]
fn layout_dependent_and_unknown_kinds_do_not_read() {
    for kind in ["page", "num_pages", "page_ref", "toc", "time", "hyperlink"] {
        let error = serde_json::from_value::<DocxFieldSpec>(serde_json::json!({"kind": kind}))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("expected one of `date`, `doc_property`, `ref`"),
            "{kind}: {error}"
        );
    }
    let error = serde_json::from_value::<DocxFieldSpec>(
        serde_json::json!({"kind": "doc_property", "name": "last_modified_by"}),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("unknown variant `last_modified_by`"),
        "{error}"
    );
    let error = serde_json::from_value::<DocxFieldSpec>(
        serde_json::json!({"kind": "ref", "bookmark": "Target", "switches": "\\p"}),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("unknown field `switches`"), "{error}");
}

#[test]
fn refusals_name_what_is_missing_or_unsafe() {
    use DocxDocumentProperty::{Keywords, Manager, Subject};
    let doc = source();
    let refused = |field: DocxFieldSpec, offset: usize| {
        refuse(&doc, vec![at(&doc, "Alpha", offset, field)], false)
    };
    // Properties: absent, empty element, blank value.
    assert!(refused(property(Subject), 0).contains("no Subject property"));
    assert!(refused(property(Keywords), 0).contains("no Keywords property"));
    assert!(refused(property(Manager), 0).contains("no Manager property"));
    assert!(refused(reference("Missing"), 0).contains("no bookmark named Missing"));
    assert!(refused(reference("Two words"), 0).contains("cannot be written in a field code"));
    assert!(refused(reference(r#"a"b"#), 0).contains("cannot be written in a field code"));
    for (format, why) in [
        ("", "1 to 64 characters"),
        ("yyyy-MM-dd\" \\* MERGEFORMAT", "holds '\"'"),
        ("yyy", "\"yyy\""),
        ("dddddd", "\"dddddd\""),
        ("Q", "\"Q\""),
        ("'open", "does not close"),
        ("'say \"hi\"'", "quotes a double quote"),
        ("yyyy\\", "holds '\\\\'"),
    ] {
        let error = refused(date(format, "2026"), 0);
        assert!(error.contains(why), "{format}: {error}");
        assert!(error.contains("Word's date picture"), "{error}");
    }
    assert!(refused(date("yyyy", " "), 0).contains("needs result"));
    assert!(refused(date("yyyy", "20\u{85}26"), 0).contains("no other control characters"));
    assert!(refused(date("yyyy", &"9".repeat(4001)), 0).contains("at most 4000"));
    assert!(refused(date("yyyy", "2026"), 22).contains("exceeds"));

    // The caret inside or at the edge of the bookmark it would repeat.
    for offset in [6, 12, 23] {
        let error = refuse(
            &doc,
            vec![at(&doc, "Bravo", offset, reference("Target"))],
            false,
        );
        assert!(
            error.contains("inside or at the edge of bookmark Target"),
            "{error}"
        );
    }
    for offset in [5, 24] {
        apply_as(
            &doc,
            vec![at(&doc, "Bravo", offset, reference("Target"))],
            false,
        );
    }

    // Needs a base revision, like every caret edit.
    let mut unguarded = transaction(
        &doc,
        vec![at(&doc, "Alpha", 0, property(DocxDocumentProperty::Title))],
        false,
    );
    unguarded.base_revision = None;
    assert!(doc.apply(&unguarded).unwrap_err().contains("base_revision"));
}

#[test]
fn a_ref_repeats_one_paragraph_of_plain_text() {
    let bookmark = |inner: &str| {
        with_body(
            &created(&["x"]),
            &format!(
                r#"<w:p><w:r><w:t>Caret</w:t></w:r></w:p><w:p><w:bookmarkStart w:id="4" w:name="Mark"/>{inner}<w:bookmarkEnd w:id="4"/></w:p><w:sectPr/>"#
            ),
        )
    };
    let refused =
        |doc: &DocxDocument| refuse(doc, vec![at(doc, "Caret", 0, reference("Mark"))], false);
    for (inner, why) in [
        (
            r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#,
            "marks a field",
        ),
        (
            r#"<w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple>"#,
            "marks a field",
        ),
        (
            r#"<w:ins w:id="9" w:author="A"><w:r><w:t>new</w:t></w:r></w:ins>"#,
            "marks a tracked change (w:ins)",
        ),
        (
            r#"<w:del w:id="9" w:author="A"><w:r><w:delText>old</w:delText></w:r></w:del>"#,
            "marks a tracked change (w:del)",
        ),
        (
            r#"<w:r><w:t>See</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r>"#,
            "marks a footnote reference",
        ),
        ("", "marks no text"),
    ] {
        let error = refused(&bookmark(inner));
        assert!(error.contains(why), "{inner}: {error}");
    }
    // Across paragraphs, or between them.
    let across = with_body(
        &created(&["x"]),
        r#"<w:p><w:r><w:t>Caret</w:t></w:r></w:p><w:p><w:bookmarkStart w:id="4" w:name="Mark"/><w:r><w:t>One</w:t></w:r></w:p><w:p><w:r><w:t>Two</w:t></w:r><w:bookmarkEnd w:id="4"/></w:p><w:sectPr/>"#,
    );
    assert!(refused(&across).contains("spans more than one paragraph"));
    let between = with_body(
        &created(&["x"]),
        r#"<w:p><w:r><w:t>Caret</w:t></w:r></w:p><w:bookmarkStart w:id="4" w:name="Mark"/><w:p><w:r><w:t>One</w:t></w:r><w:bookmarkEnd w:id="4"/></w:p><w:sectPr/>"#,
    );
    assert!(refused(&between).contains("sits between paragraphs"));
    // A tab and a line break inside the mark are part of its text.
    let plain = bookmark(r#"<w:r><w:t>A</w:t><w:tab/><w:t>B</w:t><w:br/><w:t>C</w:t></w:r>"#);
    let (edited, _) = apply_as(
        &plain,
        vec![at(&plain, "Caret", 5, reference("Mark"))],
        false,
    );
    assert_eq!(
        edited.fields().unwrap()[0].cached_result.as_deref(),
        Some("A\tB\nC")
    );
}

/// A later step in the same transaction that changes a field's source
/// leaves the saved result stale, and the receipt says so; one that leaves
/// the source alone passes.
#[test]
fn a_result_its_source_no_longer_gives_fails_verification() {
    let doc = source();
    let stale = |later: DocxOperation, field: DocxFieldSpec| {
        let (_, receipt) = doc
            .apply(&transaction(
                &doc,
                vec![at(&doc, "Alpha", 0, field), later],
                false,
            ))
            .unwrap();
        assert!(!receipt.verification.passed);
        receipt.verification.checks_failed.join("\n")
    };
    let typed_in = |offset: usize| DocxOperation::InsertText {
        anchor: anchor_of(&doc, "Bravo"),
        offset,
        text: "ZZZ".into(),
        after_objects: None,
    };
    let failure = stale(typed_in(10), reference("Target"));
    assert!(
        failure.contains(r#"its source now reads "QuarZZZterly results""#),
        "{failure}"
    );
    let failure = stale(
        DocxOperation::DeleteParagraph {
            anchor: anchor_of(&doc, "Bravo"),
        },
        reference("Target"),
    );
    assert!(
        failure.contains("its source gives no result now")
            && failure.contains("no bookmark named Target"),
        "{failure}"
    );
    let failure = stale(
        DocxOperation::PatchPart {
            part: "docProps/core.xml".into(),
            xml: CORE.replace("Fund letter", "Other letter"),
        },
        property(DocxDocumentProperty::Title),
    );
    assert!(
        failure.contains(r#"its source now reads "Other letter""#),
        "{failure}"
    );
    // Typing outside the mark keeps the REF current.
    apply_as(
        &doc,
        vec![at(&doc, "Alpha", 0, reference("Target")), typed_in(0)],
        false,
    );
}

#[test]
fn fields_go_in_page_text_outside_fields_and_never_in_notes() {
    let doc = with_body(
        &created(&["x"]),
        r#"<w:p><w:r><w:t xml:space="preserve">Now </w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> DATE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>today</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:r><w:t xml:space="preserve"> then</w:t></w:r></w:p><w:sectPr/>"#,
    );
    // Inside the existing field's code or result.
    for offset in [6, 11] {
        let error = refuse(
            &doc,
            vec![at(&doc, "Now", offset, date("yyyy", "2026"))],
            false,
        );
        assert!(error.contains("inside field content"), "{error}");
    }
    // A header takes a field, as body text does.
    let headed = DocxDocument::create(&DocxCreateSpec {
        paragraphs: vec![DocxNewParagraph {
            text: "Body".into(),
            style: None,
        }],
        first_page_header: Some(super::super::DocxFirstPageHeader {
            text: Some("Header text".into()),
            image: None,
        }),
        ..DocxCreateSpec::default()
    })
    .unwrap();
    let (edited, receipt) = apply_as(
        &headed,
        vec![at(&headed, "Header text", 0, date("yyyy", "2026"))],
        false,
    );
    assert_eq!(receipt.steps[0].part, "word/header1.xml");
    assert_eq!(
        part_texts(&edited, "word/header1.xml"),
        [r#" DATE \@ "yyyy" 2026Header text"#]
    );
    // A note does not (a comment's paragraphs are no anchor's).
    let report = report();
    let anchor = report
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| {
            paragraph.part_kind == DocxPartKind::Footnotes && !paragraph.text.is_empty()
        })
        .unwrap()
        .anchor
        .clone();
    let error = refuse(
        &report,
        vec![DocxOperation::InsertField {
            anchor,
            offset: 0,
            field: date("yyyy", "2026"),
        }],
        false,
    );
    assert!(error.contains("not a note or comment"), "{error}");
}

fn report() -> DocxDocument {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/report.docx");
    DocxDocument::open(std::fs::read(path).unwrap()).unwrap()
}

fn part_texts(doc: &DocxDocument, part: &str) -> Vec<String> {
    doc.descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == part)
        .map(|paragraph| paragraph.text.clone())
        .collect()
}

/// `created` with a footer reading "Page " in bold, the face a page number
/// typed after it takes.
fn footed() -> (DocxDocument, String) {
    let doc = created(&["Body"]);
    let (doc, receipt) = apply_as(
        &doc,
        vec![DocxOperation::SetHeaderFooter {
            kind: super::super::DocxHeaderFooterKind::Footer,
            text: "Page ".into(),
            page_number: false,
            alignment: None,
            variant: Default::default(),
            section: None,
            lines: Vec::new(),
            page_count: false,
        }],
        false,
    );
    let part = receipt.steps[0].part.clone();
    let anchor = anchor_of(&doc, "Page ");
    let (doc, _) = apply_as(
        &doc,
        vec![DocxOperation::FormatTextRange {
            anchor,
            start: 0,
            end: 5,
            expected_text: "Page ".into(),
            format: super::super::DocxRunFormat {
                bold: Some(true),
                ..Default::default()
            },
        }],
        false,
    );
    (doc, part)
}

fn page_number(page_count: bool) -> DocxFieldSpec {
    DocxFieldSpec::PageNumber { page_count }
}

/// Header & Footer > Page Number at the caret: PAGE, and for Page X of Y
/// " of " and NUMPAGES, in one step and the caret's face; a body caret
/// takes one too.
#[test]
fn a_page_number_goes_at_the_caret_in_the_caret_runs_face() {
    let (doc, part) = footed();
    for (count, text, runs) in [
        (false, "Page  PAGE 1", 6),
        (true, "Page  PAGE 1 of  NUMPAGES 1", 12),
    ] {
        let (edited, receipt) =
            apply_as(&doc, vec![at(&doc, "Page ", 5, page_number(count))], false);
        assert_eq!(receipt.steps[0].part, part);
        assert!(
            receipt.steps[0].warnings[0].contains("each page's own number"),
            "{:?}",
            receipt.steps[0].warnings
        );
        assert_eq!(part_texts(&edited, &part), [text]);
        let fields: Vec<(String, bool, Option<String>)> = edited
            .fields()
            .unwrap()
            .into_iter()
            .filter(|field| field.part == part)
            .map(|field| {
                (
                    field.instruction,
                    field.layout_dependent,
                    field.cached_result,
                )
            })
            .collect();
        let mut expected = vec![("PAGE".to_string(), true, Some("1".to_string()))];
        if count {
            expected.push(("NUMPAGES".into(), true, Some("1".into())));
        }
        assert_eq!(fields, expected);
        // Every run, the caret's "Page " included, is bold.
        let footer = xml(&edited, &part);
        assert_eq!(footer.matches("<w:r>").count(), runs, "{footer}");
        assert_eq!(footer.matches("<w:b/>").count(), runs, "{footer}");
    }

    // Tracked: one insertion holds both fields and the text between them.
    let (tracked, receipt) = apply_as(&doc, vec![at(&doc, "Page ", 5, page_number(true))], true);
    assert!(receipt.steps[0].tracked);
    assert_eq!(xml(&tracked, &part).matches("<w:ins ").count(), 1);

    // Body text takes one too.
    let body = source();
    let (edited, _) = apply_as(
        &body,
        vec![at(&body, "Alpha", 0, page_number(false))],
        false,
    );
    assert_eq!(run_text(&edited, 0), " PAGE 1Alpha paragraph text.");
}

#[test]
fn a_page_number_reads_from_a_wire_row() {
    let field: DocxFieldSpec =
        serde_json::from_value(serde_json::json!({"kind": "page_number"})).unwrap();
    assert_eq!(field, page_number(false));
    let field: DocxFieldSpec =
        serde_json::from_value(serde_json::json!({"kind": "page_number", "page_count": true}))
            .unwrap();
    assert_eq!(field, page_number(true));
}

/// A REF in a header repeats a main-body bookmark: bookmarks are read from
/// the body only.
#[test]
fn a_header_ref_repeats_a_body_bookmark() {
    let doc = source();
    let (doc, receipt) = apply_as(
        &doc,
        vec![DocxOperation::SetHeaderFooter {
            kind: super::super::DocxHeaderFooterKind::Header,
            text: "See ".into(),
            page_number: false,
            alignment: None,
            variant: Default::default(),
            section: None,
            lines: Vec::new(),
            page_count: false,
        }],
        false,
    );
    let part = receipt.steps[0].part.clone();
    let (edited, _) = apply_as(&doc, vec![at(&doc, "See ", 4, reference("Target"))], false);
    assert_eq!(
        part_texts(&edited, &part),
        [r"See  REF Target \h Quarterly results"]
    );
}

/// Word's own fields, scripted on 2026-09-29 (native-word/README.md):
/// an untracked REF Word wrote in the complex form `insert_field` writes,
/// and a tracked DATE Word split into two insertions around an untracked
/// separator, which reads the same but which the resolver refuses.
#[test]
fn word_writes_ref_as_insert_field_does_and_splits_a_tracked_date() {
    let fixture = |name: &str| {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/docx/native-word")
            .join(name);
        DocxDocument::open(std::fs::read(path).unwrap()).unwrap()
    };
    let words = fixture("field-ref-docproperty.docx");
    let fields: Vec<Read> = words.fields().unwrap().iter().map(read).collect();
    assert_eq!(
        fields,
        [
            (
                0,
                DocxFieldForm::Complex,
                DocxFieldKind::Ref,
                r"REF Target \h".into(),
                Some("Quarterly results".into()),
                false
            ),
            // Word wrote this one simple.
            (
                0,
                DocxFieldForm::Simple,
                DocxFieldKind::DocProperty,
                "DOCPROPERTY Company".into(),
                Some("Acme Capital".into()),
                false
            ),
        ]
    );
    // The same REF at the same caret of the source Word edited.
    let source = with_body(
        &created(&["x"]),
        r#"<w:p><w:r><w:t xml:space="preserve">Alpha paragraph text.</w:t></w:r></w:p><w:p><w:r><w:t xml:space="preserve">Bravo </w:t></w:r><w:bookmarkStart w:id="0" w:name="Target"/><w:r><w:t>Quarterly results</w:t></w:r><w:bookmarkEnd w:id="0"/><w:r><w:t xml:space="preserve"> paragraph text.</w:t></w:r></w:p><w:sectPr/>"#,
    );
    let (ours, _) = apply_as(
        &source,
        vec![at(&source, "Alpha", 0, reference("Target"))],
        false,
    );
    let strip = |markup: String| {
        markup
            .replace(r#" w:rsidR="00F56C56""#, "")
            .replace(r#" xml:space="preserve""#, "")
    };
    assert_eq!(
        strip(field_markup(&ours, 0)),
        strip(field_markup(&words, 0))
    );

    let tracked = fixture("field-date-tracked.docx");
    let theirs = &tracked.fields().unwrap()[0];
    assert_eq!(
        read(theirs),
        (
            0,
            DocxFieldForm::Complex,
            DocxFieldKind::Date,
            r#"DATE \@ "yyyy-MM-dd""#.into(),
            Some("2026-09-29".into()),
            false
        )
    );
    let text = r#"Alpha  DATE \@ "yyyy-MM-dd" 2026-09-29paragraph text."#;
    assert_eq!(run_text(&tracked, 0), text);
    let ours = created(&["Alpha paragraph text."]);
    let (ours, _) = apply_as(
        &ours,
        vec![at(&ours, "Alpha", 6, date("yyyy-MM-dd", "2026-09-29"))],
        true,
    );
    assert_eq!(run_text(&ours, 0), text);
    let word = xml(&tracked, MAIN);
    assert_eq!(word.matches("<w:ins ").count(), 2, "Word splits the field");
    assert_eq!(xml(&ours, MAIN).matches("<w:ins ").count(), 1);
    let error = refuse(
        &tracked,
        vec![DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        }],
        false,
    );
    assert!(error.contains("unbalanced complex field"), "{error}");
}

/// Word for Mac accepting and rejecting the tracked field `insert_field`
/// writes, scripted on 2026-09-30 (native-word/README.md): the core's own
/// accept and reject of the same file leave the runs Word's do.
#[test]
fn word_accepts_and_rejects_a_tracked_field_as_the_core_does() {
    // native_cases' authoring-field-tracked.docx, the file Word resolved.
    let doc = DocxDocument::create(&DocxCreateSpec {
        creator: Some("Field author".into()),
        paragraphs: vec![DocxNewParagraph {
            text: "Prepared by .".into(),
            style: None,
        }],
        ..DocxCreateSpec::default()
    })
    .unwrap();
    let edits = vec![at(
        &doc,
        "Prepared",
        12,
        property(DocxDocumentProperty::Author),
    )];
    let (tracked, _) = doc
        .apply(&DocxTransaction {
            author: Some("Field reviewer".into()),
            date: Some("2026-09-18T12:00:00Z".into()),
            ..transaction(&doc, edits, true)
        })
        .unwrap();
    assert_eq!(
        tracked.revision().content_hash,
        "f9579bdb13566f533944597651b9502bf0a919a2445d8739d023f5e90131d169"
    );
    // The paragraph's runs, less Word's revision-session ids and the
    // xml:space Word writes only where whitespace needs it.
    let runs = |doc: &DocxDocument| {
        let paragraph = paragraph_xml(doc, 0);
        let start = paragraph.find("<w:r>").unwrap();
        let end = paragraph.rfind("</w:r>").unwrap() + "</w:r>".len();
        let mut runs = paragraph[start..end].to_string();
        while let Some(at) = runs.find(" w:rsid") {
            let close = at + runs[at..].find("\" ").or(runs[at..].find("\">")).unwrap() + 1;
            runs.replace_range(at..close, "");
        }
        runs.replace(r#" xml:space="preserve""#, "")
    };
    for (edit, word) in [
        (
            DocxOperation::AcceptChanges {
                scope: None,
                by_author: None,
            },
            "field-tracked-accepted.docx",
        ),
        (
            DocxOperation::RejectChanges {
                scope: None,
                by_author: None,
            },
            "field-tracked-rejected.docx",
        ),
    ] {
        let (ours, _) = apply_as(&tracked, vec![edit], false);
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/docx/native-word")
            .join(word);
        let words = DocxDocument::open(std::fs::read(path).unwrap()).unwrap();
        assert_eq!(runs(&ours), runs(&words), "{word}");
        assert_eq!(run_text(&ours, 0), run_text(&words, 0), "{word}");
        let fields =
            |doc: &DocxDocument| doc.fields().unwrap().iter().map(read).collect::<Vec<_>>();
        assert_eq!(fields(&ours), fields(&words), "{word}");
        assert_eq!(words.descriptor().structure.tracked_change_count, 0);
    }
}
