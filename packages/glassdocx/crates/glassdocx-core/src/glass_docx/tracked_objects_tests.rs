//! Tracked `insert_image`, `replace_image`, `insert_table` and
//! `insert_note` against Word for Mac's saves of the same edits
//! (`fixtures/docx/native-word/picture-tracked-insert.docx`,
//! `picture-tracked-change.docx`, `table-tracked-insert.docx`,
//! `footnote-tracked-insert.docx`, `endnote-tracked-insert.docx`), accept
//! and reject of both writers' output, and why a tracked link is refused
//! (`hyperlink-tracked-insert.docx`).

use std::io::Cursor;

use quick_xml::events::Event;
use quick_xml::Reader;
use sha2::{Digest, Sha256};

use crate::glass_docx::package::{save_patched, PartPatches};
use crate::glass_docx::{
    DocxAnchor, DocxBodyImage, DocxCreateSpec, DocxDocument, DocxEditReceipt, DocxImageFormat,
    DocxImageSpec, DocxNewParagraph, DocxNoteKind, DocxOperation, DocxReviewVerb, DocxTableSpec,
    DocxTransaction,
};

const MAIN: &str = "word/document.xml";

fn fixture(name: &str) -> DocxDocument {
    let path = format!("{}/fixtures/docx/{name}", env!("CARGO_MANIFEST_DIR"));
    DocxDocument::open(std::fs::read(path).unwrap()).unwrap()
}

fn png(colour: [u8; 3], alt_text: &str) -> DocxImageSpec {
    let pixels = image::RgbImage::from_pixel(4, 2, image::Rgb(colour));
    let mut bytes = Cursor::new(Vec::new());
    pixels
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    DocxImageSpec {
        bytes: bytes.into_inner(),
        format: DocxImageFormat::Png,
        width_twips: 2880,
        height_twips: 1440,
        alt_text: alt_text.into(),
    }
}

fn hash(image: &DocxImageSpec) -> String {
    format!("{:x}", Sha256::digest(&image.bytes))
}

/// The document Word was scripted against, as the CLI made it: "Alpha
/// paragraph text.", a picture alone in its paragraph, "Bravo paragraph
/// text." (its picture's pixels differ; nothing compared reads them).
fn source() -> DocxDocument {
    DocxDocument::create(&DocxCreateSpec {
        paragraphs: ["Alpha paragraph text.", "Bravo paragraph text."]
            .map(|text| DocxNewParagraph {
                text: text.into(),
                style: None,
            })
            .to_vec(),
        body_images: vec![DocxBodyImage {
            after_paragraph: 0,
            image: png([30, 90, 160], "Blue box"),
        }],
        ..Default::default()
    })
    .unwrap()
}

fn apply(
    document: &DocxDocument,
    tracked: bool,
    edits: Vec<DocxOperation>,
) -> Result<(DocxDocument, DocxEditReceipt), String> {
    document.apply(&DocxTransaction {
        base_revision: Some(document.revision().clone()),
        track_changes: tracked,
        author: Some("Analyst".into()),
        date: Some("2026-09-30T12:00:00Z".into()),
        edits,
    })
}

fn passed(
    document: &DocxDocument,
    tracked: bool,
    edits: Vec<DocxOperation>,
) -> (DocxDocument, DocxEditReceipt) {
    let (output, receipt) = apply(document, tracked, edits).unwrap();
    assert!(
        receipt.verification.passed,
        "{:#?}",
        receipt.verification.checks_failed
    );
    assert!(receipt.preservation.untouched_parts_byte_identical);
    (output, receipt)
}

/// Accept or reject every change, with the receipt's warnings.
fn reviewed(document: &DocxDocument, accept: bool) -> (DocxDocument, Vec<String>) {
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
    let (resolved, receipt) = passed(document, false, vec![edit]);
    assert_eq!(resolved.descriptor().structure.tracked_change_count, 0);
    assert!(resolved.descriptor().tracked_changes.is_empty());
    (resolved, receipt.steps[0].warnings.clone())
}

/// Accept or reject every change, which must warn of nothing.
fn review(document: &DocxDocument, accept: bool) -> DocxDocument {
    let (resolved, warnings) = reviewed(document, accept);
    assert!(warnings.is_empty(), "{warnings:#?}");
    resolved
}

/// A rejected table's only warning: every row went, so the table did.
fn assert_only_table_dropped(warnings: &[String]) {
    assert_eq!(warnings.len(), 1, "{warnings:#?}");
    assert!(warnings[0].contains("a table lost every row and was dropped"));
}

fn anchor(document: &DocxDocument, ordinal: usize) -> DocxAnchor {
    document.descriptor().paragraphs[ordinal].anchor.clone()
}

fn texts(document: &DocxDocument) -> Vec<String> {
    document
        .descriptor()
        .paragraphs
        .iter()
        .map(|paragraph| paragraph.text.clone())
        .collect()
}

/// The content hash each picture shows, in document order.
fn pictures(document: &DocxDocument) -> Vec<String> {
    document
        .image_placements()
        .unwrap()
        .placements
        .into_iter()
        .map(|placement| placement.media.unwrap().content_hash)
        .collect()
}

fn document_xml(document: &DocxDocument) -> String {
    document.package().unwrap().xml(MAIN).unwrap().to_string()
}

/// A body or notes part reduced to the elements that say what a tracked
/// change is and where it sits: paragraphs, tables, rows, cells, runs,
/// their text, drawings and note marks, notes, and every `w:ins`/`w:del`
/// wherever it stands (a paragraph mark's in `w:pPr/w:rPr`, a row's in
/// `w:trPr`, which drop out and leave the mark as the first child of its
/// paragraph or row). Properties, ids, authors, dates, rsids and what a
/// drawing holds do not count.
fn skeleton(xml: &str) -> String {
    const KEPT: [&str; 17] = [
        "body",
        "p",
        "tbl",
        "tr",
        "tc",
        "r",
        "t",
        "delText",
        "drawing",
        "ins",
        "del",
        "footnote",
        "endnote",
        "footnoteReference",
        "endnoteReference",
        "footnoteRef",
        "endnoteRef",
    ];
    let mut reader = Reader::from_str(xml);
    let mut out = String::new();
    let mut open: Vec<bool> = Vec::new();
    let mut in_drawing = 0;
    loop {
        match reader.read_event().unwrap() {
            Event::Start(element) => {
                let name = String::from_utf8_lossy(element.local_name().as_ref()).into_owned();
                let kept = in_drawing == 0 && KEPT.contains(&name.as_str());
                if kept {
                    out.push_str(&format!("{name}["));
                }
                if name == "drawing" || in_drawing > 0 {
                    in_drawing += 1;
                }
                open.push(kept);
            }
            Event::Empty(element) => {
                let name = String::from_utf8_lossy(element.local_name().as_ref()).into_owned();
                if in_drawing == 0 && KEPT.contains(&name.as_str()) {
                    out.push_str(&format!("{name}[]"));
                }
            }
            event @ (Event::Text(_) | Event::GeneralRef(_))
                if in_drawing == 0 && open.last() == Some(&true) =>
            {
                out.push_str(&crate::glass_docx::event_text(&event).unwrap());
            }
            Event::End(_) => {
                if in_drawing > 0 {
                    in_drawing -= 1;
                }
                if open.pop().unwrap() {
                    out.push(']');
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    out
}

#[test]
fn a_tracked_picture_is_the_paragraph_word_inserts_and_resolves_either_way() {
    let source = source();
    let green = png([40, 160, 60], "Green square");
    let (document, receipt) = passed(
        &source,
        true,
        vec![DocxOperation::InsertImage {
            after: Some(anchor(&source, 1)),
            before: None,
            image: green.clone(),
        }],
    );
    assert!(receipt.steps[0].tracked);
    assert!(
        receipt.steps[0]
            .detail
            .contains("paragraph and picture inserted by Analyst"),
        "{}",
        receipt.steps[0].detail
    );
    let word = fixture("native-word/picture-tracked-insert.docx");
    assert_eq!(
        skeleton(&document_xml(&document)),
        skeleton(&document_xml(&word))
    );
    // Word counts one revision in its dictionary; the reader counts the
    // mark and the run, for both writers alike.
    assert_eq!(
        document.descriptor().structure.tracked_change_count,
        word.descriptor().structure.tracked_change_count
    );
    let changes = &document.descriptor().tracked_changes;
    assert_eq!(
        changes
            .iter()
            .map(|change| (change.description.as_str(), change.author.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("paragraph mark insertion", Some("Analyst")),
            ("run insertion", Some("Analyst"))
        ]
    );

    // Both writers' insertions resolve the same way.
    for tracked in [&document, &word] {
        let accepted = review(tracked, true);
        assert_eq!(pictures(&accepted).len(), 2);
        assert_eq!(texts(&accepted).len(), 4);
        let rejected = review(tracked, false);
        assert_eq!(pictures(&rejected), pictures(tracked)[..1]);
        assert_eq!(texts(&rejected), texts(&source));
    }
    // A rejected picture's image stays in the package, reported by images.
    let rejected = review(&document, false);
    assert!(rejected
        .descriptor()
        .images
        .iter()
        .any(|image| image.content_hash == hash(&green)));
}

#[test]
fn a_tracked_picture_change_is_the_deletion_and_insertion_word_writes() {
    let source = source();
    let orange = png([220, 120, 20], "Orange square");
    let word = fixture("native-word/picture-tracked-change.docx");
    let old = pictures(&source);
    // By the paragraph (its only picture) and by placement index alike.
    for placement_index in [None, Some(0)] {
        let (document, receipt) = passed(
            &source,
            true,
            vec![DocxOperation::ReplaceImage {
                anchor: anchor(&source, 1),
                image: orange.clone(),
                placement_index,
            }],
        );
        assert!(receipt.steps[0].tracked);
        assert!(
            receipt.steps[0]
                .detail
                .contains("old picture deleted and new one inserted by Analyst"),
            "{}",
            receipt.steps[0].detail
        );
        assert_eq!(
            skeleton(&document_xml(&document)),
            skeleton(&document_xml(&word)),
            "{placement_index:?}"
        );
        assert_eq!(
            document.descriptor().structure.tracked_change_count,
            word.descriptor().structure.tracked_change_count
        );
        assert_eq!(
            document
                .descriptor()
                .tracked_changes
                .iter()
                .map(|change| (change.description.as_str(), change.author.as_deref()))
                .collect::<Vec<_>>(),
            [
                ("run deletion", Some("Analyst")),
                ("run insertion", Some("Analyst"))
            ]
        );
        // Placements list the new picture only: the deleted one is history.
        assert_eq!(pictures(&document), [hash(&orange)]);
        assert_eq!(pictures(&review(&document, true)), [hash(&orange)]);
        assert_eq!(pictures(&review(&document, false)), old);
        // Two pictures in one part never share a drawing id.
        let xml = document_xml(&document);
        let ids: Vec<_> = xml.match_indices("<wp:docPr id=\"").collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(&xml[ids[0].0..ids[0].0 + 20], &xml[ids[1].0..ids[1].0 + 20]);
    }
    // Word's own change resolves the same way through the core: its new
    // picture stays on accept, and its old one comes back on reject.
    let word_new = pictures(&word);
    assert_eq!(word_new.len(), 1);
    assert_eq!(pictures(&review(&word, true)), word_new);
    let restored = review(&word, false);
    assert_eq!(pictures(&restored).len(), 1);
    assert_ne!(pictures(&restored), word_new);
    assert_eq!(texts(&restored), texts(&source));
}

#[test]
fn a_tracked_swap_of_a_word_picture_takes_a_fresh_identity() {
    // Word's save gives its pictures wp14:anchorId/editId; the inserted
    // copy must not repeat the deleted picture's, nor its wp:docPr id.
    let word = review(&fixture("native-word/picture-tracked-insert.docx"), true);
    let blue = &word.image_placements().unwrap().placements[0];
    let before = document_xml(&word);
    let anchor_id = before
        .split("wp14:anchorId=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_string();
    let (swapped, _) = passed(
        &word,
        true,
        vec![DocxOperation::ReplaceImage {
            anchor: blue.anchor.clone(),
            image: png([220, 120, 20], "Orange square"),
            placement_index: Some(blue.placement_index),
        }],
    );
    let xml = document_xml(&swapped);
    assert_eq!(xml.matches(&format!("\"{anchor_id}\"")).count(), 1);
    let mut ids: Vec<_> = xml
        .match_indices("<wp:docPr id=\"")
        .map(|(at, found)| {
            let value = &xml[at + found.len()..];
            value[..value.find('"').unwrap()].to_string()
        })
        .collect();
    let count = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), count, "{ids:?}");
}

#[test]
fn a_tracked_picture_change_refuses_a_run_it_cannot_delete_whole() {
    let source = source();
    let orange = png([220, 120, 20], "Orange square");
    // A picture that is already someone's tracked insertion.
    let (inserted, _) = passed(
        &source,
        true,
        vec![DocxOperation::InsertImage {
            after: None,
            before: None,
            image: png([40, 160, 60], "Green square"),
        }],
    );
    let green = inserted.image_placements().unwrap().placements[1].clone();
    let error = apply(
        &inserted,
        true,
        vec![DocxOperation::ReplaceImage {
            anchor: green.anchor.clone(),
            image: orange.clone(),
            placement_index: Some(green.placement_index),
        }],
    )
    .unwrap_err();
    assert!(error.contains("directly in its paragraph"), "{error}");
    // A picture sharing its run with text.
    let xml = document_xml(&source);
    let shared = xml.replacen("<w:r><w:drawing>", "<w:r><w:t>Logo</w:t><w:drawing>", 1);
    assert_ne!(shared, xml);
    let (patched, _) = passed(
        &source,
        false,
        vec![DocxOperation::PatchPart {
            part: MAIN.into(),
            xml: shared,
        }],
    );
    let blue = patched.image_placements().unwrap().placements[0].clone();
    let error = apply(
        &patched,
        true,
        vec![DocxOperation::ReplaceImage {
            anchor: blue.anchor.clone(),
            image: orange.clone(),
            placement_index: Some(blue.placement_index),
        }],
    )
    .unwrap_err();
    assert!(error.contains("holds text or another object"), "{error}");
    // Untracked, the same swap keeps the text beside the picture.
    let (swapped, _) = passed(
        &patched,
        false,
        vec![DocxOperation::ReplaceImage {
            anchor: blue.anchor,
            image: orange.clone(),
            placement_index: Some(blue.placement_index),
        }],
    );
    assert_eq!(pictures(&swapped), [hash(&orange)]);
}

fn metric_table() -> DocxTableSpec {
    DocxTableSpec {
        rows: vec![
            vec!["Metric".into(), "2026".into()],
            vec!["Revenue".into(), "112".into()],
        ],
        header_rows: 0,
        column_widths_twips: None,
    }
}

fn cells(document: &DocxDocument) -> Vec<Vec<Vec<String>>> {
    document
        .descriptor()
        .tables
        .iter()
        .map(|table| {
            table
                .rows
                .iter()
                .map(|row| row.cells.iter().map(|cell| cell.text.clone()).collect())
                .collect()
        })
        .collect()
}

#[test]
fn a_tracked_table_is_the_table_word_inserts_and_resolves_either_way() {
    let source = source();
    let (document, receipt) = passed(
        &source,
        true,
        vec![DocxOperation::InsertTable {
            after: Some(anchor(&source, 1)),
            table: metric_table(),
        }],
    );
    assert!(receipt.steps[0].tracked);
    let word = fixture("native-word/table-tracked-insert.docx");
    assert_eq!(
        skeleton(&document_xml(&document)),
        skeleton(&document_xml(&word))
    );
    // Two rows, four cell marks and four cell texts, for both writers.
    assert_eq!(document.descriptor().structure.tracked_change_count, 10);
    assert_eq!(
        document.descriptor().structure.tracked_change_count,
        word.descriptor().structure.tracked_change_count
    );
    assert!(document
        .descriptor()
        .tracked_changes
        .iter()
        .all(|change| change.author.as_deref() == Some("Analyst")));
    for tracked in [&document, &word] {
        let accepted = review(tracked, true);
        assert_eq!(cells(&accepted), [metric_table().rows]);
        // No cell paragraph is kept: the rows, and so the table, went.
        let (rejected, warnings) = reviewed(tracked, false);
        assert_only_table_dropped(&warnings);
        assert!(cells(&rejected).is_empty());
        assert_eq!(texts(&rejected), texts(&source));
    }
}

#[test]
fn a_rejected_tracked_table_leaves_its_separator_between_neighbours() {
    // Appended after a table, the new table needs a separator paragraph;
    // it is never tracked, so rejecting the table cannot join the old one
    // to whatever follows.
    let (with_table, _) = passed(
        &source(),
        false,
        vec![DocxOperation::InsertTable {
            after: None,
            table: metric_table(),
        }],
    );
    let (document, _) = passed(
        &with_table,
        true,
        vec![DocxOperation::InsertTable {
            after: None,
            table: metric_table(),
        }],
    );
    let paragraphs = &document.descriptor().paragraphs;
    let separator = paragraphs
        .iter()
        .find(|paragraph| paragraph.table_ordinal.is_none() && paragraph.text.is_empty())
        .unwrap();
    assert!(separator.mark_change.is_none());
    let (rejected, warnings) = reviewed(&document, false);
    assert_only_table_dropped(&warnings);
    assert_eq!(cells(&rejected), [metric_table().rows]);
    assert_eq!(texts(&rejected).last().unwrap(), "");
    assert_eq!(cells(&review(&document, true)).len(), 2);
}

#[test]
fn the_receipt_check_names_a_picture_not_attributed_as_promised() {
    use super::Attribution;
    let source = source();
    let (document, _) = passed(
        &source,
        true,
        vec![DocxOperation::ReplaceImage {
            anchor: anchor(&source, 1),
            image: png([220, 120, 20], "Orange square"),
            placement_index: None,
        }],
    );
    let xml = document_xml(&document);
    let start = xml.find("<w:del ").unwrap();
    let start = xml[..start].rfind("<w:p>").unwrap();
    let end = start + xml[start..].find("</w:p>").unwrap() + "</w:p>".len();
    let paragraph_xml = &xml[start..end];
    let paragraph = &document.descriptor().paragraphs[1];
    let relation = |xml: &str, from: usize| {
        let at = xml[from..].find("r:embed=\"").unwrap() + from + "r:embed=\"".len();
        xml[at..at + xml[at..].find('"').unwrap()].to_string()
    };
    let deleted_at = paragraph_xml.find("<w:del ").unwrap();
    let inserted_at = paragraph_xml.find("<w:ins ").unwrap();
    let old_drawing = {
        let at = deleted_at + paragraph_xml[deleted_at..].find("<w:drawing>").unwrap();
        let end = at + paragraph_xml[at..].find("</w:drawing>").unwrap() + "</w:drawing>".len();
        paragraph_xml[at..end].to_string()
    };
    let promise = |author: &str, relation: String, mark_inserted: bool| Attribution {
        author: author.into(),
        relation,
        deleted: Some(old_drawing.clone()),
        mark_inserted,
    };
    let new = relation(paragraph_xml, inserted_at);
    let old = relation(paragraph_xml, deleted_at);
    assert!(promise("Analyst", new.clone(), false)
        .failures(paragraph_xml, paragraph)
        .is_empty());
    // Another author, the old picture named as the new one, or a mark the
    // step never inserted: each is a named failure.
    let failures = promise("Editor", new.clone(), false).failures(paragraph_xml, paragraph);
    assert_eq!(failures.len(), 2, "{failures:?}");
    let failures = promise("Analyst", old, false).failures(paragraph_xml, paragraph);
    assert!(
        failures[0].contains("new picture is not an insertion"),
        "{failures:?}"
    );
    let failures = promise("Analyst", new, true).failures(paragraph_xml, paragraph);
    assert!(
        failures[0].contains("paragraph mark is not an insertion"),
        "{failures:?}"
    );
}

#[test]
fn a_tracked_swap_leaves_an_earlier_formatting_change_with_the_old_picture() {
    // The picture's run carries another author's formatting change. The
    // deleted run keeps it; the inserted copy keeps the formatting but not
    // the record, whose id must stay unique and whose author never touched
    // the new picture.
    let source = source();
    let xml = document_xml(&source);
    let formatted = xml.replacen(
        "<w:r><w:drawing>",
        r#"<w:r><w:rPr><w:b/><w:rPrChange w:id="77" w:author="Earlier" w:date="2026-09-01T00:00:00Z"><w:rPr/></w:rPrChange></w:rPr><w:drawing>"#,
        1,
    );
    assert_ne!(
        formatted, xml,
        "the picture run is not where the test expects"
    );
    let source = DocxDocument::open(
        crate::glass_docx::package::save_patched(
            source.source_bytes(),
            &[(MAIN.to_string(), Some(formatted.into_bytes()))].into(),
        )
        .unwrap(),
    )
    .unwrap();
    let by_earlier = |document: &DocxDocument| {
        document
            .descriptor()
            .tracked_changes
            .iter()
            .filter(|change| change.author.as_deref() == Some("Earlier"))
            .count()
    };
    assert_eq!(by_earlier(&source), 1);
    let placement = source.image_placements().unwrap().placements[0].clone();
    for placement_index in [None, Some(placement.placement_index)] {
        let (swapped, _) = passed(
            &source,
            true,
            vec![DocxOperation::ReplaceImage {
                anchor: anchor(&source, 1),
                image: png([220, 120, 20], "Orange square"),
                placement_index,
            }],
        );
        let xml = document_xml(&swapped);
        assert_eq!(xml.matches(r#"w:id="77""#).count(), 1, "{xml}");
        assert_eq!(by_earlier(&swapped), 1);
        let inserted = &xml[xml.find("<w:ins ").unwrap()..];
        let copy = &inserted[inserted.find('>').unwrap() + 1..];
        assert!(
            copy.starts_with("<w:r><w:rPr><w:b/></w:rPr><w:drawing>"),
            "{inserted}"
        );
    }
}

#[test]
fn a_floating_picture_beside_text_is_changed_tracked_in_its_frame() {
    // drawings.docx's picture placed by offset shares its paragraph with
    // text but has a run of its own: the swap deletes and inserts that run
    // only, and the new picture keeps the frame's position.
    let drawings = fixture("drawings.docx");
    let floating = drawings.image_placements().unwrap().placements[1].clone();
    let text = drawings.descriptor().paragraphs[floating.paragraph_ordinal]
        .text
        .clone();
    let orange = png([220, 120, 20], "Orange square");
    let (swapped, receipt) = passed(
        &drawings,
        true,
        vec![DocxOperation::ReplaceImage {
            anchor: floating.anchor.clone(),
            image: orange.clone(),
            placement_index: Some(floating.placement_index),
        }],
    );
    assert!(receipt.steps[0].tracked);
    let now = swapped.image_placements().unwrap().placements[1].clone();
    assert_eq!(now.media.unwrap().content_hash, hash(&orange));
    assert_eq!(now.position, floating.position);
    assert_eq!(
        swapped.descriptor().paragraphs[floating.paragraph_ordinal].text,
        text
    );
    assert_eq!(
        pictures(&review(&swapped, false)),
        pictures(&drawings),
        "reject brings the old picture back"
    );
}

/// The document Word was scripted against for notes and links, as the CLI
/// made it: three paragraphs, and an untracked footnote after the last.
fn noted_source() -> DocxDocument {
    let created = DocxDocument::create(&DocxCreateSpec {
        paragraphs: [
            "Alpha paragraph text.",
            "Bravo paragraph text.",
            "Charlie paragraph text.",
        ]
        .map(|text| DocxNewParagraph {
            text: text.into(),
            style: None,
        })
        .to_vec(),
        ..Default::default()
    })
    .unwrap();
    let (source, _) = passed(
        &created,
        false,
        vec![DocxOperation::InsertNote {
            kind: DocxNoteKind::Footnote,
            anchor: anchor(&created, 2),
            offset: 23,
            text: "Existing footnote.".into(),
        }],
    );
    source
}

fn note_edit(document: &DocxDocument, kind: DocxNoteKind, ordinal: usize) -> DocxOperation {
    DocxOperation::InsertNote {
        kind,
        anchor: anchor(document, ordinal),
        offset: 21,
        text: match kind {
            DocxNoteKind::Footnote => "Tracked footnote.",
            DocxNoteKind::Endnote => "Tracked endnote.",
        }
        .into(),
    }
}

/// Each note as read: its kind, id, text and the paragraph referencing it.
fn notes(document: &DocxDocument) -> Vec<(DocxNoteKind, String, String, Option<usize>)> {
    document
        .notes()
        .unwrap()
        .into_iter()
        .map(|note| {
            (
                note.kind,
                note.id,
                note.text,
                note.reference_paragraph_ordinal,
            )
        })
        .collect()
}

/// The main part's paragraphs: Word's saves also carry the notes part a
/// GlassDocx document never had.
fn body(document: &DocxDocument) -> Vec<String> {
    document
        .descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == MAIN)
        .map(|paragraph| paragraph.text.clone())
        .collect()
}

fn part_xml(document: &DocxDocument, part: &str) -> String {
    document.package().unwrap().xml(part).unwrap().to_string()
}

/// Every `w:ins` id in a part, in document order.
fn insertion_ids(xml: &str) -> Vec<u64> {
    xml.match_indices("<w:ins ")
        .map(|(at, _)| {
            let id = xml[at..].split("w:id=\"").nth(1).unwrap();
            id[..id.find('"').unwrap()].parse().unwrap()
        })
        .collect()
}

/// The document reopened with one part rewritten by `edit`, for a shape
/// the core does not write itself.
fn patched(document: &DocxDocument, part: &str, edit: impl Fn(&str) -> String) -> DocxDocument {
    let mut patches = PartPatches::new();
    patches.insert(
        part.into(),
        Some(edit(&part_xml(document, part)).into_bytes()),
    );
    DocxDocument::open(save_patched(document.source_bytes(), &patches).unwrap()).unwrap()
}

/// The body's first tracked change, as a `resolve_change` names it.
fn body_change(document: &DocxDocument) -> crate::glass_docx::DocxChangeIdentity {
    document
        .descriptor()
        .tracked_changes
        .iter()
        .find(|change| change.identity.part == MAIN)
        .unwrap()
        .identity
        .clone()
}

fn resolve_body_change(
    document: &DocxDocument,
    action: DocxReviewVerb,
) -> Result<(DocxDocument, DocxEditReceipt), String> {
    apply(
        document,
        false,
        vec![DocxOperation::ResolveChange {
            identity: body_change(document),
            action,
        }],
    )
}

#[test]
fn a_tracked_note_is_the_insertion_word_writes_and_resolves_either_way() {
    let source = noted_source();
    for (kind, ordinal, oracle) in [
        (
            DocxNoteKind::Footnote,
            0,
            "native-word/footnote-tracked-insert.docx",
        ),
        (
            DocxNoteKind::Endnote,
            1,
            "native-word/endnote-tracked-insert.docx",
        ),
    ] {
        let (document, receipt) = passed(&source, true, vec![note_edit(&source, kind, ordinal)]);
        assert!(receipt.steps[0].tracked);
        assert!(
            receipt.steps[0]
                .detail
                .contains("reference and note inserted by Analyst"),
            "{}",
            receipt.steps[0].detail
        );
        let word = fixture(oracle);
        // The body's reference run and the notes part's runs sit where
        // Word's do, in the insertions Word's do; ids and order too.
        for part in [MAIN, kind.part()] {
            assert_eq!(
                skeleton(&part_xml(&document, part)),
                skeleton(&part_xml(&word, part)),
                "{kind:?} {part}"
            );
        }
        assert_eq!(notes(&document), notes(&word), "{kind:?}");
        assert_eq!(
            document.descriptor().structure.tracked_change_count,
            word.descriptor().structure.tracked_change_count
        );
        assert_eq!(
            document
                .descriptor()
                .tracked_changes
                .iter()
                .map(|change| (change.identity.part.as_str(), change.author.as_deref()))
                .collect::<Vec<_>>(),
            [(MAIN, Some("Analyst")), (kind.part(), Some("Analyst"))]
        );
        // Two revisions, two ids: the body's first, the note's the next,
        // as Word numbered them (0 and 1).
        for tracked in [&document, &word] {
            let reference = insertion_ids(&part_xml(tracked, MAIN));
            let note = insertion_ids(&part_xml(tracked, kind.part()));
            assert_eq!((reference.len(), note.len()), (1, 1), "{kind:?}");
            assert_eq!(note[0], reference[0] + 1, "{kind:?}");
        }

        // Both writers' notes resolve the same way: accepted, the note
        // stays; rejected, it goes with its reference and the text is the
        // source's.
        for tracked in [&document, &word] {
            let accepted = review(tracked, true);
            assert_eq!(notes(&accepted), notes(tracked));
            let rejected = review(tracked, false);
            assert_eq!(body(&rejected), body(&source), "{kind:?}");
            let left = notes(&rejected);
            assert_eq!(left.len(), 1, "{left:?}");
            assert_eq!(
                (&left[0].2, left[0].3),
                (&" Existing footnote.".to_string(), Some(2))
            );
        }
    }
}

#[test]
fn a_rejected_tracked_footnote_leaves_the_others_in_reference_order() {
    // The new footnote comes before the existing one, so it took id 1 and
    // the existing one 2, as Word numbers them. Rejecting the new one
    // leaves id 2: ids are not rewritten (an old rejection replays to the
    // same bytes), and reference order stays ascending, which is what
    // LibreOffice pairs notes by. Word renumbers when it saves.
    let source = noted_source();
    let (document, _) = passed(
        &source,
        true,
        vec![note_edit(&source, DocxNoteKind::Footnote, 0)],
    );
    let ids = |document: &DocxDocument| {
        notes(document)
            .into_iter()
            .map(|(_, id, text, at)| (id, text, at))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(&document),
        [
            ("1".to_string(), " Tracked footnote.".to_string(), Some(0)),
            ("2".to_string(), " Existing footnote.".to_string(), Some(2)),
        ]
    );
    let rejected = review(&document, false);
    assert_eq!(
        ids(&rejected),
        [("2".to_string(), " Existing footnote.".to_string(), Some(2))]
    );
}

#[test]
fn an_exact_reject_of_a_tracked_reference_takes_the_note_and_its_text() {
    let source = noted_source();
    let (document, _) = passed(
        &source,
        true,
        vec![note_edit(&source, DocxNoteKind::Footnote, 0)],
    );
    let change = |document: &DocxDocument, part: &str| {
        document
            .descriptor()
            .tracked_changes
            .iter()
            .find(|change| change.identity.part == part)
            .unwrap()
            .identity
            .clone()
    };
    let resolve = |document: &DocxDocument, part: &str, action: DocxReviewVerb| {
        apply(
            document,
            false,
            vec![DocxOperation::ResolveChange {
                identity: change(document, part),
                action,
            }],
        )
    };
    // Rejecting the body's insertion removes the note, whose own text was
    // the other insertion; the receipt counts that one as gone with it.
    let (rejected, receipt) = resolve(&document, MAIN, DocxReviewVerb::Reject).unwrap();
    assert!(
        receipt.verification.passed,
        "{:#?}",
        receipt.verification.checks_failed
    );
    let changes = receipt.steps[0].changes.as_ref().unwrap();
    assert_eq!(changes.removed_with_content, 1);
    assert_eq!(rejected.descriptor().structure.tracked_change_count, 0);
    assert_eq!(texts(&rejected), texts(&source));
    // A review of the reference's paragraph counts the note's text the same
    // way: the notes part is not walked, and the change went anyway.
    let (scoped, receipt) = passed(
        &document,
        false,
        vec![DocxOperation::RejectChanges {
            scope: Some(anchor(&document, 0)),
            by_author: None,
        }],
    );
    let changes = receipt.steps[0].changes.as_ref().unwrap();
    assert_eq!(changes.removed_with_content, 1);
    assert_eq!(texts(&scoped), texts(&source));
    // Accepting it keeps the note, whose text stays the author's insertion.
    let (accepted, _) = resolve(&document, MAIN, DocxReviewVerb::Accept).unwrap();
    assert_eq!(notes(&accepted), notes(&document));
    assert_eq!(
        accepted
            .descriptor()
            .tracked_changes
            .iter()
            .map(|change| change.identity.part.as_str())
            .collect::<Vec<_>>(),
        ["word/footnotes.xml"]
    );

    // A note holding anything but its inserted text is not taken along:
    // here its text was accepted and then rewritten tracked.
    let (settled, _) = resolve(&document, "word/footnotes.xml", DocxReviewVerb::Accept).unwrap();
    let note = settled
        .notes()
        .unwrap()
        .into_iter()
        .find(|note| note.text == " Tracked footnote.")
        .unwrap();
    let (rewritten, _) = passed(
        &settled,
        true,
        vec![DocxOperation::SetParagraphText {
            anchor: note.anchor.unwrap(),
            text: " Rewritten footnote.".into(),
        }],
    );
    let error = resolve(&rewritten, MAIN, DocxReviewVerb::Reject).unwrap_err();
    assert!(
        error.contains("only a rejected reference takes its note's own inserted text along"),
        "{error}"
    );
}

#[test]
fn the_receipt_check_names_a_note_not_attributed_as_promised() {
    let reference = r#"<w:p><w:r><w:t>Alpha</w:t></w:r><w:ins w:id="5" w:author="Analyst"><w:r><w:footnoteReference w:id="1"/></w:r></w:ins></w:p>"#;
    let at = reference.find("<w:footnoteReference").unwrap();
    let note = r#"<w:footnote w:id="1"><w:p><w:ins w:id="6" w:author="Analyst"><w:r><w:footnoteRef/></w:r><w:r><w:t xml:space="preserve"> Text.</w:t></w:r></w:ins></w:p></w:footnote>"#;
    assert!(super::note_failures(reference, at, note, "Analyst")
        .unwrap()
        .is_empty());
    let failures = super::note_failures(reference, at, note, "Reviewer").unwrap();
    assert_eq!(
        failures,
        [
            "the note's reference is not an insertion by Reviewer",
            "the note's text is not an insertion by Reviewer"
        ]
    );
    let plain = reference
        .replace(r#"<w:ins w:id="5" w:author="Analyst">"#, "")
        .replace("</w:ins>", "");
    let at = plain.find("<w:footnoteReference").unwrap();
    assert_eq!(
        super::note_failures(&plain, at, note, "Analyst").unwrap(),
        ["the note's reference is not an insertion by Analyst"]
    );
    let untracked = r#"<w:footnote w:id="1"><w:p><w:r><w:footnoteRef/></w:r><w:ins w:id="6" w:author="Analyst"><w:r><w:t xml:space="preserve"> Text.</w:t></w:r></w:ins></w:p></w:footnote>"#;
    let at = reference.find("<w:footnoteReference").unwrap();
    assert_eq!(
        super::note_failures(reference, at, untracked, "Analyst").unwrap(),
        ["the note's text is not an insertion by Analyst"]
    );
}

#[test]
fn a_tracked_link_is_refused_because_words_own_rejects_away_its_text() {
    let source = noted_source();
    let bravo = anchor(&source, 1);
    let link = DocxOperation::InsertHyperlink {
        anchor: bravo,
        start: 6,
        end: 15,
        expected_text: "paragraph".into(),
        url: "https://example.com/bravo".into(),
    };
    let error = apply(&source, true, vec![link.clone()]).unwrap_err();
    assert!(
        error.contains("insert_hyperlink cannot be tracked"),
        "{error}"
    );
    assert!(error.contains("rejecting it deletes the text"), "{error}");
    // Untracked, the link lands.
    passed(&source, false, vec![link]);
    // Word's own tracked link resolves through the core as Word resolved
    // it: accepted, the field holds the word; rejected, the word is gone.
    let word = fixture("native-word/hyperlink-tracked-insert.docx");
    assert_eq!(word.descriptor().structure.tracked_change_count, 1);
    assert_eq!(
        body(&review(&word, true))[1],
        "Bravo HYPERLINK \"https://example.com/bravo\"paragraph text."
    );
    assert_eq!(body(&review(&word, false))[1], "Bravo  text.");
}

#[test]
fn a_tracked_note_after_a_review_in_one_transaction_verifies() {
    // The review's expectations for the notes part tolerate the note the
    // later step adds there, as they do the body's.
    let source = noted_source();
    let (document, _) = passed(
        &source,
        true,
        vec![note_edit(&source, DocxNoteKind::Footnote, 0)],
    );
    let (both, receipt) = passed(
        &document,
        true,
        vec![
            DocxOperation::AcceptChanges {
                scope: None,
                by_author: None,
            },
            note_edit(&document, DocxNoteKind::Footnote, 1),
        ],
    );
    assert!(receipt.steps.iter().all(|step| step.verified));
    assert_eq!(both.descriptor().structure.tracked_change_count, 2);
}

#[test]
fn a_tracked_note_repeating_an_earlier_notes_text_verifies() {
    // "Ibid." twice in one paragraph: the check reads the note the step
    // added, not the untracked one before it with the same text.
    let source = noted_source();
    let ibid = |document: &DocxDocument, offset| DocxOperation::InsertNote {
        kind: DocxNoteKind::Footnote,
        anchor: anchor(document, 0),
        offset,
        text: "Ibid.".into(),
    };
    let (first, _) = passed(&source, false, vec![ibid(&source, 5)]);
    let (_, receipt) = passed(&first, true, vec![ibid(&first, 21)]);
    assert!(
        receipt.steps[0]
            .detail
            .contains("reference and note inserted by Analyst"),
        "{}",
        receipt.steps[0].detail
    );
}

#[test]
fn a_whole_document_reject_counts_a_tracked_notes_text_once() {
    // The notes part is walked, so the note's text insertion is resolved
    // there, not counted again as gone with the note.
    let source = noted_source();
    let (document, _) = passed(
        &source,
        true,
        vec![note_edit(&source, DocxNoteKind::Footnote, 0)],
    );
    let (_, receipt) = passed(
        &document,
        false,
        vec![DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        }],
    );
    let changes = receipt.steps[0].changes.as_ref().unwrap();
    assert_eq!(changes.removed_with_content, 0);
    assert_eq!(
        changes.resolved.values().sum::<usize>(),
        2,
        "{:?}",
        changes.resolved
    );
}

#[test]
fn an_exact_review_refuses_a_note_holding_anyone_elses_change() {
    let source = noted_source();
    let (document, _) = passed(
        &source,
        true,
        vec![note_edit(&source, DocxNoteKind::Footnote, 0)],
    );
    // The note's text inserted by another author than its reference's:
    // rejecting the reference would take their change unselected.
    let foreign = patched(&document, "word/footnotes.xml", |xml| {
        xml.replace(r#"w:author="Analyst""#, r#"w:author="Other""#)
    });
    let error = resolve_body_change(&foreign, DocxReviewVerb::Reject).unwrap_err();
    assert!(error.contains("only a rejected reference"), "{error}");

    // Accepting a deleted reference removes a note that is not new, so
    // even its author's own insertion there is not taken along.
    let (kept, _) = resolve_body_change(&document, DocxReviewVerb::Accept).unwrap();
    let deleted = patched(&kept, MAIN, |xml| {
        let at = xml.find("<w:footnoteReference").unwrap();
        let start = xml[..at].rfind("<w:r>").unwrap();
        let end = at + xml[at..].find("</w:r>").unwrap() + "</w:r>".len();
        format!(
            r#"{}<w:del w:id="90" w:author="Analyst" w:date="2026-09-30T12:00:00Z">{}</w:del>{}"#,
            &xml[..start],
            &xml[start..end],
            &xml[end..]
        )
    });
    assert_eq!(deleted.descriptor().structure.tracked_change_count, 2);
    let error = resolve_body_change(&deleted, DocxReviewVerb::Accept).unwrap_err();
    assert!(error.contains("only a rejected reference"), "{error}");
}
