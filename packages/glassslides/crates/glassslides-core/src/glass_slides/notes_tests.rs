//! Speaker notes on the real corpus: `set_notes` giving a slide without
//! notes a notes part (and a deck without a notes master the template's),
//! `replace_notes_text` keeping runs, fields and links, refusals, the
//! descriptor's `notes_editable`, and replay.
use super::create::TEMPLATE;
use super::structure_tests::{apply, assert_refused, patched, REPORT, SLIDE_1, SLIDE_2};
use super::*;
use crate::opc_package::{save_patched, PartPatches};

const NOTES_1: &str = "ppt/notesSlides/notesSlide1.xml";
const NOTES_3: &str = "ppt/notesSlides/notesSlide3.xml";
const NOTES_MASTER: &str = "ppt/notesMasters/notesMaster1.xml";
const SLIDE_1_RELS: &str = "ppt/slides/_rels/slide1.xml.rels";
const SLIDE_1_NOTES_LINK: &str = r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide1.xml"/>"#;
/// Slide 1's notes with a bold run, an italic run, a hyperlink run, a slide
/// number field, and a second paragraph with a line break.
const LINKED_NOTES: &str = r#"<a:p><a:r><a:rPr lang="en-US" b="1"/><a:t>Original </a:t></a:r><a:r><a:rPr lang="en-US" i="1"/><a:t>speaker note</a:t></a:r><a:r><a:rPr lang="en-US"/><a:t> cites </a:t></a:r><a:r><a:rPr lang="en-US"><a:hlinkClick r:id="rId3"/></a:rPr><a:t>the source</a:t></a:r><a:r><a:rPr lang="en-US"/><a:t> on slide </a:t></a:r><a:fld id="{B6F15528-21DE-4FAA-801E-634DDDAF4B2B}" type="slidenum"><a:rPr lang="en-US"/><a:t>1</a:t></a:fld></a:p><a:p><a:r><a:rPr lang="en-US"/><a:t>Check the source</a:t></a:r><a:br><a:rPr lang="en-US"/></a:br><a:r><a:rPr lang="en-US"/><a:t>again</a:t></a:r></a:p>"#;
const LINK_RUN: &str =
    r#"<a:r><a:rPr lang="en-US"><a:hlinkClick r:id="rId3"/></a:rPr><a:t>the source</a:t></a:r>"#;
const FIELD: &str = r#"<a:fld id="{B6F15528-21DE-4FAA-801E-634DDDAF4B2B}" type="slidenum"><a:rPr lang="en-US"/><a:t>1</a:t></a:fld>"#;

fn set_notes(part: &str, text: &str) -> SlidesOperation {
    SlidesOperation::SetNotes {
        part: part.into(),
        text: text.into(),
    }
}

fn replace(part: &str, find: &str, replace: &str, occurrence: Option<u32>) -> SlidesOperation {
    SlidesOperation::ReplaceNotesText {
        part: part.into(),
        find: find.into(),
        replace: replace.into(),
        occurrence,
    }
}

fn slide<'a>(document: &'a SlidesDocument, part: &str) -> &'a Slide {
    document
        .descriptor
        .slides
        .iter()
        .find(|slide| slide.part == part)
        .unwrap_or_else(|| panic!("{part} is not listed"))
}

fn xml_of(document: &SlidesDocument, part: &str) -> String {
    Package::open(document.source_bytes(), LIMITS)
        .unwrap()
        .xml(part)
        .unwrap()
        .to_owned()
}

/// REPORT with slide 1's notes relationship removed: the slide has no notes
/// part, and notesSlide1.xml stays in the package unreferenced.
fn without_slide_1_notes() -> Vec<u8> {
    patched(REPORT, &[(SLIDE_1_RELS, SLIDE_1_NOTES_LINK, "")])
}

/// REPORT with no notes at all: its notes slides, notes master and the
/// master's theme removed with every relationship and override naming them.
pub(super) fn without_notes() -> Vec<u8> {
    let package = Package::open(REPORT, LIMITS).unwrap();
    let mut patches: PartPatches = [
        NOTES_1,
        "ppt/notesSlides/_rels/notesSlide1.xml.rels",
        "ppt/notesSlides/notesSlide2.xml",
        "ppt/notesSlides/_rels/notesSlide2.xml.rels",
        NOTES_MASTER,
        "ppt/notesMasters/_rels/notesMaster1.xml.rels",
        "ppt/theme/theme2.xml",
    ]
    .into_iter()
    .map(|part| (part.to_owned(), None))
    .collect();
    for part in [
        "ppt/_rels/presentation.xml.rels",
        SLIDE_1_RELS,
        "ppt/slides/_rels/slide2.xml.rels",
        "[Content_Types].xml",
    ] {
        let xml = without_tags_naming(
            package.xml(part).unwrap(),
            &["notesSlide", "notesMaster", "theme2.xml"],
        );
        patches.insert(part.to_owned(), Some(xml.into_bytes()));
    }
    save_patched(REPORT, &patches).unwrap()
}

/// `xml` without each `Relationship` or `Override` tag that contains one of
/// `names`.
fn without_tags_naming(xml: &str, names: &[&str]) -> String {
    let mut output = String::new();
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        let end = start + rest[start..].find('>').unwrap() + 1;
        let tag = &rest[start..end];
        output.push_str(&rest[..start]);
        let named = names.iter().any(|name| tag.contains(name));
        if !(named && (tag.starts_with("<Relationship ") || tag.starts_with("<Override "))) {
            output.push_str(tag);
        }
        rest = &rest[end..];
    }
    output.push_str(rest);
    output
}

/// REPORT with slide 1's notes replaced by `LINKED_NOTES`, whose link is
/// the notes part's relationship rId3.
pub(super) fn linked_notes() -> Vec<u8> {
    patched(
        REPORT,
        &[
            (
                NOTES_1,
                "<a:p><a:r><a:t>Original speaker note &amp; source context</a:t></a:r></a:p>",
                LINKED_NOTES,
            ),
            (
                "ppt/notesSlides/_rels/notesSlide1.xml.rels",
                "</Relationships>",
                r#"<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/source" TargetMode="External"/></Relationships>"#,
            ),
        ],
    )
}

/// REPORT with slide 1's notes paragraph replaced by `paragraph`.
fn with_notes_paragraph(paragraph: &str) -> Vec<u8> {
    patched(
        REPORT,
        &[(
            NOTES_1,
            "<a:p><a:r><a:t>Original speaker note &amp; source context</a:t></a:r></a:p>",
            paragraph,
        )],
    )
}

/// Neither the slide nor its render lists a notes refusal: why notes are
/// locked is not a preview-fidelity warning.
fn assert_no_notes_warning(document: &SlidesDocument, part: &str) {
    let index = document
        .descriptor
        .slides
        .iter()
        .position(|slide| slide.part == part)
        .unwrap();
    let warnings = document.render(index).unwrap().warnings;
    assert!(
        !warnings
            .iter()
            .any(|warning| warning.to_lowercase().contains("notes")),
        "{warnings:?}"
    );
}

#[test]
fn set_notes_refuses_notes_with_a_hover_link_or_a_line_break() {
    for (paragraph, text) in [
        (
            r#"<a:p><a:r><a:rPr lang="en-US"><a:hlinkMouseOver r:id="" action="ppaction://noaction"/></a:rPr><a:t>Hover note</a:t></a:r></a:p>"#,
            "Hover note",
        ),
        (
            r#"<a:p><a:r><a:rPr lang="en-US"/><a:t>First</a:t></a:r><a:br><a:rPr lang="en-US"/></a:br><a:r><a:rPr lang="en-US"/><a:t>second</a:t></a:r></a:p>"#,
            // Notes read a line break as nothing, so a rewrite of this
            // text would join the words.
            "Firstsecond",
        ),
    ] {
        let deck = with_notes_paragraph(paragraph);
        let document = SlidesDocument::open(deck.clone()).unwrap();
        let first = slide(&document, SLIDE_1);
        assert_eq!(first.notes, text);
        assert!(!first.notes_editable, "{paragraph}");
        assert_refused(
            apply(&deck, vec![set_notes(SLIDE_1, &format!("{text} edited"))]),
            "fields, hyperlinks or line breaks cannot be rewritten",
        );
    }
}

#[test]
fn set_notes_gives_a_slide_without_notes_a_notes_part_that_reopens() {
    let source = SlidesDocument::open(without_slide_1_notes()).unwrap();
    let before = slide(&source, SLIDE_1);
    assert!(before.notes_part.is_none() && before.notes.is_empty());
    assert!(before.notes_editable, "{:?}", before.warnings);
    let (written, receipt) = apply(
        source.source_bytes(),
        vec![set_notes(SLIDE_1, "Added note\nSecond line")],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(
        receipt.verification.checks[0]
            .contains("created notes part ppt/notesSlides/notesSlide3.xml"),
        "{:?}",
        receipt.verification.checks
    );
    // The reopened deck reads the notes from a new part; notesSlide1.xml,
    // still in the package but unreferenced, keeps its name.
    let reopened = SlidesDocument::open(written.source_bytes().to_vec()).unwrap();
    let after = slide(&reopened, SLIDE_1);
    assert_eq!(after.notes_part.as_deref(), Some(NOTES_3));
    assert_eq!(after.notes, "Added note\nSecond line");
    assert!(after.notes_editable);
    assert_eq!(slide(&reopened, SLIDE_2), slide(&source, SLIDE_2));
    // The new part's wiring: back to the slide and to the existing master,
    // a slide relationship to it, and its override.
    assert_eq!(
        receipt.preservation.parts_added,
        ["ppt/notesSlides/_rels/notesSlide3.xml.rels", NOTES_3]
    );
    assert_eq!(
        receipt.preservation.parts_patched,
        ["[Content_Types].xml", SLIDE_1_RELS]
    );
    assert!(receipt.preservation.untouched_parts_byte_identical);
    let notes_rels = xml_of(&written, "ppt/notesSlides/_rels/notesSlide3.xml.rels");
    assert!(notes_rels
        .contains(r#"relationships/notesMaster" Target="../notesMasters/notesMaster1.xml""#));
    assert!(notes_rels.contains(r#"relationships/slide" Target="../slides/slide1.xml""#));
    assert!(xml_of(&written, SLIDE_1_RELS).contains(
        r#"<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide3.xml"/></Relationships>"#
    ));
    assert!(xml_of(&written, "[Content_Types].xml").contains(
        r#"<Override PartName="/ppt/notesSlides/notesSlide3.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml"/>"#
    ));
    // The notes slide holds the master's slide image and notes body, the
    // text in the body.
    let notes = xml_of(&written, NOTES_3);
    assert!(
        notes.contains(r#"<p:ph type="sldImg" idx="2"/>"#),
        "{notes}"
    );
    assert!(
        notes.contains(r#"<p:ph type="body" sz="quarter" idx="3"/>"#),
        "{notes}"
    );
    assert!(notes.contains("<a:t>Second line</a:t>"), "{notes}");
    // Empty notes on a slide without notes are already what it reads.
    let (_, receipt) = apply(source.source_bytes(), vec![set_notes(SLIDE_1, "")]).unwrap();
    assert!(!receipt.verification.passed);
}

#[test]
fn a_deck_without_a_notes_master_gets_the_templates_once() {
    let bare = without_notes();
    let source = SlidesDocument::open(bare.clone()).unwrap();
    assert!(source
        .descriptor
        .slides
        .iter()
        .all(|slide| slide.notes_part.is_none() && slide.notes_editable));
    let (written, receipt) = apply(
        &bare,
        vec![
            set_notes(SLIDE_1, "First notes"),
            set_notes(SLIDE_2, "Second notes"),
        ],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(receipt.verification.checks[0].contains(
        "the template's notes master as ppt/notesMasters/notesMaster1.xml with theme ppt/theme/theme2.xml"
    ));
    assert!(!receipt.verification.checks[1].contains("notes master"));
    let reopened = SlidesDocument::open(written.source_bytes().to_vec()).unwrap();
    assert_eq!(slide(&reopened, SLIDE_1).notes, "First notes");
    assert_eq!(slide(&reopened, SLIDE_2).notes, "Second notes");
    assert_eq!(
        receipt.preservation.parts_added,
        [
            "ppt/notesMasters/_rels/notesMaster1.xml.rels",
            NOTES_MASTER,
            "ppt/notesSlides/_rels/notesSlide1.xml.rels",
            "ppt/notesSlides/_rels/notesSlide2.xml.rels",
            NOTES_1,
            "ppt/notesSlides/notesSlide2.xml",
            "ppt/theme/theme2.xml",
        ]
    );
    // The master and its theme are the creation template's, byte for byte,
    // and both notes slides use the one master.
    let template = Package::open(TEMPLATE, LIMITS).unwrap();
    for (part, template_part) in [
        (NOTES_MASTER, NOTES_MASTER),
        ("ppt/theme/theme2.xml", "ppt/theme/theme2.xml"),
    ] {
        assert_eq!(xml_of(&written, part), template.xml(template_part).unwrap());
    }
    assert!(
        xml_of(&written, "ppt/notesMasters/_rels/notesMaster1.xml.rels")
            .contains(r#"relationships/theme" Target="../theme/theme2.xml""#)
    );
    for notes in [NOTES_1, "ppt/notesSlides/notesSlide2.xml"] {
        assert!(xml_of(&written, &xml::relationship_part(notes))
            .contains(r#"Target="../notesMasters/notesMaster1.xml""#));
    }
    // The presentation reaches the master and lists it right after the
    // slide masters, as the schema orders them.
    assert!(xml_of(&written, "ppt/_rels/presentation.xml.rels").contains(
        r#"<Relationship Id="rId10" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesMaster" Target="notesMasters/notesMaster1.xml"/>"#
    ));
    assert!(xml_of(&written, "ppt/presentation.xml").contains(
        r#"</p:sldMasterIdLst><p:notesMasterIdLst><p:notesMasterId r:id="rId10"/></p:notesMasterIdLst><p:sldIdLst>"#
    ));
    let content_types = xml_of(&written, "[Content_Types].xml");
    for (part, kind) in [
        (NOTES_MASTER, "presentationml.notesMaster+xml"),
        ("ppt/theme/theme2.xml", "theme+xml"),
        (NOTES_1, "presentationml.notesSlide+xml"),
    ] {
        assert!(
            content_types.contains(&format!(
                r#"<Override PartName="/{part}" ContentType="application/vnd.openxmlformats-officedocument.{kind}"/>"#
            )),
            "{part}"
        );
    }
    // insert_slide with notes adds the master the same way.
    let (inserted, receipt) = apply(
        &bare,
        vec![SlidesOperation::InsertSlide {
            layout_part: "ppt/slideLayouts/slideLayout6.xml".into(),
            after: Some(SLIDE_1.into()),
            title: Some("Appendix".into()),
            body: Vec::new(),
            notes: Some("Appendix notes".into()),
        }],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(receipt.verification.checks[0].contains("the template's notes master"));
    assert_eq!(
        slide(&inserted, "ppt/slides/slide3.xml").notes,
        "Appendix notes"
    );
}

#[test]
fn notes_a_deck_cannot_hold_refuse_atomically() {
    // A notes master with no notes body, and a presentation that lists a
    // notes master it does not reach.
    let no_body = patched(
        &without_slide_1_notes(),
        &[(
            NOTES_MASTER,
            r#"<p:ph type="body" sz="quarter" idx="3"/>"#,
            r#"<p:ph type="hdr" sz="quarter" idx="3"/>"#,
        )],
    );
    let unreached = patched(
        &without_notes(),
        &[(
            "ppt/presentation.xml",
            "</p:sldMasterIdLst>",
            r#"</p:sldMasterIdLst><p:notesMasterIdLst><p:notesMasterId r:id="rId99"/></p:notesMasterIdLst>"#,
        )],
    );
    for (deck, reason) in [
        (no_body, "notes master has no notes body placeholder"),
        (
            unreached,
            "lists a notes master its relationships do not reach",
        ),
    ] {
        let document = SlidesDocument::open(deck.clone()).unwrap();
        let first = slide(&document, SLIDE_1);
        assert!(!first.notes_editable);
        // Why is the refusal's to say, not a preview warning.
        assert_no_notes_warning(&document, SLIDE_1);
        // An edit before it in the same transaction is not written either.
        let title = first.shapes[0].anchor.clone();
        assert_refused(
            apply(
                &deck,
                vec![
                    SlidesOperation::SetText {
                        anchor: title,
                        text: "Retitled".into(),
                    },
                    set_notes(SLIDE_1, "Notes"),
                ],
            ),
            reason,
        );
    }
}

#[test]
fn replace_notes_text_keeps_a_hyperlink_run_and_fields() {
    let deck = linked_notes();
    let source = SlidesDocument::open(deck.clone()).unwrap();
    let first = slide(&source, SLIDE_1);
    assert_eq!(
        first.notes,
        "Original speaker note cites the source on slide 1\nCheck the sourceagain"
    );
    // Plain text would drop the link and the field.
    assert!(!first.notes_editable);
    assert_no_notes_warning(&source, SLIDE_1);
    assert_refused(
        apply(&deck, vec![set_notes(SLIDE_1, "Flattened")]),
        "fields, hyperlinks or line breaks cannot be rewritten as plain text; replace_notes_text edits their text in place",
    );
    let (written, receipt) = apply(
        &deck,
        vec![replace(SLIDE_1, "the source", "the filing", Some(1))],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert!(receipt.verification.checks[0]
        .contains("replaced match 1 of 2 in ppt/notesSlides/notesSlide1.xml"));
    let notes = xml_of(&written, NOTES_1);
    assert!(
        notes.contains(&LINK_RUN.replace("the source", "the filing")),
        "{notes}"
    );
    assert!(notes.contains(FIELD), "{notes}");
    assert_eq!(receipt.preservation.parts_patched, [NOTES_1]);
    assert_eq!(
        slide(&written, SLIDE_1).notes,
        "Original speaker note cites the filing on slide 1\nCheck the sourceagain"
    );
    // The second match is in the second paragraph.
    let (written, _) = apply(
        &deck,
        vec![replace(SLIDE_1, "the source", "the filing", Some(2))],
    )
    .unwrap();
    assert!(xml_of(&written, NOTES_1).contains(LINK_RUN));
    assert_eq!(
        slide(&written, SLIDE_1).notes,
        "Original speaker note cites the source on slide 1\nCheck the filingagain"
    );
}

#[test]
fn a_match_across_runs_keeps_the_first_runs_formatting() {
    let deck = linked_notes();
    let (written, receipt) = apply(
        &deck,
        vec![replace(SLIDE_1, "Original speaker", "Revised spoken", None)],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    // The bold run takes the replacement; the italic run keeps what the
    // match left of it. Both runs stay.
    assert!(xml_of(&written, NOTES_1).contains(
        r#"<a:r><a:rPr lang="en-US" b="1"/><a:t>Revised spoken</a:t></a:r><a:r><a:rPr lang="en-US" i="1"/><a:t> note</a:t></a:r>"#
    ));
    // A match that takes a run's whole text leaves the run, emptied.
    let (written, _) = apply(
        &deck,
        vec![replace(SLIDE_1, "Original speaker note", "Note", None)],
    )
    .unwrap();
    assert!(xml_of(&written, NOTES_1).contains(
        r#"<a:r><a:rPr lang="en-US" b="1"/><a:t>Note</a:t></a:r><a:r><a:rPr lang="en-US" i="1"/><a:t></a:t></a:r>"#
    ));
    assert_eq!(
        slide(&written, SLIDE_1).notes,
        "Note cites the source on slide 1\nCheck the sourceagain"
    );
}

#[test]
fn replace_notes_text_refuses_what_it_cannot_keep() {
    let deck = linked_notes();
    for (operation, quoted) in [
        (
            replace(SLIDE_1, "slide 1", "page 1", None),
            "touches a field",
        ),
        (
            replace(SLIDE_1, "cites the", "quotes a", None),
            "spans a hyperlink and other text",
        ),
        (
            replace(SLIDE_1, "sourceagain", "source", None),
            "crosses a line break",
        ),
        (replace(SLIDE_1, "the source", "x", None), "occurs 2 times"),
        (
            replace(SLIDE_1, "the source", "x", Some(3)),
            "occurs only 2 times",
        ),
        (replace(SLIDE_1, "absent", "x", None), "is not in the text"),
        (
            replace(SLIDE_1, "note\nCheck", "x", None),
            "within one paragraph",
        ),
        (
            replace(SLIDE_1, "note", "a\nb", None),
            "within one paragraph",
        ),
        (replace(SLIDE_1, "", "x", None), "needs text to find"),
        (replace(SLIDE_1, "note", "x", Some(0)), "1-based"),
        (
            replace(SLIDE_1, "note", "\u{7}", None),
            "control characters",
        ),
    ] {
        assert_refused(apply(&deck, vec![operation]), quoted);
    }
    // A hover link counts as a link: "cites the" spans it and plain text.
    let hover = patched(
        &deck,
        &[(
            NOTES_1,
            r#"<a:hlinkClick r:id="rId3"/>"#,
            r#"<a:hlinkMouseOver r:id="rId3"/>"#,
        )],
    );
    assert_refused(
        apply(
            &hover,
            vec![replace(SLIDE_1, "cites the", "quotes a", None)],
        ),
        "spans a hyperlink and other text",
    );
    // Text outside a direct run or field (an equation's fallback run inside
    // mc:AlternateContent) could not keep its place, so the paragraph refuses.
    let stray = with_notes_paragraph(
        r#"<a:p><a:r><a:rPr lang="en-US"/><a:t>Formula </a:t></a:r><mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main" Requires="a14"><a14:m/></mc:Choice><mc:Fallback><a:r><a:rPr lang="en-US"/><a:t>x+1</a:t></a:r></mc:Fallback></mc:AlternateContent></a:p>"#,
    );
    assert_eq!(
        slide(&SlidesDocument::open(stray.clone()).unwrap(), SLIDE_1).notes,
        "Formula x+1"
    );
    assert_refused(
        apply(&stray, vec![replace(SLIDE_1, "Formula", "Equation", None)]),
        "holds text outside its runs and fields",
    );
    assert_refused(
        apply(
            &without_slide_1_notes(),
            vec![replace(SLIDE_1, "note", "x", None)],
        ),
        "has no speaker notes",
    );
    let error = apply(
        &deck,
        vec![replace("ppt/slides/slide9.xml", "note", "x", None)],
    )
    .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor);
    // One refused replacement refuses the transaction.
    assert_refused(
        apply(
            &deck,
            vec![
                replace(SLIDE_1, "the source", "the filing", Some(1)),
                replace(SLIDE_1, "slide 1", "page 1", None),
            ],
        ),
        "touches a field",
    );
    // Replacing a match with itself changes nothing.
    let (_, receipt) = apply(&deck, vec![replace(SLIDE_1, "note", "note", None)]).unwrap();
    assert!(!receipt.verification.passed);
}

#[test]
fn notes_transactions_replay_to_identical_bytes() {
    let base = without_notes();
    let document = SlidesDocument::open(base.clone()).unwrap();
    let transaction = SlidesTransaction {
        base_revision: document.revision().clone(),
        actor: Some("Notes test".into()),
        edits: vec![
            set_notes(SLIDE_2, "Draft notes for review"),
            replace(SLIDE_2, "Draft", "Final", None),
        ],
    };
    let (first, receipt) = document.apply(&transaction).unwrap();
    let (second, _) = document.apply(&transaction).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(first.source_bytes(), second.source_bytes());
    assert_eq!(slide(&first, SLIDE_2).notes, "Final notes for review");
    let replayed = verify_slides_transaction(base, &transaction, first.source_bytes()).unwrap();
    assert_eq!(replayed.output_revision, receipt.output_revision);
    // Slides recorded before notes_editable existed still deserialize.
    let mut wire = serde_json::to_value(&receipt.after[0]).unwrap();
    wire.as_object_mut().unwrap().remove("notes_editable");
    let old: Slide = serde_json::from_value(wire).unwrap();
    assert!(!old.notes_editable);
}
