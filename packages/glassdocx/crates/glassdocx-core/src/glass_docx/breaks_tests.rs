//! `insert_break` and `set_page_setup`'s `section` over created documents,
//! the sections corpus and hand-built packages: what each break writes,
//! how the sections either side of a section break read, and what refuses.

use super::super::package::{self, PartPatches};
use super::super::{
    DocxAnchor, DocxBreakKind, DocxCreateSpec, DocxDocument, DocxEditReceipt, DocxHeaderFooterKind,
    DocxNewParagraph, DocxOperation, DocxOrientation, DocxPageMargins, DocxPageSetup, DocxSection,
    DocxSectionStart, DocxTransaction,
};
use DocxBreakKind::{
    Column, Page, SectionContinuous, SectionEvenPage, SectionNextPage, SectionOddPage,
};

const MAIN: &str = "word/document.xml";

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

fn with_body(doc: &DocxDocument, body: &str) -> DocxDocument {
    let xml = xml(doc, MAIN);
    let start = xml.find("<w:body>").unwrap() + "<w:body>".len();
    let end = xml.find("</w:body>").unwrap();
    let patches: PartPatches = [(
        MAIN.to_string(),
        Some(format!("{}{body}{}", &xml[..start], &xml[end..]).into_bytes()),
    )]
    .into_iter()
    .collect();
    DocxDocument::open(package::save_patched(doc.source_bytes(), &patches).unwrap()).unwrap()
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

fn apply(doc: &DocxDocument, edits: Vec<DocxOperation>) -> DocxDocument {
    apply_as(doc, edits, false).0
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

fn at(doc: &DocxDocument, starts: &str, offset: usize, kind: DocxBreakKind) -> DocxOperation {
    DocxOperation::InsertBreak {
        anchor: anchor_of(doc, starts),
        offset,
        kind,
    }
}

fn main_texts(doc: &DocxDocument) -> Vec<String> {
    doc.descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == MAIN)
        .map(|paragraph| paragraph.runs.iter().map(|run| run.text.as_str()).collect())
        .collect()
}

/// Each section's start, page, first-page switch and the header and
/// footer parts it draws, with the section each is inherited from.
type Drawn = (
    DocxSectionStart,
    DocxPageSetup,
    bool,
    Vec<(Option<String>, Option<usize>)>,
);

fn drawn(section: &DocxSection) -> Drawn {
    (
        section.start,
        section.page.clone(),
        section.title_page,
        section
            .headers
            .iter()
            .chain(&section.footers)
            .map(|slot| (slot.part.clone(), slot.inherited_from))
            .collect(),
    )
}

/// The parts drawn, whoever declares them.
fn parts_drawn(section: &DocxSection) -> Vec<Option<String>> {
    drawn(section).3.into_iter().map(|(part, _)| part).collect()
}

fn paragraph_range(section: &DocxSection) -> (Option<usize>, Option<usize>) {
    (
        section.first_paragraph_ordinal,
        section.last_paragraph_ordinal,
    )
}

#[test]
fn a_page_break_reads_as_a_newline_and_one_more_explicit_page_break() {
    let doc = created(&["Before after", "Next"]);
    let (edited, receipt) = apply_as(&doc, vec![at(&doc, "Before", 6, Page)], false);
    assert_eq!(main_texts(&edited), ["Before\n after", "Next"]);
    let paragraph = &edited.descriptor().paragraphs[0];
    assert_eq!(paragraph.explicit_page_breaks, 1);
    assert_eq!(edited.descriptor().structure.explicit_page_break_count, 1);
    let saved = xml(&edited, MAIN);
    assert!(
        saved.contains(r#"<w:r><w:br w:type="page"/></w:r>"#),
        "{saved}"
    );
    assert_eq!(receipt.steps[0].op, "insert_break");
    assert!(receipt.steps[0].detail.contains("a page break"));
    // The page break is not a line break: rewriting the paragraph's text
    // would lose it, so that is refused, while typing away from it works.
    let refused = refuse(
        &edited,
        vec![DocxOperation::SetParagraphText {
            anchor: anchor_of(&edited, "Before"),
            text: "Before\n after".into(),
        }],
        false,
    );
    assert!(refused.contains("a page break"), "{refused}");
    let typed = apply(
        &edited,
        vec![DocxOperation::InsertText {
            anchor: anchor_of(&edited, "Before"),
            offset: 0,
            text: "Just ".into(),
            after_objects: None,
        }],
    );
    assert_eq!(main_texts(&typed)[0], "Just Before\n after");
    assert_eq!(typed.descriptor().paragraphs[0].explicit_page_breaks, 1);
}

#[test]
fn a_column_break_keeps_the_face_and_is_no_page_break() {
    let doc = with_body(
        &created(&["x"]),
        r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Left column</w:t></w:r></w:p><w:sectPr><w:cols w:num="2" w:space="720"/></w:sectPr>"#,
    );
    let edited = apply(&doc, vec![at(&doc, "Left", 4, Column)]);
    assert_eq!(main_texts(&edited), ["Left\n column"]);
    assert_eq!(edited.descriptor().paragraphs[0].explicit_page_breaks, 0);
    let saved = xml(&edited, MAIN);
    assert!(
        saved.contains(
            r#"<w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">Left</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:br w:type="column"/></w:r><w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve"> column</w:t></w:r>"#
        ),
        "{saved}"
    );
}

/// Ctrl+Enter then typing: the text lands right after the break run,
/// beside it rather than in it, and the break stays one break.
#[test]
fn typing_right_after_a_mid_paragraph_break_keeps_the_break() {
    for (kind, tracked) in [(Page, false), (Column, false), (Page, true), (Column, true)] {
        let case = format!("{kind:?}, tracked {tracked}");
        let doc = created(&["Before after"]);
        let broken = apply_as(&doc, vec![at(&doc, "Before", 6, kind)], tracked).0;
        let typed = apply_as(
            &broken,
            vec![DocxOperation::InsertText {
                anchor: anchor_of(&broken, "Before"),
                offset: 7,
                text: "Next".into(),
                after_objects: None,
            }],
            tracked,
        )
        .0;
        assert_eq!(main_texts(&typed), ["Before\nNext after"], "{case}");
        let saved = xml(&typed, MAIN);
        assert_eq!(saved.matches("<w:br ").count(), 1, "{case}: {saved}");
        assert!(
            saved.find("<w:br ").unwrap() < saved.find(">Next<").unwrap(),
            "{case}: {saved}"
        );
        let pages = usize::from(kind == Page);
        assert_eq!(
            typed.descriptor().paragraphs[0].explicit_page_breaks,
            pages,
            "{case}"
        );
    }
    // Only a break is let be: text after a run that opens a field would
    // land inside the field's instruction, so that still refuses.
    let field = with_body(
        &created(&["x"]),
        r#"<w:p><w:r><w:t xml:space="preserve">Date </w:t><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> DATE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>today</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
    );
    let refused = refuse(
        &field,
        vec![DocxOperation::InsertText {
            anchor: anchor_of(&field, "Date"),
            offset: 5,
            text: "Next".into(),
            after_objects: None,
        }],
        false,
    );
    assert!(refused.contains("a complex field character"), "{refused}");
}

#[test]
fn a_tracked_page_break_is_an_insertion_that_accepts_and_rejects() {
    let doc = created(&["Before after"]);
    let (edited, receipt) = apply_as(&doc, vec![at(&doc, "Before", 6, Page)], true);
    assert!(receipt.steps[0].tracked);
    let saved = xml(&edited, MAIN);
    let insertion = saved.find(r#"w:author="Author""#).expect("an insertion");
    assert!(
        saved[..insertion].ends_with("<w:ins w:id=\"1\" "),
        "{saved}"
    );
    assert!(saved[insertion..].starts_with(
        r#"w:author="Author" w:date="2026-09-29T00:00:00Z"><w:r><w:br w:type="page"/></w:r></w:ins>"#
    ));
    let run = &edited.descriptor().paragraphs[0].runs[1];
    assert_eq!(run.text, "\n");
    assert!(run.change.is_some());

    let accepted = apply(
        &edited,
        vec![DocxOperation::AcceptChanges {
            scope: None,
            by_author: None,
        }],
    );
    assert_eq!(main_texts(&accepted), ["Before\n after"]);
    assert_eq!(accepted.descriptor().paragraphs[0].explicit_page_breaks, 1);
    assert!(!xml(&accepted, MAIN).contains("<w:ins "));
    let rejected = apply(
        &edited,
        vec![DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        }],
    );
    assert_eq!(main_texts(&rejected), ["Before after"]);
    assert_eq!(rejected.descriptor().paragraphs[0].explicit_page_breaks, 0);
    assert!(!xml(&rejected, MAIN).contains("w:br"));
}

/// ECMA-376 17.10.5: a section with no reference of its own draws the
/// nearest earlier section's. The break moves the references to the new
/// section, so the one after it draws the same parts by inheritance, as
/// Word's Link to Previous does; every later section reads as before.
#[test]
fn a_section_break_keeps_the_page_and_headers_on_both_sides() {
    let doc = fixture("sections.docx");
    let before = doc.sections().unwrap();
    assert_eq!(before.len(), 3);
    let edited = apply(
        &doc,
        vec![at(&doc, "Section one, page two", 16, SectionContinuous)],
    );
    let after = edited.sections().unwrap();
    assert_eq!(after.len(), 4);
    let texts = main_texts(&edited);
    assert_eq!(texts[3], "Section one, pag");
    assert!(texts[4].starts_with("e two: an even page"), "{texts:?}");
    assert_eq!(texts.len(), main_texts(&doc).len() + 1);
    assert_eq!(paragraph_range(&after[0]), (Some(0), Some(3)));
    assert_eq!(paragraph_range(&after[1]), (Some(4), Some(7)));

    // The new section is the old one, references and all.
    assert_eq!(drawn(&after[0]), drawn(&before[0]));
    assert!(after[0]
        .headers
        .iter()
        .all(|slot| slot.inherited_from.is_none()));
    // The one after starts as asked and draws the same headers, inherited.
    let (start, page, title_page, _) = drawn(&after[1]);
    assert_eq!(start, DocxSectionStart::Continuous);
    assert_eq!((&page, title_page), (&before[0].page, true));
    assert_eq!(parts_drawn(&after[1]), parts_drawn(&before[0]));
    assert!(after[1]
        .headers
        .iter()
        .all(|slot| slot.inherited_from == Some(0)));
    // Later sections are untouched, one ordinal on; section two still
    // inherits its headers from the first section that declares them.
    for (old, new) in before[1..].iter().zip(&after[2..]) {
        assert_eq!(parts_drawn(new), parts_drawn(old));
        assert_eq!((new.start, &new.page), (old.start, &old.page));
    }
    assert_eq!(after[2].headers[0].inherited_from, Some(0));
    // The first half's mark holds a copy of the section's properties; the
    // original keeps its page and takes the start.
    let saved = xml(&edited, MAIN);
    assert!(saved.contains(
        r#"<w:sectPr><w:headerReference w:type="default" r:id="rId9"/><w:headerReference w:type="first" r:id="rId10"/><w:headerReference w:type="even" r:id="rId11"/><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1800" w:bottom="1440" w:left="1800" w:header="720" w:footer="720" w:gutter="0"/><w:cols w:space="720"/><w:titlePg/><w:docGrid w:linePitch="360"/></w:sectPr></w:pPr><w:r><w:t xml:space="preserve">Section one, pag</w:t></w:r></w:p>"#
    ), "{saved}");
    assert_eq!(saved.matches(r#"r:id="rId9""#).count(), 1);
    assert!(saved
        .contains(r#"<w:sectPr><w:type w:val="continuous"/><w:pgSz w:w="12240" w:h="15840"/>"#));
}

#[test]
fn a_section_break_governed_by_the_body_properties_copies_them() {
    let doc = fixture("sections.docx");
    let before = doc.sections().unwrap();
    let edited = apply(
        &doc,
        vec![at(&doc, "Closing paragraph", 7, SectionNextPage)],
    );
    let after = edited.sections().unwrap();
    assert_eq!(after.len(), 4);
    assert_eq!(drawn(&after[2]), drawn(&before[2]));
    assert_eq!(after[2].start, DocxSectionStart::Continuous);
    assert_eq!(after[3].start, DocxSectionStart::NextPage);
    assert_eq!(after[3].page, before[2].page);
    assert_eq!(parts_drawn(&after[3]), parts_drawn(&before[2]));
    assert_eq!(after[3].footers[0].inherited_from, Some(2));
    let saved = xml(&edited, MAIN);
    // The body keeps its attributes and its page; its reference and start
    // moved to the copy.
    assert!(saved.contains(
        r#"<w:sectPr w:rsidR="00FC693F" w:rsidRPr="0006063C" w:rsidSect="00034616"><w:type w:val="nextPage"/><w:pgSz w:w="12240" w:h="20160"/>"#
    ));
    assert_eq!(
        saved
            .matches(r#"<w:footerReference w:type="default" r:id="rId12"/>"#)
            .count(),
        1
    );
    assert_eq!(saved.matches(r#"<w:type w:val="continuous"/>"#).count(), 1);
}

/// A paragraph whose own mark ends its section: the second half keeps
/// that mark and the section's other properties, the first half ends the
/// new section.
#[test]
fn a_section_break_in_the_paragraph_that_ends_a_section() {
    let doc = with_body(
        &created(&["x"]),
        concat!(
            r#"<w:p><w:pPr><w:jc w:val="center"/><w:sectPr><w:type w:val="evenPage"/><w:pgSz w:w="11906" w:h="16838"/><w:sectPrChange w:id="7" w:author="A"><w:sectPr/></w:sectPrChange></w:sectPr></w:pPr><w:r><w:t>Ends one here</w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:t>Two</w:t></w:r></w:p><w:sectPr/>"#
        ),
    );
    let edited = apply(&doc, vec![at(&doc, "Ends", 8, SectionOddPage)]);
    assert_eq!(main_texts(&edited), ["Ends one", " here", "Two"]);
    let sections = edited.sections().unwrap();
    assert_eq!(
        sections
            .iter()
            .map(|section| (section.start, paragraph_range(section)))
            .collect::<Vec<_>>(),
        [
            (DocxSectionStart::EvenPage, (Some(0), Some(0))),
            (DocxSectionStart::OddPage, (Some(1), Some(1))),
            (DocxSectionStart::NextPage, (Some(2), Some(2))),
        ]
    );
    assert_eq!(sections[0].page, sections[1].page);
    let saved = xml(&edited, MAIN);
    // The copy leaves the revision history with the original mark.
    assert!(saved.contains(
        r#"<w:p><w:pPr><w:jc w:val="center"/><w:sectPr><w:type w:val="evenPage"/><w:pgSz w:w="11906" w:h="16838"/></w:sectPr></w:pPr><w:r><w:t xml:space="preserve">Ends one</w:t></w:r></w:p><w:p><w:pPr><w:jc w:val="center"/><w:sectPr><w:type w:val="oddPage"/><w:pgSz w:w="11906" w:h="16838"/><w:sectPrChange w:id="7" w:author="A"><w:sectPr/></w:sectPrChange></w:sectPr></w:pPr>"#
    ), "{saved}");
}

#[test]
fn every_section_kind_sets_the_start_of_the_section_after_it() {
    for (kind, start) in [
        (SectionNextPage, DocxSectionStart::NextPage),
        (SectionContinuous, DocxSectionStart::Continuous),
        (SectionEvenPage, DocxSectionStart::EvenPage),
        (SectionOddPage, DocxSectionStart::OddPage),
    ] {
        let doc = created(&["One", "Two"]);
        let edited = apply(&doc, vec![at(&doc, "Two", 0, kind)]);
        let sections = edited.sections().unwrap();
        assert_eq!(main_texts(&edited), ["One", "", "Two"]);
        assert_eq!(
            sections
                .iter()
                .map(|section| (section.start, paragraph_range(section)))
                .collect::<Vec<_>>(),
            [
                (DocxSectionStart::NextPage, (Some(0), Some(1))),
                (start, (Some(2), Some(2)))
            ],
            "{kind:?}"
        );
        assert_eq!(sections[0].page, sections[1].page);
    }
}

#[test]
fn breaks_refuse_where_word_would_not_put_them() {
    let doc = created(&["Body text"]);
    let tracked = refuse(&doc, vec![at(&doc, "Body", 4, SectionNextPage)], true);
    assert!(
        tracked.contains("not recorded as a tracked change"),
        "{tracked}"
    );
    // A section break is its transaction's only section edit.
    for other in [
        at(&doc, "Body", 2, SectionContinuous),
        DocxOperation::SetPageSetup {
            setup: DocxPageSetup {
                orientation: Some(DocxOrientation::Landscape),
                ..DocxPageSetup::default()
            },
            section: None,
        },
    ] {
        let refused = refuse(
            &doc,
            vec![at(&doc, "Body", 4, SectionNextPage), other],
            false,
        );
        assert!(refused.contains("only section edit"), "{refused}");
    }
    // A page break may share one with it.
    let both = apply(
        &doc,
        vec![
            at(&doc, "Body", 4, Page),
            DocxOperation::SetPageSetup {
                setup: DocxPageSetup {
                    orientation: Some(DocxOrientation::Landscape),
                    ..DocxPageSetup::default()
                },
                section: None,
            },
        ],
    );
    assert_eq!(main_texts(&both), ["Body\n text"]);
    // A caret offset needs the revision it was read from.
    let unguarded = doc
        .apply(&DocxTransaction {
            base_revision: None,
            ..transaction(&doc, vec![at(&doc, "Body", 4, Page)], false)
        })
        .unwrap_err();
    assert!(unguarded.contains("require base_revision"), "{unguarded}");
    let past = refuse(&doc, vec![at(&doc, "Body", 10, Page)], false);
    assert!(past.contains("exceeds"), "{past}");

    // A section break copies the section's properties; a body with none
    // has nothing to copy, while a page break needs none.
    let bare = with_body(
        &created(&["x"]),
        "<w:p><w:r><w:t>No properties</w:t></w:r></w:p>",
    );
    let refused = refuse(&bare, vec![at(&bare, "No", 2, SectionNextPage)], false);
    assert!(
        refused.contains("declares no section properties"),
        "{refused}"
    );
    assert_eq!(
        main_texts(&apply(&bare, vec![at(&bare, "No", 2, Page)])),
        ["No\n properties"]
    );

    // Not in a table cell, a header or a text box.
    let report = fixture("report.docx");
    let cell = report
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.in_table && !paragraph.text.is_empty())
        .unwrap()
        .anchor
        .clone();
    let refused = refuse(
        &report,
        vec![DocxOperation::InsertBreak {
            anchor: cell,
            offset: 0,
            kind: Page,
        }],
        false,
    );
    assert!(refused.contains("table cell"), "{refused}");
    let sections = fixture("sections.docx");
    let header = sections
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.anchor.part != MAIN && !paragraph.text.is_empty())
        .unwrap()
        .anchor
        .clone();
    let refused = refuse(
        &sections,
        vec![DocxOperation::InsertBreak {
            anchor: header,
            offset: 0,
            kind: SectionNextPage,
        }],
        false,
    );
    assert!(refused.contains("main document"), "{refused}");
    let boxed = fixture("nested-textbox.docx");
    let inner = boxed
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.parent_paragraph_id.is_some() && !paragraph.text.is_empty())
        .unwrap()
        .anchor
        .clone();
    let refused = refuse(
        &boxed,
        vec![DocxOperation::InsertBreak {
            anchor: inner,
            offset: 0,
            kind: Page,
        }],
        false,
    );
    assert!(refused.contains("text box"), "{refused}");
}

/// Old rows (`setup` alone) change every section; `section` changes only
/// that one, which `sections` inspection reads back.
#[test]
fn page_setup_for_one_section_changes_only_that_section() {
    let doc = fixture("sections.docx");
    let before = doc.sections().unwrap();
    let margins = DocxPageMargins {
        top_twips: 720,
        right_twips: 720,
        bottom_twips: 720,
        left_twips: 720,
    };
    let setup = DocxPageSetup {
        margins: Some(margins),
        ..DocxPageSetup::default()
    };
    let (edited, receipt) = apply_as(
        &doc,
        vec![DocxOperation::SetPageSetup {
            setup: setup.clone(),
            section: Some(1),
        }],
        false,
    );
    assert_eq!(receipt.steps[0].op, "set_page_setup");
    let after = edited.sections().unwrap();
    assert_eq!(after[1].page.margins, Some(margins));
    assert_eq!(after[1].page.size, before[1].page.size);
    assert_eq!(after[0], before[0]);
    assert_eq!(after[2], before[2]);

    let row: DocxOperation =
        serde_json::from_str(r#"{"op":"set_page_setup","setup":{"margins":{"top_twips":720,"right_twips":720,"bottom_twips":720,"left_twips":720}}}"#)
            .unwrap();
    assert_eq!(
        row,
        DocxOperation::SetPageSetup {
            setup: setup.clone(),
            section: None
        }
    );
    // Serialized without `section`, as every row before it was.
    assert!(!serde_json::to_string(&row).unwrap().contains("section"));
    let every = apply(&doc, vec![row]).sections().unwrap();
    assert!(every
        .iter()
        .all(|section| section.page.margins == Some(margins)));

    let refused = refuse(
        &doc,
        vec![DocxOperation::SetPageSetup {
            setup: setup.clone(),
            section: Some(3),
        }],
        false,
    );
    assert!(
        refused.contains("section 3 has no section properties"),
        "{refused}"
    );
    let unguarded = doc
        .apply(&DocxTransaction {
            base_revision: None,
            ..transaction(
                &doc,
                vec![DocxOperation::SetPageSetup {
                    setup,
                    section: Some(1),
                }],
                false,
            )
        })
        .unwrap_err();
    assert!(unguarded.contains("require base_revision"), "{unguarded}");
}

/// Each section's start, and per header and footer variant the section it
/// is inherited from and the text it draws: what Word's and GlassDocx's
/// section breaks are compared by, since part names differ.
type Inheritance = Vec<(DocxSectionStart, Vec<(Option<usize>, String)>)>;

fn inheritance(doc: &DocxDocument) -> Inheritance {
    doc.sections()
        .unwrap()
        .iter()
        .map(|section| {
            (
                section.start,
                section
                    .headers
                    .iter()
                    .chain(&section.footers)
                    .map(|slot| (slot.inherited_from, slot.text.clone()))
                    .collect(),
            )
        })
        .collect()
}

/// Word's own breaks (`native-word/break-*.docx`: Word for Mac 16.113.2,
/// scripted, 2026-09-29; the README says how). A tracked page break is the
/// author's insertion around a run holding only `w:br w:type="page"`, the
/// shape `insert_break` writes. A continuous section break leaves the
/// header and footer references on the new section before it, puts
/// `w:type` on the section after it, which inherits them, and holds the
/// break in an empty paragraph, as a section break at a paragraph's start
/// does here.
#[test]
fn word_writes_breaks_in_the_shapes_insert_break_writes() {
    let word = fixture("native-word/break-page-tracked.docx");
    let saved = xml(&word, MAIN);
    let run = r#"><w:r><w:br w:type="page"/></w:r></w:ins>"#;
    let found = saved.find(run).expect("Word's tracked page break");
    assert!(saved[..found]
        .rfind("<w:ins ")
        .is_some_and(|ins| !saved[ins + 1..found].contains('<')));
    let broken = word
        .descriptor()
        .paragraphs
        .iter()
        .flat_map(|paragraph| &paragraph.runs)
        .find(|run| run.text == "\n")
        .unwrap();
    assert!(broken.change.is_some());
    let doc = created(&["Alpha paragraph text."]);
    let (ours, _) = apply_as(&doc, vec![at(&doc, "Alpha", 6, Page)], true);
    assert!(xml(&ours, MAIN).contains(run));

    // Word's source: two paragraphs under a default header and footer.
    let word = fixture("native-word/break-section-continuous.docx");
    let base = created(&["Alpha paragraph text.", "Bravo paragraph text."]);
    let with_headers = apply(
        &base,
        [
            (DocxHeaderFooterKind::Header, "ORACLE default header"),
            (DocxHeaderFooterKind::Footer, "ORACLE footer"),
        ]
        .into_iter()
        .map(|(kind, text)| DocxOperation::SetHeaderFooter {
            kind,
            text: text.into(),
            page_number: false,
            alignment: None,
            variant: Default::default(),
            section: None,
            lines: Vec::new(),
            page_count: false,
        })
        .collect(),
    );
    let ours = apply(
        &with_headers,
        vec![at(&with_headers, "Alpha", 0, SectionContinuous)],
    );
    assert_eq!(main_texts(&ours), main_texts(&word));
    assert_eq!(
        main_texts(&word),
        ["", "Alpha paragraph text.", "Bravo paragraph text."]
    );
    assert_eq!(inheritance(&ours), inheritance(&word));
    assert_eq!(
        inheritance(&word)
            .iter()
            .map(|(start, slots)| (*start, slots[0].clone()))
            .collect::<Vec<_>>(),
        [
            (
                DocxSectionStart::NextPage,
                (None, "ORACLE default header".to_string())
            ),
            (
                DocxSectionStart::Continuous,
                (Some(0), "ORACLE default header".to_string())
            ),
        ]
    );
}
