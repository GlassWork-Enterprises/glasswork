//! Anchors issued before contract 29 against the walk that now reads Word's
//! self-closed `<w:p/>`: on the same bytes an old anchor names the
//! paragraph it was issued for, or a write through it is refused. It never
//! names another paragraph.
//!
//! The ids below were read from the contract-28 reader (main at `81332016`)
//! on exactly `BODY`; that reader listed five paragraphs and skipped the
//! three `<w:p/>`.

use super::*;
use crate::glass_docx::{DocxCreateSpec, DocxDocument, DocxOperation, DocxTransaction};

const BODY: &str = concat!(
    r#"<w:p/>"#,
    r#"<w:p><w:pPr><w:jc w:val="center"/></w:pPr></w:p>"#,
    r#"<w:p><w:r><w:t>Body</w:t></w:r></w:p>"#,
    r#"<w:p w14:paraId="0000AAAA"/>"#,
    r#"<w:p w14:paraId="0000AAAA"><w:r><w:t>Dup</w:t></w:r></w:p>"#,
    r#"<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:p/></w:tc><w:tc><w:p></w:p></w:tc></w:tr></w:tbl>"#,
    r#"<w:p><w:pPr><w:jc w:val="right"/></w:pPr></w:p>"#,
);

/// (id the contract-28 reader issued, the paragraph's ordinal now).
const ISSUED_BEFORE: [(&str, usize); 5] = [
    ("gw-4bdaf8bbc022efbb", 1), // the centred empty paragraph
    ("gw-cfb02d116d02619f", 2), // "Body"
    ("0000AAAA", 4),            // "Dup", after a `<w:p/>` repeating its Word id
    ("gw-d2c6551b930bcc28", 6), // the second cell's `<w:p></w:p>`
    ("gw-4dc69a7cadf6a46e", 7), // the right-aligned empty paragraph
];
const SELF_CLOSED: [usize; 3] = [0, 3, 5];

fn transaction(document: &DocxDocument, edits: Vec<DocxOperation>) -> DocxTransaction {
    DocxTransaction {
        base_revision: Some(document.revision().clone()),
        track_changes: false,
        author: Some("Analyst".into()),
        date: Some("2026-09-29T12:00:00Z".into()),
        edits,
    }
}

fn document() -> DocxDocument {
    document_with(BODY)
}

fn document_xml(body: &str) -> String {
    format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"><w:body>{body}<w:sectPr/></w:body></w:document>"#
    )
}

fn document_with(body: &str) -> DocxDocument {
    let xml = document_xml(body);
    let created = DocxDocument::create(&DocxCreateSpec::default()).unwrap();
    created
        .apply(&transaction(
            &created,
            vec![DocxOperation::PatchPart {
                part: "word/document.xml".into(),
                xml,
            }],
        ))
        .unwrap()
        .0
}

/// An anchor as an earlier inspection handed it out: the id and nothing a
/// later reader could use to find the paragraph another way.
fn old_anchor(id: &str) -> DocxAnchor {
    DocxAnchor {
        kind: "docx".into(),
        text_version: None,
        revision: None,
        part: "word/document.xml".into(),
        paragraph_id: Some(id.into()),
        run_start: None,
        run_end: None,
        bookmark: None,
        text: None,
    }
}

#[test]
fn an_anchor_issued_before_self_closed_paragraphs_were_read_keeps_its_paragraph() {
    let document = document();
    let paragraphs = &document.descriptor().paragraphs;
    assert_eq!(paragraphs.len(), 8);

    for (id, ordinal) in ISSUED_BEFORE {
        for resolved in [
            document.resolve_anchor(&old_anchor(id)),
            resolve_anchor_in(document.descriptor(), &old_anchor(id)),
        ] {
            assert_eq!(resolved.unwrap().paragraph.ordinal, ordinal, "{id}");
        }
    }
    // What tells the five apart, so the ordinals above are the paragraphs
    // the comments say they are.
    assert_eq!(paragraphs[1].alignment, Some(DocxAlignment::Center));
    assert_eq!(paragraphs[2].text, "Body");
    assert_eq!(paragraphs[4].text, "Dup");
    assert!(paragraphs[6].in_table && !paragraphs[7].in_table);
    assert_eq!(paragraphs[7].alignment, Some(DocxAlignment::Right));

    // Every paragraph has one id of its own, and a self-closed paragraph's
    // is none of the ids issued before.
    let ids: Vec<&str> = paragraphs
        .iter()
        .map(|paragraph| paragraph.anchor.paragraph_id.as_deref().unwrap())
        .collect();
    let distinct: std::collections::HashSet<&str> = ids.iter().copied().collect();
    assert_eq!(distinct.len(), ids.len(), "{ids:?}");
    for ordinal in SELF_CLOSED {
        let paragraph = &paragraphs[ordinal];
        assert!(paragraph.text.is_empty() && paragraph.runs.is_empty());
        assert!(
            ISSUED_BEFORE.iter().all(|(id, _)| *id != ids[ordinal]),
            "paragraph {ordinal} took {}",
            ids[ordinal]
        );
        assert_eq!(
            resolve_anchor_in(document.descriptor(), &paragraph.anchor)
                .unwrap()
                .paragraph
                .ordinal,
            ordinal
        );
    }
}

/// A write through an old anchor lands in its own paragraph, and the
/// self-closed paragraphs beside it are left as they were.
#[test]
fn a_write_through_an_old_anchor_edits_its_own_paragraph() {
    let insert = |id: &str, text: &str| DocxOperation::InsertText {
        anchor: old_anchor(id),
        offset: 0,
        text: text.into(),
        after_objects: None,
    };
    let rename = DocxOperation::SetParagraphText {
        anchor: old_anchor("0000AAAA"),
        text: "Renamed".into(),
    };
    for (edit, expected) in [
        (rename, ["", "", "Body", "", "Renamed", "", "", ""]),
        (
            insert("gw-4bdaf8bbc022efbb", "Centred"),
            ["", "Centred", "Body", "", "Dup", "", "", ""],
        ),
        (
            insert("gw-d2c6551b930bcc28", "Cell"),
            ["", "", "Body", "", "Dup", "", "Cell", ""],
        ),
        (
            insert("gw-4dc69a7cadf6a46e", "Right"),
            ["", "", "Body", "", "Dup", "", "", "Right"],
        ),
    ] {
        let document = document();
        let (edited, receipt) = document.apply(&transaction(&document, vec![edit])).unwrap();
        assert!(
            receipt.verification.passed,
            "{:?}",
            receipt.verification.checks_failed
        );
        let texts: Vec<&str> = edited
            .descriptor()
            .paragraphs
            .iter()
            .map(|paragraph| paragraph.text.as_str())
            .collect();
        assert_eq!(texts, expected);
    }
}

/// Generated ids are handed out in order among paragraphs with one text,
/// so filling an empty paragraph hands its id to the next. A later step of
/// the same transaction holding one of those ids is refused: it was
/// inspected before the first step, and would edit the neighbour. Steps
/// that leave each other's ids alone still share a transaction.
#[test]
fn a_step_whose_generated_id_an_earlier_step_moved_is_refused() {
    let insert = |id: &str, text: &str| DocxOperation::InsertText {
        anchor: old_anchor(id),
        offset: 0,
        text: text.into(),
        after_objects: None,
    };
    let document = document();
    // Filling the first empty paragraph renumbers the two after it.
    let error = document
        .apply(&transaction(
            &document,
            vec![
                insert("gw-4bdaf8bbc022efbb", "Centred"),
                insert("gw-d2c6551b930bcc28", "Cell"),
            ],
        ))
        .unwrap_err();
    assert!(error.starts_with("edit 2 of 2 (insert_text)"), "{error}");
    assert!(
        error.contains("changed which paragraph that id names"),
        "{error}"
    );

    // Last first, nothing before a step has moved, and both land.
    let (edited, _) = document
        .apply(&transaction(
            &document,
            vec![
                insert("gw-4dc69a7cadf6a46e", "Right"),
                insert("gw-d2c6551b930bcc28", "Cell"),
                insert("gw-4bdaf8bbc022efbb", "Centred"),
                DocxOperation::SetParagraphText {
                    anchor: old_anchor("0000AAAA"),
                    text: "Renamed".into(),
                },
            ],
        ))
        .unwrap();
    let texts: Vec<&str> = edited
        .descriptor()
        .paragraphs
        .iter()
        .map(|paragraph| paragraph.text.as_str())
        .collect();
    assert_eq!(
        texts,
        ["", "Centred", "Body", "", "Renamed", "", "Cell", "Right"]
    );

    // The same for the self-closed paragraphs' own ids: filling the first
    // renumbers the rest.
    let self_closed: Vec<DocxAnchor> = SELF_CLOSED
        .iter()
        .map(|ordinal| document.descriptor().paragraphs[*ordinal].anchor.clone())
        .collect();
    let fill = |anchor: &DocxAnchor, text: &str| DocxOperation::InsertText {
        anchor: anchor.clone(),
        offset: 0,
        text: text.into(),
        after_objects: None,
    };
    let error = document
        .apply(&transaction(
            &document,
            vec![
                fill(&self_closed[0], "First"),
                fill(&self_closed[2], "Cell"),
            ],
        ))
        .unwrap_err();
    assert!(
        error.contains("changed which paragraph that id names"),
        "{error}"
    );
}

/// An id no paragraph carries is refused for a write, as before.
#[test]
fn a_write_through_an_unknown_id_is_refused() {
    let document = document();
    let error = document
        .apply(&transaction(
            &document,
            vec![DocxOperation::SetParagraphText {
                anchor: old_anchor("gw-0000000000000000"),
                text: "Nowhere".into(),
            }],
        ))
        .unwrap_err();
    assert!(error.contains("is not in word/document.xml"), "{error}");
}

fn texts(document: &DocxDocument) -> Vec<&str> {
    document
        .descriptor()
        .paragraphs
        .iter()
        .map(|paragraph| paragraph.text.as_str())
        .collect()
}

/// Two paragraphs repeat one Word id and the first keeps it. Once a step
/// deletes the first, the id reads as the second's: a later step holding
/// it meant the deleted paragraph and is refused.
#[test]
fn a_repeated_word_id_does_not_pass_to_the_next_paragraph_within_a_transaction() {
    let document = document_with(concat!(
        r#"<w:p w14:paraId="0000BBBB"><w:r><w:t>First</w:t></w:r></w:p>"#,
        r#"<w:p w14:paraId="0000BBBB"><w:r><w:t>Second</w:t></w:r></w:p>"#,
        r#"<w:p w14:paraId="0000CCCC"><w:r><w:t>Third</w:t></w:r></w:p>"#,
    ));
    assert_eq!(texts(&document), ["First", "Second", "Third"]);
    let rename = |id: &str| DocxOperation::SetParagraphText {
        anchor: old_anchor(id),
        text: "Edited".into(),
    };
    let delete_first = || DocxOperation::DeleteParagraph {
        anchor: old_anchor("0000BBBB"),
    };
    let error = document
        .apply(&transaction(
            &document,
            vec![delete_first(), rename("0000BBBB")],
        ))
        .unwrap_err();
    assert!(
        error.starts_with("edit 2 of 2 (set_paragraph_text)"),
        "{error}"
    );
    assert!(
        error.contains("changed which paragraph that id names"),
        "{error}"
    );

    // An id the deletion left alone is still good in the same transaction.
    let (edited, receipt) = document
        .apply(&transaction(
            &document,
            vec![delete_first(), rename("0000CCCC")],
        ))
        .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(texts(&edited), ["Second", "Edited"]);
}

/// A generated id that first appears mid-transaction is read from a
/// preview. If a later step hands that id to another paragraph, a step
/// after it cannot tell which preview the caller read, and is refused.
#[test]
fn a_generated_id_from_a_preview_is_refused_once_a_later_step_moves_it() {
    let document = document_with(r#"<w:p w14:paraId="0000DDDD"><w:r><w:t>Alpha</w:t></w:r></w:p>"#);
    let insert = || DocxOperation::InsertParagraph {
        after: Some(old_anchor("0000DDDD")),
        text: "New".into(),
        style: None,
    };
    let (preview, _) = document
        .apply(&transaction(&document, vec![insert()]))
        .unwrap();
    assert_eq!(texts(&preview), ["Alpha", "New"]);
    let first_new = preview.descriptor().paragraphs[1].anchor.clone();
    assert!(document.resolve_anchor(&first_new).is_err());
    let rename = || DocxOperation::SetParagraphText {
        anchor: first_new.clone(),
        text: "Changed".into(),
    };

    // Straight after the step the preview covered, the id is that
    // paragraph's and nothing else's.
    let (edited, _) = document
        .apply(&transaction(&document, vec![insert(), rename()]))
        .unwrap();
    assert_eq!(texts(&edited), ["Alpha", "Changed"]);

    // A second "New" above the first takes the id.
    let error = document
        .apply(&transaction(&document, vec![insert(), insert(), rename()]))
        .unwrap_err();
    assert!(
        error.starts_with("edit 3 of 3 (set_paragraph_text)"),
        "{error}"
    );
    assert!(
        error.contains("changed which paragraph that id names"),
        "{error}"
    );
}

/// `patch_part` can drop the first of two paragraphs repeating a Word id
/// and add another elsewhere: as many paragraphs as before, and the id now
/// reads as the survivor's, in the dropped paragraph's place. A later step
/// holding the id is refused, whatever the survivor's text.
#[test]
fn a_patch_that_drops_the_first_holder_of_a_repeated_word_id_does_not_pass_it_on() {
    for (first, second) in [("First", "Second"), ("Total", "Total")] {
        let paragraph = |id: &str, text: &str| {
            format!(r#"<w:p w14:paraId="{id}"><w:r><w:t>{text}</w:t></w:r></w:p>"#)
        };
        let document = document_with(&format!(
            "{}{}{}",
            paragraph("0000BBBB", first),
            paragraph("0000BBBB", second),
            paragraph("0000CCCC", "Third"),
        ));
        let patch = || DocxOperation::PatchPart {
            part: "word/document.xml".into(),
            xml: document_xml(&format!(
                "{}{}{}",
                paragraph("0000BBBB", second),
                paragraph("0000CCCC", "Third"),
                paragraph("0000EEEE", "Appended"),
            )),
        };
        let rename = |id: &str| DocxOperation::SetParagraphText {
            anchor: old_anchor(id),
            text: "Edited".into(),
        };
        let error = document
            .apply(&transaction(&document, vec![patch(), rename("0000BBBB")]))
            .unwrap_err();
        assert!(
            error.starts_with("edit 2 of 2 (set_paragraph_text)")
                && error.contains("changed which paragraph that id names"),
            "{error}"
        );

        // The patch moved every other paragraph up a place, so their ids
        // are refused too: nothing but the place says which is which.
        let error = document
            .apply(&transaction(&document, vec![patch(), rename("0000CCCC")]))
            .unwrap_err();
        assert!(
            error.contains("changed which paragraph that id names"),
            "{error}"
        );

        // A patch that leaves each paragraph in its place keeps an id held
        // once, and still refuses the repeated one.
        let in_place = || DocxOperation::PatchPart {
            part: "word/document.xml".into(),
            xml: document_xml(&format!(
                "{}{}{}",
                paragraph("0000BBBB", first),
                paragraph("0000BBBB", second),
                paragraph("0000CCCC", "Third, patched"),
            )),
        };
        let (edited, receipt) = document
            .apply(&transaction(
                &document,
                vec![in_place(), rename("0000CCCC")],
            ))
            .unwrap();
        assert!(receipt.verification.passed);
        assert_eq!(texts(&edited), [first, second, "Edited"]);
        assert!(document
            .apply(&transaction(
                &document,
                vec![in_place(), rename("0000BBBB")],
            ))
            .is_err());
    }
}

/// The same patch-and-rename with the repeated id written every way XML
/// allows: spaces round `=`, single quotes, another prefix, a character
/// reference. The reader takes them all for one id, so the guard must.
#[test]
fn a_repeated_word_id_is_recognised_however_its_attribute_is_written() {
    for (first_attribute, second_attribute) in [
        (r#"w14:paraId = "0000BBBB""#, r#"w14:paraId = "0000BBBB""#),
        (r#"w14:paraId="0000BBBB""#, "w14:paraId\n=\t'0000BBBB'"),
        (r#"w14:paraId="0000BBBB""#, r#"w14:paraId="0000&#66;BBB""#),
        (r#"w14:paraId="0000&#x42;BBB""#, r#"w14:paraId="0000BBBB""#),
        (
            r#"w14:paraId="0000BBBB""#,
            r#"xmlns:other="http://schemas.microsoft.com/office/word/2010/wordml" other:paraId="0000BBBB""#,
        ),
    ] {
        let paragraph = |attribute: &str, text: &str| {
            format!(r#"<w:p {attribute}><w:r><w:t>{text}</w:t></w:r></w:p>"#)
        };
        let third = paragraph(r#"w14:paraId="0000CCCC""#, "Third");
        let document = document_with(&format!(
            "{}{}{third}",
            paragraph(first_attribute, "Total"),
            paragraph(second_attribute, "Total"),
        ));
        // The reader holds one "0000BBBB", on the first paragraph.
        let ids: Vec<_> = document
            .descriptor()
            .paragraphs
            .iter()
            .map(|paragraph| paragraph.anchor.paragraph_id.clone().unwrap())
            .collect();
        assert_eq!(ids[0], "0000BBBB", "{second_attribute}");
        assert!(ids[1].starts_with("gw-"), "{second_attribute}: {ids:?}");

        let error = document
            .apply(&transaction(
                &document,
                vec![
                    DocxOperation::PatchPart {
                        part: "word/document.xml".into(),
                        xml: document_xml(&format!(
                            "{}{third}{}",
                            paragraph(second_attribute, "Total"),
                            paragraph(r#"w14:paraId="0000EEEE""#, "Appended"),
                        )),
                    },
                    DocxOperation::SetParagraphText {
                        anchor: old_anchor("0000BBBB"),
                        text: "Edited".into(),
                    },
                ],
            ))
            .unwrap_err();
        assert!(
            error.contains("changed which paragraph that id names"),
            "{second_attribute}: {error}"
        );
    }
}

/// An anchor outlives the transaction it was inspected for: the caller
/// edits, then sends an anchor from the first inspection with the new
/// revision. The anchor says which revision it was read from, and the write
/// is refused: also for a paragraph that stayed, since nothing short of
/// reading the document again says which stayed.
#[test]
fn an_anchor_from_before_an_earlier_transaction_is_refused() {
    for first in [
        r#"<w:p w14:paraId="0000BBBB"><w:r><w:t>First</w:t></w:r></w:p>"#,
        // An empty first holder: its anchor carries no text to find.
        r#"<w:p w14:paraId="0000BBBB"></w:p>"#,
    ] {
        let document = document_with(&format!(
            "{first}{}{}",
            r#"<w:p w14:paraId="0000BBBB"><w:r><w:t>Second</w:t></w:r></w:p>"#,
            r#"<w:p w14:paraId="0000CCCC"><w:r><w:t>Third</w:t></w:r></w:p>"#,
        ));
        let inspected: Vec<_> = document
            .descriptor()
            .paragraphs
            .iter()
            .map(|paragraph| paragraph.anchor.clone())
            .collect();
        assert_eq!(inspected[0].paragraph_id.as_deref(), Some("0000BBBB"));
        let (edited, receipt) = document
            .apply(&transaction(
                &document,
                vec![DocxOperation::DeleteParagraph {
                    anchor: inspected[0].clone(),
                }],
            ))
            .unwrap();
        assert_eq!(texts(&edited), ["Second", "Third"]);
        let rename = |anchor: &DocxAnchor| {
            edited.apply(&transaction(
                &edited,
                vec![DocxOperation::SetParagraphText {
                    anchor: anchor.clone(),
                    text: "Edited".into(),
                }],
            ))
        };

        for stale in [&inspected[0], &inspected[2]] {
            let error = rename(stale).unwrap_err();
            assert!(error.contains(ANOTHER_REVISION), "{first}: {error}");
        }
        // The anchors of the document as it is now are good, whether read
        // from it or handed back by the edit that made it.
        let reread = edited.descriptor().paragraphs[1].anchor.clone();
        let (renamed, receipt_of_rename) = rename(&reread).unwrap();
        assert!(receipt_of_rename.verification.passed);
        assert_eq!(texts(&renamed), ["Second", "Edited"]);
        assert_eq!(
            reread.revision,
            Some(anchor_revision(&receipt.output_revision))
        );

        // Without a revision the text is all there is to go on: the id's
        // new holder never held it, and a paragraph that stayed still does.
        let error = rename(&unbound(&inspected[0])).unwrap_err();
        assert!(error.contains(NEVER_HELD), "{first}: {error}");
        assert!(rename(&unbound(&inspected[2])).is_ok());
    }
}

const ANOTHER_REVISION: &str = "read from another revision";
const NEVER_HELD: &str = "does not hold the anchor's text";

/// A transaction rewrites a paragraph, then comments on it. The caller may
/// compose both steps from one inspection, so the second step carries the
/// anchor an earlier step of the same transaction rewrote, and may equally
/// take the rewritten anchor from a preview.
#[test]
fn an_anchor_stays_good_for_the_paragraph_its_own_transaction_rewrote() {
    let document = document_with(r#"<w:p w14:paraId="0000DDDD"><w:r><w:t>Alpha</w:t></w:r></w:p>"#);
    let inspected = document.descriptor().paragraphs[0].anchor.clone();
    let rename = || DocxOperation::SetParagraphText {
        anchor: inspected.clone(),
        text: "Beta".into(),
    };
    let comment = |anchor: &DocxAnchor| DocxOperation::AddComment {
        anchor: anchor.clone(),
        text: "Check".into(),
    };
    let (preview, _) = document
        .apply(&transaction(&document, vec![rename()]))
        .unwrap();
    let previewed = preview.descriptor().paragraphs[0].anchor.clone();
    assert_eq!(previewed.text.as_deref(), Some("Beta"));
    assert_ne!(previewed.revision, inspected.revision);
    for anchor in [
        &inspected,
        &previewed,
        &unbound(&inspected),
        &unbound(&previewed),
    ] {
        let (edited, receipt) = document
            .apply(&transaction(&document, vec![rename(), comment(anchor)]))
            .unwrap();
        assert!(receipt.verification.passed);
        assert_eq!(texts(&edited), ["Beta"]);
        assert_eq!(edited.descriptor().comments.len(), 1);
    }
    // A preview is of the steps before the one that carries its anchor:
    // the first step has none before it.
    let early = document
        .apply(&transaction(&document, vec![comment(&previewed), rename()]))
        .unwrap_err();
    assert!(early.contains(ANOTHER_REVISION), "{early}");

    // Once the rewrite is its own transaction the receipt's anchor is the
    // one to use: the old one names another revision, and without a
    // revision its text is gone from the paragraph.
    for (stale, refusal) in [
        (inspected.clone(), ANOTHER_REVISION),
        (unbound(&inspected), NEVER_HELD),
    ] {
        let error = preview
            .apply(&transaction(&preview, vec![comment(&stale)]))
            .unwrap_err();
        assert!(error.contains(refusal), "{error}");
    }
    assert!(preview
        .apply(&transaction(&preview, vec![comment(&previewed)]))
        .is_ok());
}

/// An anchor read from a revision the transaction never passed through is
/// refused at a later step as at the first, and nothing is saved.
#[test]
fn an_anchor_from_an_unrelated_revision_is_refused_at_any_step() {
    let document = document_with(
        r#"<w:p w14:paraId="0000AAAA"><w:r><w:t>Alpha</w:t></w:r></w:p><w:p w14:paraId="0000BBBB"><w:r><w:t>Beta</w:t></w:r></w:p>"#,
    );
    let anchors: Vec<_> = document
        .descriptor()
        .paragraphs
        .iter()
        .map(|paragraph| paragraph.anchor.clone())
        .collect();
    let rename = |anchor: &DocxAnchor, text: &str| DocxOperation::SetParagraphText {
        anchor: anchor.clone(),
        text: text.into(),
    };
    let foreign = DocxAnchor {
        revision: Some("0123456789abcdef".into()),
        ..anchors[1].clone()
    };
    for edits in [
        vec![rename(&foreign, "Edited")],
        vec![rename(&anchors[0], "First"), rename(&foreign, "Edited")],
    ] {
        let steps = edits.len();
        let error = document.apply(&transaction(&document, edits)).unwrap_err();
        assert!(error.contains(ANOTHER_REVISION), "{error}");
        assert!(
            error.starts_with(&format!("edit {steps} of {steps}")),
            "{error}"
        );
    }
    // The revision is checked whether or not the anchor carries an id.
    let by_text = DocxAnchor {
        paragraph_id: None,
        ..foreign
    };
    let error = document
        .apply(&transaction(&document, vec![rename(&by_text, "Edited")]))
        .unwrap_err();
    assert!(error.contains(ANOTHER_REVISION), "{error}");
}

/// Every anchor a caller can read names the revision it was read from, and
/// an anchor from before they did still parses.
#[test]
fn anchors_carry_the_revision_they_were_read_from() {
    let document = document();
    let read_from = Some(anchor_revision(document.revision()));
    assert_eq!(read_from.as_ref().map(String::len), Some(16));
    let descriptor = document.descriptor();
    assert!(!descriptor.paragraphs.is_empty());
    for paragraph in &descriptor.paragraphs {
        assert_eq!(paragraph.anchor.revision, read_from);
    }
    for link in &descriptor.links {
        assert_eq!(link.anchor.revision, read_from);
    }
    let first = &descriptor.paragraphs[2];
    for hit in document.search("Body", 10) {
        assert_eq!(hit.anchor.revision, read_from);
    }
    // Resolving says where the anchor lands in this document, whatever
    // revision the caller read it from.
    let resolved = document.resolve_anchor(&unbound(&first.anchor)).unwrap();
    assert_eq!(resolved.anchor.revision, read_from);

    let wire = serde_json::to_value(&first.anchor).unwrap();
    assert_eq!(wire["revision"], serde_json::json!(read_from));
    let mut old = wire.clone();
    old.as_object_mut().unwrap().remove("revision");
    let old: DocxAnchor = serde_json::from_value(old).unwrap();
    assert_eq!(old, unbound(&first.anchor));
    assert!(serde_json::to_value(&old)
        .unwrap()
        .get("revision")
        .is_none());
}

/// The paragraphs an anchor's text cannot tell apart: the text is an
/// excerpt of both, they hold the same text, or the anchor carries none.
/// The id passes from the first to the second when the first is deleted.
/// (first holder, second holder, whether the stale anchor keeps its text)
const ALIKE: [(&str, &str, bool); 4] = [
    // The old text is an excerpt of the paragraph that took the id.
    ("Total", "Total liabilities", true),
    // Case is not compared either.
    ("TOTAL", "Subtotal", true),
    // The two paragraphs hold the same text.
    ("Total", "Total", true),
    // The anchor carries no text: an id from an older inspection.
    ("First", "Second", false),
];

/// One of [`ALIKE`] with its first paragraph deleted, and the write a stale
/// anchor of that paragraph then attempts.
fn write_through_a_stale_anchor(
    (first, second, with_text): (&str, &str, bool),
    bound: bool,
) -> Result<(DocxDocument, DocxEditReceipt), String> {
    let document = document_with(&format!(
        r#"<w:p w14:paraId="0000BBBB"><w:r><w:t>{first}</w:t></w:r></w:p><w:p w14:paraId="0000BBBB"><w:r><w:t>{second}</w:t></w:r></w:p><w:p w14:paraId="0000CCCC"><w:r><w:t>Notes</w:t></w:r></w:p>"#
    ));
    let mut stale = document.descriptor().paragraphs[0].anchor.clone();
    assert_eq!(stale.text.as_deref(), Some(first));
    if !with_text {
        stale.text = None;
    }
    if !bound {
        stale = unbound(&stale);
    }
    let (edited, _) = document
        .apply(&transaction(
            &document,
            vec![DocxOperation::DeleteParagraph {
                anchor: stale.clone(),
            }],
        ))
        .unwrap();
    assert_eq!(texts(&edited), [second, "Notes"]);
    edited.apply(&transaction(
        &edited,
        vec![DocxOperation::SetParagraphText {
            anchor: stale,
            text: "Edited".into(),
        }],
    ))
}

/// Three empty paragraphs with generated ids, the first filled, and the
/// write an anchor of the second then attempts. Generated ids come from a
/// paragraph's text and its place among the paragraphs sharing it, so the
/// second's id now names the third, whose text is the same.
fn fill_through_a_stale_generated_id(
    bound: bool,
) -> Result<(DocxDocument, DocxEditReceipt), String> {
    let document = document_with("<w:p></w:p><w:p></w:p><w:p></w:p>");
    let fill = |anchor: &DocxAnchor, text: &str| DocxOperation::InsertText {
        anchor: anchor.clone(),
        offset: 0,
        text: text.into(),
        after_objects: None,
    };
    let inspected = |ordinal: usize| {
        let anchor = &document.descriptor().paragraphs[ordinal].anchor;
        if bound {
            anchor.clone()
        } else {
            unbound(anchor)
        }
    };
    let (first_filled, _) = document
        .apply(&transaction(&document, vec![fill(&inspected(0), "One")]))
        .unwrap();
    first_filled.apply(&transaction(
        &first_filled,
        vec![fill(&inspected(1), "Two")],
    ))
}

/// What the text check could not tell apart, the revision does: each stale
/// anchor is refused.
#[test]
fn a_stale_anchor_its_text_cannot_tell_apart_is_refused_by_its_revision() {
    for case in ALIKE {
        let error = write_through_a_stale_anchor(case, true).unwrap_err();
        assert!(error.contains(ANOTHER_REVISION), "{case:?}: {error}");
    }
    let error = fill_through_a_stale_generated_id(true).unwrap_err();
    assert!(error.contains(ANOTHER_REVISION), "{error}");
}

/// MEASURED GAPS, not protection. An anchor from before anchors carried a
/// revision has only its text to go on, so from before an earlier
/// transaction it still writes into the paragraph that took its id, and
/// verification passes. Each case asserts the wrong edit as it happens.
/// Closing them means refusing every anchor without a revision.
#[test]
fn a_stale_anchor_without_a_revision_still_reaches_the_paragraph_that_took_its_id() {
    for case in ALIKE {
        // The paragraph the anchor was read from is gone; the write lands
        // on its neighbour.
        let (wrong, receipt) = write_through_a_stale_anchor(case, false).unwrap();
        assert!(receipt.verification.passed, "{case:?}");
        assert_eq!(texts(&wrong), ["Edited", "Notes"], "{case:?}");
    }
    // The third empty paragraph is filled, not the second.
    let (wrong, receipt) = fill_through_a_stale_generated_id(false).unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(texts(&wrong), ["One", "", "Two"]);
}
