//! Conformance over the checked-in corpus in `fixtures/docx/` (regenerate
//! with `generate.py` there): real Word-template packages carrying styles,
//! numbering, a theme, a table with a merged cell, an image, a hyperlink,
//! header/footer with a field, a comment, tracked changes, a footnote, a
//! bookmark, a Word paragraph id and a macro-enabled `.docm` container. Every
//! reader claim in the master plan's D0 exit is asserted here against those
//! files, and every D1 operation is proven to leave the untouched parts
//! byte-identical.
//!
//! The corpus carries nothing Word refuses. A synthetic part no reader
//! understands used to live here to prove opaque parts survive a save; Word
//! 365 rejected every package carrying it, so it was removed on 2026-09-10
//! and that gate moved to `an_edit_preserves_an_unrecognised_part_byte_for_byte`
//! in `mod.rs`, on a synthetic package where a claim about our zip machinery
//! belongs.

use std::collections::BTreeMap;

use super::package::{Package, PackageLimits};
use super::*;

fn fixture(name: &str) -> Vec<u8> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/docx")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn report() -> DocxDocument {
    DocxDocument::open(fixture("report.docx")).unwrap()
}

fn paragraph<'a>(document: &'a DocxDocument, text: &str) -> &'a DocxParagraph {
    document
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.text == text)
        .unwrap_or_else(|| panic!("no paragraph reads {text:?}"))
}

fn text_anchor(part: &str, text: &str) -> DocxAnchor {
    DocxAnchor {
        kind: "docx".to_string(),
        text_version: None,
        revision: None,
        part: part.to_string(),
        paragraph_id: None,
        run_start: None,
        run_end: None,
        bookmark: None,
        text: Some(text.to_string()),
    }
}

fn review() -> DocxDocument {
    DocxDocument::open(fixture("review.docx")).unwrap()
}

const FIXTURES: [&str; 12] = [
    "report.docx",
    "report.docm",
    "long.docx",
    "review.docx",
    "nested-textbox.docx",
    "alternatecontent-textbox.docx",
    "sections.docx",
    "notes-fields.docx",
    "drawings.docx",
    "scripts-lists.docx",
    "moves.docx",
    "numbering-formats.docx",
];

fn changed_by(run: &DocxRun, kind: DocxChangeKind, author: &str) -> bool {
    run.change
        .as_ref()
        .is_some_and(|change| change.kind == kind && change.author.as_deref() == Some(author))
}

fn inserted_mark(document: &DocxDocument, text: &str) -> bool {
    paragraph(document, text)
        .mark_change
        .as_ref()
        .is_some_and(|change| change.kind == DocxChangeKind::Inserted)
}

fn ranged(anchor: &DocxAnchor, run_start: usize, run_end: usize) -> DocxAnchor {
    DocxAnchor {
        run_start: Some(run_start),
        run_end: Some(run_end),
        ..anchor.clone()
    }
}

fn starting_with<'a>(document: &'a DocxDocument, prefix: &str) -> &'a DocxParagraph {
    document
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.text.starts_with(prefix))
        .unwrap_or_else(|| panic!("no paragraph starts with {prefix:?}"))
}

fn run_texts(paragraph: &DocxParagraph) -> Vec<String> {
    paragraph.runs.iter().map(|run| run.text.clone()).collect()
}

/// The XML of one paragraph in a document, by the same ordinal walk the
/// operations use.
fn paragraph_xml(document: &DocxDocument, paragraph: &DocxParagraph) -> String {
    let package = document.package().unwrap();
    let xml = package.xml(&paragraph.anchor.part).unwrap();
    let first = document
        .descriptor()
        .paragraphs
        .iter()
        .position(|candidate| candidate.anchor.part == paragraph.anchor.part)
        .unwrap();
    let span = wml::paragraph_spans(xml).unwrap()[paragraph.ordinal - first];
    xml[span.start..span.end].to_string()
}

fn transaction(edits: Vec<DocxOperation>) -> DocxTransaction {
    DocxTransaction {
        base_revision: None,
        track_changes: false,
        author: None,
        date: None,
        edits,
    }
}

fn unlimited_package(bytes: &[u8]) -> Package {
    Package::open(
        bytes,
        PackageLimits {
            max_source_bytes: usize::MAX,
            max_parts: usize::MAX,
            max_part_bytes: usize::MAX,
            max_expanded_bytes: usize::MAX,
        },
    )
    .unwrap()
}

fn entry_hashes(bytes: &[u8]) -> BTreeMap<String, String> {
    let package = unlimited_package(bytes);
    package
        .part_names()
        .map(|name| {
            (
                name.to_string(),
                format!("{:x}", Sha256::digest(package.part(name).unwrap())),
            )
        })
        .collect()
}

#[test]
fn the_report_fixture_reads_every_feature_it_carries() {
    let document = report();
    let descriptor = document.descriptor();
    assert_eq!(descriptor.format, DocxFormat::Docx);
    assert_eq!(
        descriptor.title.as_deref(),
        Some("GlassDocx conformance report")
    );
    let structure = &descriptor.structure;
    assert!(!structure.has_macros);
    assert_eq!(structure.header_count, 1);
    assert_eq!(structure.footer_count, 1);
    assert_eq!(structure.table_count, 1);
    assert_eq!(structure.table_row_count, 4);
    assert_eq!(
        structure.table_cell_count, 11,
        "the merged row has two cells"
    );
    assert_eq!(structure.image_count, 1);
    assert_eq!(structure.comment_count, 1);
    assert_eq!(structure.tracked_change_count, 2);
    assert_eq!(structure.bookmark_count, 1);
    assert!(structure.explicit_page_break_count >= 1);
    assert!(structure.link_count >= 1);
    assert!(structure.part_count >= 20, "{}", structure.part_count);

    let title = &descriptor.paragraphs[0];
    assert_eq!(title.anchor.paragraph_id.as_deref(), Some("0A1B2C3D"));
    assert_eq!(title.style_id.as_deref(), Some("Title"));
    assert_eq!(
        paragraph(&document, "1. Purpose").style_id.as_deref(),
        Some("Heading1")
    );
    // Word's list styles carry their numbering at style level.
    assert_eq!(
        paragraph(&document, "Bulleted alpha").style_id.as_deref(),
        Some("ListBullet")
    );
    assert_eq!(
        paragraph(&document, "Bulleted alpha")
            .numbering_id
            .as_deref(),
        Some("1")
    );
    assert_eq!(
        paragraph(&document, "Numbered one").numbering_id.as_deref(),
        Some("5")
    );
    let intro = descriptor
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.text.starts_with("This document exercises"))
        .unwrap();
    assert!(intro
        .runs
        .iter()
        .any(|run| run.bold && run.text == "retained-package reader"));
    assert!(intro
        .runs
        .iter()
        .any(|run| run.italic && run.text == "styles, runs"));
    assert!(intro.text.contains("“like these”"));
    assert!(intro.text.contains("£1.00 for café"));

    let reviewed = descriptor
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.comment_ids.contains(&"0".to_string()))
        .unwrap();
    assert!(reviewed.runs.iter().any(|run| {
        changed_by(run, DocxChangeKind::Deleted, "Reviewer") && run.text == "the original figure"
    }));
    assert!(reviewed.runs.iter().any(|run| {
        changed_by(run, DocxChangeKind::Inserted, "Reviewer") && run.text == "the revised figure"
    }));
    assert_eq!(
        reviewed.runs[1].change.as_ref().unwrap().date.as_deref(),
        Some("2026-09-07T00:00:00Z")
    );
    assert_eq!(descriptor.comments[0].author.as_deref(), Some("Reviewer"));
    assert_eq!(
        descriptor.comments[0].text,
        "Confirm the revised figure against the ledger."
    );
    assert_eq!(
        paragraph(&document, "Bookmarked terms paragraph.").bookmarks,
        vec!["terms".to_string()]
    );
    assert!(descriptor
        .paragraphs
        .iter()
        .any(|paragraph| paragraph.part_kind == DocxPartKind::Footnotes
            && paragraph
                .text
                .contains("Source: the GlassDocx corpus generator.")));
    assert!(descriptor
        .paragraphs
        .iter()
        .any(|paragraph| paragraph.part_kind == DocxPartKind::Header
            && paragraph.text == "GlassDocx corpus — header"));
    assert!(descriptor
        .paragraphs
        .iter()
        .any(|paragraph| paragraph.part_kind == DocxPartKind::Footer
            && paragraph.text.starts_with("Page ")));
    let link = descriptor
        .links
        .iter()
        .find(|link| link.kind == DocxLinkKind::External)
        .unwrap();
    assert_eq!(link.target, "https://example.com/glassdocx");
    assert_eq!(descriptor.images[0].content_type, "image/png");

    let table = &descriptor.tables[0];
    assert_eq!(table.rows[0].cells[0].text, "Quarter");
    assert_eq!(table.rows[3].cells[1].column_span, 2);
    assert_eq!(table.rows[3].cells[1].text, "2,660 (merged)");
    let snapshot = document
        .capture_table(&document.table_candidates()[0].id)
        .unwrap();
    assert_eq!(snapshot.cells.len(), 11);
    assert_eq!(snapshot.source_hash, document.revision().content_hash);
}

#[test]
fn anchors_resolve_by_word_id_bookmark_and_text_on_the_real_fixture() {
    let document = report();
    let by_id = document
        .resolve_anchor(&DocxAnchor {
            kind: "docx".to_string(),
            text_version: None,
            revision: None,
            part: "word/document.xml".to_string(),
            paragraph_id: Some("0A1B2C3D".to_string()),
            run_start: None,
            run_end: None,
            bookmark: None,
            text: None,
        })
        .unwrap();
    assert_eq!(by_id.paragraph.text, "GlassDocx conformance report");
    let by_bookmark = document
        .resolve_anchor(&DocxAnchor {
            kind: "docx".to_string(),
            text_version: None,
            revision: None,
            part: "word/document.xml".to_string(),
            paragraph_id: Some("stale-id".to_string()),
            run_start: None,
            run_end: None,
            bookmark: Some("terms".to_string()),
            text: None,
        })
        .unwrap();
    assert_eq!(by_bookmark.label, "Bookmark terms");
    let hits = document.search("revised figure", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(
        document
            .resolve_anchor(&hits[0].anchor)
            .unwrap()
            .paragraph
            .ordinal,
        hits[0].paragraph_ordinal
    );
    assert!(document
        .resolve_anchor(&text_anchor("word/header1.xml", "corpus — header"))
        .is_ok());
}

/// The corpus is here to be REAL Word documents: every gate in this file means
/// something only because Word opens these files without a repair prompt. A
/// synthetic part no reader understands used to be spliced into three of them
/// to prove opaque parts survive a save; Word 365 on macOS refused every
/// package carrying it, in `word/` and at package level alike (bisected
/// 2026-09-10, both results recorded in `fixtures/docx/repair_probes.py`
/// rungs p12 and p13), so it is gone. The preservation gate it carried lives
/// in `mod.rs`'s `an_edit_preserves_an_unrecognised_part_byte_for_byte`, on a
/// synthetic package.
///
/// This test is the guard against it coming back.
#[test]
fn no_fixture_carries_a_part_word_cannot_read() {
    for name in FIXTURES {
        let bytes = fixture(name);
        let package = unlimited_package(&bytes);
        if let Some(vba) = package.part("word/vbaProject.bin") {
            assert!(
                vba.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]),
                "{name}: a synthetic non-CFB macro is back in the native corpus"
            );
        }
        assert!(
            !package.part_names().any(|part| part.contains("unknown")),
            "{name}: an unreadable part is back in the corpus"
        );
        for rels in ["_rels/.rels", "word/_rels/document.xml.rels"] {
            assert!(
                !package.xml(rels).unwrap().contains("urn:glasswork:fixture"),
                "{name}: {rels} still reaches a fixture-only part"
            );
        }
        assert!(
            !package
                .xml("[Content_Types].xml")
                .unwrap()
                .contains("glasswork"),
            "{name}: [Content_Types].xml still declares a fixture-only part"
        );
    }
}

#[test]
fn every_referenced_style_in_the_native_corpus_is_defined() {
    for name in FIXTURES {
        let bytes = fixture(name);
        let package = unlimited_package(&bytes);
        let styles = wml::style_ids(package.xml("word/styles.xml").unwrap()).unwrap();
        let defined = styles
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<HashSet<_>>();
        for part in package.part_names().filter(|part| is_semantic_part(part)) {
            let mut reader = Reader::from_str(package.xml(part).unwrap());
            loop {
                match reader.read_event().unwrap() {
                    Event::Start(element) | Event::Empty(element)
                        if matches!(
                            element.local_name().as_ref(),
                            b"pStyle" | b"rStyle" | b"tblStyle"
                        ) =>
                    {
                        let id = attribute(&element, b"val").unwrap().unwrap();
                        assert!(
                            defined.contains(id.as_str()),
                            "{name} {part}: undefined style {id}"
                        );
                    }
                    Event::Eof => break,
                    _ => {}
                }
            }
        }
    }
}

#[test]
fn an_edit_leaves_the_package_wiring_byte_identical() {
    // The corpus half of the preservation promise: editing one part rewrites
    // that part and nothing else — not the package relationships, not the
    // content types, not the styles the body still points at.
    let document = report();
    let before = entry_hashes(document.source_bytes());
    let (edited, receipt) = document
        .apply(&transaction(vec![DocxOperation::SetParagraphText {
            anchor: text_anchor("word/document.xml", "Footnoted claim."),
            text: "Footnoted claim, edited in a real package.".to_string(),
        }]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert_eq!(receipt.preservation.parts_patched, ["word/document.xml"]);
    let after = entry_hashes(edited.source_bytes());
    for part in [
        "_rels/.rels",
        "[Content_Types].xml",
        "word/styles.xml",
        "word/media/image1.png",
    ] {
        assert_eq!(before[part], after[part], "{part} changed");
    }
}

#[test]
fn the_docm_fixture_is_macro_enabled_without_a_fake_vba_project() {
    let document = DocxDocument::open(fixture("report.docm")).unwrap();
    assert_eq!(document.descriptor().format, DocxFormat::Docm);
    assert!(!document.descriptor().structure.has_macros);
    let hashes = entry_hashes(document.source_bytes());
    assert!(!hashes.contains_key("word/vbaProject.bin"));
    assert!(document
        .package()
        .unwrap()
        .xml("[Content_Types].xml")
        .unwrap()
        .contains("application/vnd.ms-word.document.macroEnabled.main+xml"));
    let (edited, receipt) = document
        .apply(&transaction(vec![DocxOperation::SetParagraphText {
            anchor: text_anchor("word/document.xml", "Footnoted claim."),
            text: "Footnoted claim, edited in a DOCM.".to_string(),
        }]))
        .unwrap();
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert_eq!(edited.descriptor().format, DocxFormat::Docm);
    let after = entry_hashes(edited.source_bytes());
    for part in ["[Content_Types].xml", "word/styles.xml"] {
        assert_eq!(hashes[part], after[part], "{part} changed");
    }
}

/// Every entry of `bytes` inflated and every event of its XML read and
/// dropped: what the bytes alone cost. It uses `zip` and `quick_xml` and none
/// of this crate's code, so a slower reader cannot slow its own yardstick.
fn package_walk(bytes: &[u8]) -> usize {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut events = 0;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let mut data = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut data).unwrap();
        let name = entry.name().unwrap();
        if !(name.ends_with(".xml") || name.ends_with(".rels")) {
            continue;
        }
        let mut reader = quick_xml::Reader::from_reader(data.as_slice());
        let mut buffer = Vec::new();
        while !matches!(
            reader.read_event_into(&mut buffer).unwrap(),
            quick_xml::events::Event::Eof
        ) {
            events += 1;
            buffer.clear();
        }
    }
    events
}

/// What one call of `subject` costs in [`package_walk`]s of `bytes`. Each
/// round times `walks` walks, then `calls` calls, back to back, and each side
/// keeps its fastest of five rounds. Size the two sides to last about as long
/// (a few hundred milliseconds): a busy machine's time slicing then slows
/// both alike, where a short side escapes the preemption a long one cannot.
/// One 25 ms walk timed against one 75 ms open of long.docx read up to 6.4x
/// under 20 busy loops, against 3.1x idle; twelve walks against four opens
/// never read above 4.7x.
fn cost_in_walks(bytes: &[u8], walks: u32, calls: u32, mut subject: impl FnMut()) -> f64 {
    let (mut walked, mut ran) = (std::time::Duration::MAX, std::time::Duration::MAX);
    for _ in 0..5 {
        let started = std::time::Instant::now();
        for _ in 0..walks {
            std::hint::black_box(package_walk(bytes));
        }
        walked = walked.min(started.elapsed() / walks);
        let started = std::time::Instant::now();
        for _ in 0..calls {
            subject();
        }
        ran = ran.min(started.elapsed() / calls);
    }
    ran.as_secs_f64() / walked.as_secs_f64()
}

/// An open of long.docx may cost this many walks of its bytes. Measured on
/// 2026-10-01 at 2.6-3.6 idle and inside `cargo test --workspace`, up to 4.7
/// under 20 busy loops, and 3.2-3.6 on efficiency cores, busy or not; a
/// reader quadratic in paragraphs read 10.8 and up.
const LONG_OPEN_WALKS: f64 = 8.0;

#[test]
fn the_long_fixture_stays_bounded() {
    let bytes = fixture("long.docx");
    let document = DocxDocument::open(bytes.clone()).unwrap();
    let structure = &document.descriptor().structure;
    assert!(
        structure.paragraph_count > 1_200,
        "{}",
        structure.paragraph_count
    );
    assert_eq!(structure.explicit_page_break_count, 199);
    // Twelve walks last about as long as four opens.
    let walks = cost_in_walks(&bytes, 12, 4, || {
        DocxDocument::open(bytes.clone()).unwrap();
    });
    eprintln!("GlassDocx opened long.docx for {walks:.2} walks of its bytes");
    assert!(
        walks < LONG_OPEN_WALKS,
        "long.docx took {walks:.2} walks of its bytes to open"
    );
    let hits = document.search("page-150-line-3", 5);
    assert_eq!(hits.len(), 1);
    assert!(document.resolve_anchor(&hits[0].anchor).is_ok());
    let started = std::time::Instant::now();
    let (_, receipt) = document
        .apply(&transaction(vec![DocxOperation::InsertParagraph {
            after: Some(hits[0].anchor.clone()),
            text: "Inserted after page 150.".to_string(),
            style: Some("Heading2".to_string()),
        }]))
        .unwrap();
    eprintln!(
        "GlassDocx applied one edit to long.docx in {:?}",
        started.elapsed()
    );
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
}

#[test]
fn nested_textboxes_keep_direct_text_anchors_and_surgical_inner_edits() {
    let bytes = fixture("nested-textbox.docx");
    let document = DocxDocument::open(bytes).unwrap();
    let paragraphs = &document.descriptor().paragraphs;
    let expected = [
        "Before the text box",
        "First nested paragraph",
        "Second nested paragraph",
        "Outer paragraph before  outer paragraph after",
        "After the text box",
    ];
    assert_eq!(
        paragraphs
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>(),
        expected
    );
    let outer = &paragraphs[3];
    for child in &paragraphs[1..3] {
        assert_eq!(child.parent_paragraph_id, outer.anchor.paragraph_id);
        assert_eq!(
            document
                .resolve_anchor(&child.anchor)
                .unwrap()
                .paragraph
                .ordinal,
            child.ordinal
        );
    }
    assert!(outer.parent_paragraph_id.is_none());
    let package = document.package().unwrap();
    let xml = package.xml("word/document.xml").unwrap();
    let spans = wml::paragraph_spans(xml).unwrap();
    assert_eq!(spans.len(), expected.len());
    for (span, text) in spans.iter().zip(expected) {
        let runs = wml::run_spans(&xml[span.start..span.end]).unwrap();
        assert_eq!(
            runs.iter()
                .filter(|run| run.recorded)
                .map(|run| run.text.as_str())
                .collect::<String>(),
            text
        );
    }
    for tracked in [false, true] {
        let mut tx = transaction(vec![DocxOperation::SetParagraphText {
            anchor: paragraphs[1].anchor.clone(),
            text: "Edited inner paragraph".into(),
        }]);
        tx.track_changes = tracked;
        let (edited, receipt) = document.apply(&tx).unwrap();
        assert!(receipt.verification.passed, "{:?}", receipt.verification);
        let updated = edited.package().unwrap();
        let next = updated.xml("word/document.xml").unwrap();
        let next_spans = wml::paragraph_spans(next).unwrap();
        assert_eq!(&xml[..spans[1].start], &next[..next_spans[1].start]);
        assert_eq!(&xml[spans[1].end..], &next[next_spans[1].end..]);
        assert_eq!(edited.descriptor().paragraphs[3].text, outer.text);
        if tracked {
            assert!(edited
                .descriptor()
                .tracked_changes
                .iter()
                .all(|change| change.paragraph_ordinal == Some(1)));
            let (rejected, receipt) = edited
                .apply(&transaction(vec![DocxOperation::RejectChanges {
                    scope: None,
                    by_author: None,
                }]))
                .unwrap();
            assert!(receipt.verification.passed, "{:?}", receipt.verification);
            assert_eq!(
                rejected
                    .descriptor()
                    .paragraphs
                    .iter()
                    .map(|p| p.text.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }
    for edit in [
        DocxOperation::SetParagraphText {
            anchor: outer.anchor.clone(),
            text: "drop textbox".into(),
        },
        DocxOperation::DeleteParagraph {
            anchor: outer.anchor.clone(),
        },
        DocxOperation::DeleteParagraph {
            anchor: paragraphs[1].anchor.clone(),
        },
        DocxOperation::InsertParagraph {
            after: Some(outer.anchor.clone()),
            text: "new".into(),
            style: None,
        },
        DocxOperation::InsertParagraph {
            after: Some(paragraphs[1].anchor.clone()),
            text: "new".into(),
            style: None,
        },
    ] {
        let error = document.apply(&transaction(vec![edit])).err().unwrap();
        assert!(error.contains("nested text-box"), "{error}");
    }
}

#[test]
fn drawingml_nested_paragraphs_never_become_editable_word_anchors() {
    let original = fixture("nested-textbox.docx");
    let package = unlimited_package(&original);
    let xml = package.xml("word/document.xml").unwrap();
    for content in [
        r#"<a:p xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:r><a:t>Different paragraph schema</a:t></a:r></a:p>"#,
        r#"<w:drawing><w:p><w:r><w:t>Unsupported nesting</w:t></w:r></w:p></w:drawing>"#,
    ] {
        let replacement = if content.starts_with("<a:p") {
            xml.replace(
                "<w:p><w:r><w:t>First nested paragraph</w:t></w:r></w:p>",
                content,
            )
        } else {
            xml.replace("<w:txbxContent>", "<w:customXml>")
                .replace("</w:txbxContent>", "</w:customXml>")
        };
        let patches = BTreeMap::from([(
            "word/document.xml".to_string(),
            Some(replacement.into_bytes()),
        )]);
        let edited = package::save_patched(&original, &patches).unwrap();
        let error = DocxDocument::open(edited).unwrap_err();
        assert!(
            error.contains("nested paragraph outside supported Word text-box content"),
            "{error}"
        );
    }
}

#[test]
fn nested_native_id_and_run_state_survive_exact_review_and_inner_edit() {
    let body = r#"<w:tbl><w:tr><w:tc><w:p w14:paraId="OUTER"><w:r><w:rPr><w:b/></w:rPr><w:t>before </w:t><w:pict><w:txbxContent><w:p w14:paraId="INNER"><w:del w:id="7" w:author="Reviewer"><w:r><w:rPr><w:i/></w:rPr><w:delText>inner</w:delText></w:r></w:del></w:p></w:txbxContent></w:pict><w:t>after</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#;
    let document = synthetic(body, None, None);
    let ps = &document.descriptor().paragraphs;
    assert_eq!(
        ps.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(),
        ["inner", "before after"]
    );
    assert_eq!(ps[0].parent_paragraph_id.as_deref(), Some("OUTER"));
    assert!(ps[0].runs[0].italic);
    assert!(!ps[0].runs[0].bold);
    assert!(ps[1].runs[0].bold);
    assert!(!ps[1].runs[0].italic);
    assert!(ps[1].runs[0].change.is_none());
    assert_eq!(
        document.descriptor().tables[0].rows[0].cells[0].paragraph_ordinals,
        [0, 1]
    );
    let change = &document.descriptor().tracked_changes[0];
    assert_eq!(change.paragraph_ordinal, Some(0));
    let mut tx = transaction(vec![DocxOperation::ResolveChange {
        identity: change.identity.clone(),
        action: DocxReviewVerb::Reject,
    }]);
    tx.base_revision = Some(document.revision().clone());
    let (reviewed, receipt) = document.apply(&tx).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(
        reviewed.descriptor().paragraphs[0]
            .anchor
            .paragraph_id
            .as_deref(),
        Some("INNER")
    );
    let (edited, receipt) = reviewed
        .apply(&transaction(vec![DocxOperation::SetParagraphText {
            anchor: reviewed.descriptor().paragraphs[0].anchor.clone(),
            text: "new inner".into(),
        }]))
        .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(
        edited.descriptor().paragraphs[0]
            .anchor
            .paragraph_id
            .as_deref(),
        Some("INNER")
    );
    assert_eq!(
        across_revisions(&edited.descriptor().paragraphs[1]),
        across_revisions(&ps[1])
    );
}

#[test]
fn nested_exact_comment_and_tracked_row_removal_keep_postorder_receipts() {
    let textbox = r#"<w:p w14:paraId="OUTER"><w:r><w:t>outside</w:t></w:r><w:r><w:pict><w:txbxContent><w:p w14:paraId="INNER"><w:r><w:t>inside text</w:t></w:r></w:p></w:txbxContent></w:pict></w:r></w:p>"#;
    let document = synthetic(textbox, None, None);
    let mut tx = transaction(vec![DocxOperation::AddCommentTextRange {
        anchor: document.descriptor().paragraphs[0].anchor.clone(),
        start: 0,
        end: 6,
        expected_text: "inside".into(),
        text: "Keep the box".into(),
    }]);
    tx.base_revision = Some(document.revision().clone());
    let (commented, receipt) = document.apply(&tx).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(commented.descriptor().paragraphs[0].comment_ids.len(), 1);
    assert!(commented.descriptor().paragraphs[1].comment_ids.is_empty());
    assert_eq!(commented.descriptor().paragraphs[1].text, "outside");
    let document = synthetic(
        &format!(
            r#"<w:tbl><w:tr><w:trPr><w:del w:id="5" w:author="Reviewer"/></w:trPr><w:tc>{textbox}</w:tc></w:tr><w:tr><w:tc>{}</w:tc></w:tr></w:tbl>"#,
            plain("surviving cell")
        ),
        None,
        None,
    );
    let (reviewed, receipt) = document
        .apply(&transaction(vec![DocxOperation::AcceptChanges {
            scope: None,
            by_author: None,
        }]))
        .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(reviewed.descriptor().paragraphs.len(), 1);
    assert_eq!(reviewed.descriptor().paragraphs[0].text, "surviving cell");
    assert_eq!(reviewed.descriptor().tables[0].rows.len(), 1);
}

/// Word 2010+ saves a text box twice: a DrawingML shape in `mc:Choice` and
/// the same story in a VML shape in `mc:Fallback`. Both hold a
/// `w:txbxContent`. Before 2026-09-28 the reader took both, so search found
/// every line of the box twice (hits at ordinals 3 and 7) and an edit to one
/// copy left the other stale while verification passed.
#[test]
fn alternate_content_text_box_is_read_once() {
    let document = DocxDocument::open(fixture("alternatecontent-textbox.docx")).unwrap();
    let paragraphs = &document.descriptor().paragraphs;
    let story = [
        "Quarterly highlights",
        "Revenue grew in every region.",
        "Margins held steady.",
        "Outlook unchanged.",
    ];
    // Both copies keep their ordinals: every walk still counts each `w:p`.
    let mut expected = vec!["Before the text box"];
    expected.extend(story);
    expected.extend(story);
    expected.extend(["Anchor paragraph holds the text box.", "After the text box"]);
    assert_eq!(
        paragraphs
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>(),
        expected
    );
    let anchor = &paragraphs[9];
    for (ordinal, paragraph) in paragraphs.iter().enumerate().take(9).skip(1) {
        let (branch, twin) = if ordinal < 5 {
            (DocxAlternateBranch::Choice, ordinal + 4)
        } else {
            (DocxAlternateBranch::Fallback, ordinal - 4)
        };
        assert_eq!(
            paragraph.alternate,
            Some(DocxAlternate {
                branch,
                twin_ordinal: Some(twin)
            }),
            "paragraph {ordinal}"
        );
        assert_eq!(paragraph.parent_paragraph_id, anchor.anchor.paragraph_id);
    }
    for ordinal in [0, 9, 10] {
        assert_eq!(paragraphs[ordinal].alternate, None);
    }

    let hits = document.search("Margins held steady", 10);
    assert_eq!(
        hits.iter()
            .map(|hit| hit.paragraph_ordinal)
            .collect::<Vec<_>>(),
        [3],
        "one hit per visible line"
    );
    assert_eq!(document.search("every region", 10).len(), 1);
    assert_eq!(
        document
            .plain_text()
            .matches("Revenue grew in every region.")
            .count(),
        1
    );
    // A text-only citation lands on the copy Word shows.
    assert_eq!(
        document
            .resolve_anchor(&text_anchor("word/document.xml", "Outlook unchanged"))
            .unwrap()
            .paragraph
            .ordinal,
        4
    );
    // A box saved once is not labelled.
    let vml_only = DocxDocument::open(fixture("nested-textbox.docx")).unwrap();
    assert!(vml_only
        .descriptor()
        .paragraphs
        .iter()
        .all(|paragraph| paragraph.alternate.is_none()));
}

fn alternate_textbox() -> DocxDocument {
    DocxDocument::open(fixture("alternatecontent-textbox.docx")).unwrap()
}

fn guarded(document: &DocxDocument, edits: Vec<DocxOperation>, tracked: bool) -> DocxTransaction {
    DocxTransaction {
        base_revision: Some(document.revision().clone()),
        track_changes: tracked,
        author: Some("Analyst".into()),
        date: Some("2026-09-28T00:00:00Z".into()),
        edits,
    }
}

/// An edit to the copy Word shows reaches the legacy copy too, in one step
/// and one receipt outcome, and nothing outside the two paragraphs moves.
#[test]
fn alternate_content_edits_reach_both_copies() {
    let document = alternate_textbox();
    let paragraphs = &document.descriptor().paragraphs;
    let anchor = |ordinal: usize| paragraphs[ordinal].anchor.clone();
    let edits: Vec<(usize, DocxOperation)> = vec![
        (
            3,
            DocxOperation::SetParagraphText {
                anchor: anchor(3),
                text: "Margins widened.".into(),
            },
        ),
        (
            2,
            DocxOperation::SetParagraphText {
                anchor: DocxAnchor {
                    run_start: Some(1),
                    run_end: Some(2),
                    ..anchor(2)
                },
                text: "every market".into(),
            },
        ),
        (
            2,
            DocxOperation::ReplaceTextRange {
                anchor: anchor(2),
                start: 8,
                end: 12,
                expected_text: "grew".into(),
                text: "rose".into(),
            },
        ),
        (
            4,
            DocxOperation::InsertText {
                anchor: anchor(4),
                offset: 0,
                text: "Guidance: ".into(),
                after_objects: None,
            },
        ),
        (
            1,
            DocxOperation::FormatTextRange {
                anchor: anchor(1),
                start: 0,
                end: 9,
                expected_text: "Quarterly".into(),
                format: DocxRunFormat {
                    italic: Some(true),
                    ..DocxRunFormat::default()
                },
            },
        ),
        (
            1,
            DocxOperation::FormatParagraph {
                anchor: anchor(1),
                format: DocxParagraphFormat {
                    alignment: Some(DocxAlignment::Center),
                    ..DocxParagraphFormat::default()
                },
            },
        ),
    ];
    let source = document.package().unwrap();
    let source_xml = source.xml("word/document.xml").unwrap();
    let source_spans = wml::paragraph_spans(source_xml).unwrap();
    for tracked in [false, true] {
        for (ordinal, edit) in &edits {
            let label = format!("{edit:?} tracked={tracked}");
            let transaction = guarded(&document, vec![edit.clone()], tracked);
            let (edited, receipt) = document.apply(&transaction).unwrap();
            assert!(
                receipt.verification.passed,
                "{label}: {:?}",
                receipt.verification
            );
            assert_eq!(receipt.steps.len(), 1, "{label}");
            assert!(
                receipt.steps[0]
                    .detail
                    .contains("legacy (VML) copy took the same edit"),
                "{label}: {}",
                receipt.steps[0].detail
            );
            verify_transaction(
                document.source_bytes().to_vec(),
                &transaction,
                edited.source_bytes(),
            )
            .unwrap_or_else(|error| panic!("{label}: {error:?}"));

            let reopened = &edited.descriptor().paragraphs;
            assert_eq!(reopened.len(), paragraphs.len(), "{label}");
            let (primary, legacy) = (&reopened[*ordinal], &reopened[ordinal + 4]);
            assert_ne!(
                (&primary.runs, primary.alignment),
                (&paragraphs[*ordinal].runs, paragraphs[*ordinal].alignment),
                "{label}: nothing changed"
            );
            assert_eq!(primary.runs, legacy.runs, "{label}");
            assert_eq!(primary.alignment, legacy.alignment, "{label}");
            assert_eq!(
                legacy.alternate,
                Some(DocxAlternate {
                    branch: DocxAlternateBranch::Fallback,
                    twin_ordinal: Some(*ordinal)
                }),
                "{label}"
            );
            // Surgical: only the two copies of the paragraph changed.
            let output = edited.package().unwrap();
            let xml = output.xml("word/document.xml").unwrap();
            let spans = wml::paragraph_spans(xml).unwrap();
            let (choice, fallback) = (spans[*ordinal], spans[ordinal + 4]);
            let (was_choice, was_fallback) = (source_spans[*ordinal], source_spans[ordinal + 4]);
            assert_eq!(
                &xml[..choice.start],
                &source_xml[..was_choice.start],
                "{label}"
            );
            assert_eq!(
                &xml[choice.end..fallback.start],
                &source_xml[was_choice.end..was_fallback.start],
                "{label}"
            );
            assert_eq!(
                &xml[fallback.end..],
                &source_xml[was_fallback.end..],
                "{label}"
            );
            if !tracked {
                // The same operation on the same bytes writes the same bytes.
                assert_eq!(
                    &xml[choice.start..choice.end],
                    &xml[fallback.start..fallback.end],
                    "{label}"
                );
            }
        }
    }
}

/// Anything that cannot reach both copies is refused before a byte is
/// written: an edit aimed at the legacy copy, an operation that is not
/// mirrored, and any edit once the copies no longer agree.
#[test]
fn alternate_content_refuses_edits_that_cannot_reach_both_copies() {
    let document = alternate_textbox();
    let paragraphs = &document.descriptor().paragraphs;
    let primary_id = paragraphs[3].anchor.paragraph_id.clone().unwrap();
    let error = document
        .apply(&guarded(
            &document,
            vec![DocxOperation::SetParagraphText {
                anchor: paragraphs[7].anchor.clone(),
                text: "Legacy only".into(),
            }],
            false,
        ))
        .unwrap_err();
    assert!(
        error.contains("legacy VML copy") && error.contains(&primary_id),
        "{error}"
    );

    let choice = paragraphs[3].anchor.clone();
    let refused = [
        DocxOperation::AddComment {
            anchor: choice.clone(),
            text: "note".into(),
        },
        DocxOperation::AddCommentTextRange {
            anchor: choice.clone(),
            start: 0,
            end: 7,
            expected_text: "Margins".into(),
            text: "note".into(),
        },
        DocxOperation::InsertHyperlink {
            anchor: choice.clone(),
            start: 0,
            end: 7,
            expected_text: "Margins".into(),
            url: "https://example.com".into(),
        },
        DocxOperation::InsertNote {
            kind: DocxNoteKind::Footnote,
            anchor: choice.clone(),
            offset: 7,
            text: "note".into(),
        },
        DocxOperation::FormatParagraph {
            anchor: choice.clone(),
            format: DocxParagraphFormat {
                list: Some(DocxListKind::Bullet),
                ..DocxParagraphFormat::default()
            },
        },
        DocxOperation::FormatParagraph {
            anchor: choice.clone(),
            format: DocxParagraphFormat {
                list_level: Some(0),
                ..DocxParagraphFormat::default()
            },
        },
        DocxOperation::SplitParagraph {
            anchor: choice.clone(),
            offset: 7,
        },
        DocxOperation::DeleteParagraph {
            anchor: choice.clone(),
        },
        DocxOperation::InsertParagraph {
            after: Some(choice.clone()),
            text: "new".into(),
            style: None,
        },
        DocxOperation::AcceptChanges {
            scope: Some(choice.clone()),
            by_author: None,
        },
    ];
    for edit in refused {
        let error = document
            .apply(&guarded(&document, vec![edit.clone()], false))
            .unwrap_err();
        assert!(error.contains("saved twice"), "{edit:?}: {error}");
    }

    // The copies disagree: a legacy copy another writer left stale.
    let package = unlimited_package(document.source_bytes());
    let xml = package.xml("word/document.xml").unwrap();
    let stale_at = xml.rfind("Margins held steady.").unwrap();
    let mut stale = xml.to_string();
    stale.replace_range(stale_at..stale_at + 20, "Margins held firm.");
    let stale = DocxDocument::open(
        package::save_patched(
            document.source_bytes(),
            &BTreeMap::from([("word/document.xml".to_string(), Some(stale.into_bytes()))]),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        stale.search("held firm", 5).len(),
        0,
        "the legacy copy is not read"
    );
    // Nor is it cited: a text-only anchor matching only the legacy copy
    // resolves nowhere rather than to ordinal 7.
    assert!(stale
        .resolve_anchor(&text_anchor("word/document.xml", "held firm"))
        .is_err());
    // The receipt check behind every mirrored edit sees the difference.
    assert_eq!(
        alternate_content::mirror_mismatch(document.descriptor(), &paragraphs[3].anchor),
        None
    );
    let mismatch = alternate_content::mirror_mismatch(
        stale.descriptor(),
        &stale.descriptor().paragraphs[3].anchor,
    )
    .unwrap();
    assert!(mismatch.contains("Margins held firm."), "{mismatch}");
    let error = stale
        .apply(&guarded(
            &stale,
            vec![DocxOperation::SetParagraphText {
                anchor: stale.descriptor().paragraphs[3].anchor.clone(),
                text: "Margins widened.".into(),
            }],
            false,
        ))
        .unwrap_err();
    assert!(error.contains("legacy copy differs"), "{error}");

    // The copies cannot be paired: the legacy copy lost a paragraph.
    let short = xml.replacen(
        "<w:p><w:r><w:t>Outlook unchanged.</w:t></w:r></w:p></w:txbxContent></v:textbox>",
        "</w:txbxContent></v:textbox>",
        1,
    );
    assert_ne!(short, xml);
    let short = DocxDocument::open(
        package::save_patched(
            document.source_bytes(),
            &BTreeMap::from([("word/document.xml".to_string(), Some(short.into_bytes()))]),
        )
        .unwrap(),
    )
    .unwrap();
    let unpaired = &short.descriptor().paragraphs[1];
    assert_eq!(
        unpaired.alternate,
        Some(DocxAlternate {
            branch: DocxAlternateBranch::Choice,
            twin_ordinal: None
        })
    );
    let error = short
        .apply(&guarded(
            &short,
            vec![DocxOperation::SetParagraphText {
                anchor: unpaired.anchor.clone(),
                text: "Highlights".into(),
            }],
            false,
        ))
        .unwrap_err();
    assert!(error.contains("legacy copy differs"), "{error}");
    assert!(
        alternate_content::mirror_mismatch(short.descriptor(), &unpaired.anchor)
            .unwrap()
            .contains("no longer paired")
    );
}

/// The fixture with its body rewritten, as another writer might leave it.
fn alternate_textbox_rewritten(rewrite: impl FnOnce(&str) -> String) -> DocxDocument {
    let source = alternate_textbox();
    let package = unlimited_package(source.source_bytes());
    let xml = package.xml("word/document.xml").unwrap();
    let rewritten = rewrite(xml);
    assert_ne!(rewritten, xml, "the rewrite changed nothing");
    DocxDocument::open(
        package::save_patched(
            source.source_bytes(),
            &BTreeMap::from([(
                "word/document.xml".to_string(),
                Some(rewritten.into_bytes()),
            )]),
        )
        .unwrap(),
    )
    .unwrap()
}

/// The fixture with the legacy copy's "every region" run no longer bold:
/// the two copies read the same text and differ only in formatting.
fn alternate_textbox_unbolded() -> DocxDocument {
    alternate_textbox_rewritten(|xml| {
        let bold = "<w:r><w:rPr><w:b/></w:rPr><w:t>every region";
        let at = xml.rfind(bold).unwrap();
        let mut xml = xml.to_string();
        xml.replace_range(at..at + bold.len(), "<w:r><w:t>every region");
        xml
    })
}

/// Copies that read the same text but differ in formatting are refused
/// before anything is written, and the refusal names what differs. Before
/// 2026-09-28 only the run texts were compared: both copies were written,
/// then verification failed with a message that printed two identical texts.
#[test]
fn alternate_content_refuses_copies_that_differ_only_in_formatting() {
    let document = alternate_textbox_unbolded();
    let paragraphs = &document.descriptor().paragraphs;
    assert_eq!(paragraphs[2].text, paragraphs[6].text);
    assert!(paragraphs[2].runs[1].bold && !paragraphs[6].runs[1].bold);
    let edits = [
        DocxOperation::SetParagraphText {
            anchor: DocxAnchor {
                run_start: Some(1),
                run_end: Some(2),
                ..paragraphs[2].anchor.clone()
            },
            text: "every market".into(),
        },
        DocxOperation::InsertText {
            anchor: paragraphs[2].anchor.clone(),
            offset: 0,
            text: "Q3: ".into(),
            after_objects: None,
        },
    ];
    for tracked in [false, true] {
        for edit in &edits {
            let error = document
                .apply(&guarded(&document, vec![edit.clone()], tracked))
                .unwrap_err();
            assert!(
                error.contains("legacy copy differs") && error.contains("character formatting"),
                "{edit:?} tracked={tracked}: {error}"
            );
        }
    }
}

/// Contract version 5: copies that differ only in a value the reader gained
/// then (here the VML copy's size) refuse as well. Version 4 read them alike
/// and mirrored the edit into both.
#[test]
fn alternate_content_refuses_copies_that_differ_only_in_size() {
    let document = alternate_textbox_rewritten(|xml| {
        let bold = "<w:r><w:rPr><w:b/></w:rPr><w:t>every region";
        let at = xml.rfind(bold).unwrap();
        let mut xml = xml.to_string();
        xml.replace_range(
            at..at + bold.len(),
            r#"<w:r><w:rPr><w:b/><w:sz w:val="28"/></w:rPr><w:t>every region"#,
        );
        xml
    });
    let paragraphs = &document.descriptor().paragraphs;
    assert_eq!(paragraphs[2].text, paragraphs[6].text);
    assert_eq!(paragraphs[2].runs[1].font_size_half_points, None);
    assert_eq!(paragraphs[6].runs[1].font_size_half_points, Some(28));
    let edit = DocxOperation::InsertText {
        anchor: paragraphs[2].anchor.clone(),
        offset: 0,
        text: "Q3: ".into(),
        after_objects: None,
    };
    let error = document
        .apply(&guarded(&document, vec![edit], false))
        .unwrap_err();
    assert!(
        error.contains("legacy copy differs") && error.contains("character formatting"),
        "{error}"
    );
}

/// Contract version 6: copies that differ only in paragraph layout (here
/// the VML copy's space after) refuse as well. Version 5 read them alike.
#[test]
fn alternate_content_refuses_copies_that_differ_only_in_layout() {
    let document = alternate_textbox_rewritten(|xml| {
        let legacy = "<w:p><w:r><w:t xml:space=\"preserve\">Revenue grew in ";
        let at = xml.rfind(legacy).unwrap();
        let mut xml = xml.to_string();
        xml.insert_str(
            at + "<w:p>".len(),
            r#"<w:pPr><w:spacing w:after="120"/></w:pPr>"#,
        );
        xml
    });
    let paragraphs = &document.descriptor().paragraphs;
    assert_eq!(paragraphs[2].text, paragraphs[6].text);
    assert_eq!(paragraphs[2].layout.spacing, None);
    assert_eq!(
        paragraphs[6]
            .layout
            .spacing
            .and_then(|spacing| spacing.after_twips),
        Some(120)
    );
    let edit = DocxOperation::InsertText {
        anchor: paragraphs[2].anchor.clone(),
        offset: 0,
        text: "Q3: ".into(),
        after_objects: None,
    };
    let error = document
        .apply(&guarded(&document, vec![edit], false))
        .unwrap_err();
    assert!(
        error.contains("legacy copy differs") && error.contains("paragraph layout"),
        "{error}"
    );
}

/// The receipt's legacy-copy check decides a mirrored step on its own: a
/// step whose own check passes still fails once the reopened twin differs,
/// and the failure names what differs.
#[test]
fn a_mirrored_step_fails_verification_when_the_legacy_copy_differs() {
    let intact = DocxPreservationReport {
        parts_patched: vec!["word/document.xml".to_string()],
        parts_added: Vec::new(),
        parts_removed: Vec::new(),
        parts_copied: 0,
        untouched_parts_byte_identical: true,
        mismatched_parts: Vec::new(),
    };
    let verdict = |document: &DocxDocument| {
        super::operations::verdict_for_mirrored_step(
            document,
            "word/document.xml",
            2,
            "Revenue grew in every region.",
            &intact,
        )
    };
    let (outcome, verification) = verdict(&alternate_textbox());
    assert!(verification.passed, "{verification:?}");
    assert!(outcome.verified);
    assert!(
        outcome
            .detail
            .contains("legacy (VML) copy took the same edit"),
        "{}",
        outcome.detail
    );
    // One check per step, one per mirrored copy, preservation, no-op.
    assert_eq!(verification.checks_run, 4);

    let stale = alternate_textbox_rewritten(|xml| {
        let at = xml.rfind("every region").unwrap();
        let mut xml = xml.to_string();
        xml.replace_range(at..at + "every region".len(), "every market");
        xml
    });
    for (document, names) in [
        (stale, "every market"),
        (
            alternate_textbox_unbolded(),
            "its character formatting differs",
        ),
    ] {
        let (outcome, verification) = verdict(&document);
        assert!(!outcome.verified, "{}", outcome.detail);
        assert!(!verification.passed);
        assert!(
            verification.checks_failed.iter().any(|failure| {
                failure.contains("step 1 (set_paragraph_text)")
                    && failure.contains("legacy copy")
                    && failure.contains(names)
            }),
            "{:?}",
            verification.checks_failed
        );
    }
}

/// Word writes a `w14:paraId` on text-box paragraphs, and the legacy copy
/// repeats its twin's. The copy Word shows keeps the Word id; the repeat
/// takes a generated one, which the mirrored edit then addresses.
#[test]
fn alternate_content_shared_word_ids_stay_on_the_choice_copy() {
    let story = r#"<w:txbxContent><w:p w14:paraId="1A2B3C4D"><w:r><w:t>First line</w:t></w:r></w:p><w:p w14:paraId="2B3C4D5E"><w:r><w:t>Second line</w:t></w:r></w:p></w:txbxContent>"#;
    let body = format!(
        r#"<w:p><w:r><mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice Requires="wps"><w:drawing>{story}</w:drawing></mc:Choice><mc:Fallback><w:pict>{story}</w:pict></mc:Fallback></mc:AlternateContent></w:r><w:r><w:t>Holder</w:t></w:r></w:p>"#
    );
    let document = synthetic(&body, None, None);
    let ids = |document: &DocxDocument| {
        document
            .descriptor()
            .paragraphs
            .iter()
            .map(|paragraph| paragraph.anchor.paragraph_id.clone().unwrap())
            .collect::<Vec<_>>()
    };
    let before = ids(&document);
    assert_eq!(before[..2], ["1A2B3C4D", "2B3C4D5E"]);
    assert!(
        before[2..4].iter().all(|id| id.starts_with("gw-")),
        "{before:?}"
    );
    let paragraphs = &document.descriptor().paragraphs;
    assert_eq!(
        paragraphs[1].alternate,
        Some(DocxAlternate {
            branch: DocxAlternateBranch::Choice,
            twin_ordinal: Some(3)
        })
    );
    for tracked in [false, true] {
        let (edited, receipt) = document
            .apply(&guarded(
                &document,
                vec![DocxOperation::SetParagraphText {
                    anchor: paragraphs[1].anchor.clone(),
                    text: "Second line, edited".into(),
                }],
                tracked,
            ))
            .unwrap();
        assert!(
            receipt.verification.passed,
            "tracked={tracked}: {:?}",
            receipt.verification
        );
        let reopened = &edited.descriptor().paragraphs;
        // Tracked, the paragraph also reads the deleted "Second line".
        assert!(
            reopened[1].text.ends_with("Second line, edited"),
            "tracked={tracked}: {}",
            reopened[1].text
        );
        assert_eq!(reopened[1].runs, reopened[3].runs, "tracked={tracked}");
        let after = ids(&edited);
        assert_eq!(after[..2], before[..2], "tracked={tracked}");
        assert!(after[3].starts_with("gw-"), "tracked={tracked}: {after:?}");
    }
}

/// A twice-saved box inside a twice-saved box holds four copies of each
/// of its lines, more than one twin can name. Search reads the one copy
/// Word shows, and every copy refuses edits, so none is left behind.
#[test]
fn alternate_content_nested_boxes_read_once_and_refuse_edits() {
    let saved_twice = |story: &str| {
        format!(
            r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice Requires="wps"><w:drawing><w:txbxContent>{story}</w:txbxContent></w:drawing></mc:Choice><mc:Fallback><w:pict><w:txbxContent>{story}</w:txbxContent></w:pict></mc:Fallback></mc:AlternateContent>"#
        )
    };
    let outer_story = format!(
        "<w:p><w:r>{}</w:r><w:r><w:t>Outer line</w:t></w:r></w:p>",
        saved_twice(&plain("Inner line"))
    );
    let document = synthetic(
        &format!(
            "<w:p><w:r>{}</w:r><w:r><w:t>Holder</w:t></w:r></w:p>",
            saved_twice(&outer_story)
        ),
        None,
        None,
    );
    let paragraphs = &document.descriptor().paragraphs;
    // Closing order: each outer copy holds the inner box's two copies,
    // then its own line.
    let (choice, fallback) = (DocxAlternateBranch::Choice, DocxAlternateBranch::Fallback);
    let expected = [
        ("Inner line", Some((choice, None))),
        ("Inner line", Some((fallback, None))),
        ("Outer line", Some((choice, Some(5)))),
        ("Inner line", Some((fallback, None))),
        ("Inner line", Some((fallback, None))),
        ("Outer line", Some((fallback, Some(2)))),
        ("Holder", None),
    ];
    assert_eq!(paragraphs.len(), expected.len());
    for (paragraph, (text, alternate)) in paragraphs.iter().zip(expected) {
        assert_eq!(paragraph.text, text);
        assert_eq!(
            paragraph.alternate,
            alternate.map(|(branch, twin_ordinal)| DocxAlternate {
                branch,
                twin_ordinal
            }),
            "paragraph {}",
            paragraph.ordinal
        );
    }
    let hits = |text: &str| {
        document
            .search(text, 10)
            .iter()
            .map(|hit| hit.paragraph_ordinal)
            .collect::<Vec<_>>()
    };
    assert_eq!(hits("Inner line"), [0]);
    assert_eq!(hits("Outer line"), [2]);
    for (ordinal, refusal) in [(0, "legacy copy differs"), (3, "legacy VML copy")] {
        let error = document
            .apply(&guarded(
                &document,
                vec![DocxOperation::SetParagraphText {
                    anchor: paragraphs[ordinal].anchor.clone(),
                    text: "Edited".into(),
                }],
                false,
            ))
            .unwrap_err();
        assert!(error.contains(refusal), "paragraph {ordinal}: {error}");
    }
}

/// A mirrored tracked edit leaves one revision in each copy. Resolving one
/// of them alone would leave the copies apart, so it is refused; a
/// whole-document review resolves both.
#[test]
fn alternate_content_review_resolves_both_copies_or_neither() {
    let document = alternate_textbox();
    let (edited, receipt) = document
        .apply(&guarded(
            &document,
            vec![DocxOperation::SetParagraphText {
                anchor: document.descriptor().paragraphs[3].anchor.clone(),
                text: "Margins widened.".into(),
            }],
            true,
        ))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let change = edited.descriptor().tracked_changes[0].clone();
    let error = edited
        .apply(&guarded(
            &edited,
            vec![DocxOperation::ResolveChange {
                identity: change.identity,
                action: DocxReviewVerb::Accept,
            }],
            false,
        ))
        .unwrap_err();
    assert!(error.contains("saved twice"), "{error}");
    for verb in [DocxReviewVerb::Accept, DocxReviewVerb::Reject] {
        let edit = match verb {
            DocxReviewVerb::Accept => DocxOperation::AcceptChanges {
                scope: None,
                by_author: None,
            },
            DocxReviewVerb::Reject => DocxOperation::RejectChanges {
                scope: None,
                by_author: None,
            },
        };
        let (reviewed, receipt) = edited.apply(&guarded(&edited, vec![edit], false)).unwrap();
        assert!(receipt.verification.passed, "{:?}", receipt.verification);
        let paragraphs = &reviewed.descriptor().paragraphs;
        assert!(reviewed.descriptor().tracked_changes.is_empty());
        assert_eq!(paragraphs[3].runs, paragraphs[7].runs);
        assert_eq!(
            paragraphs[3].text,
            match verb {
                DocxReviewVerb::Accept => "Margins widened.",
                DocxReviewVerb::Reject => "Margins held steady.",
            }
        );
    }
}

/// When only one branch holds text-box paragraphs — the fallback is a
/// picture — there is one reading and nothing to keep in step.
#[test]
fn alternate_content_with_text_in_one_branch_edits_as_usual() {
    let body = r#"<w:p><w:r><mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice Requires="wps"><w:drawing><w:txbxContent><w:p><w:r><w:t>Only copy</w:t></w:r></w:p></w:txbxContent></w:drawing></mc:Choice><mc:Fallback><w:pict/></mc:Fallback></mc:AlternateContent></w:r><w:r><w:t>Holder</w:t></w:r></w:p>"#;
    let document = synthetic(body, None, None);
    let paragraphs = &document.descriptor().paragraphs;
    assert_eq!(paragraphs[0].text, "Only copy");
    assert!(paragraphs
        .iter()
        .all(|paragraph| paragraph.alternate.is_none()));
    let (edited, receipt) = document
        .apply(&transaction(vec![DocxOperation::SetParagraphText {
            anchor: paragraphs[0].anchor.clone(),
            text: "Edited copy".into(),
        }]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(!receipt.steps[0].detail.contains("legacy"));
    assert_eq!(edited.descriptor().paragraphs[0].text, "Edited copy");
}

/// A paragraph mark inside a text box merges with the next paragraph of the
/// same box on review, as in the body; in a twice-saved box both copies
/// carry the mark and merge alike, so they stay paired.
#[test]
fn text_box_paragraph_marks_merge_within_the_box_on_review() {
    let document = alternate_textbox_rewritten(|xml| {
        xml.replace(
            "<w:p><w:r><w:t>Quarterly highlights</w:t></w:r></w:p>",
            r#"<w:p><w:pPr><w:rPr><w:ins w:id="90" w:author="Word"/></w:rPr></w:pPr><w:r><w:t>Quarterly highlights</w:t></w:r></w:p>"#,
        )
    });
    let (rejected, receipt) = document
        .apply(&transaction(vec![DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        }]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let paragraphs = &rejected.descriptor().paragraphs;
    let merged = "Quarterly highlightsRevenue grew in every region.";
    assert_eq!(
        paragraphs
            .iter()
            .filter(|paragraph| paragraph.text == merged)
            .map(|paragraph| paragraph.alternate.clone())
            .collect::<Vec<_>>(),
        [DocxAlternateBranch::Choice, DocxAlternateBranch::Fallback]
            .into_iter()
            .zip([4, 1])
            .map(|(branch, twin)| Some(DocxAlternate {
                branch,
                twin_ordinal: Some(twin)
            }))
            .collect::<Vec<_>>()
    );
    assert_eq!(paragraphs[7].text, "Anchor paragraph holds the text box.");
}

/// When only the choice copy carries the mark, a whole-document review
/// joins that copy alone: the copies no longer pair one to one, so every
/// later edit in the box refuses rather than reach one copy.
#[test]
fn a_mark_in_one_copy_of_a_text_box_joins_only_that_copy_and_unpairs_the_box() {
    let document = alternate_textbox_rewritten(|xml| {
        xml.replacen(
            "<w:p><w:r><w:t>Quarterly highlights</w:t></w:r></w:p>",
            r#"<w:p><w:pPr><w:rPr><w:ins w:id="90" w:author="Word"/></w:rPr></w:pPr><w:r><w:t>Quarterly highlights</w:t></w:r></w:p>"#,
            1,
        )
    });
    let (rejected, receipt) = document
        .apply(&transaction(vec![DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        }]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let paragraphs = &rejected.descriptor().paragraphs;
    assert_eq!(
        paragraphs
            .iter()
            .filter(|paragraph| paragraph.parent_paragraph_id.is_some())
            .map(|paragraph| (paragraph.text.as_str(), paragraph.alternate.clone()))
            .collect::<Vec<_>>(),
        [
            ("Quarterly highlightsRevenue grew in every region.", true),
            ("Margins held steady.", true),
            ("Outlook unchanged.", true),
            ("Quarterly highlights", false),
            ("Revenue grew in every region.", false),
            ("Margins held steady.", false),
            ("Outlook unchanged.", false),
        ]
        .map(|(text, choice)| (
            text,
            Some(DocxAlternate {
                branch: if choice {
                    DocxAlternateBranch::Choice
                } else {
                    DocxAlternateBranch::Fallback
                },
                twin_ordinal: None,
            })
        ))
    );
    let error = rejected
        .apply(&transaction(vec![DocxOperation::SetParagraphText {
            anchor: paragraphs[1].anchor.clone(),
            text: "Margins widened.".into(),
        }]))
        .unwrap_err();
    assert!(error.contains("do not pair one to one"), "{error}");
}

#[test]
fn nested_structural_review_refuses_collateral_before_modifying_source() {
    let inner = r#"<w:p><w:pPr><w:rPr><w:del w:id="2" w:author="Reviewer"/></w:rPr></w:pPr><w:r><w:t>inside</w:t></w:r></w:p>"#;
    let box_run = format!("<w:r><w:pict><w:txbxContent>{inner}</w:txbxContent></w:pict></w:r>");
    let document = synthetic(&format!("<w:p>{box_run}</w:p>"), None, None);
    let error = document
        .apply(&transaction(vec![DocxOperation::AcceptChanges {
            scope: None,
            by_author: None,
        }]))
        .err()
        .unwrap();
    assert!(error.contains("nested text-box"), "{error}");
    let document = synthetic(
        &format!(r#"<w:p><w:ins w:id="3" w:author="Reviewer">{box_run}</w:ins></w:p>"#),
        None,
        None,
    );
    let error = document
        .apply(&transaction(vec![DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        }]))
        .err()
        .unwrap();
    assert!(error.contains("nested text-box"), "{error}");
}

#[test]
fn every_operation_keeps_untouched_parts_byte_identical_and_verifies_on_reopen() {
    let document = report();
    let before = entry_hashes(document.source_bytes());
    let transaction = DocxTransaction {
        base_revision: Some(document.revision().clone()),
        track_changes: false,
        author: Some("Analyst".to_string()),
        date: Some("2026-09-07T10:00:00Z".to_string()),
        edits: vec![
            DocxOperation::SetParagraphText {
                anchor: text_anchor("word/document.xml", "Bookmarked terms paragraph."),
                text: "Bookmarked terms paragraph, rewritten.".to_string(),
            },
            DocxOperation::InsertParagraph {
                after: Some(text_anchor(
                    "word/document.xml",
                    "Bookmarked terms paragraph, rewritten.",
                )),
                text: "A new heading after the bookmark".to_string(),
                style: Some("Heading2".to_string()),
            },
            DocxOperation::InsertParagraph {
                after: None,
                text: "Appended at the very end.".to_string(),
                style: None,
            },
            DocxOperation::AddComment {
                anchor: text_anchor("word/document.xml", "A new heading after the bookmark"),
                text: "Anchored to the paragraph inserted one step earlier.".to_string(),
            },
            DocxOperation::DeleteParagraph {
                anchor: text_anchor("word/document.xml", "Image above is a one-pixel PNG part."),
            },
        ],
    };
    let (edited, receipt) = document.apply(&transaction).unwrap();
    if let Ok(dir) = std::env::var("GLASSDOCX_DUMP_DIR") {
        std::fs::write(
            std::path::Path::new(&dir).join("edited.docx"),
            edited.source_bytes(),
        )
        .unwrap();
    }
    assert!(receipt.base_revision_guarded);
    assert_eq!(receipt.base_revision, *document.revision());
    assert_eq!(receipt.output_revision, *edited.revision());
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(receipt.steps.len(), 5);
    assert!(
        receipt.steps.iter().all(|step| step.verified),
        "{:?}",
        receipt.steps
    );
    assert!(
        receipt.preservation.untouched_parts_byte_identical,
        "{:?}",
        receipt.preservation
    );
    assert_eq!(
        receipt.preservation.parts_patched,
        vec![
            "[Content_Types].xml",
            "word/_rels/document.xml.rels",
            "word/comments.xml",
            "word/document.xml"
        ]
    );
    assert!(receipt.preservation.parts_added.is_empty());
    let after = entry_hashes(edited.source_bytes());
    for (name, hash) in &before {
        if receipt.preservation.parts_patched.contains(name) {
            continue;
        }
        assert_eq!(after.get(name), Some(hash), "{name} was rewritten");
    }

    let rewritten = paragraph(&edited, "Bookmarked terms paragraph, rewritten.");
    assert_eq!(
        rewritten.bookmarks,
        vec!["terms".to_string()],
        "bookmark survived"
    );
    let heading = paragraph(&edited, "A new heading after the bookmark");
    assert_eq!(heading.style_id.as_deref(), Some("Heading2"));
    assert_eq!(heading.ordinal, rewritten.ordinal + 1);
    // Comment ids stay clear of every w:id in the part (the fixture's
    // tracked changes use 100 and 101), so the new one is 102, not 1.
    assert_eq!(edited.descriptor().comments.len(), 2);
    assert_eq!(
        heading.comment_ids,
        vec![edited.descriptor().comments[1].id.clone()]
    );
    assert_eq!(edited.descriptor().comments[1].id, "102");
    assert_eq!(
        edited.descriptor().comments[1].author.as_deref(),
        Some("Analyst")
    );
    let last_body = edited
        .descriptor()
        .paragraphs
        .iter()
        .rfind(|paragraph| paragraph.part_kind == DocxPartKind::MainDocument)
        .unwrap();
    assert_eq!(last_body.text, "Appended at the very end.");
    assert!(edited.search("one-pixel PNG", 5).is_empty());
    assert_eq!(
        edited.descriptor().structure.paragraph_count,
        document.descriptor().structure.paragraph_count + 1
    );
    // Steps report the paragraph they left behind, resolvable in the output.
    let inserted_anchor = receipt.steps[1].anchor.clone().unwrap();
    assert_eq!(
        edited
            .resolve_anchor(&inserted_anchor)
            .unwrap()
            .paragraph
            .text,
        "A new heading after the bookmark"
    );
    assert!(receipt.steps[4].anchor.is_none());
}

#[test]
fn tracked_changes_are_recorded_by_the_named_author() {
    let document = report();
    let transaction = DocxTransaction {
        base_revision: None,
        track_changes: true,
        author: Some("Analyst".to_string()),
        date: Some("2026-09-07T10:00:00Z".to_string()),
        edits: vec![
            DocxOperation::SetParagraphText {
                anchor: text_anchor("word/document.xml", "Footnoted claim."),
                text: "Footnoted claim, tracked.".to_string(),
            },
            DocxOperation::InsertParagraph {
                after: None,
                text: "Tracked insertion.".to_string(),
                style: None,
            },
            DocxOperation::DeleteParagraph {
                anchor: text_anchor("word/document.xml", "Bookmarked terms paragraph."),
            },
        ],
    };
    let (edited, receipt) = document.apply(&transaction).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(receipt.steps.iter().all(|step| step.tracked));
    let rewritten = edited
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.text.contains("Footnoted claim, tracked."))
        .unwrap();
    assert!(rewritten
        .runs
        .iter()
        .any(|run| changed_by(run, DocxChangeKind::Deleted, "Analyst")
            && run.text == "Footnoted claim."));
    let deleted = paragraph(&edited, "Bookmarked terms paragraph.");
    assert!(deleted
        .runs
        .iter()
        .all(|run| changed_by(run, DocxChangeKind::Deleted, "Analyst")));
    assert!(
        deleted.mark_change.is_some() && inserted_mark(&edited, "Tracked insertion."),
        "a tracked paragraph insertion or deletion flags the paragraph mark too"
    );
    // Rewrite: a deletion and an insertion. Insert and delete: the container
    // AND the paragraph mark each, now that marks are counted.
    assert_eq!(
        edited.descriptor().structure.tracked_change_count,
        document.descriptor().structure.tracked_change_count + 6
    );
    let package = edited.package().unwrap();
    let xml = package.xml("word/document.xml").unwrap();
    assert!(xml.contains(r#"w:author="Analyst" w:date="2026-09-07T10:00:00Z""#));
    // The footnote reference run outlives the rewrite of its paragraph.
    let spans = wml::paragraph_spans(xml).unwrap();
    let rewritten_xml = &xml[spans[rewritten.ordinal].start..spans[rewritten.ordinal].end];
    assert!(
        rewritten_xml.contains(r#"<w:footnoteReference w:id="1"/>"#),
        "{rewritten_xml}"
    );
    // A tracked follow-up cannot nest inside the tracked change it just
    // made; it must say so rather than emit markup Word cannot show.
    let error = edited
        .apply(&DocxTransaction {
            track_changes: true,
            ..transaction.clone()
        })
        .unwrap_err();
    assert!(error.contains("edit 1 of 3"), "{error}");
    assert!(error.contains("tracked"), "{error}");
}

#[test]
fn a_transaction_refuses_stale_revisions_bad_styles_and_cell_emptying_and_writes_nothing() {
    let document = report();
    let stale = DocxTransaction {
        base_revision: Some(DocxRevision {
            byte_size: 1,
            content_hash: "deadbeef".to_string(),
        }),
        ..transaction(vec![DocxOperation::InsertParagraph {
            after: None,
            text: "never".to_string(),
            style: None,
        }])
    };
    let error = document.apply(&stale).unwrap_err();
    assert!(error.contains("deadbeef") && error.contains(&document.revision().content_hash));
    assert!(document
        .apply(&transaction(vec![]))
        .unwrap_err()
        .contains("no edits"));

    let error = document
        .apply(&transaction(vec![DocxOperation::InsertParagraph {
            after: None,
            text: "styled".to_string(),
            style: Some("NotAStyle".to_string()),
        }]))
        .unwrap_err();
    assert!(error.contains("Heading1"), "{error}");

    let error = document
        .apply(&transaction(vec![
            DocxOperation::InsertParagraph {
                after: None,
                text: "first is fine".to_string(),
                style: None,
            },
            DocxOperation::DeleteParagraph {
                anchor: text_anchor("word/document.xml", "Quarter"),
            },
        ]))
        .unwrap_err();
    assert!(error.contains("edit 2 of 2"), "{error}");
    assert!(error.contains("table cell"), "{error}");
    let error = document
        .apply(&transaction(vec![DocxOperation::SetParagraphText {
            anchor: text_anchor("word/document.xml", "no such paragraph anywhere"),
            text: "x".to_string(),
        }]))
        .unwrap_err();
    assert!(error.contains("could not resolve"), "{error}");
    // Verification is computed on the reopened bytes: a rewrite that the
    // reader disagrees with is a failed check, not a pass.
    let (_, receipt) = document
        .apply(&transaction(vec![DocxOperation::PatchPart {
            part: "word/document.xml".to_string(),
            xml: document
                .package()
                .unwrap()
                .xml("word/document.xml")
                .unwrap()
                .to_string(),
        }]))
        .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(
        receipt.preservation.parts_patched,
        vec!["word/document.xml"]
    );
}

#[test]
fn replaying_a_transaction_on_the_same_base_gives_identical_bytes() {
    let document = report();
    let intro = starting_with(&document, "This document exercises");
    let transaction = transaction(vec![
        DocxOperation::SetParagraphText {
            anchor: text_anchor("word/document.xml", "Footnoted claim."),
            text: "Replayed.".to_string(),
        },
        DocxOperation::AddComment {
            anchor: text_anchor("word/document.xml", "Replayed."),
            text: "Replayed comment.".to_string(),
        },
        DocxOperation::SetParagraphText {
            anchor: ranged(&intro.anchor, 3, 4),
            text: "replayed runs".to_string(),
        },
        DocxOperation::AddComment {
            anchor: document.descriptor().links[0].anchor.clone(),
            text: "Replayed run comment.".to_string(),
        },
    ]);
    let (first, first_receipt) = document.apply(&transaction).unwrap();
    let (second, second_receipt) = document.apply(&transaction).unwrap();
    assert_eq!(first.revision(), second.revision());
    assert_eq!(first_receipt, second_receipt);
}

#[test]
fn patch_part_is_not_reachable_from_wire_input() {
    let error = serde_json::from_str::<DocxOperation>(
        r#"{"op":"patch_part","part":"word/document.xml","xml":"<w:document/>"}"#,
    )
    .unwrap_err();
    assert!(error.to_string().contains("unknown variant"), "{error}");
    let parsed: DocxOperation =
        serde_json::from_str(r#"{"op":"insert_paragraph","text":"hi","style":"Heading1"}"#)
            .unwrap();
    assert!(matches!(
        parsed,
        DocxOperation::InsertParagraph { after: None, .. }
    ));
}

#[test]
fn created_documents_carry_real_styles_and_reopen_deterministically() {
    let spec = DocxCreateSpec {
        title: Some("Q3 memo".to_string()),
        creator: Some("GlassWork".to_string()),
        created: Some("2026-09-07T00:00:00Z".to_string()),
        paragraphs: vec![
            DocxNewParagraph {
                text: "Summary".to_string(),
                style: Some("Heading1".to_string()),
            },
            DocxNewParagraph {
                text: "Revenue grew 12% — café margins held at £1.00.".to_string(),
                style: None,
            },
            DocxNewParagraph {
                text: "First point".to_string(),
                style: Some("ListBullet".to_string()),
            },
            DocxNewParagraph {
                text: "Second point\twith a tab".to_string(),
                style: Some("ListNumber".to_string()),
            },
        ],
        ..Default::default()
    };
    let document = DocxDocument::create(&spec).unwrap();
    let again = DocxDocument::create(&spec).unwrap();
    assert_eq!(
        document.revision(),
        again.revision(),
        "creation is deterministic"
    );
    // `GLASSDOCX_DUMP_DIR=<dir>` keeps the created package for opening in
    // Word or another reader — the check no test can run.
    if let Ok(dir) = std::env::var("GLASSDOCX_DUMP_DIR") {
        std::fs::write(
            std::path::Path::new(&dir).join("created.docx"),
            document.source_bytes(),
        )
        .unwrap();
    }
    let descriptor = document.descriptor();
    assert_eq!(descriptor.title.as_deref(), Some("Q3 memo"));
    assert_eq!(descriptor.structure.paragraph_count, 5);
    assert_eq!(descriptor.paragraphs[0].style_id.as_deref(), Some("Title"));
    assert_eq!(
        descriptor.paragraphs[1].style_id.as_deref(),
        Some("Heading1")
    );
    assert_eq!(descriptor.paragraphs[2].style_id, None);
    assert_eq!(
        descriptor.paragraphs[3].style_id.as_deref(),
        Some("ListBullet")
    );
    assert_eq!(descriptor.paragraphs[4].text, "Second point\twith a tab");
    assert!(descriptor.capabilities.edits);
    let package = document.package().unwrap();
    let styles = wml::style_ids(package.xml("word/styles.xml").unwrap()).unwrap();
    for style in create::BUILT_IN_STYLES {
        assert!(
            styles
                .iter()
                .any(|(id, kind)| id == style && kind == "paragraph"),
            "{style}"
        );
    }
    assert!(package.has_part("word/numbering.xml"));
    assert!(package.has_part("docProps/core.xml"));
    assert!(package
        .xml("docProps/core.xml")
        .unwrap()
        .contains("<dc:creator>GlassWork</dc:creator>"));

    let error = DocxDocument::create(&DocxCreateSpec {
        paragraphs: vec![DocxNewParagraph {
            text: "x".to_string(),
            style: Some("Heading9".to_string()),
        }],
        ..DocxCreateSpec::default()
    })
    .unwrap_err();
    assert!(
        error.contains("Heading9") && error.contains("ListBullet"),
        "{error}"
    );

    // A created document is an ordinary document: it takes operations,
    // including a comment on a package that had no comments part.
    let (edited, receipt) = document
        .apply(&transaction(vec![DocxOperation::AddComment {
            anchor: text_anchor("word/document.xml", "Summary"),
            text: "Expand this.".to_string(),
        }]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(receipt.preservation.parts_added, vec!["word/comments.xml"]);
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert_eq!(edited.descriptor().comments[0].text, "Expand this.");
}

#[test]
fn malformed_packages_are_refused_with_the_reason() {
    let error = DocxDocument::open(Vec::new()).unwrap_err();
    assert!(error.contains("empty"), "{error}");
    let error = DocxDocument::open(b"not a zip at all".to_vec()).unwrap_err();
    assert!(error.contains("Could not read OPC package"), "{error}");
    let mut truncated = fixture("report.docx");
    truncated.truncate(truncated.len() / 2);
    assert!(DocxDocument::open(truncated).is_err());
    let oversized = vec![0u8; MAX_SOURCE_BYTES + 1];
    let error = DocxDocument::open(oversized).unwrap_err();
    assert!(error.contains("reader limit"), "{error}");

    // A truncated main part is refused as soon as it is read back, not
    // silently read as an empty document.
    let document = report();
    let error = document
        .apply(&transaction(vec![DocxOperation::PatchPart {
            part: "word/document.xml".to_string(),
            xml: "<w:document><w:body><w:p><w:r><w:t>unclosed".to_string(),
        }]))
        .unwrap_err();
    assert!(error.contains("still open"), "{error}");
}

/// `run_spans` over the corpus may cost this many times a bare XML event
/// walk over the same bytes. Machine-relative: each paragraph is walked,
/// then split into runs, back to back, and keeps its fastest of five rounds,
/// so load and core type slow both sides alike. Measured on 2026-10-01 at
/// 3.1-3.3x idle and at load average 135, 3.3-3.6x on efficiency cores and
/// 4.0-5.5x on efficiency cores starved by 20 busy loops; a `run_spans`
/// quadratic in its paragraph measured 47x and up.
const RUN_SPANS_WALK_RATIO: f64 = 8.0;

/// Runs per paragraph when long.docx's runs are regrouped for timing. No
/// corpus paragraph holds more than eight, so a `run_spans` quadratic in its
/// paragraph would cost only a constant there: 5.4x, under the limit.
const LONG_PARAGRAPH_RUNS: usize = 100;

/// Events in `xml`, read and dropped: the cost of the bytes alone, which
/// `run_spans` is timed against.
fn xml_event_count(xml: &str) -> usize {
    let mut reader = quick_xml::Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut events = 0;
    while !matches!(reader.read_event().unwrap(), quick_xml::events::Event::Eof) {
        events += 1;
    }
    events
}

/// Value of the first tag's attribute in `xml`, for reading a revision
/// container's author the way the reader does.
fn start_tag_attribute(xml: &str, name: &[u8]) -> Option<String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    match reader.read_event().unwrap() {
        quick_xml::events::Event::Start(element) | quick_xml::events::Event::Empty(element) => {
            attribute(&element, name).unwrap()
        }
        _ => None,
    }
}

/// `run_spans` is the editor's view of a paragraph and `DocxParagraph.runs`
/// the reader's; an edit addresses runs by the reader's indices and splices
/// at the editor's spans, so the two must agree on which runs exist, in
/// what order, with what text and revision, on every real paragraph. Then
/// `run_spans` must stay linear: [`RUN_SPANS_WALK_RATIO`].
#[test]
fn run_spans_record_exactly_what_the_reader_records() {
    let mut paragraphs = Vec::new();
    let mut long_runs = Vec::new();
    for name in FIXTURES {
        let document = DocxDocument::open(fixture(name)).unwrap();
        let package = document.package().unwrap();
        let mut spans_by_part: BTreeMap<&str, Vec<wml::Span>> = BTreeMap::new();
        let mut ordinal_by_part: BTreeMap<&str, usize> = BTreeMap::new();
        let mut recorded_total = 0;
        for paragraph in &document.descriptor().paragraphs {
            let part = paragraph.anchor.part.as_str();
            let xml = package.xml(part).unwrap();
            let spans = spans_by_part
                .entry(part)
                .or_insert_with(|| wml::paragraph_spans(xml).unwrap());
            let ordinal = ordinal_by_part.entry(part).or_default();
            let span = spans[*ordinal];
            *ordinal += 1;
            let paragraph_xml = &xml[span.start..span.end];
            paragraphs.push(paragraph_xml.to_string());
            let where_ = format!(
                "{name} {part} paragraph {} {:?}",
                paragraph.ordinal, paragraph.text
            );
            let runs =
                wml::run_spans(paragraph_xml).unwrap_or_else(|error| panic!("{where_}: {error}"));
            if name == "long.docx" {
                long_runs.extend(
                    runs.iter()
                        .map(|run| paragraph_xml[run.span.start..run.span.end].to_string()),
                );
            }
            let recorded: Vec<&wml::RunSpan> = runs.iter().filter(|run| run.recorded).collect();
            assert_eq!(recorded.len(), paragraph.runs.len(), "{where_}");
            for (span_run, run) in recorded.iter().zip(&paragraph.runs) {
                assert_eq!(span_run.index, Some(run.index), "{where_}");
                assert_eq!(span_run.text, run.text, "{where_}");
                assert_eq!(
                    span_run
                        .parents
                        .iter()
                        .any(|parent| parent.name == "hyperlink"),
                    run.hyperlink.is_some(),
                    "{where_} run {}",
                    run.index
                );
                let expected = span_run
                    .parents
                    .iter()
                    .rev()
                    .find(|parent| {
                        matches!(parent.name.as_str(), "ins" | "del" | "moveFrom" | "moveTo")
                    })
                    .map(|parent| {
                        let kind = match parent.name.as_str() {
                            "ins" => DocxChangeKind::Inserted,
                            "del" => DocxChangeKind::Deleted,
                            "moveFrom" => DocxChangeKind::MovedFrom,
                            _ => DocxChangeKind::MovedTo,
                        };
                        (
                            kind,
                            start_tag_attribute(&paragraph_xml[parent.start..], b"author"),
                        )
                    });
                assert_eq!(
                    run.change
                        .as_ref()
                        .map(|change| (change.kind.clone(), change.author.clone())),
                    expected,
                    "{where_} run {}",
                    run.index
                );
            }
            recorded_total += recorded.len();
        }
        assert_eq!(
            recorded_total,
            document.descriptor().structure.run_count,
            "{name} run_count"
        );
    }
    for chunk in long_runs.chunks(LONG_PARAGRAPH_RUNS) {
        paragraphs.push(format!("<w:p>{}</w:p>", chunk.concat()));
    }

    let mut best = vec![(std::time::Duration::MAX, std::time::Duration::MAX); paragraphs.len()];
    for _ in 0..5 {
        for (xml, (walk, runs)) in paragraphs.iter().zip(&mut best) {
            let started = std::time::Instant::now();
            std::hint::black_box(xml_event_count(xml));
            let walked = std::time::Instant::now();
            std::hint::black_box(wml::run_spans(xml).unwrap());
            let ran = std::time::Instant::now();
            *walk = (*walk).min(walked - started);
            *runs = (*runs).min(ran - walked);
        }
    }
    let walk: std::time::Duration = best.iter().map(|(walk, _)| *walk).sum();
    let runs: std::time::Duration = best.iter().map(|(_, runs)| *runs).sum();
    let ratio = runs.as_secs_f64() / walk.as_secs_f64();
    eprintln!(
        "GlassDocx {} paragraphs: event walk {walk:?}, run_spans {runs:?}, ratio {ratio:.2}",
        paragraphs.len()
    );
    assert!(
        ratio < RUN_SPANS_WALK_RATIO,
        "run_spans took {ratio:.2}x an event walk over the same paragraphs"
    );
}

/// Each list paragraph's label text and whether it carries a warning.
fn list_labels(name: &str) -> Vec<(String, Option<String>, bool)> {
    DocxDocument::open(fixture(name))
        .unwrap()
        .descriptor()
        .paragraphs
        .iter()
        .filter_map(|paragraph| {
            let label = paragraph.list_label.as_ref()?;
            Some((
                paragraph.text.clone(),
                label.text.clone(),
                label.warning.is_some(),
            ))
        })
        .collect()
}

/// Each number format from each boundary start, as ECMA-376 writes it and
/// LibreOffice 26.8 draws it wherever it implements the format
/// (`fixtures/docx/README.md`, `numbering-formats.docx`).
/// `None` is a label preserved but not calculated, which always warns.
#[test]
fn the_number_formats_fixture_reads_each_format_from_each_start() {
    let chicago_1000 = "§".repeat(250);
    let table: [(&str, [Option<&str>; 8]); 8] = [
        (
            "ordinal",
            [
                None,
                Some("1st"),
                Some("2nd"),
                Some("20th"),
                Some("21st"),
                Some("100th"),
                Some("101st"),
                Some("1000th"),
            ],
        ),
        (
            "cardinalText",
            [
                None,
                Some("One"),
                Some("Two"),
                Some("Twenty"),
                Some("Twenty-one"),
                Some("One hundred"),
                None,
                None,
            ],
        ),
        (
            "ordinalText",
            [
                None,
                Some("First"),
                Some("Second"),
                Some("Twentieth"),
                Some("Twenty-first"),
                Some("One hundredth"),
                None,
                None,
            ],
        ),
        (
            "chicago",
            [
                None,
                Some("*"),
                Some("†"),
                Some("§§§§§"),
                Some("******"),
                Some("§§§§§§§§§§§§§§§§§§§§§§§§§"),
                Some("**************************"),
                Some(&chicago_1000),
            ],
        ),
        (
            "decimalEnclosedCircle",
            [
                Some("0"),
                Some("①"),
                Some("②"),
                Some("⑳"),
                Some("21"),
                Some("100"),
                Some("101"),
                Some("1000"),
            ],
        ),
        (
            "decimalEnclosedParen",
            [
                Some("0"),
                Some("⑴"),
                Some("⑵"),
                Some("⒇"),
                Some("21"),
                Some("100"),
                Some("101"),
                Some("1000"),
            ],
        ),
        (
            "decimalFullWidth",
            [
                Some("０"),
                Some("１"),
                Some("２"),
                Some("２０"),
                Some("２１"),
                Some("１００"),
                Some("１０１"),
                Some("１０００"),
            ],
        ),
        (
            "hex",
            [
                Some("0"),
                Some("1"),
                Some("2"),
                Some("14"),
                Some("15"),
                Some("64"),
                Some("65"),
                Some("3E8"),
            ],
        ),
    ];
    let mut expected = Vec::new();
    for (format, labels) in table {
        for (start, label) in [0, 1, 2, 20, 21, 100, 101, 1000].into_iter().zip(labels) {
            // Enclosed numbers past 20 (and 0) read plain, with a warning.
            let plain = format.starts_with("decimalEnclosed") && !(1..=20).contains(&start);
            expected.push((
                format!("{format} from {start}"),
                label.map(str::to_string),
                label.is_none() || plain,
            ));
        }
        if format == "cardinalText" {
            expected.push(("cardinalText from 21, de-DE mark".into(), None, true));
            expected.push((
                "cardinalText from 21, en-GB mark".into(),
                Some("Twenty-one".into()),
                false,
            ));
        }
    }
    assert_eq!(list_labels("numbering-formats.docx"), expected);
}

#[test]
fn the_review_fixture_reads_run_level_structure() {
    let document = review();
    let descriptor = document.descriptor();
    assert_eq!(descriptor.title.as_deref(), Some("GlassDocx review corpus"));
    // The tab STOP in pPr is not text; the tab character in the run is.
    let tabbed = paragraph(&document, "Label\tValue");
    assert_eq!(run_texts(tabbed), vec!["Label\tValue"]);
    // fldChar runs carry no text and are not recorded; the instruction and
    // the cached result are.
    let page = paragraph(&document, "Page  PAGE 1");
    assert_eq!(run_texts(page), vec!["Page ", " PAGE ", "1"]);
    let nested = paragraph(&document, "Nested: oldnew");
    assert!(nested.runs[0].change.is_none());
    assert!(changed_by(
        &nested.runs[1],
        DocxChangeKind::Deleted,
        "Reviewer"
    ));
    assert!(
        changed_by(&nested.runs[2], DocxChangeKind::Inserted, "Editor"),
        "closing the inner w:del restores the outer w:ins: {:?}",
        nested.runs[2].change
    );
    assert_eq!(
        nested.runs[2].change.as_ref().unwrap().date.as_deref(),
        Some("2026-09-08T00:00:00Z")
    );
    let control = paragraph(&document, "Control: content control text");
    assert_eq!(
        run_texts(control),
        vec!["Control: ", "content control text"]
    );
    let links = paragraph(&document, "Links: firstsecond");
    assert_eq!(
        links.runs[1].hyperlink.as_deref(),
        Some("https://example.com/first")
    );
    assert_eq!(links.runs[2].hyperlink.as_deref(), Some("#terms"));
    let deleted = paragraph(&document, "Kept gone too");
    assert!(deleted.runs[0].change.is_none());
    assert!(deleted.runs[1..].iter().all(|run| changed_by(
        run,
        DocxChangeKind::Deleted,
        "Reviewer"
    )));
    assert_eq!(deleted.bookmarks, vec!["inside".to_string()]);
    let linked = paragraph(&document, "Linked insert: link added");
    assert!(linked.runs[1].hyperlink.is_some() && linked.runs[1].change.is_none());
    assert!(linked.runs[2].hyperlink.is_some());
    assert!(changed_by(
        &linked.runs[2],
        DocxChangeKind::Inserted,
        "Editor"
    ));
    let changed = paragraph(&document, "Bolded later and plain.");
    assert!(changed.runs[0].bold);
    assert!(
        changed.runs[0].change.is_none(),
        "an rPrChange is a property change, not a run context"
    );
    // ins + nested del, del, ins in the link, rPrChange, then the review
    // shapes: two marks, an insertion, pPrChange, moveFrom + moveTo,
    // tblPrChange + tblGridChange, a deleted row with two cell deletions,
    // an inserted row with two cell insertions, the note deletion, two
    // Commenter deletions, numberingChange, sectPrChange.
    assert_eq!(descriptor.structure.tracked_change_count, 24);
    // first, second, "link " and the inserted "added".
    assert_eq!(descriptor.structure.link_count, 4);
    assert_eq!(descriptor.structure.bookmark_count, 2);
    assert_eq!(descriptor.structure.comment_count, 1);
    // The comment reader exposes current text only. Word's markup mode can
    // also show the deleted text; this assertion does not claim display parity.
    assert_eq!(descriptor.comments[0].text, "Comment new");
    assert!(descriptor.capabilities.review);
    let joined = paragraph(&document, "Joined first");
    assert!(joined
        .mark_change
        .as_ref()
        .is_some_and(|change| change.kind == DocxChangeKind::Deleted));
    assert!(inserted_mark(&document, "Split first"));
    let moved = paragraph(&document, "Move source: relocated stays.");
    assert!(changed_by(
        &moved.runs[1],
        DocxChangeKind::MovedFrom,
        "Reviewer"
    ));
    let target = paragraph(&document, "Move target: relocated");
    assert!(changed_by(
        &target.runs[1],
        DocxChangeKind::MovedTo,
        "Reviewer"
    ));
    let table = &descriptor.tables[0];
    assert_eq!(table.row_count, 3);
    assert_eq!(table.rows[1].cells[0].text, "Old item");
    assert_eq!(table.rows[2].cells[1].text, "2");
    assert!(descriptor
        .paragraphs
        .iter()
        .any(|paragraph| paragraph.part_kind == DocxPartKind::Footnotes
            && paragraph.text.contains("A note the deletion above")));
}

fn all_texts(document: &DocxDocument) -> Vec<(String, String)> {
    document
        .descriptor()
        .paragraphs
        .iter()
        .map(|paragraph| (paragraph.anchor.part.clone(), run_texts(paragraph).concat()))
        .collect()
}

fn accept(by_author: Option<&str>) -> DocxOperation {
    DocxOperation::AcceptChanges {
        scope: None,
        by_author: by_author.map(str::to_string),
    }
}

fn reject(by_author: Option<&str>) -> DocxOperation {
    DocxOperation::RejectChanges {
        scope: None,
        by_author: by_author.map(str::to_string),
    }
}

fn counts(pairs: &[(&str, usize)]) -> BTreeMap<String, usize> {
    pairs
        .iter()
        .map(|(kind, count)| (kind.to_string(), *count))
        .collect()
}

fn reviewed_paragraph(document: &DocxDocument) -> &DocxParagraph {
    document
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.comment_ids.contains(&"0".to_string()))
        .unwrap()
}

fn assert_untouched_parts_identical(
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
    patched: &[String],
) {
    for (name, hash) in before {
        if patched.contains(name) {
            continue;
        }
        assert_eq!(after.get(name), Some(hash), "{name} was rewritten");
    }
}

// T1
#[test]
fn accepting_every_change_in_the_report_keeps_the_revised_text_and_its_comment() {
    let document = report();
    let before = entry_hashes(document.source_bytes());
    let (edited, receipt) = document.apply(&transaction(vec![accept(None)])).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let step = &receipt.steps[0];
    assert_eq!(step.op, "accept_changes");
    assert!(step.verified && !step.tracked, "{step:?}");
    assert_eq!(step.part, "word/document.xml");
    let changes = step.changes.as_ref().unwrap();
    assert_eq!(changes.verb, DocxReviewVerb::Accept);
    assert_eq!(
        changes.resolved,
        counts(&[("run_deletion", 1), ("run_insertion", 1)])
    );
    assert_eq!(changes.remaining, 0);
    assert_eq!(changes.parts, vec!["word/document.xml"]);
    assert_eq!(
        receipt.preservation.parts_patched,
        vec!["word/document.xml"]
    );
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert_untouched_parts_identical(
        &before,
        &entry_hashes(edited.source_bytes()),
        &receipt.preservation.parts_patched,
    );
    let reviewed = reviewed_paragraph(&edited);
    assert_eq!(
        reviewed.text,
        "This sentence carries a comment and a tracked change: the revised figure"
    );
    assert!(reviewed.runs.iter().all(|run| run.change.is_none()));
    assert_eq!(edited.descriptor().comments.len(), 1);
    assert_eq!(edited.descriptor().structure.tracked_change_count, 0);
    let xml = paragraph_xml(&edited, reviewed);
    assert!(!xml.contains("<w:ins") && !xml.contains("<w:del"), "{xml}");
    assert!(xml.contains(r#"<w:commentRangeStart w:id="0"/>"#), "{xml}");
    // Accepting its own output finds nothing to resolve and hands the
    // bytes back untouched — but verification refuses to call a no-op a
    // deliverable, so the receipt names the empty patch set instead of
    // passing silently.
    let (again, receipt) = edited.apply(&transaction(vec![accept(None)])).unwrap();
    assert!(
        !receipt.verification.passed,
        "re-accepting settled changes must not verify: {:?}",
        receipt.verification
    );
    assert!(
        receipt
            .verification
            .checks_failed
            .iter()
            .any(|failure| failure.contains("changed nothing")),
        "the failure must name the empty patch set: {:?}",
        receipt.verification
    );
    assert_eq!(receipt.output_revision, receipt.base_revision);
    assert_eq!(again.source_bytes(), edited.source_bytes());
    assert!(receipt.preservation.parts_patched.is_empty());
}

// T2
#[test]
fn rejecting_every_change_in_the_report_restores_the_original_text() {
    let document = report();
    let (edited, receipt) = document.apply(&transaction(vec![reject(None)])).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let reviewed = reviewed_paragraph(&edited);
    assert_eq!(
        reviewed.text,
        "This sentence carries a comment and a tracked change: the original figure"
    );
    let xml = paragraph_xml(&edited, reviewed);
    assert!(xml.contains("<w:t>the original figure</w:t>"), "{xml}");
    assert!(!xml.contains("delText"), "{xml}");
    assert_eq!(edited.descriptor().structure.tracked_change_count, 0);
    assert_eq!(
        receipt.steps[0].changes.as_ref().unwrap().verb,
        DocxReviewVerb::Reject
    );
}

// T3
#[test]
fn an_author_filter_matches_exactly_and_a_miss_reports_a_no_op() {
    let document = report();
    for author in ["Nobody", "reviewer"] {
        let (same, receipt) = document
            .apply(&transaction(vec![accept(Some(author))]))
            .unwrap();
        // An author miss resolves nothing and patches nothing: the bytes
        // come back untouched, but verification names the no-op instead of
        // passing silently, so no host mistakes it for a deliverable edit.
        assert!(
            !receipt.verification.passed,
            "{author}: an author miss must not verify: {:?}",
            receipt.verification
        );
        assert!(
            receipt
                .verification
                .checks_failed
                .iter()
                .any(|failure| failure.contains("changed nothing")),
            "{author}: the failure must name the empty patch set: {:?}",
            receipt.verification
        );
        assert_eq!(receipt.output_revision, receipt.base_revision, "{author}");
        assert_eq!(same.source_bytes(), document.source_bytes());
        assert!(receipt.preservation.parts_patched.is_empty());
        let changes = receipt.steps[0].changes.as_ref().unwrap();
        assert!(changes.resolved.is_empty());
        assert_eq!(changes.remaining, 2, "{author}");
        assert_eq!(changes.by_author.as_deref(), Some(author));
    }
    let (by_reviewer, _) = document
        .apply(&transaction(vec![accept(Some("Reviewer"))]))
        .unwrap();
    let (all, _) = document.apply(&transaction(vec![accept(None)])).unwrap();
    assert_eq!(by_reviewer.revision(), all.revision());
}

// T4
#[test]
fn a_paragraph_scope_resolves_one_paragraph_and_a_tracked_rewrite_may_follow_it() {
    let document = report();
    let reviewed = reviewed_paragraph(&document);
    let (edited, receipt) = document
        .apply(&DocxTransaction {
            base_revision: Some(document.revision().clone()),
            track_changes: true,
            author: Some("Analyst".to_string()),
            date: Some("2026-09-07T10:00:00Z".to_string()),
            edits: vec![
                DocxOperation::AcceptChanges {
                    scope: Some(reviewed.anchor.clone()),
                    by_author: None,
                },
                DocxOperation::SetParagraphText {
                    anchor: text_anchor("word/document.xml", "the revised figure"),
                    text: "Rewritten after review.".to_string(),
                },
            ],
        })
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(!receipt.steps[0].tracked && receipt.steps[1].tracked);
    let changes = receipt.steps[0].changes.as_ref().unwrap();
    assert_eq!(
        changes.resolved,
        counts(&[("run_deletion", 1), ("run_insertion", 1)])
    );
    assert_eq!(changes.remaining, 0);
    assert_eq!(
        receipt.steps[0].anchor.as_ref().unwrap().paragraph_id,
        receipt.steps[1].anchor.as_ref().unwrap().paragraph_id
    );
    let after = reviewed_paragraph(&edited);
    assert!(after.runs.iter().any(|run| {
        changed_by(run, DocxChangeKind::Deleted, "Analyst") && run.text == "the revised figure"
    }));
    assert!(after.runs.iter().any(|run| {
        changed_by(run, DocxChangeKind::Inserted, "Analyst")
            && run.text == "Rewritten after review."
    }));
    assert_eq!(edited.descriptor().comments.len(), 1);

    // Accepting a paragraph with no pending changes patches nothing: the
    // bytes come back untouched, but verification names the no-op instead
    // of passing silently.
    let (same, receipt) = document
        .apply(&transaction(vec![DocxOperation::AcceptChanges {
            scope: Some(text_anchor("word/document.xml", "1. Purpose")),
            by_author: None,
        }]))
        .unwrap();
    assert!(
        !receipt.verification.passed,
        "scoped accept with nothing to resolve must not verify: {:?}",
        receipt.verification
    );
    assert!(
        receipt
            .verification
            .checks_failed
            .iter()
            .any(|failure| failure.contains("changed nothing")),
        "the failure must name the empty patch set: {:?}",
        receipt.verification
    );
    assert_eq!(receipt.output_revision, receipt.base_revision);
    assert_eq!(same.source_bytes(), document.source_bytes());
    assert_eq!(receipt.steps[0].changes.as_ref().unwrap().remaining, 2);
    assert_eq!(
        receipt.steps[0].anchor.as_ref().unwrap().text.as_deref(),
        Some("1. Purpose")
    );

    let error = document
        .apply(&transaction(vec![DocxOperation::RejectChanges {
            scope: Some(ranged(&reviewed.anchor, 1, 2)),
            by_author: None,
        }]))
        .unwrap_err();
    assert!(
        error.contains("reject_changes does not honour run windows"),
        "{error}"
    );
}

fn analyst_edits() -> Vec<DocxOperation> {
    vec![
        DocxOperation::SetParagraphText {
            anchor: text_anchor("word/document.xml", "Footnoted claim."),
            text: "Footnoted claim, tracked.".to_string(),
        },
        DocxOperation::InsertParagraph {
            after: None,
            text: "Tracked insertion.".to_string(),
            style: None,
        },
        DocxOperation::DeleteParagraph {
            anchor: text_anchor("word/document.xml", "Bookmarked terms paragraph."),
        },
    ]
}

// T5
#[test]
fn our_own_tracked_changes_round_trip_through_accept_and_reject() {
    let document = report();
    let tracked_transaction = DocxTransaction {
        base_revision: None,
        track_changes: true,
        author: Some("Analyst".to_string()),
        date: Some("2026-09-07T10:00:00Z".to_string()),
        edits: analyst_edits(),
    };
    let (tracked, _) = document.apply(&tracked_transaction).unwrap();
    let (untracked, _) = document
        .apply(&DocxTransaction {
            track_changes: false,
            ..tracked_transaction.clone()
        })
        .unwrap();

    // By author: the report's own Reviewer change stays in every variant.
    let accept_all = transaction(vec![accept(Some("Analyst"))]);
    let (accepted, receipt) = tracked.apply(&accept_all).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(all_texts(&accepted), all_texts(&untracked));
    let changes = receipt.steps[0].changes.as_ref().unwrap();
    assert_eq!(
        changes.resolved,
        counts(&[
            ("run_deletion", 2),
            ("run_insertion", 2),
            ("paragraph_mark_deletion", 1),
            ("paragraph_mark_insertion", 1),
        ])
    );
    assert_eq!(changes.merged_paragraphs, 1);
    assert_eq!(changes.remaining, 2);
    assert_eq!(accepted.descriptor().structure.tracked_change_count, 2);
    let (again, again_receipt) = tracked.apply(&accept_all).unwrap();
    assert_eq!(again.revision(), accepted.revision());
    assert_eq!(again_receipt, receipt);

    let reject_all = transaction(vec![reject(Some("Analyst"))]);
    let (rejected, receipt) = tracked.apply(&reject_all).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(all_texts(&rejected), all_texts(&document));
    assert_eq!(rejected.descriptor().structure.tracked_change_count, 2);
    let (again, _) = tracked.apply(&reject_all).unwrap();
    assert_eq!(again.revision(), rejected.revision());
}

// T6
#[test]
fn accepting_changes_in_the_docm_keeps_its_content_type_and_styles() {
    let document = DocxDocument::open(fixture("report.docm")).unwrap();
    let before = entry_hashes(document.source_bytes());
    let (edited, receipt) = document.apply(&transaction(vec![accept(None)])).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(edited.descriptor().format, DocxFormat::Docm);
    let after = entry_hashes(edited.source_bytes());
    for part in ["[Content_Types].xml", "word/styles.xml"] {
        assert_eq!(before[part], after[part], "{part} changed");
    }
    assert_eq!(
        receipt.preservation.parts_patched,
        vec!["word/document.xml"]
    );
}

/// Both long-document review transactions below, run back to back, may cost
/// this many walks of long.docx's bytes. Each rereads the document at least
/// twice, so this also bounds the reader. Measured on 2026-10-01 at 15.7-21.1
/// idle and inside `cargo test --workspace`, up to 25.2 under 20 busy loops
/// with one reading of 32.6 during a load spike, and 16.7-20.7 on efficiency
/// cores; a quadratic in the review's own planning read 92.8.
const REVIEW_WALKS: f64 = 45.0;

// T7
#[test]
fn accepting_changes_in_the_long_document_stays_bounded() {
    let bytes = fixture("long.docx");
    let document = DocxDocument::open(bytes.clone()).unwrap();
    let no_op = transaction(vec![accept(None)]);
    let (_, receipt) = document.apply(&no_op).unwrap();
    // long.docx carries no tracked changes, so the accept patches nothing:
    // the verdict must name the no-op (not pass silently) while staying
    // within the review bound.
    assert!(
        !receipt.verification.passed,
        "no-op accept must not verify: {:?}",
        receipt.verification
    );
    assert!(
        receipt
            .verification
            .checks_failed
            .iter()
            .any(|failure| failure.contains("changed nothing")),
        "the failure must name the empty patch set: {:?}",
        receipt.verification
    );
    assert_eq!(receipt.output_revision, receipt.base_revision);

    let hit = document.search("page-150-line-3", 1).remove(0);
    let insert_and_accept = DocxTransaction {
        base_revision: None,
        track_changes: true,
        author: Some("Analyst".to_string()),
        date: None,
        edits: vec![
            DocxOperation::InsertParagraph {
                after: Some(hit.anchor),
                text: "Inserted then accepted.".to_string(),
                style: None,
            },
            accept(None),
        ],
    };
    let (edited, receipt) = document.apply(&insert_and_accept).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let inserted = paragraph(&edited, "Inserted then accepted.");
    assert!(inserted.mark_change.is_none() && inserted.runs[0].change.is_none());
    assert_eq!(edited.descriptor().structure.tracked_change_count, 0);
    assert_eq!(
        receipt.steps[1].changes.as_ref().unwrap().resolved,
        counts(&[("run_insertion", 1), ("paragraph_mark_insertion", 1)])
    );

    // Sixteen walks last about as long as the two transactions.
    let walks = cost_in_walks(&bytes, 16, 1, || {
        document.apply(&no_op).unwrap();
        document.apply(&insert_and_accept).unwrap();
    });
    eprintln!("GlassDocx review of long.docx cost {walks:.2} walks of its bytes");
    assert!(
        walks < REVIEW_WALKS,
        "no-op accept, then insert + accept, took {walks:.2} walks of long.docx"
    );
}

// T8
#[test]
fn a_review_transaction_refuses_a_stale_base_revision() {
    let document = report();
    let error = document
        .apply(&DocxTransaction {
            base_revision: Some(DocxRevision {
                byte_size: 1,
                content_hash: "stale".to_string(),
            }),
            ..transaction(vec![accept(None)])
        })
        .unwrap_err();
    assert!(
        error.contains("stale") && error.contains("Inspect again"),
        "{error}"
    );
}

// H17
#[test]
fn the_revision_index_counts_exactly_what_the_reader_counts() {
    for name in FIXTURES {
        let document = DocxDocument::open(fixture(name)).unwrap();
        let package = document.package().unwrap();
        let mut counted = 0;
        for part in package.part_names() {
            if !super::is_semantic_part(part) || part == "word/comments.xml" {
                continue;
            }
            counted += revisions::revision_index(package.xml(part).unwrap())
                .unwrap()
                .counted();
        }
        assert_eq!(
            counted,
            document.descriptor().structure.tracked_change_count,
            "{name}"
        );
    }
    let review = review();
    let package = review.package().unwrap();
    let comments = revisions::revision_index(package.xml("word/comments.xml").unwrap()).unwrap();
    assert_eq!(
        comments.counted(),
        2,
        "the reader does not walk comments.xml"
    );
}

#[test]
fn whole_document_review_on_the_corpus_refuses_only_what_it_cannot_resolve() {
    let document = review();
    let error = document
        .apply(&transaction(vec![accept(None)]))
        .unwrap_err();
    assert!(
        error.starts_with("edit 1 of 1 (accept_changes): refused, 1 change(s) cannot be resolved: [1] word/document.xml: w:del by Commenter (id 241, 2026-09-09T00:00:00Z)"),
        "{error}"
    );
    assert!(
        error.contains("comment reference 0") && error.contains("Word first"),
        "{error}"
    );
    let error = document
        .apply(&transaction(vec![reject(None)]))
        .unwrap_err();
    assert!(
        error.contains("refused, 1 change(s)") && error.contains("w:numberingChange by Commenter"),
        "{error}"
    );
    assert!(error.contains("previous display text"), "{error}");
}

#[test]
fn accepting_by_author_on_the_corpus_resolves_every_shape_and_verifies_each_paragraph() {
    let document = review();
    let before = entry_hashes(document.source_bytes());
    let (edited, receipt) = document
        .apply(&transaction(vec![
            accept(Some("Reviewer")),
            accept(Some("Editor")),
        ]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let reviewer = receipt.steps[0].changes.as_ref().unwrap();
    assert_eq!(
        reviewer.resolved,
        counts(&[
            ("run_deletion", 6),
            ("run_insertion", 1),
            ("paragraph_mark_deletion", 1),
            ("paragraph_property_change", 1),
            ("move_source", 1),
            ("move_destination", 1),
            ("table_property_change", 1),
            ("table_grid_change", 1),
            ("row_deletion", 1),
            ("section_property_change", 1),
        ])
    );
    assert_eq!(
        reviewer.parts,
        vec![
            "word/comments.xml",
            "word/document.xml",
            "word/footnotes.xml"
        ]
    );
    assert_eq!(
        (
            reviewer.merged_paragraphs,
            reviewer.removed_rows,
            reviewer.removed_tables
        ),
        (1, 1, 0)
    );
    let editor = receipt.steps[1].changes.as_ref().unwrap();
    assert_eq!(
        editor.resolved,
        counts(&[
            ("run_insertion", 5),
            ("run_property_change", 1),
            ("paragraph_mark_insertion", 1),
            ("row_insertion", 1),
        ])
    );
    assert_eq!(editor.remaining, 3, "the Commenter's changes stay");
    assert_eq!(edited.descriptor().structure.tracked_change_count, 3);
    assert_untouched_parts_identical(
        &before,
        &entry_hashes(edited.source_bytes()),
        &receipt.preservation.parts_patched,
    );
    assert_eq!(
        receipt.preservation.parts_patched,
        vec![
            "word/comments.xml",
            "word/document.xml",
            "word/footnotes.xml"
        ]
    );

    for text in [
        "Joined firstJoined second",
        "Split first",
        "Split second",
        "Move source:  stays.",
        "Move target: relocated",
        "Nested: new",
        "Kept ",
        "Linked insert: link added",
        "Deleted note: ",
        "Deleted comment: flagged",
    ] {
        paragraph(&edited, text);
    }
    assert!(edited.search("Joined second", 5).len() == 1);
    assert!(edited.search("A note the deletion above", 5).is_empty());
    let package = edited.package().unwrap();
    let notes = wml::note_spans(package.xml("word/footnotes.xml").unwrap()).unwrap();
    assert_eq!(
        notes.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        vec!["-1", "0"]
    );
    assert_eq!(edited.descriptor().comments[0].text, "Comment new");
    let table = &edited.descriptor().tables[0];
    assert_eq!(table.row_count, 2);
    assert_eq!(table.rows[1].cells[0].text, "New item");
    assert!(table.rows[1].cells[0]
        .paragraph_ordinals
        .iter()
        .all(|ordinal| edited.descriptor().paragraphs[*ordinal]
            .runs
            .iter()
            .all(|run| run.change.is_none())));
    let changed = paragraph(&edited, "Bolded later and plain.");
    assert!(changed.runs[0].bold);
    let commented = paragraph(&edited, "Deleted comment: flagged");
    assert!(changed_by(
        &commented.runs[1],
        DocxChangeKind::Deleted,
        "Commenter"
    ));
    let xml = package.xml("word/document.xml").unwrap();
    assert!(
        !xml.contains("moveFrom") && !xml.contains("moveTo"),
        "move markers gone"
    );
    for record in [
        "rPrChange",
        "pPrChange",
        "sectPrChange",
        "tblPrChange",
        "tblGridChange",
    ] {
        assert!(!xml.contains(record), "{record} survived: {xml}");
    }
    assert!(
        xml.contains("numberingChange"),
        "the Commenter's change stays"
    );
}

#[test]
fn rejecting_by_author_on_the_corpus_restores_every_shape_and_verifies_each_paragraph() {
    let document = review();
    let (edited, receipt) = document
        .apply(&transaction(vec![
            reject(Some("Reviewer")),
            reject(Some("Editor")),
        ]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(edited.descriptor().structure.tracked_change_count, 3);
    for text in [
        "Joined first",
        "Joined second",
        "Split first",
        "Move source: relocated stays.",
        "Move target: ",
        "Nested: ",
        "Kept gone too",
        "Linked insert: link ",
        "Deleted note: footnoted",
        "Deleted comment: flagged",
        "Bolded later and plain.",
    ] {
        paragraph(&edited, text);
    }
    assert!(edited.search("Split second", 5).is_empty());
    assert!(edited.search("A note the deletion above", 5).len() == 1);
    assert_eq!(edited.descriptor().comments[0].text, "Comment old");
    let table = &edited.descriptor().tables[0];
    assert_eq!(table.row_count, 2);
    assert_eq!(table.rows[1].cells[0].text, "Old item");
    assert!(!paragraph(&edited, "Bolded later and plain.").runs[0].bold);
    let changed = paragraph(&edited, "Property changed paragraph.");
    assert!(paragraph_xml(&edited, changed).contains(r#"<w:jc w:val="left"/>"#));
    let package = edited.package().unwrap();
    let xml = package.xml("word/document.xml").unwrap();
    assert!(
        !xml.contains("<w:delText>gone"),
        "rejected deletions read as text"
    );
    assert!(
        xml.contains(r#"<w:gridCol w:w="4000"/>"#),
        "the original grid is back"
    );
    let editor = receipt.steps[1].changes.as_ref().unwrap();
    assert_eq!(editor.resolved["row_insertion"], 1);
    assert_eq!(editor.resolved["paragraph_mark_insertion"], 1);
    assert_eq!(editor.merged_paragraphs, 1);
}

#[test]
fn the_per_paragraph_text_check_fails_when_fed_a_wrong_expectation() {
    let document = report();
    let (edited, _) = document.apply(&transaction(vec![accept(None)])).unwrap();
    let mut expected: Vec<Option<String>> = edited
        .descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == "word/document.xml")
        .map(|paragraph| Some(run_texts(paragraph).concat()))
        .collect();
    let (passed, detail) =
        operations::verify_resolved_texts(&edited, "word/document.xml", expected.clone());
    assert!(passed, "{detail}");
    let index = expected
        .iter()
        .position(|text| {
            text.as_deref()
                .is_some_and(|text| text.ends_with("the revised figure"))
        })
        .unwrap();
    expected[index] = Some("the wrong figure".to_string());
    let (passed, detail) =
        operations::verify_resolved_texts(&edited, "word/document.xml", expected.clone());
    assert!(!passed);
    assert!(detail.contains("expected \"the wrong figure\""), "{detail}");
    expected.pop();
    let (passed, detail) =
        operations::verify_resolved_texts(&edited, "word/document.xml", expected);
    assert!(
        !passed && detail.contains("paragraphs, expected"),
        "{detail}"
    );
}

// H18
#[test]
fn review_shifts_earlier_expectations_and_fails_one_pinned_to_a_merged_paragraph() {
    let document = review();
    let (edited, receipt) = document
        .apply(&transaction(vec![
            DocxOperation::SetParagraphText {
                anchor: text_anchor("word/document.xml", "Numbered change."),
                text: "Numbered change, edited first.".to_string(),
            },
            accept(Some("Reviewer")),
        ]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let numbered = paragraph(&edited, "Numbered change, edited first.");
    let anchor = receipt.steps[0].anchor.as_ref().unwrap();
    assert_eq!(anchor.paragraph_id, numbered.anchor.paragraph_id);
    // One merge and a two-cell row went before it.
    assert_eq!(
        numbered.ordinal + 3,
        paragraph(&document, "Numbered change.").ordinal
    );

    let (_, receipt) = document
        .apply(&transaction(vec![
            DocxOperation::SetParagraphText {
                anchor: text_anchor("word/document.xml", "Joined first"),
                text: "Joined one".to_string(),
            },
            accept(Some("Reviewer")),
        ]))
        .unwrap();
    assert!(!receipt.verification.passed);
    assert!(!receipt.steps[0].verified && receipt.steps[1].verified);
    assert!(
        receipt.steps[0].detail.contains("was removed by step 2"),
        "{}",
        receipt.steps[0].detail
    );
}

// H19
#[test]
fn review_operations_round_trip_through_their_wire_shape() {
    let anchor = text_anchor("word/document.xml", "fallback");
    for operation in [
        DocxOperation::AcceptChanges {
            scope: Some(anchor.clone()),
            by_author: Some("Reviewer".to_string()),
        },
        DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        },
    ] {
        let wire = serde_json::to_value(&operation).unwrap();
        assert!(
            wire.get("scope").is_some() && wire.get("by_author").is_some(),
            "{wire}"
        );
        let back: DocxOperation = serde_json::from_value(wire).unwrap();
        assert_eq!(back, operation);
    }
    let parsed: DocxOperation =
        serde_json::from_str(r#"{"op":"accept_changes","scope":null,"by_author":null}"#).unwrap();
    assert_eq!(
        parsed,
        DocxOperation::AcceptChanges {
            scope: None,
            by_author: None
        }
    );
    let parsed: DocxOperation = serde_json::from_str(r#"{"op":"reject_changes"}"#).unwrap();
    assert!(matches!(
        parsed,
        DocxOperation::RejectChanges {
            scope: None,
            by_author: None
        }
    ));
    let error =
        serde_json::from_str::<DocxOperation>(r#"{"op":"accept_changes","byAuthor":"Reviewer"}"#)
            .unwrap_err();
    assert!(error.to_string().contains("byAuthor"), "{error}");
    let error = serde_json::from_str::<DocxOperation>(
        r#"{"op":"patch_part","part":"word/document.xml","xml":"<w:document/>"}"#,
    )
    .unwrap_err();
    assert!(error.to_string().contains("unknown variant"), "{error}");
}

#[test]
fn a_run_range_edit_rewrites_one_run_and_leaves_the_rest_of_the_paragraph() {
    let document = report();
    let intro = starting_with(&document, "This document exercises");
    let before = run_texts(intro);
    assert_eq!(before[1], "retained-package reader");
    let (edited, receipt) = document
        .apply(&DocxTransaction {
            base_revision: Some(document.revision().clone()),
            track_changes: false,
            author: None,
            date: None,
            edits: vec![DocxOperation::SetParagraphText {
                anchor: ranged(&intro.anchor, 1, 2),
                text: "retained reader".to_string(),
            }],
        })
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(receipt.base_revision_guarded);
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert_eq!(
        receipt.preservation.parts_patched,
        vec!["word/document.xml"]
    );
    let after = starting_with(&edited, "This document exercises");
    let after_texts = run_texts(after);
    assert_eq!(after_texts[1], "retained reader");
    assert!(after.runs[1].bold, "the replaced run's w:rPr carries over");
    assert_eq!(after_texts[0], before[0]);
    assert_eq!(after_texts[2..], before[2..]);
    assert_eq!(
        edited.descriptor().structure.run_count,
        document.descriptor().structure.run_count
    );
    let anchor = receipt.steps[0].anchor.clone().unwrap();
    assert_eq!((anchor.run_start, anchor.run_end), (Some(1), Some(2)));
    assert_ne!(
        anchor.paragraph_id, intro.anchor.paragraph_id,
        "a generated paragraph id follows the text"
    );
    assert_eq!(
        edited.resolve_anchor(&anchor).unwrap().paragraph.runs[1].text,
        "retained reader"
    );
}

#[test]
fn a_tracked_run_range_edit_is_attributed_to_the_analyst() {
    let document = report();
    let intro = starting_with(&document, "This document exercises");
    let before = run_texts(intro);
    let (edited, receipt) = document
        .apply(&DocxTransaction {
            base_revision: None,
            track_changes: true,
            author: Some("Analyst".to_string()),
            date: Some("2026-09-07T10:00:00Z".to_string()),
            edits: vec![DocxOperation::SetParagraphText {
                anchor: ranged(&intro.anchor, 1, 2),
                text: "retained reader".to_string(),
            }],
        })
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(receipt.steps[0].tracked);
    let after = starting_with(&edited, "This document exercises");
    assert_eq!(after.runs[0].text, before[0]);
    assert!(changed_by(
        &after.runs[1],
        DocxChangeKind::Deleted,
        "Analyst"
    ));
    assert_eq!(after.runs[1].text, "retained-package reader");
    assert!(changed_by(
        &after.runs[2],
        DocxChangeKind::Inserted,
        "Analyst"
    ));
    assert_eq!(after.runs[2].text, "retained reader");
    assert!(after.runs[2].bold);
    assert_eq!(run_texts(after)[3..], before[2..]);
    assert_eq!(
        edited.descriptor().structure.tracked_change_count,
        document.descriptor().structure.tracked_change_count + 2
    );
    let xml = paragraph_xml(&edited, after);
    assert_eq!(
        xml.matches(r#"w:author="Analyst" w:date="2026-09-07T10:00:00Z""#)
            .count(),
        2,
        "{xml}"
    );
    let anchor = receipt.steps[0].anchor.clone().unwrap();
    assert_eq!((anchor.run_start, anchor.run_end), (Some(1), Some(3)));
}

#[test]
fn a_comment_can_wrap_exactly_the_link_run() {
    let document = report();
    let link = document.descriptor().links[0].anchor.clone();
    assert_eq!((link.run_start, link.run_end), (Some(1), Some(2)));
    let (edited, receipt) = document
        .apply(&transaction(vec![DocxOperation::AddComment {
            anchor: link,
            text: "Check the link target.".to_string(),
        }]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let paragraph = starting_with(&edited, "External reference");
    let comment = &edited.descriptor().comments[1];
    assert_eq!(comment.text, "Check the link target.");
    assert_eq!(
        wml::comment_range(&paragraph_xml(&edited, paragraph), &comment.id).unwrap(),
        Some((1, 2))
    );
    assert_eq!(
        paragraph.runs.len(),
        2,
        "the reference run has no text and is not recorded"
    );
    assert_eq!(paragraph.comment_ids, vec![comment.id.clone()]);
    let anchor = receipt.steps[0].anchor.clone().unwrap();
    assert_eq!((anchor.run_start, anchor.run_end), (Some(1), Some(2)));
    assert!(receipt.steps[0]
        .detail
        .contains("markers wrap Some((1, 2))"));
}

#[test]
fn run_range_edits_on_the_review_fixture_leave_neighbouring_markup_intact() {
    let document = review();
    let deleted = paragraph(&document, "Kept gone too");
    let links = paragraph(&document, "Links: firstsecond");
    let deleted_xml = paragraph_xml(&document, deleted);
    let (edited, receipt) = document
        .apply(&transaction(vec![
            DocxOperation::SetParagraphText {
                anchor: ranged(&deleted.anchor, 0, 1),
                text: "Kept, ".to_string(),
            },
            DocxOperation::SetParagraphText {
                anchor: ranged(&links.anchor, 2, 3),
                text: "2nd".to_string(),
            },
        ]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let after = paragraph(&edited, "Kept, gone too");
    assert!(after.runs[1..]
        .iter()
        .all(|run| changed_by(run, DocxChangeKind::Deleted, "Reviewer")));
    let start = deleted_xml.find("<w:del ").unwrap();
    assert!(
        paragraph_xml(&edited, after).ends_with(&deleted_xml[start..]),
        "the Reviewer's deletion is byte-identical"
    );
    let links_after = paragraph(&edited, "Links: first2nd");
    assert_eq!(links_after.runs[2].hyperlink.as_deref(), Some("#terms"));
    assert_eq!(
        links_after.runs[1].hyperlink.as_deref(),
        Some("https://example.com/first")
    );
}

#[test]
fn run_range_edits_refuse_what_they_cannot_keep_honest_on_the_corpus() {
    let document = report();
    let reviewed = document
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.comment_ids.contains(&"0".to_string()))
        .unwrap();
    let intro = starting_with(&document, "This document exercises");
    let footer = text_anchor("word/footer1.xml", "Page ");
    let refuse = |document: &DocxDocument, edit: DocxOperation| {
        document.apply(&transaction(vec![edit])).unwrap_err()
    };
    let set = |anchor: DocxAnchor| DocxOperation::SetParagraphText {
        anchor,
        text: "x".to_string(),
    };
    for (edit, expected) in [
        (
            set(ranged(&reviewed.anchor, 1, 2)),
            "tracked deletion (w:del by Reviewer)",
        ),
        (
            set(ranged(&reviewed.anchor, 2, 3)),
            "tracked insertion (w:ins by Reviewer)",
        ),
        (set(ranged(&footer, 1, 2)), "field content"),
        // Bounds are refused where the anchor resolves, naming the count
        // and how ranges are read.
        (
            set(ranged(&intro.anchor, 5, 9)),
            "run_end 9 is beyond the paragraph's 6 recorded run(s); ranges are half-open \
             indices into the runs inspect lists",
        ),
        (
            set(ranged(&intro.anchor, 1, 1)),
            "set the range's text to \"\"",
        ),
        (
            set(DocxAnchor {
                run_start: Some(1),
                ..intro.anchor.clone()
            }),
            "given together",
        ),
        (
            DocxOperation::DeleteParagraph {
                anchor: ranged(&intro.anchor, 1, 2),
            },
            "set_paragraph_text with text \"\" on that range",
        ),
        (
            DocxOperation::InsertParagraph {
                after: Some(ranged(&intro.anchor, 1, 2)),
                text: "x".to_string(),
                style: None,
            },
            "drop run_start/run_end",
        ),
        (
            DocxOperation::AddComment {
                anchor: footer.clone(),
                text: "x".to_string(),
            },
            "comments attach to body paragraphs; word/footer1.xml is a footer",
        ),
    ] {
        let error = refuse(&document, edit);
        assert!(error.contains(expected), "{expected:?} not in {error:?}");
    }

    let review = review();
    let control = paragraph(&review, "Control: content control text");
    let links = paragraph(&review, "Links: firstsecond");
    let linked = paragraph(&review, "Linked insert: link added");
    let nested = paragraph(&review, "Nested: oldnew");
    for (edit, expected) in [
        (set(ranged(&control.anchor, 1, 2)), "inside w:sdtContent"),
        (
            set(ranged(&links.anchor, 1, 3)),
            "crosses a container boundary",
        ),
        (
            set(ranged(&linked.anchor, 2, 3)),
            "tracked insertion (w:ins by Editor); accept or reject",
        ),
        (
            set(ranged(&nested.anchor, 1, 2)),
            "tracked deletion (w:del by Reviewer)",
        ),
        (
            DocxOperation::SetParagraphText {
                anchor: ranged(&links.anchor, 2, 3),
                text: String::new(),
            },
            "leave the hyperlink with no text",
        ),
        (
            DocxOperation::AddComment {
                anchor: ranged(&control.anchor, 1, 2),
                text: "x".to_string(),
            },
            "inside w:sdt",
        ),
    ] {
        let error = refuse(&review, edit);
        assert!(error.contains(expected), "{expected:?} not in {error:?}");
    }
}

#[test]
fn a_later_insertion_shifts_a_run_range_expectation_and_a_removal_invalidates_it() {
    let document = report();
    let closing = starting_with(&document, "Closing paragraph");
    let (edited, receipt) = document
        .apply(&transaction(vec![
            DocxOperation::SetParagraphText {
                anchor: ranged(&closing.anchor, 1, 2),
                text: "BOLD".to_string(),
            },
            DocxOperation::InsertParagraph {
                after: Some(text_anchor("word/document.xml", "1. Purpose")),
                text: "Inserted near the top.".to_string(),
                style: None,
            },
        ]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let anchor = receipt.steps[0].anchor.clone().unwrap();
    let resolved = edited.resolve_anchor(&anchor).unwrap().paragraph;
    assert_eq!(resolved.runs[1].text, "BOLD");
    assert_eq!(resolved.ordinal, closing.ordinal + 1);

    // Removing the paragraph a run-range step is pinned to must fail that
    // step by name, never read whatever paragraph now sits at its ordinal.
    let (_, receipt) = document
        .apply(&transaction(vec![
            DocxOperation::SetParagraphText {
                anchor: ranged(&closing.anchor, 1, 2),
                text: "BOLD".to_string(),
            },
            DocxOperation::DeleteParagraph {
                anchor: text_anchor(
                    "word/document.xml",
                    "Closing paragraph on page two with BOLD",
                ),
            },
        ]))
        .unwrap();
    assert!(!receipt.verification.passed);
    assert!(!receipt.steps[0].verified);
    assert!(
        receipt.steps[0]
            .detail
            .contains("of word/document.xml was removed by step 2"),
        "{}",
        receipt.steps[0].detail
    );
    assert!(receipt.steps[1].verified);
}

#[test]
fn generated_paragraph_ids_survive_an_insertion_before_them() {
    // Every paragraph here lacks a w14:paraId, as python-docx output and
    // every paragraph GlassDocx inserts do; the generated id must follow
    // the paragraph's own text, not its position.
    let document = synthetic(
        &format!("{}{}{}", plain("Alpha"), plain("Beta"), plain("Gamma")),
        None,
        None,
    );
    let before: Vec<DocxAnchor> = document
        .descriptor()
        .paragraphs
        .iter()
        .map(|paragraph| paragraph.anchor.clone())
        .collect();
    assert!(before
        .iter()
        .all(|anchor| anchor.paragraph_id.as_deref().unwrap().starts_with("gw-")));
    let (edited, receipt) = document
        .apply(&transaction(vec![DocxOperation::InsertParagraph {
            after: Some(before[0].clone()),
            text: "Inserted".to_string(),
            style: None,
        }]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let after = &edited.descriptor().paragraphs;
    assert_eq!(after[0].anchor.paragraph_id, before[0].paragraph_id);
    assert_eq!(after[2].anchor.paragraph_id, before[1].paragraph_id);
    assert_eq!(after[3].anchor.paragraph_id, before[2].paragraph_id);
    assert!(after[1]
        .anchor
        .paragraph_id
        .as_deref()
        .unwrap()
        .starts_with("gw-"));
    // Deleting one keeps the rest as well.
    let (edited, receipt) = document
        .apply(&transaction(vec![DocxOperation::DeleteParagraph {
            anchor: before[0].clone(),
        }]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let after = &edited.descriptor().paragraphs;
    assert_eq!(after[0].anchor.paragraph_id, before[1].paragraph_id);
    assert_eq!(after[1].anchor.paragraph_id, before[2].paragraph_id);
}

#[test]
fn a_pre_transaction_anchor_addresses_its_paragraph_after_an_earlier_insertion() {
    // The anchors an agent holds come from inspect, before the transaction;
    // an earlier step that inserts a paragraph must not stale every later
    // one. report.docx carries one Word paragraph id, so these are generated.
    let document = report();
    let purpose = starting_with(&document, "1. Purpose");
    let beta = starting_with(&document, "Bulleted beta");
    assert!(beta
        .anchor
        .paragraph_id
        .as_deref()
        .unwrap()
        .starts_with("gw-"));
    let (edited, receipt) = document
        .apply(&transaction(vec![
            DocxOperation::InsertParagraph {
                after: Some(purpose.anchor.clone()),
                text: "Inserted after the purpose heading.".to_string(),
                style: None,
            },
            DocxOperation::SetParagraphText {
                anchor: beta.anchor.clone(),
                text: "Bulleted beta, edited after an insertion.".to_string(),
            },
        ]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(
        receipt.steps.iter().all(|step| step.verified),
        "{receipt:?}"
    );
    let edited_beta = starting_with(&edited, "Bulleted beta, edited");
    assert_eq!(edited_beta.ordinal, beta.ordinal + 1);
    assert_eq!(edited_beta.style_id, beta.style_id);
}

#[test]
fn identical_paragraphs_get_distinct_ids_that_follow_their_own_text() {
    let document = synthetic(&format!("{}{}", plain("Total"), plain("Total")), None, None);
    let ids = |document: &DocxDocument| -> Vec<String> {
        document
            .descriptor()
            .paragraphs
            .iter()
            .map(|paragraph| paragraph.anchor.paragraph_id.clone().unwrap())
            .collect()
    };
    let before = ids(&document);
    assert_ne!(before[0], before[1]);
    let first = document.descriptor().paragraphs[0].anchor.clone();
    // The first keeps its text: the second's id stands.
    let (same, receipt) = document
        .apply(&transaction(vec![DocxOperation::SetParagraphText {
            anchor: first.clone(),
            text: "Total".to_string(),
        }]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(ids(&same), before);
    // The first's text changes: the second is now the first "Total" and
    // takes that id — identical paragraphs are named by content and order
    // among their equals, nothing else.
    let (changed, receipt) = document
        .apply(&transaction(vec![DocxOperation::SetParagraphText {
            anchor: first,
            text: "Subtotal".to_string(),
        }]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let after = ids(&changed);
    assert_ne!(after[0], before[0]);
    assert_eq!(after[1], before[0]);
}

#[test]
fn a_scoped_review_refuses_an_orphan_deletion_text_elsewhere_in_the_part() {
    // The verifier flags every orphan in a reopened part; a scoped plan
    // that ignored one outside its paragraph applied, wrote and then
    // failed its own check. The refusal comes first, nothing is written.
    let document = synthetic(
        &format!(
            r#"<w:p><w:ins w:id="1" w:author="R"><w:r><w:t>new</w:t></w:r></w:ins></w:p>{}<w:p><w:r><w:delText>lost</w:delText></w:r></w:p>"#,
            plain("Keep")
        ),
        None,
        None,
    );
    let scope = document.descriptor().paragraphs[0].anchor.clone();
    let error = document
        .apply(&transaction(vec![DocxOperation::AcceptChanges {
            scope: Some(scope),
            by_author: Some("R".to_string()),
        }]))
        .unwrap_err();
    assert!(
        error.contains("no enclosing w:del") && error.contains("repair the document in Word"),
        "{error}"
    );
}

#[test]
fn an_inverted_run_range_is_refused_with_the_teaching_wording() {
    let document = report();
    let closing = starting_with(&document, "Closing paragraph");
    for (start, end) in [(2, 1), (1, 1)] {
        let error = document
            .apply(&transaction(vec![DocxOperation::SetParagraphText {
                anchor: ranged(&closing.anchor, start, end),
                text: "x".to_string(),
            }]))
            .unwrap_err();
        assert!(
            error.contains(&format!("run range [{start}, {end}) is empty"))
                && error.contains("half-open"),
            "{error}"
        );
    }
}

#[test]
fn a_stale_paragraph_id_is_refused_by_every_write_instead_of_landing_by_text() {
    // Search hits carry the query as their text, so the text fallback would
    // have anchored the edit on "Bulleted alpha" and verified it there.
    let document = report();
    let hits = document.search("bulleted", 10);
    assert_eq!(hits.len(), 3);
    let stale = DocxAnchor {
        paragraph_id: Some("DEADBEEF".to_string()),
        ..hits[1].anchor.clone()
    };
    for edit in [
        DocxOperation::AddComment {
            anchor: stale.clone(),
            text: "x".to_string(),
        },
        DocxOperation::SetParagraphText {
            anchor: stale.clone(),
            text: "x".to_string(),
        },
        DocxOperation::DeleteParagraph {
            anchor: stale.clone(),
        },
        DocxOperation::InsertParagraph {
            after: Some(stale.clone()),
            text: "x".to_string(),
            style: None,
        },
        DocxOperation::AcceptChanges {
            scope: Some(stale.clone()),
            by_author: None,
        },
    ] {
        let error = document.apply(&transaction(vec![edit])).unwrap_err();
        assert!(
            error.contains("paragraph_id DEADBEEF is not in word/document.xml"),
            "{error}"
        );
    }
    // The receipt's own anchor and a text-only anchor keep working.
    let (_, receipt) = document
        .apply(&transaction(vec![DocxOperation::AddComment {
            anchor: hits[1].anchor.clone(),
            text: "x".to_string(),
        }]))
        .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(
        receipt.steps[0].anchor.as_ref().unwrap().text.as_deref(),
        Some("Bulleted beta")
    );
    let (_, receipt) = document
        .apply(&transaction(vec![DocxOperation::AddComment {
            anchor: text_anchor("word/document.xml", "Bulleted beta"),
            text: "x".to_string(),
        }]))
        .unwrap();
    assert!(receipt.verification.passed);
}

#[test]
fn the_ruby_paragraph_reads_its_inner_runs_and_refuses_a_range_on_them() {
    let document = review();
    let ruby = starting_with(&document, "Ruby: ");
    assert_eq!(run_texts(ruby), vec!["Ruby: ", "かんじ", "漢字", " after."]);
    let error = document
        .apply(&transaction(vec![DocxOperation::SetParagraphText {
            anchor: ranged(&ruby.anchor, 2, 3),
            text: "x".to_string(),
        }]))
        .unwrap_err();
    assert!(error.contains("phonetic guide"), "{error}");
    let (_, receipt) = document
        .apply(&transaction(vec![DocxOperation::SetParagraphText {
            anchor: ranged(&ruby.anchor, 3, 4),
            text: " AFTER.".to_string(),
        }]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
}

#[test]
fn deleting_a_footnoted_paragraph_removes_its_note_and_a_commented_one_is_refused() {
    let document = report();
    let (edited, receipt) = document
        .apply(&transaction(vec![DocxOperation::DeleteParagraph {
            anchor: text_anchor("word/document.xml", "Footnoted claim."),
        }]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(
        receipt.preservation.parts_patched,
        vec!["word/document.xml", "word/footnotes.xml"]
    );
    assert!(receipt.steps[0]
        .detail
        .contains("note 1 removed from word/footnotes.xml"));
    assert!(edited.search("Footnoted claim", 5).is_empty());
    assert!(edited.search("corpus generator", 5).is_empty());
    let package = edited.package().unwrap();
    let notes = wml::note_spans(package.xml("word/footnotes.xml").unwrap()).unwrap();
    assert_eq!(
        notes.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        vec!["-1", "0"],
        "the separators stay"
    );
    assert_eq!(
        edited.descriptor().structure.paragraph_count,
        document.descriptor().structure.paragraph_count - 2
    );

    let reviewed = document
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.comment_ids.contains(&"0".to_string()))
        .unwrap();
    let error = document
        .apply(&transaction(vec![DocxOperation::DeleteParagraph {
            anchor: reviewed.anchor.clone(),
        }]))
        .unwrap_err();
    assert!(error.contains("anchors comment 0"), "{error}");
}

#[test]
fn every_operation_round_trips_through_its_wire_shape() {
    let anchor = DocxAnchor {
        kind: "docx".to_string(),
        text_version: None,
        revision: None,
        part: "word/document.xml".to_string(),
        paragraph_id: Some("0A1B2C3D".to_string()),
        run_start: Some(1),
        run_end: Some(2),
        bookmark: Some("terms".to_string()),
        text: Some("fallback".to_string()),
    };
    let operations = vec![
        DocxOperation::SetParagraphText {
            anchor: anchor.clone(),
            text: "t".to_string(),
        },
        DocxOperation::InsertParagraph {
            after: Some(anchor.clone()),
            text: "t".to_string(),
            style: Some("Heading1".to_string()),
        },
        DocxOperation::DeleteParagraph {
            anchor: anchor.clone(),
        },
        DocxOperation::AddComment {
            anchor: anchor.clone(),
            text: "c".to_string(),
        },
    ];
    for operation in &operations {
        let wire = serde_json::to_value(operation).unwrap();
        assert!(
            wire["op"].as_str().unwrap().contains('_'),
            "snake_case op: {wire}"
        );
        assert_eq!(
            wire["anchor"]["run_start"]
                .as_u64()
                .or(wire["after"]["run_start"].as_u64()),
            Some(1)
        );
        let back: DocxOperation = serde_json::from_value(wire).unwrap();
        assert_eq!(&back, operation);
    }
    let error = serde_json::from_str::<DocxOperation>(
        r#"{"op":"delete_paragraph","anchor":{"kind":"docx","part":"word/document.xml"},"cascade":true}"#,
    )
    .unwrap_err();
    assert!(error.to_string().contains("cascade"), "{error}");
    let transaction = DocxTransaction {
        base_revision: Some(DocxRevision {
            byte_size: 1,
            content_hash: "abc".to_string(),
        }),
        track_changes: true,
        author: Some("Analyst".to_string()),
        date: Some("2026-09-07T10:00:00Z".to_string()),
        edits: operations,
    };
    let wire = serde_json::to_value(&transaction).unwrap();
    assert_eq!(wire["base_revision"]["content_hash"], "abc");
    let back: DocxTransaction = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&back).unwrap(), wire);
    let error =
        serde_json::from_str::<DocxTransaction>(r#"{"edits":[],"trackChanges":true}"#).unwrap_err();
    assert!(error.to_string().contains("trackChanges"), "{error}");
}

/// A minimal package around one body and optional notes/comments parts,
/// for shapes the corpus does not carry.
fn synthetic(body: &str, footnotes: Option<&str>, comments: Option<&str>) -> DocxDocument {
    use std::io::Write;
    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#;
    let mut bytes = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut bytes);
        let options = zip::write::SimpleFileOptions::default();
        let mut add = |name: &str, body: String| {
            zip.start_file(name, options).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        };
        add(
            "[Content_Types].xml",
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#.to_string(),
        );
        add(
            "_rels/.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.to_string(),
        );
        add(
            "word/document.xml",
            format!(r#"<w:document {W}><w:body>{body}<w:sectPr/></w:body></w:document>"#),
        );
        if let Some(notes) = footnotes {
            add(
                "word/footnotes.xml",
                format!(r#"<w:footnotes {W}>{notes}</w:footnotes>"#),
            );
        }
        if let Some(comments) = comments {
            add(
                "word/comments.xml",
                format!(r#"<w:comments {W}>{comments}</w:comments>"#),
            );
        }
        zip.finish().unwrap();
    }
    DocxDocument::open(bytes.into_inner()).unwrap()
}

fn plain(text: &str) -> String {
    format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
}

fn footnote(id: usize, text: &str) -> String {
    format!(r#"<w:footnote w:id="{id}">{}</w:footnote>"#, plain(text))
}

fn footnote_texts(document: &DocxDocument) -> Vec<String> {
    document
        .descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.part_kind == DocxPartKind::Footnotes)
        .map(|paragraph| paragraph.text.clone())
        .collect()
}

fn set_text(part: &str, find: &str, text: &str) -> DocxOperation {
    DocxOperation::SetParagraphText {
        anchor: text_anchor(part, find),
        text: text.to_string(),
    }
}

fn tracked(edits: Vec<DocxOperation>) -> DocxTransaction {
    DocxTransaction {
        track_changes: true,
        author: Some("Analyst".to_string()),
        ..transaction(edits)
    }
}

/// The main part replaced wholesale, so a verifier can be shown a writer
/// regression it must catch.
fn with_main_part(xml: String) -> DocxOperation {
    DocxOperation::PatchPart {
        part: "word/document.xml".to_string(),
        xml,
    }
}

fn main_part(document: &DocxDocument) -> String {
    document
        .package()
        .unwrap()
        .xml("word/document.xml")
        .unwrap()
        .to_string()
}

// Finding 6: a deletion cascading two notes locates both in the pre-op
// frame; an earlier step in a later note follows or is invalidated.
#[test]
fn deleting_a_paragraph_that_references_two_notes_shifts_and_invalidates_earlier_note_edits() {
    let document = synthetic(
        &format!(
            r#"{}<w:p><w:r><w:t>Body</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:footnoteReference w:id="3"/></w:r></w:p>{}"#,
            plain("Before"),
            plain("After")
        ),
        Some(&format!(
            "{}{}{}",
            footnote(1, "Note one"),
            footnote(2, "Shared"),
            footnote(3, "Note three")
        )),
        None,
    );
    // The surviving note (ordinal 1 before, 0 after) is followed.
    let (edited, receipt) = document
        .apply(&transaction(vec![
            set_text("word/footnotes.xml", "Shared", "Kept"),
            DocxOperation::DeleteParagraph {
                anchor: text_anchor("word/document.xml", "Body"),
            },
        ]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(footnote_texts(&edited), vec!["Kept"]);
    assert_eq!(
        receipt.steps[0].anchor.as_ref().unwrap().text.as_deref(),
        Some("Kept")
    );
    // A step pinned inside a cascaded note fails for that reason, whether
    // or not its text coincides with the paragraph that slides in.
    for text in ["Unique", "Shared"] {
        let (edited, receipt) = document
            .apply(&transaction(vec![
                set_text("word/footnotes.xml", "Note three", text),
                DocxOperation::DeleteParagraph {
                    anchor: text_anchor("word/document.xml", "Body"),
                },
            ]))
            .unwrap();
        assert_eq!(footnote_texts(&edited), vec!["Shared"]);
        assert!(!receipt.verification.passed);
        assert!(
            receipt.steps[0]
                .detail
                .contains("paragraph 2 of word/footnotes.xml was removed by step 2"),
            "{text}: {}",
            receipt.steps[0].detail
        );
        assert!(receipt.steps[1].verified, "{}", receipt.steps[1].detail);
    }
}

// Findings 7 and 24: a whole-document review walks the notes part and
// still shifts an earlier step past a cascaded note.
#[test]
fn whole_document_review_shifts_an_earlier_note_edit_past_a_cascaded_note() {
    let document = synthetic(
        r#"<w:p><w:r><w:t>Body</w:t></w:r><w:del w:id="9" w:author="R"><w:r><w:footnoteReference w:id="1"/></w:r></w:del></w:p>"#,
        Some(&format!(
            "{}{}{}",
            footnote(1, "A"),
            footnote(2, "B"),
            footnote(3, "C")
        )),
        None,
    );
    for text in ["Unique", "C"] {
        let (edited, receipt) = document
            .apply(&transaction(vec![
                set_text("word/footnotes.xml", "B", text),
                accept(None),
            ]))
            .unwrap();
        assert_eq!(footnote_texts(&edited), vec![text, "C"]);
        assert!(
            receipt.verification.passed,
            "{text}: {:?}",
            receipt.verification
        );
        let anchor = receipt.steps[0].anchor.as_ref().unwrap();
        assert_eq!(anchor.part, "word/footnotes.xml");
        assert_eq!(
            anchor.paragraph_id,
            edited
                .descriptor()
                .paragraphs
                .iter()
                .find(|paragraph| paragraph.text == text)
                .unwrap()
                .anchor
                .paragraph_id
        );
        let changes = receipt.steps[1].changes.as_ref().unwrap();
        assert_eq!(changes.resolved, counts(&[("run_deletion", 1)]));
        assert_eq!(changes.remaining, 0);
    }
}

// Finding 8: add_comment appends a comments.xml paragraph, which an
// earlier whole-document review must be told about.
#[test]
fn a_comment_after_a_whole_document_review_verifies_on_a_document_with_comments() {
    let document = report();
    let first = document
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.part_kind == DocxPartKind::MainDocument)
        .unwrap();
    let (edited, receipt) = document
        .apply(&transaction(vec![
            accept(None),
            DocxOperation::AddComment {
                anchor: first.anchor.clone(),
                text: "Looks right".to_string(),
            },
        ]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(edited.descriptor().comments.len(), 2);
    assert_eq!(edited.descriptor().structure.tracked_change_count, 0);
    // And with two comments added after the review.
    let (_, receipt) = document
        .apply(&transaction(vec![
            accept(None),
            DocxOperation::AddComment {
                anchor: first.anchor.clone(),
                text: "One".to_string(),
            },
            DocxOperation::AddComment {
                anchor: first.anchor.clone(),
                text: "Two".to_string(),
            },
        ]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
}

// Finding 9: a tracked deletion of a paragraph with no text runs is
// verified by its mark, and a mark the writer forgot is caught.
#[test]
fn a_tracked_deletion_of_an_empty_paragraph_is_verified_by_its_mark() {
    let document = synthetic(
        &format!(
            r#"{}<w:p w14:paraId="0000E001"><w:pPr><w:jc w:val="center"/></w:pPr></w:p>{}"#,
            plain("Keep"),
            plain("Tail")
        ),
        None,
        None,
    );
    let empty = DocxAnchor {
        paragraph_id: Some("0000E001".to_string()),
        ..text_anchor("word/document.xml", "")
    };
    let delete = DocxOperation::DeleteParagraph {
        anchor: empty.clone(),
    };
    let (edited, receipt) = document.apply(&tracked(vec![delete.clone()])).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let deleted = &edited.descriptor().paragraphs[1];
    assert!(deleted.runs.is_empty());
    assert_eq!(
        deleted
            .mark_change
            .as_ref()
            .map(|change| (change.kind.clone(), change.author.as_deref())),
        Some((DocxChangeKind::Deleted, Some("Analyst")))
    );
    assert!(
        receipt.steps[0].detail.contains("Analyst"),
        "{}",
        receipt.steps[0].detail
    );
    // The check reads the mark: strip it and the step must fail.
    let stripped = main_part(&edited).replace(r#"<w:del w:id="1" w:author="Analyst"/>"#, "");
    assert_ne!(stripped, main_part(&edited));
    let (_, receipt) = document
        .apply(&tracked(vec![delete, with_main_part(stripped)]))
        .unwrap();
    assert!(!receipt.steps[0].verified, "{}", receipt.steps[0].detail);
    assert!(
        receipt.steps[0].detail.contains("mark"),
        "{}",
        receipt.steps[0].detail
    );
}

// Finding 11: a tracked insertion is verified by its mark, its inserted
// run and the author, not by text alone.
#[test]
fn a_tracked_insertion_is_verified_by_its_mark_run_and_author() {
    let document = synthetic(&plain("Only"), None, None);
    let insert = DocxOperation::InsertParagraph {
        after: None,
        text: "Added".to_string(),
        style: None,
    };
    let (edited, receipt) = document.apply(&tracked(vec![insert.clone()])).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(receipt.steps[0].tracked);
    assert!(inserted_mark(&edited, "Added"));
    assert!(
        receipt.steps[0].detail.contains("Analyst"),
        "{}",
        receipt.steps[0].detail
    );
    // Unwrapped runs with the mark kept: the check must see the run was
    // not attributed.
    let untracked_run = main_part(&edited)
        .replace(r#"<w:ins w:id="2" w:author="Analyst">"#, "")
        .replace("</w:ins>", "");
    assert_ne!(untracked_run, main_part(&edited));
    let (_, receipt) = document
        .apply(&tracked(vec![
            insert.clone(),
            with_main_part(untracked_run),
        ]))
        .unwrap();
    assert!(!receipt.steps[0].verified, "{}", receipt.steps[0].detail);
    // The mark gone with the run still attributed: caught too.
    let unmarked = main_part(&edited).replace(r#"<w:ins w:id="1" w:author="Analyst"/>"#, "");
    assert_ne!(unmarked, main_part(&edited));
    let (_, receipt) = document
        .apply(&tracked(vec![insert.clone(), with_main_part(unmarked)]))
        .unwrap();
    assert!(!receipt.steps[0].verified, "{}", receipt.steps[0].detail);
    assert!(
        receipt.steps[0].detail.contains("mark"),
        "{}",
        receipt.steps[0].detail
    );
    // A review in the same transaction ends the promise: accepting the
    // insertion leaves plain text to check, rejecting it is named.
    let (edited, receipt) = document
        .apply(&tracked(vec![insert.clone(), accept(Some("Analyst"))]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(edited.descriptor().structure.tracked_change_count, 0);
    let (_, receipt) = document
        .apply(&tracked(vec![insert, reject(Some("Analyst"))]))
        .unwrap();
    assert!(!receipt.verification.passed);
    assert!(
        receipt.steps[0]
            .detail
            .contains("step 2 (reject_changes) resolved the tracked change this step recorded"),
        "{}",
        receipt.steps[0].detail
    );
}

// Finding 2: `remaining` is read back from the resolved part, and a change
// the filter skipped but a dropped container took is reported apart.
#[test]
fn a_receipt_counts_what_remains_after_the_step_and_what_went_with_dropped_content() {
    let document = synthetic(
        r#"<w:p><w:ins w:id="1" w:author="A"><w:del w:id="2" w:author="B"><w:r><w:delText>old</w:delText></w:r></w:del><w:r><w:t>new</w:t></w:r></w:ins></w:p>"#,
        None,
        None,
    );
    let (edited, receipt) = document
        .apply(&transaction(vec![reject(Some("A"))]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let changes = receipt.steps[0].changes.as_ref().unwrap();
    assert_eq!(changes.resolved, counts(&[("run_insertion", 1)]));
    assert_eq!((changes.remaining, changes.removed_with_content), (0, 1));
    assert_eq!(edited.descriptor().structure.tracked_change_count, 0);
    let (_, receipt) = document
        .apply(&transaction(vec![accept(Some("A"))]))
        .unwrap();
    let changes = receipt.steps[0].changes.as_ref().unwrap();
    assert_eq!((changes.remaining, changes.removed_with_content), (1, 0));
}

// Finding 23 (call sites): an exhausted w:id space is refused by the
// operations that allocate one, and does not stop an untracked edit.
#[test]
fn an_exhausted_id_space_refuses_tracked_edits_and_comments_but_not_untracked_text() {
    let document = synthetic(
        r#"<w:p><w:bookmarkStart w:id="4294967295" w:name="big"/><w:r><w:t>Target</w:t></w:r><w:bookmarkEnd w:id="4294967295"/></w:p>"#,
        None,
        None,
    );
    let edit = set_text("word/document.xml", "Target", "Replaced");
    let (edited, receipt) = document.apply(&transaction(vec![edit.clone()])).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(edited.descriptor().paragraphs[0].text, "Replaced");
    for edits in [
        vec![edit],
        vec![DocxOperation::AddComment {
            anchor: text_anchor("word/document.xml", "Target"),
            text: "c".to_string(),
        }],
    ] {
        let error = document.apply(&tracked(edits)).unwrap_err();
        assert!(error.contains("w:id space exhausted"), "{error}");
    }
}

/// Write the artifacts for the hand-test checklist in `fixtures/docx/README.md`
/// into `GLASSDOCX_HAND_TEST_DIR`, and assert on the way through that each one
/// is the shape the checklist names.
///
/// Every gate in this file proves GlassDocx reads back what it wrote. These
/// four files exist for the question no test can answer — whether Microsoft
/// Word agrees — so each row ships the SOURCE beside the OUTPUT: resolve the
/// change in Word, resolve it here, compare. Nothing is written when the
/// variable is unset, so this is a no-op in CI.
///
/// # What row 1's Word outcomes mean
///
/// ANSWERED 2026-09-10, Word 365 on macOS: the controls rendered as their
/// styles and both merged lines came out as the Quote — the FOLLOWING
/// paragraph's properties — in Word's own markup view, after Accept All on
/// the deleted mark, and after Reject All on the inserted one. The first
/// branch below is the one that happened, so the rule these assertions pin
/// is Word's behaviour and not only the spec's. The table stays because
/// Word's join behaviour has changed between versions and the row is still
/// owed on Windows.
///
/// Row 1 asks one question: when a removed paragraph mark joins two
/// paragraphs, WHICH paragraph's properties survive? GlassDocx implements
/// ECMA-376 §17.13.5.15 — the FOLLOWING paragraph's `w:p`, attributes and
/// `w:pPr` survive — and the assertions below pin that in our own output.
/// `01-merge/source.docx` puts the question to Word with a control, because
/// a merged line that looks like body text proves nothing on its own: it is
/// equally consistent with "Word chose the follower" and with "Word never
/// applied our Heading 1". Each pair is a Heading 1 line (Calibri Light
/// 20pt, blue `2F5496`, left) followed by a Quote line (11pt italic, grey
/// `404040`, centred), so the merged line can only look like one of them.
///
/// - CONTROL 1 is large/blue AND the merged line is italic/grey/centred →
///   Word takes the FOLLOWING paragraph's properties. Our rule is confirmed;
///   record the row and drop "UNVERIFIED" from the master plan.
/// - CONTROL 1 is large/blue AND the merged line is large/blue →
///   Word takes the FIRST paragraph's properties. Our rule is WRONG: the
///   mark rule in `revisions.rs` must keep the FIRST `w:p`'s element,
///   attributes and `pPr` and append the follower's children into it, and
///   every `resolve` mark test plus this assertion flips with it.
/// - CONTROL 1 is not large/blue → the styles are the problem, not the merge
///   rule. `create.rs` is not producing a Heading 1 Word will bind, the merge
///   pairs prove nothing, and row 1 must be rerun after that is fixed.
#[test]
fn hand_test_artifacts() {
    let Ok(dir) = std::env::var("GLASSDOCX_HAND_TEST_DIR") else {
        return;
    };
    let root = std::path::PathBuf::from(dir);
    let put = |folder: &str, name: &str, bytes: &[u8]| {
        let folder = root.join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(name), bytes).unwrap();
    };

    // Row 1 — paragraph-mark merge, with the control that makes the answer
    // readable. The first run of this row shipped one Heading 1 joined to one
    // Normal paragraph and nothing else: Word drew the merged line as body
    // text, which is what our rule predicts AND what a document whose Heading
    // 1 never bound would look like, so the row proved nothing. Everything
    // below exists to remove that ambiguity — a control of each style with no
    // tracked change, both mark shapes (a deletion accept merges, an
    // insertion reject merges), a label inside every paragraph's own text, and
    // an instruction paragraph. Read the doc comment above for what each Word
    // outcome means.
    const PAIR_A_FIRST: &str = "PAIR A first line";
    const PAIR_A_SECOND: &str = "PAIR A second line";
    const PAIR_B_FIRST: &str = "PAIR B first line";
    const PAIR_B_SECOND: &str = "PAIR B second line";
    let styled = |style: Option<&str>, text: String| DocxNewParagraph {
        text,
        style: style.map(str::to_string),
    };
    let source = DocxDocument::create(&DocxCreateSpec {
        title: Some("Hand test 1 — paragraph-mark merge".to_string()),
        creator: Some("GlassDocx".to_string()),
        created: Some("2026-09-08T00:00:00Z".to_string()),
        paragraphs: vec![
            styled(
                None,
                "WHAT TO LOOK AT: below are three CONTROL lines that carry no \
                 tracked change, then two MERGE PAIRS. In every pair the first \
                 line is Heading 1 (large, blue, left-aligned) and the second \
                 is Quote (small, italic, grey, centred). Merging a pair leaves \
                 one line, and that line can only look like one of the two. \
                 Quote means the FOLLOWING paragraph's properties survived, \
                 which is what GlassDocx does. Heading 1 means the FIRST \
                 paragraph's properties survived, and GlassDocx is wrong."
                    .to_string(),
            ),
            styled(
                Some("Heading1"),
                "CONTROL 1 (Heading 1, no tracked change): this line must be \
                 large, blue and left-aligned. If it is not, Word is not \
                 applying our Heading 1 and neither pair below proves anything."
                    .to_string(),
            ),
            styled(
                Some("Quote"),
                "CONTROL 2 (Quote, no tracked change): this line must be small, \
                 italic, grey and centred."
                    .to_string(),
            ),
            styled(
                None,
                "CONTROL 3 (Normal, no tracked change): this line must be plain \
                 black body text."
                    .to_string(),
            ),
            styled(
                Some("Heading1"),
                format!(
                    "{PAIR_A_FIRST} (Heading 1): its paragraph mark is DELETED, \
                     so Accept All merges this line into the next one."
                ),
            ),
            styled(
                Some("Quote"),
                format!(
                    "{PAIR_A_SECOND} (Quote): after Accept All the merged line \
                     starts with PAIR A first line — look at how it is drawn."
                ),
            ),
            styled(
                Some("Heading1"),
                format!(
                    "{PAIR_B_FIRST} (Heading 1): its paragraph mark is \
                     INSERTED, so Reject All merges this line into the next one."
                ),
            ),
            styled(
                Some("Quote"),
                format!(
                    "{PAIR_B_SECOND} (Quote): after Reject All the merged line \
                     starts with PAIR B first line — look at how it is drawn."
                ),
            ),
            styled(
                None,
                "END: nothing below this line takes part in the test.".to_string(),
            ),
        ],
        ..Default::default()
    })
    .unwrap();
    // Splice each mark revision into its own paragraph's `w:pPr`, last
    // paragraph first so the earlier span stays valid. `w:rPr` is the last
    // child of `w:pPr` in the schema's order, which is where it goes.
    let xml = source
        .package()
        .unwrap()
        .xml("word/document.xml")
        .unwrap()
        .to_string();
    let spans = wml::paragraph_spans(&xml).unwrap();
    assert_eq!(spans.len(), source.descriptor().paragraphs.len());
    let mut marked = xml;
    for (prefix, mark) in [
        (
            PAIR_B_FIRST,
            r#"<w:ins w:id="501" w:author="Reviewer" w:date="2026-09-08T00:00:00Z"/>"#,
        ),
        (
            PAIR_A_FIRST,
            r#"<w:del w:id="500" w:author="Reviewer" w:date="2026-09-08T00:00:00Z"/>"#,
        ),
    ] {
        let span = spans[starting_with(&source, prefix).ordinal];
        let close = span.start + marked[span.start..span.end].find("</w:pPr>").unwrap();
        marked.insert_str(close, &format!("<w:rPr>{mark}</w:rPr>"));
    }
    let (source, _) = source
        .apply(&transaction(vec![DocxOperation::PatchPart {
            part: "word/document.xml".to_string(),
            xml: marked,
        }]))
        .unwrap();
    // The source is the shape the row names: a control of each style with no
    // revision, and one mark revision of each kind on a Heading 1 whose
    // follower is a Quote.
    assert_eq!(source.descriptor().structure.tracked_change_count, 2);
    for (prefix, style) in [
        ("CONTROL 1", Some("Heading1")),
        ("CONTROL 2", Some("Quote")),
        ("CONTROL 3", None),
    ] {
        let control = starting_with(&source, prefix);
        assert_eq!(control.style_id.as_deref(), style, "{prefix}");
        assert!(control.mark_change.is_none(), "{prefix}");
    }
    for (prefix, kind) in [
        (PAIR_A_FIRST, DocxChangeKind::Deleted),
        (PAIR_B_FIRST, DocxChangeKind::Inserted),
    ] {
        let first = starting_with(&source, prefix);
        assert_eq!(first.style_id.as_deref(), Some("Heading1"), "{prefix}");
        assert!(
            first
                .mark_change
                .as_ref()
                .is_some_and(|change| change.kind == kind),
            "{prefix}: {:?}",
            first.mark_change
        );
    }
    // Accept resolves pair A (the mark goes, the pair merges) and pair B (the
    // mark stays, the pair does not); reject is the mirror. Both merged lines
    // must read as Quote: the FOLLOWING paragraph's `pPr` survives.
    let mut resolved = Vec::new();
    for (name, edit, merges, splits) in [
        (
            "glassdocx-accepted.docx",
            DocxOperation::AcceptChanges {
                scope: None,
                by_author: None,
            },
            (PAIR_A_FIRST, PAIR_A_SECOND),
            (PAIR_B_FIRST, PAIR_B_SECOND),
        ),
        (
            "glassdocx-rejected.docx",
            DocxOperation::RejectChanges {
                scope: None,
                by_author: None,
            },
            (PAIR_B_FIRST, PAIR_B_SECOND),
            (PAIR_A_FIRST, PAIR_A_SECOND),
        ),
    ] {
        let (document, receipt) = source.apply(&transaction(vec![edit])).unwrap();
        assert!(
            receipt.verification.passed,
            "{name}: {:?}",
            receipt.verification
        );
        assert_eq!(
            document.descriptor().structure.tracked_change_count,
            0,
            "{name}"
        );
        let joined = starting_with(&document, merges.0);
        assert!(joined.text.contains(merges.1), "{name}: {}", joined.text);
        assert_eq!(
            joined.style_id.as_deref(),
            Some("Quote"),
            "{name}: GlassDocx keeps the FOLLOWING paragraph's properties \
             (ECMA-376 §17.13.5.15), so the merged line is a Quote and not the \
             Heading 1 it started as; the hand test asks Word the same question"
        );
        let intact = starting_with(&document, splits.0);
        assert!(!intact.text.contains(splits.1), "{name}: {}", intact.text);
        assert_eq!(intact.style_id.as_deref(), Some("Heading1"), "{name}");
        assert!(intact.mark_change.is_none(), "{name}");
        assert_eq!(
            starting_with(&document, "CONTROL 1").style_id.as_deref(),
            Some("Heading1"),
            "{name}: the control must survive resolution untouched"
        );
        resolved.push((name, document));
    }
    put("01-merge", "source.docx", source.source_bytes());
    for (name, document) in &resolved {
        put("01-merge", name, document.source_bytes());
    }

    // Row 2 — w:delText becomes w:t when a deletion is rejected.
    let document = report();
    let (rejected, receipt) = document
        .apply(&transaction(vec![DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        }]))
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(rejected.search("the original figure", 5).len() == 1);
    put("02-reject", "source.docx", document.source_bytes());
    put(
        "02-reject",
        "glassdocx-rejected.docx",
        rejected.source_bytes(),
    );

    // Row 3 — a tracked run-range rewrite whose range spans a marker emits
    // one w:del per run with the marker between them and a single w:ins
    // after the last. Accepting first leaves the comment's range start
    // sitting between two plain runs, which is the shape that splits.
    let document = report();
    let (split, receipt) = document
        .apply(&DocxTransaction {
            base_revision: None,
            track_changes: true,
            author: Some("Analyst".to_string()),
            date: Some("2026-09-08T00:00:00Z".to_string()),
            edits: vec![
                DocxOperation::AcceptChanges {
                    scope: None,
                    by_author: None,
                },
                DocxOperation::SetParagraphText {
                    anchor: ranged(
                        &text_anchor(
                            "word/document.xml",
                            "This sentence carries a comment and a tracked change: the revised figure",
                        ),
                        0,
                        2,
                    ),
                    text: "This sentence was rewritten across the comment's range start."
                        .to_string(),
                },
            ],
        })
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let package = split.package().unwrap();
    let xml = package.xml("word/document.xml").unwrap();
    let rewritten = &xml[wml::paragraph_spans(xml).unwrap()
        [paragraph(&split, "This sentence carries a comment and a tracked change: the revised figureThis sentence was rewritten across the comment's range start.").ordinal]
        .start..];
    let rewritten = &rewritten[..rewritten.find("</w:p>").unwrap()];
    assert_eq!(rewritten.matches("<w:del ").count(), 2, "{rewritten}");
    assert_eq!(rewritten.matches("<w:ins ").count(), 1, "{rewritten}");
    assert!(
        rewritten.find("<w:commentRangeStart").unwrap() > rewritten.find("<w:del ").unwrap(),
        "the marker sits between the two deletions: {rewritten}"
    );
    put("03-split-deletion", "source.docx", document.source_bytes());
    put(
        "03-split-deletion",
        "glassdocx-tracked-edit.docx",
        split.source_bytes(),
    );

    // Row 4 — a comment range that wraps only the runs of a hyperlink.
    let document = report();
    let link = document.descriptor().links[0].anchor.clone();
    let (commented, receipt) = document
        .apply(&DocxTransaction {
            base_revision: None,
            track_changes: false,
            author: Some("Analyst".to_string()),
            date: Some("2026-09-08T00:00:00Z".to_string()),
            edits: vec![DocxOperation::AddComment {
                anchor: link,
                text: "Does this balloon attach to the link text?".to_string(),
            }],
        })
        .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    put("04-comment-in-link", "source.docx", document.source_bytes());
    put(
        "04-comment-in-link",
        "glassdocx-commented.docx",
        commented.source_bytes(),
    );

    // Row 5 is the reader facade end to end; it needs the app, so only the
    // document to open in Workbench is placed here.
    put("05-reader-facade", "review.docx", &fixture("review.docx"));

    let document = DocxDocument::create(&DocxCreateSpec {
        title: Some("GlassWork analyst table interoperability check".to_string()),
        paragraphs: vec![DocxNewParagraph {
            text: "Quarterly operating summary".to_string(),
            style: Some("Heading1".to_string()),
        }],
        ..Default::default()
    })
    .unwrap();
    let (document, receipt) = document
        .apply(&transaction(vec![DocxOperation::InsertTable {
            after: None,
            table: super::DocxTableSpec {
                rows: vec![
                    vec!["Metric".into(), "Actual".into(), "Budget".into()],
                    vec!["Revenue".into(), "1,250".into(), "1,200".into()],
                    vec!["Costs".into(), "800".into(), "850".into()],
                    vec!["Operating profit".into(), "450".into(), "350".into()],
                ],
                header_rows: 1,
                column_widths_twips: Some(vec![3600, 1800, 1800]),
            },
        }]))
        .unwrap();
    assert!(receipt.verification.passed);
    put(
        "06-native-table",
        "glassdocx-table.docx",
        document.source_bytes(),
    );
}

#[test]
fn native_word_table_roundtrip_preserves_authored_semantics() {
    let document = DocxDocument::open(
        include_bytes!("../../fixtures/docx/native-word/table-roundtrip.docx").to_vec(),
    )
    .unwrap();
    let tables = &document.descriptor().tables;
    assert_eq!(tables.len(), 1);
    let rows = tables[0]
        .rows
        .iter()
        .map(|row| {
            row.cells
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        vec![
            vec!["Metric", "Actual", "Budget"],
            vec!["Revenue", "1,250", "1,200"],
            vec!["Costs", "800", "850"],
            vec!["Operating profit", "450", "350"],
        ]
    );
    let package = document.package().unwrap();
    assert!(package
        .xml("word/document.xml")
        .unwrap()
        .contains("<w:tblHeader"));
}

#[test]
fn native_word_roundtrip_keeps_inserted_tables_distinct() {
    let document = DocxDocument::open(
        include_bytes!("../../fixtures/docx/native-word/two-tables-roundtrip.docx").to_vec(),
    )
    .unwrap();
    let tables = &document.descriptor().tables;
    assert_eq!(tables.len(), 2, "Word must not merge neighboring tables");
    let rows = tables
        .iter()
        .map(|table| {
            table
                .rows
                .iter()
                .map(|row| {
                    row.cells
                        .iter()
                        .map(|cell| cell.text.as_str())
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        vec![
            vec![
                vec!["Metric", "Actual", "Budget"],
                vec!["Revenue", "1,250", "1,200"],
                vec!["Costs", "800", "850"],
                vec!["Operating profit", "450", "350"],
            ],
            vec![vec!["Check", "Value"], vec!["Native save", "Passed"]],
        ]
    );
    let package = document.package().unwrap();
    assert_eq!(
        package
            .xml("word/document.xml")
            .unwrap()
            .matches("<w:tblHeader")
            .count(),
        2
    );
}

/// NATIVE AUTHORING ORACLE — Word for Mac's own save of the 2026-09-26
/// authoring round trip (`native-word/README.md`): a document built by twelve
/// GlassDocx CLI authoring transactions, opened in Word and saved by it.
/// Same-engine reopening cannot fake this file: Word rewrote the parts it
/// saved, splitting runs at spelling marks, renumbering the link and picture
/// relationships and the insertion's id, adding paragraph ids and parts of
/// its own. Refresh it only through a recorded native Word run.
#[test]
fn word_saved_authoring_output_reopens_with_every_authored_feature() {
    /// SHA-256 of the committed file (Word's save with `lastModifiedBy`
    /// anonymized), as `native-word/README.md` records it.
    const ORACLE_SHA256: &str = "6a93f6aeab24c468693720bded999221721af9523a98aa7deca228abd0be8653";
    const PICTURE_SHA256: &str = "43739c566e26fd7cb88f69d3864ea34740372f5ee99acac169e090beffbce5c6";

    /// What the authoring transactions wrote, as Word saved it. `list` is
    /// the two numbered paragraphs' text; `insertions` the tracked changes.
    fn assert_authored_features(document: &DocxDocument, list: [&str; 2], insertions: usize) {
        let descriptor = document.descriptor();
        let title = paragraph(document, "GlassWork Mac authoring validation");
        assert_eq!(title.style_id.as_deref(), Some("Heading1"));
        assert_eq!(title.alignment, Some(DocxAlignment::Center));

        let formatted = starting_with(document, "Formatting");
        assert!(formatted
            .runs
            .iter()
            .any(|run| run.text == "Formatting" && run.bold && run.underline));
        assert_eq!(
            formatted.text,
            "Formatting survives the Word round tri Verified.p."
        );
        let inserted: Vec<&str> = formatted
            .runs
            .iter()
            .filter(|run| changed_by(run, DocxChangeKind::Inserted, "GlassWork QA"))
            .map(|run| run.text.as_str())
            .collect();
        assert_eq!(
            inserted,
            [" ", "Verified."],
            "Word split it at a spelling mark"
        );

        let numbered: Vec<_> = descriptor
            .paragraphs
            .iter()
            .filter(|paragraph| paragraph.numbering_id.is_some())
            .map(|paragraph| {
                let label = paragraph.list_label.as_ref().unwrap();
                (
                    paragraph.text.as_str(),
                    label.format.as_str(),
                    label.text.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            numbered,
            [
                (list[0], "decimal", Some("1.")),
                (list[1], "decimal", Some("2."))
            ]
        );

        let notes_paragraph = paragraph(document, "Footnote and endnote checks.");
        let notes: Vec<_> = document
            .notes()
            .unwrap()
            .into_iter()
            .map(|note| (note.kind, note.text, note.reference_paragraph_ordinal))
            .collect();
        assert_eq!(
            notes,
            [
                (
                    DocxNoteKind::Footnote,
                    " This is the native footnote.".to_string(),
                    Some(notes_paragraph.ordinal)
                ),
                (
                    DocxNoteKind::Endnote,
                    " This is the native endnote.".to_string(),
                    Some(notes_paragraph.ordinal)
                ),
            ]
        );

        assert_eq!(descriptor.links.len(), 1);
        assert_eq!(descriptor.links[0].target, "https://glasswork.app");
        assert_eq!(descriptor.links[0].kind, DocxLinkKind::External);
        let linked = starting_with(document, "GlassWork reference link");
        assert_eq!(
            linked.runs[descriptor.links[0].run_index]
                .hyperlink
                .as_deref(),
            Some("https://glasswork.app")
        );

        let sections = document.sections().unwrap();
        assert_eq!(sections.len(), 1);
        assert_eq!(
            sections[0].page,
            DocxPageSetup {
                orientation: Some(DocxOrientation::Landscape),
                size: Some(DocxPageSize {
                    width_twips: 15840,
                    height_twips: 12240,
                }),
                margins: Some(DocxPageMargins {
                    top_twips: 720,
                    right_twips: 1080,
                    bottom_twips: 720,
                    left_twips: 1080,
                }),
            }
        );
        let (header, footer) = (&sections[0].headers[0], &sections[0].footers[0]);
        assert_eq!(header.variant, DocxHeaderFooterVariant::Default);
        assert_eq!(header.text, "GlassWork native validation");
        assert_eq!(footer.variant, DocxHeaderFooterVariant::Default);
        assert_eq!(footer.text, "Page  PAGE 1");
        let fields: Vec<_> = document
            .fields()
            .unwrap()
            .into_iter()
            .map(|field| {
                (
                    Some(field.part),
                    field.form,
                    field.kind,
                    field.cached_result,
                    field.layout_dependent,
                )
            })
            .collect();
        assert_eq!(
            fields,
            [(
                footer.part.clone(),
                DocxFieldForm::Complex,
                DocxFieldKind::Page,
                Some("1".to_string()),
                true
            )]
        );

        assert_eq!(descriptor.images.len(), 1);
        assert_eq!(descriptor.images[0].content_hash, PICTURE_SHA256);
        assert_eq!(descriptor.structure.tracked_change_count, insertions);
    }

    let bytes = fixture("native-word/authoring-roundtrip.docx");
    assert_eq!(
        format!("{:x}", Sha256::digest(&bytes)),
        ORACLE_SHA256,
        "the oracle is Word's save: refresh it only through a recorded native Word run, \
         and record the new hash in native-word/README.md"
    );
    let document = DocxDocument::open(bytes).unwrap();
    assert_authored_features(&document, ["First list item", "Second list item"], 1);

    // One untracked and one tracked edit on Word's save, each verified...
    let first = paragraph(&document, "First list item").anchor.clone();
    let (document, receipt) = document
        .apply(&DocxTransaction {
            base_revision: Some(document.revision().clone()),
            ..transaction(vec![DocxOperation::InsertText {
                anchor: first,
                offset: "First list item".chars().count(),
                text: " (edited)".into(),
                after_objects: None,
            }])
        })
        .unwrap();
    assert!(
        receipt.verification.passed,
        "{:?}",
        receipt.verification.checks_failed
    );
    let second = paragraph(&document, "Second list item").anchor.clone();
    let (document, receipt) = document
        .apply(&DocxTransaction {
            base_revision: Some(document.revision().clone()),
            track_changes: true,
            author: Some("GlassWork QA".to_string()),
            date: Some("2026-09-28T12:00:00Z".to_string()),
            ..transaction(vec![DocxOperation::InsertText {
                anchor: second,
                offset: "Second list item".chars().count(),
                text: " (tracked)".into(),
                after_objects: None,
            }])
        })
        .unwrap();
    assert!(
        receipt.verification.passed,
        "{:?}",
        receipt.verification.checks_failed
    );

    // ... then reopened from the saved bytes, every authored feature intact.
    let reopened = DocxDocument::open(document.source_bytes().to_vec()).unwrap();
    assert_authored_features(
        &reopened,
        ["First list item (edited)", "Second list item (tracked)"],
        2,
    );
    assert!(paragraph(&reopened, "First list item (edited)")
        .runs
        .iter()
        .all(|run| run.change.is_none()));
    assert!(paragraph(&reopened, "Second list item (tracked)")
        .runs
        .iter()
        .any(|run| run.text == " (tracked)"
            && changed_by(run, DocxChangeKind::Inserted, "GlassWork QA")));
}

/// PRESERVATION GATE — a save that changed bytes it should not have touched
/// must not report itself as a deliverable.
///
/// `verification.passed` used to answer only "did every step's post-state
/// check pass", leaving `preservation.untouched_parts_byte_identical` as a
/// separate field every host had to remember to AND together. None of the four
/// hosts did, so the D0 byte-identity promise was advisory: a save that
/// re-deflated untouched parts still shipped as a version. The gate now lives
/// inside the verdict, so a host that reads one boolean cannot miss it.
#[test]
fn a_preservation_break_fails_verification() {
    let document = super::DocxDocument::open(fixture("report.docx")).expect("open the fixture");

    let intact = super::DocxPreservationReport {
        parts_patched: vec!["word/document.xml".to_string()],
        parts_added: Vec::new(),
        parts_removed: Vec::new(),
        parts_copied: 7,
        untouched_parts_byte_identical: true,
        mismatched_parts: Vec::new(),
    };
    let verdict = super::operations::verdict_for_preservation(&document, &intact);
    assert!(verdict.passed, "an intact package is a deliverable");
    assert!(verdict.checks_failed.is_empty());

    let broken = super::DocxPreservationReport {
        untouched_parts_byte_identical: false,
        mismatched_parts: vec!["word/styles.xml".to_string()],
        ..intact
    };
    let verdict = super::operations::verdict_for_preservation(&document, &broken);
    assert!(
        !verdict.passed,
        "a package whose untouched parts changed bytes is NOT a deliverable"
    );
    assert!(
        verdict
            .checks_failed
            .iter()
            .any(|failure| failure.contains("word/styles.xml")),
        "the failure must name the part that changed: {:?}",
        verdict.checks_failed
    );
}

/// NO-OP GATE — a transaction that patched nothing must not report itself
/// as a deliverable, so no host writes a version for it. `passed` is the
/// one boolean hosts read; the reason it failed names the empty patch set.
#[test]
fn a_noop_transaction_fails_verification() {
    let document = super::DocxDocument::open(fixture("report.docx")).expect("open the fixture");
    let intact = super::DocxPreservationReport {
        parts_patched: Vec::new(),
        parts_added: Vec::new(),
        parts_removed: Vec::new(),
        parts_copied: 7,
        untouched_parts_byte_identical: true,
        mismatched_parts: Vec::new(),
    };
    let verdict = super::operations::verdict_for_noop(&document, &intact);
    assert!(
        !verdict.passed,
        "a transaction that changed nothing is NOT a deliverable"
    );
    assert!(
        verdict
            .checks_failed
            .iter()
            .any(|failure| failure.contains("changed nothing")),
        "the failure must say the transaction changed nothing: {:?}",
        verdict.checks_failed
    );
    // The preservation gate still passes in isolation: the two checks are
    // independent folds into the one verdict.
    let verdict = super::operations::verdict_for_preservation(&document, &intact);
    assert!(verdict.passed, "an intact package is a deliverable");
}

#[test]
fn a_licensed_native_vba_project_and_its_wiring_survive_an_edit() {
    let source =
        include_bytes!("../../fixtures/docx/upstream/apache-poi/SimpleMacro.docm").to_vec();
    let document = DocxDocument::open(source.clone()).unwrap();
    assert_eq!(document.descriptor().format, super::DocxFormat::Docm);
    assert!(document.descriptor().structure.has_macros);
    let before = document.package().unwrap();
    let macro_bytes = before.part("word/vbaProject.bin").unwrap();
    assert_eq!(
        &macro_bytes[..8],
        &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]
    );
    assert_eq!(macro_bytes.len(), 12_800);
    let (edited, receipt) = document
        .apply(&DocxTransaction {
            base_revision: Some(document.revision().clone()),
            track_changes: false,
            author: Some("Macro preservation test".into()),
            date: None,
            edits: vec![DocxOperation::SetParagraphText {
                anchor: document.descriptor().paragraphs[0].anchor.clone(),
                text: "Retained VBA project, edited body.".into(),
            }],
        })
        .unwrap();
    assert!(receipt.verification.passed);
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert_eq!(document.source_bytes(), source);
    let after = edited.package().unwrap();
    for name in [
        "word/vbaProject.bin",
        "word/_rels/vbaProject.bin.rels",
        "word/vbaData.xml",
        "word/_rels/document.xml.rels",
        "[Content_Types].xml",
    ] {
        assert_eq!(
            before.part(name),
            after.part(name),
            "macro part or wiring changed: {name}"
        );
    }
}

// Corpus gaps (2026-09-28): sections, notes and fields, drawings, lists and
// scripts. Each fixture is read as it stands and takes one untracked edit
// that must leave every other part byte-identical. Where the reader has no
// typed view yet (sections, notes, fields), the assertions read the XML
// through the core's own helpers, so they pin what the file carries.

/// One untracked rewrite of the paragraph starting with `prefix`: it must
/// verify, patch only the main document and leave every other part
/// byte-identical. Returns the edited document.
fn rewrite_body_paragraph(name: &str, prefix: &str, text: &str) -> DocxDocument {
    let document = DocxDocument::open(fixture(name)).unwrap();
    let anchor = starting_with(&document, prefix).anchor.clone();
    let (edited, receipt) = document
        .apply(&transaction(vec![DocxOperation::SetParagraphText {
            anchor,
            text: text.to_string(),
        }]))
        .unwrap();
    assert!(
        receipt.verification.passed,
        "{name}: {:?}",
        receipt.verification
    );
    assert!(
        receipt.preservation.untouched_parts_byte_identical,
        "{name}: {:?}",
        receipt.preservation.mismatched_parts
    );
    assert_eq!(
        receipt.preservation.parts_patched,
        ["word/document.xml"],
        "{name}"
    );
    assert!(edited.plain_text().contains(text), "{name}");
    edited
}

/// What a whole-paragraph rewrite of the paragraph starting with `prefix`
/// does: the refusal, or "applied: " and the verification.
fn rewrite_outcome(document: &DocxDocument, prefix: &str) -> String {
    let anchor = starting_with(document, prefix).anchor.clone();
    document
        .apply(&transaction(vec![DocxOperation::SetParagraphText {
            anchor,
            text: "Rewritten.".to_string(),
        }]))
        .map(|(_, receipt)| format!("applied: {:?}", receipt.verification))
        .unwrap_or_else(|error| error)
}

/// Every live `w:sectPr` of the main document, in order.
fn section_properties(document: &DocxDocument) -> Vec<String> {
    let package = document.package().unwrap();
    let xml = package.xml("word/document.xml").unwrap();
    wml::document_parts::section_spans(xml)
        .unwrap()
        .into_iter()
        .map(|span| xml[span.start..span.end].to_string())
        .collect()
}

/// The text of the header or footer part a section's reference names.
fn referenced_text(
    document: &DocxDocument,
    section: &str,
    kind: DocxHeaderFooterKind,
    variant: DocxHeaderFooterVariant,
) -> Option<String> {
    let id = wml::document_parts::reference(section, kind, variant).unwrap()?;
    let package = document.package().unwrap();
    let part = &relationships_for_part(&package, "word/document.xml").unwrap()[&id].target;
    Some(
        document
            .descriptor()
            .paragraphs
            .iter()
            .filter(|paragraph| &paragraph.anchor.part == part)
            .map(|paragraph| paragraph.text.as_str())
            .collect(),
    )
}

#[test]
fn the_sections_fixture_carries_three_page_setups_and_every_header_variant() {
    use wml::document_parts::page_geometry;
    use DocxHeaderFooterVariant as Variant;
    let document = DocxDocument::open(fixture("sections.docx")).unwrap();
    let structure = &document.descriptor().structure;
    assert_eq!(structure.section_count, 3);
    assert_eq!((structure.header_count, structure.footer_count), (3, 1));
    assert_eq!(structure.explicit_page_break_count, 2);

    let sections = section_properties(&document);
    let geometry: Vec<_> = sections
        .iter()
        .map(|section| {
            let page = page_geometry(section).unwrap();
            (page.width, page.height, page.landscape)
        })
        .collect();
    assert_eq!(
        geometry,
        [
            (12240, 15840, false),
            (16838, 11906, true),
            (12240, 20160, false)
        ],
        "Letter portrait, A4 landscape, Legal portrait"
    );
    // Section two starts on a new page (no w:type: Word's default), section
    // three after a continuous break; only section one has a title page.
    assert!(!sections[1].contains("<w:type"));
    assert!(sections[2].contains(r#"<w:type w:val="continuous"/>"#));
    assert_eq!(
        sections
            .iter()
            .map(|section| section.contains("<w:titlePg/>"))
            .collect::<Vec<_>>(),
        [true, false, false]
    );
    let package = document.package().unwrap();
    assert!(package
        .xml("word/settings.xml")
        .unwrap()
        .contains("<w:evenAndOddHeaders/>"));

    let header = |index: usize, variant| {
        referenced_text(
            &document,
            &sections[index],
            DocxHeaderFooterKind::Header,
            variant,
        )
    };
    let footer = |index: usize, variant| {
        referenced_text(
            &document,
            &sections[index],
            DocxHeaderFooterKind::Footer,
            variant,
        )
    };
    assert_eq!(
        header(0, Variant::Default).as_deref(),
        Some("Default header")
    );
    assert_eq!(
        header(0, Variant::First).as_deref(),
        Some("First-page header")
    );
    assert_eq!(
        header(0, Variant::Even).as_deref(),
        Some("Even-page header")
    );
    // Sections two and three inherit every header; only section three
    // declares a footer, so section one's pages have none (Word: blank).
    for index in [1, 2] {
        for variant in [Variant::Default, Variant::First, Variant::Even] {
            assert_eq!(header(index, variant), None, "section {}", index + 1);
        }
    }
    for index in [0, 1] {
        for variant in [Variant::Default, Variant::First, Variant::Even] {
            assert_eq!(footer(index, variant), None, "section {}", index + 1);
        }
    }
    assert_eq!(
        footer(2, Variant::Default).as_deref(),
        Some("Section three footer")
    );

    let edited = rewrite_body_paragraph(
        "sections.docx",
        "Section two:",
        "Section two, edited: still A4 landscape.",
    );
    assert_eq!(
        section_properties(&edited),
        sections,
        "a text edit moved a section"
    );
    assert_eq!(edited.descriptor().structure.section_count, 3);
}

/// Complex-field instructions read as run text (`w:instrText` counts, so a
/// caller sees " REF total \h " between the text and the cached result);
/// a simple field's instruction is an attribute and does not. Typed field
/// inspection must keep these offsets or change them on purpose.
#[test]
fn the_notes_and_fields_fixture_reads_notes_bookmarks_fields_and_controls() {
    let document = DocxDocument::open(fixture("notes-fields.docx")).unwrap();
    let descriptor = document.descriptor();
    let texts = |kind: DocxPartKind| -> Vec<&str> {
        descriptor
            .paragraphs
            .iter()
            .filter(|paragraph| paragraph.part_kind == kind && !paragraph.text.is_empty())
            .map(|paragraph| paragraph.text.as_str())
            .collect()
    };
    // Each notes part also holds Word's two separator notes, which read empty.
    assert_eq!(
        texts(DocxPartKind::Footnotes),
        [" The first footnote.", " The second footnote."]
    );
    assert_eq!(texts(DocxPartKind::Endnotes), [" The only endnote."]);
    for (prefix, reference) in [
        (
            "A claim with a footnote.",
            r#"<w:footnoteReference w:id="1"/>"#,
        ),
        ("A second claim", r#"<w:footnoteReference w:id="2"/>"#),
        (
            "A claim with an endnote.",
            r#"<w:endnoteReference w:id="1"/>"#,
        ),
    ] {
        let xml = paragraph_xml(&document, starting_with(&document, prefix));
        assert!(xml.contains(reference), "{prefix}: {xml}");
    }

    assert_eq!(descriptor.structure.bookmark_count, 3);
    assert_eq!(paragraph(&document, "1. Notes").bookmarks, ["_Toc100"]);
    assert_eq!(paragraph(&document, "2. Fields").bookmarks, ["_Toc101"]);
    assert_eq!(
        paragraph(&document, "The audited total is 4,250.").bookmarks,
        ["total"]
    );

    for text in [
        r"As stated above, the total is  REF total \h 4,250.",
        r#"Complex date field:  DATE \@ "MMMM d, yyyy" September 7, 2026"#,
        "Simple date field: 2026-09-07",
        "Complex title field:  DOCPROPERTY Title GlassDocx notes and fields",
        "Simple title field: GlassDocx notes and fields",
        r"Figure  SEQ Figure \* ARABIC 1: a numbered caption",
    ] {
        paragraph(&document, text);
    }
    assert_eq!(texts(DocxPartKind::Footer), ["Page  PAGE 1 of  NUMPAGES 1"]);
    let package = document.package().unwrap();
    let body = package.xml("word/document.xml").unwrap();
    assert!(body.contains(r#"w:instr=" DATE \@ &quot;yyyy-MM-dd&quot; ""#));
    assert!(body.contains(r#"w:instr=" DOCPROPERTY Title ""#));
    // TOC, two PAGEREFs, REF, DATE, DOCPROPERTY and SEQ.
    assert_eq!(body.matches("<w:instrText").count(), 7);

    // The table of contents sits in a content control; its entries link to
    // the headings' _Toc bookmarks.
    assert!(body.contains(r#"<w:docPartGallery w:val="Table of Contents"/>"#));
    assert_eq!(
        paragraph(&document, "Contents").style_id.as_deref(),
        Some("TOCHeading")
    );
    let entries: Vec<_> = descriptor
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.style_id.as_deref() == Some("TOC1"))
        .collect();
    assert_eq!(entries.len(), 2);
    assert!(entries[0]
        .text
        .starts_with(r#" TOC \o "1-3" \h \z \u 1. Notes"#));
    let targets: HashSet<&str> = descriptor
        .links
        .iter()
        .map(|link| {
            assert_eq!(link.kind, DocxLinkKind::Bookmark);
            link.target.as_str()
        })
        .collect();
    assert_eq!(targets, HashSet::from(["#_Toc100", "#_Toc101"]));

    // A plain-text content control bound to the second custom XML part.
    assert_eq!(paragraph(&document, "Client: Acme Holdings").runs.len(), 2);
    let store = r#"w:storeItemID="{5B2D3C4E-6F70-4A81-9B2C-3D4E5F607182}""#;
    assert!(body.contains(store));
    assert!(package
        .xml("customXml/itemProps2.xml")
        .unwrap()
        .contains(r#"ds:itemID="{5B2D3C4E-6F70-4A81-9B2C-3D4E5F607182}""#));
    assert!(package
        .xml("customXml/item2.xml")
        .unwrap()
        .contains("<name>Acme Holdings</name>"));

    // A rewrite that would destroy a complex field or a content control is
    // refused; a plain paragraph's rewrite leaves notes, custom XML and the
    // footer byte-identical.
    assert!(rewrite_outcome(&document, "As stated above").contains("a complex field character"));
    assert!(rewrite_outcome(&document, "Client:").contains("a content control"));
    rewrite_body_paragraph(
        "notes-fields.docx",
        "Closing paragraph",
        "Closing paragraph, edited.",
    );
}

#[test]
fn the_drawings_fixture_reads_pictures_a_twice_saved_text_box_and_equations() {
    let document = DocxDocument::open(fixture("drawings.docx")).unwrap();
    let descriptor = document.descriptor();
    assert_eq!(descriptor.structure.image_count, 3);
    let inspection = document.image_placements().unwrap();
    assert_eq!(
        inspection
            .placements
            .iter()
            .map(|placement| (
                placement.kind.clone(),
                placement.alt_text.as_deref(),
                placement.paragraph_image_only,
                placement.media.as_ref().map(|media| media.part.as_str()),
            ))
            .collect::<Vec<_>>(),
        [
            (
                DocxImagePlacementKind::Inline,
                None,
                true,
                Some("word/media/image1.png")
            ),
            (
                DocxImagePlacementKind::Floating,
                Some("Green square placed by offset"),
                false,
                Some("word/media/image2.png")
            ),
            (
                DocxImagePlacementKind::Floating,
                Some("Blue square aligned right"),
                false,
                Some("word/media/image3.png")
            ),
        ]
    );
    // The text box's DrawingML shape is not a picture, and it says so.
    assert!(inspection
        .warnings
        .iter()
        .any(|warning| warning.starts_with("AlternateContent image branches")));
    let package = document.package().unwrap();
    let body = package.xml("word/document.xml").unwrap();
    assert!(body.contains("<wp:posOffset>1828800</wp:posOffset>"));
    assert!(body.contains("<wp:align>right</wp:align>"));
    // Top of the margin, a pairing Word's layout UI offers; it offers no
    // vertical alignment relative to a paragraph.
    assert!(body.contains(r#"<wp:positionV relativeFrom="margin"><wp:align>top</wp:align>"#));
    assert_eq!(body.matches("<mc:AlternateContent>").count(), 1);

    // The text box reads once for search, with both copies kept in order.
    assert_eq!(document.search("Quarterly highlights", 10).len(), 1);
    assert_eq!(
        descriptor
            .paragraphs
            .iter()
            .filter(|paragraph| paragraph.alternate.is_some())
            .count(),
        8
    );

    // OMML math runs read as plain runs: the superscript and the fraction
    // flatten ("πr2" is pi r squared, "a+b2" is (a+b)/2).
    assert_eq!(
        run_texts(paragraph(&document, "Area: A=πr2 for a circle.")),
        ["Area: ", "A=π", "r", "2", " for a circle."]
    );
    paragraph(&document, "x=a+b2");
    assert!(body.contains("<m:oMathPara"));
    // No refusal names an equation yet: the rewrite keeps the equation
    // beside the new text ("Rewritten.A=πr2") and verification fails. It
    // must never be certified, whether a later core refuses it or not.
    for prefix in ["Area:", "x="] {
        let outcome = rewrite_outcome(&document, prefix);
        assert!(
            !outcome.starts_with("applied") || outcome.contains("passed: false"),
            "{prefix}: {outcome}"
        );
    }
    // Range, caret and split edits inside the equation refuse, naming the
    // math element as the file writes it ("A=π" is offsets 6..9). A caret
    // between two math runs (9) refuses too, but only through the landing
    // check, without naming the equation.
    let area = &paragraph(&document, "Area: A=πr2 for a circle.").anchor;
    for (edit, refusal) in [
        (
            DocxOperation::ReplaceTextRange {
                anchor: area.clone(),
                start: 6,
                end: 9,
                expected_text: "A=π".into(),
                text: "B".into(),
            },
            "the range is inside m:oMath,",
        ),
        (
            DocxOperation::InsertText {
                anchor: area.clone(),
                offset: 7,
                text: "x".into(),
                after_objects: None,
            },
            "the caret is inside m:oMath,",
        ),
        (
            DocxOperation::InsertText {
                anchor: area.clone(),
                offset: 9,
                text: "x".into(),
                after_objects: None,
            },
            "the inserted text did not land at the caret; nothing was applied",
        ),
        (
            DocxOperation::SplitParagraph {
                anchor: area.clone(),
                offset: 7,
            },
            "the caret is inside m:oMath;",
        ),
    ] {
        let error = document
            .apply(&guarded(&document, vec![edit], false))
            .expect_err("an edit inside an equation must refuse");
        assert!(error.contains(refusal), "{error}");
    }
    // Text typed right after the equation takes the last math run's face
    // (Cambria Math), as compatibility.md says.
    let (typed, _) = document
        .apply(&guarded(
            &document,
            vec![DocxOperation::InsertText {
                anchor: area.clone(),
                offset: 11,
                text: "Typed".into(),
                after_objects: None,
            }],
            false,
        ))
        .unwrap();
    let typed_xml = paragraph_xml(&typed, starting_with(&typed, "Area: A=πr2Typed"));
    assert!(
        typed_xml.contains(r#"</m:oMath><w:r><w:rPr><w:rFonts w:ascii="Cambria Math""#),
        "{typed_xml}"
    );
    assert!(rewrite_outcome(&document, "Offset picture").contains("an image"));
    rewrite_body_paragraph(
        "drawings.docx",
        "Closing paragraph",
        "Closing paragraph, edited.",
    );
}

#[test]
fn the_scripts_and_lists_fixture_reads_levels_formats_and_scripts() {
    let document = DocxDocument::open(fixture("scripts-lists.docx")).unwrap();
    let label = |text: &str| paragraph(&document, text).list_label.clone().unwrap();
    assert_eq!(
        [
            "Plan the audit",
            "Collect statements",
            "Bank statements",
            "Broker statements",
            "Reconcile balances",
            "Report findings",
        ]
        .map(|text| {
            let label = label(text);
            (label.level, label.text.unwrap())
        }),
        [
            (0, "1.".to_string()),
            (1, "a)".to_string()),
            (2, "i.".to_string()),
            (2, "ii.".to_string()),
            (1, "b)".to_string()),
            (0, "2.".to_string()),
        ]
    );
    // English ordinals, spelled numbers and Chicago symbols, as LibreOffice
    // 26.8 draws them; the document default language is en-US.
    for (text, format, expected) in [
        ("Ordinal first", "ordinal", "1st"),
        ("Ordinal second", "ordinal", "2nd"),
        ("Cardinal one", "cardinalText", "One"),
        ("Cardinal two", "cardinalText", "Two"),
        ("Chicago first", "chicago", "*"),
        ("Chicago second", "chicago", "†"),
    ] {
        let label = label(text);
        assert_eq!(
            (label.text.as_deref(), label.format.as_str(), label.warning),
            (Some(expected), format, None)
        );
    }

    // Right-to-left and East Asian text reads in logical order.
    for (text, marks) in [
        (
            "דוח רבעוני לשנת 2026",
            ["<w:bidi/>", "<w:rtl/>", r#"w:bidi="he-IL""#],
        ),
        (
            "التقرير الفصلي لعام 2026",
            ["<w:bidi/>", "<w:rtl/>", r#"w:bidi="ar-SA""#],
        ),
        (
            "四半期報告書",
            [
                r#"w:eastAsia="ＭＳ 明朝""#,
                r#"w:hint="eastAsia""#,
                r#"w:eastAsia="ja-JP""#,
            ],
        ),
        (
            "季度报告",
            [
                r#"w:eastAsia="SimSun""#,
                r#"w:hint="eastAsia""#,
                r#"w:eastAsia="zh-CN""#,
            ],
        ),
    ] {
        let xml = paragraph_xml(&document, paragraph(&document, text));
        for mark in marks {
            assert!(xml.contains(mark), "{text}: {mark} missing from {xml}");
        }
    }
    assert_eq!(document.search("רבעוני", 5).len(), 1);

    // A rewrite of the Hebrew paragraph keeps its direction and language.
    let edited = rewrite_body_paragraph("scripts-lists.docx", "דוח", "דוח שנתי לשנת 2026");
    let xml = paragraph_xml(&edited, paragraph(&edited, "דוח שנתי לשנת 2026"));
    for mark in ["<w:bidi/>", "<w:rtl/>", r#"w:bidi="he-IL""#] {
        assert!(xml.contains(mark), "{mark} lost in {xml}");
    }
}

/// Word's shape for a paragraph reordered with Track Changes on: the mark
/// and every run are inside the move. Each end reads as one moved run under
/// a moved mark, by its own author, and the viewer relies on exactly that.
#[test]
fn the_moves_fixture_reads_each_whole_paragraph_move_at_both_ends() {
    let document = DocxDocument::open(fixture("moves.docx")).unwrap();
    let ends: Vec<_> = document
        .descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.mark_change.is_some())
        .map(|paragraph| {
            let mark = paragraph.mark_change.as_ref().unwrap();
            let runs: Vec<_> = paragraph
                .runs
                .iter()
                .map(|run| (run.text.as_str(), run.change.as_ref() == Some(mark)))
                .collect();
            (
                paragraph.ordinal,
                mark.kind.clone(),
                mark.author.as_deref(),
                runs,
            )
        })
        .collect();
    use DocxChangeKind::{MovedFrom, MovedTo};
    assert_eq!(
        ends,
        [
            (
                0,
                MovedFrom,
                Some("Editor"),
                vec![("Opening line, moved down.", true)]
            ),
            (
                2,
                MovedFrom,
                Some("Reviewer"),
                vec![("A paragraph moved down.", true)]
            ),
            (
                5,
                MovedTo,
                Some("Reviewer"),
                vec![("A paragraph moved down.", true)]
            ),
            (
                6,
                MovedTo,
                Some("Editor"),
                vec![("Opening line, moved down.", true)]
            ),
        ]
    );
    // The blank paragraph between Reviewer's two ends is a paragraph.
    assert_eq!(document.descriptor().paragraphs[4].text, "");
    assert_eq!(document.descriptor().structure.tracked_change_count, 8);
    rewrite_body_paragraph(
        "moves.docx",
        "Closing plain",
        "Closing plain paragraph, edited.",
    );
}

/// The header or footer of `variant` a typed section reports.
fn variant_of(
    refs: &[DocxHeaderFooterRef],
    variant: DocxHeaderFooterVariant,
) -> &DocxHeaderFooterRef {
    refs.iter()
        .find(|reference| reference.variant == variant)
        .unwrap_or_else(|| panic!("no {variant:?} variant"))
}

/// (shown, part, inherited_from, text) of one reported variant.
fn drawn(reference: &DocxHeaderFooterRef) -> (bool, Option<&str>, Option<usize>, &str) {
    (
        reference.shown,
        reference.part.as_deref(),
        reference.inherited_from,
        reference.text.as_str(),
    )
}

#[test]
fn typed_sections_report_the_sections_fixture_pages_title_page_and_header_inheritance() {
    use DocxHeaderFooterVariant::{Default, Even, First};
    let document = DocxDocument::open(fixture("sections.docx")).unwrap();
    let sections = document.sections().unwrap();
    assert_eq!(sections.len(), 3);
    assert_eq!(
        sections
            .iter()
            .map(|section| (section.ordinal, section.start, section.title_page))
            .collect::<Vec<_>>(),
        [
            (0, DocxSectionStart::NextPage, true),
            (1, DocxSectionStart::NextPage, false),
            (2, DocxSectionStart::Continuous, false)
        ]
    );
    let margins = DocxPageMargins {
        top_twips: 1440,
        right_twips: 1800,
        bottom_twips: 1440,
        left_twips: 1800,
    };
    let page = |width_twips, height_twips, orientation| DocxPageSetup {
        orientation: Some(orientation),
        size: Some(DocxPageSize {
            width_twips,
            height_twips,
        }),
        margins: Some(margins),
    };
    assert_eq!(
        sections
            .iter()
            .map(|section| section.page.clone())
            .collect::<Vec<_>>(),
        [
            page(12240, 15840, DocxOrientation::Portrait),
            page(16838, 11906, DocxOrientation::Landscape),
            page(12240, 20160, DocxOrientation::Portrait)
        ],
        "Letter portrait, A4 landscape, Legal portrait"
    );
    // Each section holds its own paragraphs, and together they hold the body.
    let texts = |section: &DocxSection| -> Vec<&str> {
        let range =
            section.first_paragraph_ordinal.unwrap()..=section.last_paragraph_ordinal.unwrap();
        document.descriptor().paragraphs[range]
            .iter()
            .map(|paragraph| paragraph.text.as_str())
            // Page-break paragraphs read "\n".
            .filter(|text| !text.trim().is_empty())
            .collect()
    };
    assert!(texts(&sections[0])[1].starts_with("Section one, page one"));
    assert!(texts(&sections[0])[3].starts_with("Section one, page three"));
    assert!(texts(&sections[1])[0].starts_with("Section two"));
    assert!(texts(&sections[2])[0].starts_with("Section three"));
    assert_eq!(
        texts(&sections[2])[1],
        "Closing paragraph of the sections corpus."
    );

    // Section one declares all three headers; two and three inherit them,
    // and only a section with a title page shows its first-page one.
    let first = &sections[0].headers;
    assert_eq!(
        drawn(variant_of(first, Default)),
        (true, Some("word/header1.xml"), None, "Default header")
    );
    assert_eq!(
        drawn(variant_of(first, First)),
        (true, Some("word/header2.xml"), None, "First-page header")
    );
    assert_eq!(
        drawn(variant_of(first, Even)),
        (true, Some("word/header3.xml"), None, "Even-page header")
    );
    assert!(first.iter().all(|header| header.replaceable));
    for section in &sections[1..] {
        assert_eq!(
            section
                .headers
                .iter()
                .map(|header| (
                    header.variant,
                    header.shown,
                    header.part.as_deref(),
                    header.inherited_from
                ))
                .collect::<Vec<_>>(),
            [
                (Default, true, Some("word/header1.xml"), Some(0)),
                (First, false, Some("word/header2.xml"), Some(0)),
                (Even, true, Some("word/header3.xml"), Some(0))
            ],
            "section {}",
            section.ordinal
        );
    }
    // No footer before section three: every variant section one shows is
    // blank (ECMA-376 17.10: nothing to inherit in the first section).
    for section in &sections[..2] {
        for footer in &section.footers {
            assert_eq!(footer.part, None, "section {}", section.ordinal);
            assert_eq!(footer.inherited_from, None);
            assert!(!footer.replaceable);
        }
    }
    assert!(sections[0].footers.iter().all(|footer| footer.shown));
    assert_eq!(
        drawn(variant_of(&sections[2].footers, Default)),
        (true, Some("word/footer1.xml"), None, "Section three footer")
    );
    assert_eq!(
        drawn(variant_of(&sections[2].footers, Even)),
        (true, None, None, ""),
        "even pages of section three draw a blank footer"
    );

    // A default footer set on section one reaches section two by
    // inheritance; section three keeps its own. Typed sections read the
    // edited revision, not the one they were first asked about.
    let (edited, receipt) = document
        .apply(&transaction(vec![DocxOperation::SetHeaderFooter {
            kind: DocxHeaderFooterKind::Footer,
            text: "Set footer".into(),
            page_number: false,
            alignment: None,
            variant: std::default::Default::default(),
            section: None,
            lines: Vec::new(),
            page_count: false,
        }]))
        .unwrap();
    assert!(receipt.verification.passed);
    let footers: Vec<_> = edited
        .sections()
        .unwrap()
        .iter()
        .map(|section| {
            let footer = variant_of(&section.footers, Default);
            (
                footer.part.clone(),
                footer.inherited_from,
                footer.text.clone(),
            )
        })
        .collect();
    assert_eq!(
        footers,
        [
            (Some("word/footer2.xml".into()), None, "Set footer".into()),
            (
                Some("word/footer2.xml".into()),
                Some(0),
                "Set footer".into()
            ),
            (
                Some("word/footer1.xml".into()),
                None,
                "Section three footer".into()
            )
        ]
    );
}

#[test]
fn typed_notes_bookmarks_and_fields_report_the_notes_fields_fixture() {
    let document = DocxDocument::open(fixture("notes-fields.docx")).unwrap();
    let text_of = |ordinal: usize| document.descriptor().paragraphs[ordinal].text.as_str();

    let notes = document.notes().unwrap();
    assert_eq!(
        notes
            .iter()
            .map(|note| (
                note.kind,
                note.id.as_str(),
                note.text.as_str(),
                note.reference_paragraph_ordinal.map(text_of)
            ))
            .collect::<Vec<_>>(),
        [
            (
                DocxNoteKind::Footnote,
                "1",
                " The first footnote.",
                Some("A claim with a footnote.")
            ),
            (
                DocxNoteKind::Footnote,
                "2",
                " The second footnote.",
                Some("A second claim with a footnote.")
            ),
            (
                DocxNoteKind::Endnote,
                "1",
                " The only endnote.",
                Some("A claim with an endnote.")
            )
        ],
        "the separator notes are not notes"
    );
    // A note's anchor is the one a text edit takes.
    let note = &notes[1];
    assert_eq!(note.anchor.as_ref().unwrap().part, "word/footnotes.xml");
    let resolved = document
        .resolve_anchor(note.anchor.as_ref().unwrap())
        .unwrap();
    assert_eq!(note.paragraph_ordinals, [resolved.paragraph.ordinal]);

    let bookmarks: Vec<_> = document
        .bookmarks()
        .unwrap()
        .into_iter()
        .map(|bookmark| {
            assert_eq!(bookmark.part, "word/document.xml");
            (
                bookmark.name,
                bookmark.id,
                text_of(bookmark.paragraph_ordinal.unwrap()),
            )
        })
        .collect();
    assert_eq!(
        bookmarks,
        [
            ("_Toc100".into(), "100".into(), "1. Notes"),
            ("_Toc101".into(), "101".into(), "2. Fields"),
            ("total".into(), "102".into(), "The audited total is 4,250.")
        ]
    );

    use DocxFieldForm::{Complex, Simple};
    use DocxFieldKind::*;
    let fields = document.fields().unwrap();
    assert_eq!(
        fields
            .iter()
            .map(|field| (
                field.part.as_str(),
                field.form,
                field.kind,
                field.instruction.as_str(),
                field.cached_result.as_deref(),
                field.layout_dependent
            ))
            .collect::<Vec<_>>(),
        [
            (
                "word/document.xml",
                Complex,
                Toc,
                r#"TOC \o "1-3" \h \z \u"#,
                Some("1. Notes\t1\n2. Fields\t1"),
                true
            ),
            (
                "word/document.xml",
                Complex,
                PageRef,
                r"PAGEREF _Toc100 \h",
                Some("1"),
                true
            ),
            (
                "word/document.xml",
                Complex,
                PageRef,
                r"PAGEREF _Toc101 \h",
                Some("1"),
                true
            ),
            (
                "word/document.xml",
                Complex,
                Ref,
                r"REF total \h",
                Some("4,250"),
                false
            ),
            (
                "word/document.xml",
                Complex,
                Date,
                r#"DATE \@ "MMMM d, yyyy""#,
                Some("September 7, 2026"),
                false
            ),
            (
                "word/document.xml",
                Simple,
                Date,
                r#"DATE \@ "yyyy-MM-dd""#,
                Some("2026-09-07"),
                false
            ),
            (
                "word/document.xml",
                Complex,
                DocProperty,
                "DOCPROPERTY Title",
                Some("GlassDocx notes and fields"),
                false
            ),
            (
                "word/document.xml",
                Simple,
                DocProperty,
                "DOCPROPERTY Title",
                Some("GlassDocx notes and fields"),
                false
            ),
            (
                "word/document.xml",
                Complex,
                Seq,
                r"SEQ Figure \* ARABIC",
                Some("1"),
                false
            ),
            ("word/footer1.xml", Complex, Page, "PAGE", Some("1"), true),
            (
                "word/footer1.xml",
                Complex,
                NumPages,
                "NUMPAGES",
                Some("1"),
                true
            )
        ]
    );
    // Each field names the paragraph it begins in; the reader's run text
    // (instruction included) is unchanged beside it.
    let begins: Vec<&str> = fields
        .iter()
        .map(|field| text_of(field.paragraph_ordinal))
        .collect();
    assert!(begins[0].starts_with(r#" TOC \o "1-3" \h \z \u 1. Notes"#));
    assert_eq!(
        begins[1], begins[0],
        "the first PAGEREF sits in the first entry"
    );
    assert!(begins[2].starts_with("2. Fields"));
    assert_eq!(
        begins[3],
        r"As stated above, the total is  REF total \h 4,250."
    );
    assert_eq!(begins[5], "Simple date field: 2026-09-07");
    assert_eq!(begins[9], "Page  PAGE 1 of  NUMPAGES 1");
}

/// Every corpus file: the sections cover the body's paragraphs once, in
/// order, one per `w:sectPr`, and the other typed reads succeed.
#[test]
fn typed_sections_cover_the_body_once_across_the_corpus() {
    for name in FIXTURES {
        let document = DocxDocument::open(fixture(name)).unwrap();
        let descriptor = document.descriptor();
        let sections = document.sections().unwrap();
        assert_eq!(sections.len(), descriptor.structure.section_count, "{name}");
        let body: Vec<usize> = descriptor
            .paragraphs
            .iter()
            .filter(|paragraph| paragraph.part_kind == DocxPartKind::MainDocument)
            .map(|paragraph| paragraph.ordinal)
            .collect();
        let covered: Vec<usize> = sections
            .iter()
            .flat_map(|section| {
                section.first_paragraph_ordinal.unwrap()..=section.last_paragraph_ordinal.unwrap()
            })
            .collect();
        assert_eq!(covered, body, "{name}");
        for section in &sections {
            assert_eq!(section.headers.len(), 3, "{name}");
            assert_eq!(section.footers.len(), 3, "{name}");
        }
        for field in document.fields().unwrap() {
            assert_eq!(
                descriptor.paragraphs[field.paragraph_ordinal].anchor.part, field.part,
                "{name}"
            );
        }
        document.notes().unwrap();
        document.bookmarks().unwrap();
    }
}

/// A reader host asks for image placements with every open, and a live
/// editing session reopens after every autosave: they must stay a fraction
/// of the open they ride on. Machine-relative (best of five, interleaved);
/// measured at 0.19-0.21x on 2026-09-29, so 0.5x fails only a real change.
#[test]
fn image_placements_cost_a_fraction_of_the_open_they_ride_on() {
    let bytes = fixture("long.docx");
    let document = DocxDocument::open(bytes.clone()).unwrap();
    let (mut open, mut placements) = (std::time::Duration::MAX, std::time::Duration::MAX);
    for _ in 0..5 {
        let started = std::time::Instant::now();
        DocxDocument::open(bytes.clone()).unwrap();
        open = open.min(started.elapsed());
        let started = std::time::Instant::now();
        document.image_placements().unwrap();
        placements = placements.min(started.elapsed());
    }
    let ratio = placements.as_secs_f64() / open.as_secs_f64();
    eprintln!("long.docx: open {open:?}, image_placements {placements:?}, ratio {ratio:.3}");
    assert!(
        ratio < 0.5,
        "image_placements took {ratio:.2}x an open of long.docx"
    );
}
