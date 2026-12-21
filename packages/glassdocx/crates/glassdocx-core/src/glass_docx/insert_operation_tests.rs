//! The Insert and Layout operations — image, link, note, header/footer and
//! page setup — through the full apply, surgical save, reopen and verify
//! path, on created documents, the real corpus, and a bare package that has
//! none of the parts they need.

use std::io::Cursor;

use super::*;
use crate::glass_docx::{
    DocxCreateSpec, DocxImageFormat, DocxNewParagraph, DocxOrientation, DocxPageMargins,
    DocxPageSize, DocxSection,
};

fn document(paragraphs: &[&str]) -> DocxDocument {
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

fn corpus(name: &str) -> DocxDocument {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/docx")
        .join(name);
    DocxDocument::open(std::fs::read(path).unwrap()).unwrap()
}

fn report() -> DocxDocument {
    corpus("report.docx")
}

/// A body and nothing else: no styles, relationships, notes or sections.
fn bare(body: &str) -> DocxDocument {
    use std::io::Write;
    let mut bytes = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut bytes);
        let options = zip::write::SimpleFileOptions::default();
        for (name, content) in [
            ("[Content_Types].xml", r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#.to_string()),
            ("_rels/.rels", r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.to_string()),
            ("word/document.xml", format!(r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#)),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    DocxDocument::open(bytes.into_inner()).unwrap()
}

fn png() -> DocxImageSpec {
    let pixels =
        image::RgbImage::from_fn(4, 3, |x, y| image::Rgb([x as u8 * 50, y as u8 * 70, 120]));
    let mut bytes = Cursor::new(Vec::new());
    pixels
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    DocxImageSpec {
        bytes: bytes.into_inner(),
        format: DocxImageFormat::Png,
        width_twips: 2880,
        height_twips: 2160,
        alt_text: "A small test chart".into(),
    }
}

fn transaction(doc: &DocxDocument, edits: Vec<DocxOperation>, tracked: bool) -> DocxTransaction {
    DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        author: Some("Author".into()),
        date: Some("2026-09-19T00:00:00Z".into()),
        track_changes: tracked,
        edits,
    }
}

fn apply(doc: &DocxDocument, edits: Vec<DocxOperation>) -> (DocxDocument, DocxEditReceipt) {
    let (edited, receipt) = doc.apply(&transaction(doc, edits, false)).unwrap();
    assert!(
        receipt.verification.passed,
        "{:?}",
        receipt.verification.checks_failed
    );
    assert!(receipt.preservation.untouched_parts_byte_identical);
    (edited, receipt)
}

fn refuse(doc: &DocxDocument, edit: DocxOperation, tracked: bool) -> String {
    doc.apply(&transaction(doc, vec![edit], tracked))
        .unwrap_err()
}

fn anchor_of(doc: &DocxDocument, text: &str) -> DocxAnchor {
    doc.descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.text == text)
        .unwrap_or_else(|| panic!("no paragraph reads {text:?}"))
        .anchor
        .clone()
}

fn main_texts(doc: &DocxDocument) -> Vec<String> {
    doc.descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.part_kind == DocxPartKind::MainDocument)
        .map(|paragraph| paragraph.text.clone())
        .collect()
}

#[test]
fn an_image_lands_after_its_paragraph_with_its_exact_bytes() {
    let doc = document(&["Before", "After"]);
    let image = png();
    let (edited, receipt) = apply(
        &doc,
        vec![DocxOperation::InsertImage {
            after: Some(anchor_of(&doc, "Before")),
            before: None,
            image: image.clone(),
        }],
    );
    assert_eq!(main_texts(&edited), ["Before", "", "After"]);
    assert_eq!(edited.descriptor().structure.image_count, 1);
    let package = edited.package().unwrap();
    assert_eq!(package.part("word/media/image1.png").unwrap(), image.bytes);
    assert!(receipt.steps[0].detail.contains("stored"));
    // A second image is a second part and a second relationship.
    let (twice, _) = apply(
        &edited,
        vec![DocxOperation::InsertImage {
            after: None,
            before: None,
            image,
        }],
    );
    assert!(twice.package().unwrap().has_part("word/media/image2.png"));
    assert_eq!(main_texts(&twice), ["Before", "", "After", ""]);
}

#[test]
fn an_image_joins_the_real_report_beside_its_existing_media() {
    let doc = report();
    let before = doc.descriptor().structure.image_count;
    let after = doc
        .descriptor()
        .paragraphs
        .iter()
        .find(|p| p.text.starts_with("This document exercises"))
        .unwrap()
        .anchor
        .clone();
    let (edited, _) = apply(
        &doc,
        vec![DocxOperation::InsertImage {
            after: Some(after),
            before: None,
            image: png(),
        }],
    );
    assert_eq!(edited.descriptor().structure.image_count, before + 1);
}

#[test]
fn image_insertion_refuses_what_it_cannot_do_honestly() {
    let doc = document(&["Only"]);
    let mut wrong = png();
    wrong.format = DocxImageFormat::Jpeg;
    assert!(refuse(
        &doc,
        DocxOperation::InsertImage {
            after: None,
            before: None,
            image: wrong
        },
        false
    )
    .contains("do not match"));
    let mut unlabelled = png();
    unlabelled.alt_text = "  ".into();
    assert!(refuse(
        &doc,
        DocxOperation::InsertImage {
            after: None,
            before: None,
            image: unlabelled
        },
        false
    )
    .contains("alt_text"));
}

#[test]
fn a_tracked_pictures_check_fails_when_its_insertion_is_not_the_authors() {
    // The saved picture is stored and embedded either way; only the
    // attribution tells a kept promise from a broken one.
    let doc = document(&["Before", "After"]);
    let image = png();
    let (edited, receipt) = doc
        .apply(&transaction(
            &doc,
            vec![DocxOperation::InsertImage {
                after: Some(anchor_of(&doc, "Before")),
                before: None,
                image: image.clone(),
            }],
            true,
        ))
        .unwrap();
    assert!(receipt.verification.passed, "{receipt:#?}");
    let package = edited.package();
    let xml = package.as_ref().unwrap().xml(MAIN_PART).unwrap();
    let at = xml.find(r#"r:embed=""#).unwrap() + r#"r:embed=""#.len();
    let relation = xml[at..at + xml[at..].find('"').unwrap()].to_string();
    let content_hash = format!("{:x}", Sha256::digest(&image.bytes));
    let media_part = edited
        .descriptor()
        .images
        .iter()
        .find(|stored| stored.content_hash == content_hash)
        .unwrap()
        .part
        .clone();
    let promise = |author: &str| Expect::Image {
        part: MAIN_PART.into(),
        part_ordinal: 1,
        content_hash: content_hash.clone(),
        media_part: media_part.clone(),
        relation: relation.clone(),
        tracked: Some(tracked_objects::Attribution {
            author: author.into(),
            relation: relation.clone(),
            deleted: None,
            mark_inserted: true,
        }),
    };
    let (kept, _, detail) = check(&promise("Author"), edited.descriptor(), &package);
    assert!(kept, "{detail}");
    let (kept, _, detail) = check(&promise("Editor"), edited.descriptor(), &package);
    assert!(!kept, "{detail}");
    assert!(detail.contains("not an insertion by Editor"), "{detail}");
}

#[test]
fn a_link_wraps_exactly_the_selected_characters() {
    let doc = document(&["Read the full report today"]);
    let link = |start, end, text: &str, url: &str| DocxOperation::InsertHyperlink {
        anchor: doc.descriptor().paragraphs[0].anchor.clone(),
        start,
        end,
        expected_text: text.into(),
        url: url.into(),
    };
    let (edited, _) = apply(
        &doc,
        vec![link(9, 20, "full report", "https://example.com/r?a=1&b=2")],
    );
    let paragraph = &edited.descriptor().paragraphs[0];
    assert_eq!(
        paragraph
            .runs
            .iter()
            .map(|run| (run.text.as_str(), run.hyperlink.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("Read the ", None),
            ("full report", Some("https://example.com/r?a=1&b=2")),
            (" today", None)
        ]
    );
    assert_eq!(edited.descriptor().structure.link_count, 1);

    assert!(refuse(
        &doc,
        link(9, 20, "full report", "javascript:alert(1)"),
        false
    )
    .contains("http://"));
    assert!(refuse(
        &doc,
        link(9, 20, "full report", "https://has space.test"),
        false
    )
    .contains("no spaces"));
    assert!(refuse(
        &doc,
        link(9, 20, "wrong words", "https://example.com"),
        false
    )
    .contains("is not the text at [9, 20)"));
    // Linking text that is already a link is refused, not nested.
    let again = DocxOperation::InsertHyperlink {
        anchor: paragraph.anchor.clone(),
        start: 12,
        end: 16,
        expected_text: "l re".into(),
        url: "https://other.test".into(),
    };
    assert!(refuse(&edited, again, false).contains("w:hyperlink"));
}

#[test]
fn a_footnote_is_referenced_at_the_caret_and_numbers_on_from_the_corpus() {
    let doc = report();
    let target = doc
        .descriptor()
        .paragraphs
        .iter()
        .find(|p| p.text.starts_with("Bulleted alpha"))
        .unwrap();
    let notes_before = doc
        .descriptor()
        .paragraphs
        .iter()
        .filter(|p| p.part_kind == DocxPartKind::Footnotes)
        .count();
    let (edited, _) = apply(
        &doc,
        vec![DocxOperation::InsertNote {
            kind: DocxNoteKind::Footnote,
            anchor: target.anchor.clone(),
            offset: 8,
            text: "Alpha is the first letter.".into(),
        }],
    );
    let notes: Vec<_> = edited
        .descriptor()
        .paragraphs
        .iter()
        .filter(|p| p.part_kind == DocxPartKind::Footnotes)
        .collect();
    assert_eq!(notes.len(), notes_before + 1);
    // "Bulleted alpha" comes before the corpus's "Footnoted claim", so the
    // new note comes before the corpus note IN THE PART as well. A reader
    // that pairs notes with references by position (LibreOffice does) then
    // shows the same text the ids name; appended, it showed the other note's.
    let texts: Vec<_> = notes
        .iter()
        .map(|note| note.text.trim().to_string())
        .filter(|text| !text.is_empty())
        .collect();
    assert_eq!(
        texts,
        [
            "Alpha is the first letter.",
            "Source: the GlassDocx corpus generator."
        ]
    );
    // The paragraph's text is untouched: a reference mark is not text.
    assert!(edited
        .descriptor()
        .paragraphs
        .iter()
        .any(|p| p.text == "Bulleted alpha"));
    let xml = edited
        .package()
        .unwrap()
        .xml("word/document.xml")
        .unwrap()
        .to_string();
    // At the caret — and numbered 1, because it is now the FIRST reference
    // in the document. The corpus's own note, referenced later, became 2:
    // ids follow reference order, the way Word leaves them.
    assert!(
        xml.contains(r#"Bulleted</w:t></w:r><w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteReference w:id="1"/></w:r><w:r><w:t xml:space="preserve"> alpha</w:t>"#),
        "reference is not at the caret"
    );
    let references: Vec<_> = xml
        .match_indices("<w:footnoteReference w:id=\"")
        .map(|(at, _)| &xml[at + 27..at + 28])
        .collect();
    assert_eq!(references, ["1", "2"]);
    let part = edited
        .package()
        .unwrap()
        .xml("word/footnotes.xml")
        .unwrap()
        .to_string();
    assert!(
        part.find(r#"<w:footnote w:id="1">"#).unwrap()
            < part.find(r#"<w:footnote w:id="2">"#).unwrap()
    );
    assert!(
        part[part.find(r#"<w:footnote w:id="1">"#).unwrap()..].starts_with(
            r#"<w:footnote w:id="1"><w:p><w:pPr><w:pStyle w:val="FootnoteText"/></w:pPr>"#
        )
    );
}

#[test]
fn a_tracked_notes_check_fails_when_its_insertions_are_not_the_authors() {
    // The note is linked and reads its text either way; only the
    // attribution tells a kept promise from a broken one.
    let doc = document(&["Claim needing a source"]);
    let (edited, receipt) = doc
        .apply(&transaction(
            &doc,
            vec![DocxOperation::InsertNote {
                kind: DocxNoteKind::Footnote,
                anchor: anchor_of(&doc, "Claim needing a source"),
                offset: 22,
                text: "The source.".into(),
            }],
            true,
        ))
        .unwrap();
    assert!(receipt.verification.passed, "{receipt:#?}");
    let package = edited.package();
    let promise = |author: Option<&str>| Expect::Note {
        part: MAIN_PART.into(),
        part_ordinal: 0,
        kind: DocxNoteKind::Footnote,
        text: "The source.".into(),
        full_text: "Claim needing a source".into(),
        author: author.map(str::to_string),
    };
    let (kept, _, detail) = check(&promise(Some("Author")), edited.descriptor(), &package);
    assert!(kept, "{detail}");
    assert!(
        detail.contains("reference and note inserted by Author"),
        "{detail}"
    );
    let (kept, _, detail) = check(&promise(Some("Editor")), edited.descriptor(), &package);
    assert!(!kept, "{detail}");
    assert!(
        detail.contains("the note's reference is not an insertion by Editor")
            && detail.contains("the note's text is not an insertion by Editor"),
        "{detail}"
    );
    // Untracked, the promise asks for no attribution and reads as before.
    let (kept, _, detail) = check(&promise(None), edited.descriptor(), &package);
    assert!(kept, "{detail}");
    assert_eq!(
        detail,
        "paragraph reads \"Claim needing a source\"; the notes it references read \
         Ok([\" The source.\"])"
    );
}

#[test]
fn an_endnote_creates_its_part_in_a_package_that_had_none() {
    let doc = bare("<w:p><w:r><w:t>Claim needing a source</w:t></w:r></w:p>");
    let (edited, receipt) = apply(
        &doc,
        vec![DocxOperation::InsertNote {
            kind: DocxNoteKind::Endnote,
            anchor: doc.descriptor().paragraphs[0].anchor.clone(),
            offset: 22,
            text: "The source.".into(),
        }],
    );
    assert!(receipt
        .preservation
        .parts_added
        .contains(&"word/endnotes.xml".to_string()));
    let package = edited.package().unwrap();
    let notes = package.xml("word/endnotes.xml").unwrap();
    assert!(
        notes.contains(r#"w:type="separator" w:id="-1""#)
            && notes.contains(r#"<w:endnote w:id="1">"#)
    );
    // No styles part, so no style is named: superscript is set directly.
    assert!(
        notes.contains(r#"<w:vertAlign w:val="superscript"/>"#) && !notes.contains("EndnoteText")
    );
    assert!(package
        .xml("word/_rels/document.xml.rels")
        .unwrap()
        .contains("relationships/endnotes"));
    assert!(package
        .xml("[Content_Types].xml")
        .unwrap()
        .contains("wordprocessingml.endnotes+xml"));
    assert!(refuse(
        &doc,
        DocxOperation::InsertNote {
            kind: DocxNoteKind::Endnote,
            anchor: doc.descriptor().paragraphs[0].anchor.clone(),
            offset: 99,
            text: "x".into()
        },
        false
    )
    .contains("exceeds"));
}

#[test]
fn a_footer_with_a_page_number_is_created_then_replaced_in_place() {
    let doc = document(&["Body"]);
    let footer = |text: &str| DocxOperation::SetHeaderFooter {
        kind: DocxHeaderFooterKind::Footer,
        text: text.into(),
        page_number: true,
        alignment: Some(DocxAlignment::Center),
        variant: Default::default(),
        section: None,
        lines: Vec::new(),
        page_count: false,
    };
    let (edited, receipt) = apply(&doc, vec![footer("Page ")]);
    assert_eq!(edited.descriptor().structure.footer_count, 1);
    let part = receipt.steps[0].part.clone();
    let xml = edited.package().unwrap().xml(&part).unwrap().to_string();
    assert!(xml.contains(r#"<w:instrText xml:space="preserve"> PAGE </w:instrText>"#));
    assert!(xml.contains(r#"<w:jc w:val="center"/>"#));
    // Text and a page number is what this operation writes, so it can be
    // set again: nothing in it would be lost.
    let (again, again_receipt) = apply(&edited, vec![footer("Sheet ")]);
    assert_eq!(again_receipt.steps[0].part, part);
    assert!(again
        .package()
        .unwrap()
        .xml(&part)
        .unwrap()
        .contains("Sheet "));
    assert_eq!(again.descriptor().structure.footer_count, 1);

    // A plain header, by contrast, is replaced in the same part.
    let header = |text: &str| DocxOperation::SetHeaderFooter {
        kind: DocxHeaderFooterKind::Header,
        text: text.into(),
        page_number: false,
        alignment: None,
        variant: Default::default(),
        section: None,
        lines: Vec::new(),
        page_count: false,
    };
    let (first, first_receipt) = apply(&doc, vec![header("Draft")]);
    let (second, second_receipt) = apply(&first, vec![header("Final")]);
    assert_eq!(first_receipt.steps[0].part, second_receipt.steps[0].part);
    assert_eq!(second.descriptor().structure.header_count, 1);
    let headers: Vec<_> = second
        .descriptor()
        .paragraphs
        .iter()
        .filter(|p| p.part_kind == DocxPartKind::Header)
        .map(|p| p.text.clone())
        .collect();
    assert_eq!(headers, ["Final"]);
}

#[test]
fn the_reports_plain_header_is_replaced_in_its_own_part() {
    let doc = report();
    let headers: Vec<_> = doc
        .descriptor()
        .paragraphs
        .iter()
        .filter(|p| p.part_kind == DocxPartKind::Header)
        .collect();
    assert!(!headers.is_empty(), "the corpus report has a header");
    let replace = DocxOperation::SetHeaderFooter {
        kind: DocxHeaderFooterKind::Header,
        text: "Replaced".into(),
        page_number: false,
        alignment: None,
        variant: Default::default(),
        section: None,
        lines: Vec::new(),
        page_count: false,
    };
    // A single plain line is replaceable; the part and its wiring stay.
    let (edited, _) = apply(&doc, vec![replace]);
    let after: Vec<_> = edited
        .descriptor()
        .paragraphs
        .iter()
        .filter(|p| p.part_kind == DocxPartKind::Header)
        .map(|p| p.text.clone())
        .collect();
    assert_eq!(after, ["Replaced"]);
    assert_eq!(
        edited.descriptor().structure.header_count,
        doc.descriptor().structure.header_count
    );
}

#[test]
fn a_header_in_a_package_with_no_section_gains_one() {
    let doc = bare("<w:p><w:r><w:t>Body</w:t></w:r></w:p>");
    let (edited, _) = apply(
        &doc,
        vec![DocxOperation::SetHeaderFooter {
            kind: DocxHeaderFooterKind::Header,
            text: "Confidential".into(),
            page_number: false,
            alignment: None,
            variant: Default::default(),
            section: None,
            lines: Vec::new(),
            page_count: false,
        }],
    );
    let xml = edited
        .package()
        .unwrap()
        .xml("word/document.xml")
        .unwrap()
        .to_string();
    assert!(
        xml.contains(r#"<w:sectPr><w:headerReference xmlns:r="#)
            && xml.ends_with("</w:sectPr></w:body></w:document>")
    );
    assert_eq!(edited.descriptor().structure.header_count, 1);
}

/// A copy of `doc` with one part replaced by editing its current XML.
fn with_part(doc: &DocxDocument, part: &str, edit: impl Fn(&str) -> String) -> DocxDocument {
    let edited = edit(doc.package().unwrap().xml(part).unwrap());
    let patches = PartPatches::from([(part.to_string(), Some(edited.into_bytes()))]);
    DocxDocument::open(package::save_patched(doc.source_bytes(), &patches).unwrap()).unwrap()
}

fn set(kind: DocxHeaderFooterKind) -> DocxOperation {
    DocxOperation::SetHeaderFooter {
        kind,
        text: "Draft".into(),
        page_number: false,
        alignment: None,
        variant: Default::default(),
        section: None,
        lines: Vec::new(),
        page_count: false,
    }
}

/// Every warning a verified set_header_footer saved with, each checked
/// against what `sections()` reads from the edited document. The receipt's
/// warnings and the typed inspection are two readings of ECMA-376 17.10;
/// every document these tests warn about must find them agreeing.
fn scope_warnings(doc: &DocxDocument, kind: DocxHeaderFooterKind) -> Vec<String> {
    let (edited, receipt) = apply(doc, vec![set(kind)]);
    let warnings = receipt.steps[0].warnings.clone();
    let claims = scope_claims(&edited.sections().unwrap(), kind);
    assert!(
        warnings.len() == claims.len()
            && warnings
                .iter()
                .zip(&claims)
                .all(|(warning, claim)| warning.contains(claim.as_str())),
        "receipt warnings {warnings:?} disagree with typed sections {claims:?}"
    );
    warnings
}

/// The opening of each scope warning a default set on the first section
/// owes, read from the typed sections once it is set.
fn scope_claims(sections: &[DocxSection], kind: DocxHeaderFooterKind) -> Vec<String> {
    use crate::glass_docx::DocxHeaderFooterVariant::{Default, Even, First};
    let name = kind.name();
    let variant = |section: &DocxSection, variant| {
        let refs = match kind {
            DocxHeaderFooterKind::Header => &section.headers,
            DocxHeaderFooterKind::Footer => &section.footers,
        };
        refs.iter()
            .find(|reference| reference.variant == variant)
            .cloned()
            .unwrap()
    };
    let (first, later) = sections.split_first().unwrap();
    let mut claims = Vec::new();
    let page_one = variant(first, First);
    if page_one.shown {
        claims.push(match page_one.part {
            Some(_) => format!("page 1 keeps its own first-page {name}"),
            None => format!("page 1 shows no {name}"),
        });
    }
    let even = variant(first, Even);
    if even.shown {
        claims.push(match even.part {
            Some(_) => format!("even pages keep their own even-page {name}"),
            None => format!("even pages in the first section show no {name}"),
        });
    }
    let first_pages = later
        .iter()
        .filter(|section| section.title_page && variant(section, Default).inherited_from == Some(0))
        .count();
    if first_pages > 0 {
        claims.push(format!("the first page of {first_pages} later section(s)"));
    }
    let own: Vec<usize> = later
        .iter()
        .filter(|section| variant(section, Default).inherited_from.is_none())
        .map(|section| section.ordinal + 1)
        .collect();
    if let Some(from) = own.first() {
        claims.push(format!(
            "{} later section(s) declare their own {name}, so pages from section {from} on",
            own.len()
        ));
    }
    claims
}

fn only_warning_containing(warnings: &[String], needles: &[&str]) {
    assert!(
        warnings.len() == 1 && needles.iter().all(|needle| warnings[0].contains(needle)),
        "wanted one warning containing {needles:?}, got {warnings:?}"
    );
}

#[test]
fn header_footer_warns_when_first_page_even_or_later_sections_keep_their_own() {
    use DocxHeaderFooterKind::{Footer, Header};
    // One section, no different first page, no separate even pages: the
    // default is every page, and nothing is said.
    assert_eq!(
        scope_warnings(&document(&["Body"]), Header),
        Vec::<String>::new()
    );
    assert_eq!(scope_warnings(&report(), Header), Vec::<String>::new());

    // A created cover page: the first section has titlePg and a first-page
    // header, but no first-page footer — so Word draws page 1's footer blank.
    let cover = DocxDocument::create(&DocxCreateSpec {
        paragraphs: vec![DocxNewParagraph {
            text: "Body".into(),
            style: None,
        }],
        first_page_header: Some(crate::glass_docx::DocxFirstPageHeader {
            text: Some("Cover".into()),
            image: None,
        }),
        ..DocxCreateSpec::default()
    })
    .unwrap();
    only_warning_containing(
        &scope_warnings(&cover, Header),
        &["page 1 keeps its own first-page header"],
    );
    only_warning_containing(
        &scope_warnings(&cover, Footer),
        &["page 1 shows no footer", "Word leaves it blank"],
    );
    // titlePg is an ST_OnOff: switched off, page 1 shows the default.
    let off = with_part(&cover, MAIN_PART, |xml| {
        xml.replace("<w:titlePg/>", r#"<w:titlePg w:val="0"/>"#)
    });
    assert_eq!(scope_warnings(&off, Footer), Vec::<String>::new());

    // Different odd and even pages in the settings: with no even-page
    // header the even pages are blank; with one, they keep it.
    let even_pages = |doc: &DocxDocument, value: &str| {
        let setting = format!("<w:evenAndOddHeaders{value}/>");
        with_part(doc, "word/settings.xml", |xml| {
            xml.replace("<w:defaultTabStop", &format!("{setting}<w:defaultTabStop"))
        })
    };
    only_warning_containing(
        &scope_warnings(&even_pages(&document(&["Body"]), ""), Header),
        &["even pages in the first section show no header", "blank"],
    );
    assert_eq!(
        scope_warnings(
            &even_pages(&document(&["Body"]), r#" w:val="false""#),
            Header
        ),
        Vec::<String>::new()
    );
    let even_header = with_part(&cover, MAIN_PART, |xml| {
        xml.replace(r#"w:type="first""#, r#"w:type="even""#)
            .replace("<w:titlePg/>", "")
    });
    only_warning_containing(
        &scope_warnings(&even_pages(&even_header, ""), Header),
        &["even pages keep their own even-page header"],
    );

    // Three inline sections: the first ends in "One", the second, with a
    // different first page, in "Two"; the last declares its own default
    // header. The default set on section 1 reaches section 2 but not its
    // first page, and nothing from section 3 on.
    let sections = with_part(
        &DocxDocument::create(&DocxCreateSpec {
            paragraphs: ["One", "Two", "Three"]
                .iter()
                .map(|text| DocxNewParagraph {
                    text: (*text).into(),
                    style: None,
                })
                .collect(),
            first_page_header: Some(crate::glass_docx::DocxFirstPageHeader {
                text: Some("Chapter".into()),
                image: None,
            }),
            ..DocxCreateSpec::default()
        })
        .unwrap(),
        MAIN_PART,
        |xml| {
            xml.replace(
                "<w:p><w:r><w:t>One</w:t>",
                "<w:p><w:pPr><w:sectPr/></w:pPr><w:r><w:t>One</w:t>",
            )
            .replace(
                "<w:p><w:r><w:t>Two</w:t>",
                "<w:p><w:pPr><w:sectPr><w:titlePg/></w:sectPr></w:pPr><w:r><w:t>Two</w:t>",
            )
            .replace(r#"w:type="first""#, r#"w:type="default""#)
        },
    );
    let warnings = scope_warnings(&sections, Header);
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(warnings[0].contains("the first page of 1 later section(s)"));
    assert!(warnings[1].contains("1 later section(s) declare their own header"));
    assert!(warnings[1].contains("from section 3 on"));
    // No later section declares a footer, so the default footer reaches
    // every section — except the first pages of sections 2 and 3.
    only_warning_containing(
        &scope_warnings(&sections, Footer),
        &["the first page of 2 later section(s)", "first-page footer"],
    );

    // The sections corpus: a title page and even pages with their own
    // headers, no footer before section three, which declares its own.
    let corpus = corpus("sections.docx");
    assert_eq!(scope_warnings(&corpus, Header).len(), 2);
    assert_eq!(scope_warnings(&corpus, Footer).len(), 3);
}

#[test]
fn header_footer_and_page_setup_say_so_when_tracking_was_asked_for() {
    let doc = document(&["Body"]);
    let tracked = |edit: DocxOperation| {
        let (_, receipt) = doc.apply(&transaction(&doc, vec![edit], true)).unwrap();
        assert!(receipt.verification.passed);
        assert!(!receipt.steps[0].tracked);
        receipt.steps[0].warnings.clone()
    };
    only_warning_containing(
        &tracked(set(DocxHeaderFooterKind::Footer)),
        &[
            "footer was changed directly",
            "not recorded as tracked changes",
        ],
    );
    only_warning_containing(
        &tracked(DocxOperation::SetPageSetup {
            setup: DocxPageSetup {
                orientation: Some(DocxOrientation::Landscape),
                ..DocxPageSetup::default()
            },
            section: None,
        }),
        &[
            "page setup was changed directly",
            "not recorded as a tracked change",
        ],
    );
}

#[test]
fn page_setup_turns_every_section_and_checks_the_margins_fit() {
    let doc = document(&["Body"]);
    let landscape = DocxPageSetup {
        orientation: Some(DocxOrientation::Landscape),
        margins: Some(DocxPageMargins {
            top_twips: 720,
            right_twips: 1080,
            bottom_twips: 720,
            left_twips: 1080,
        }),
        ..DocxPageSetup::default()
    };
    let (edited, _) = apply(
        &doc,
        vec![DocxOperation::SetPageSetup {
            setup: landscape,
            section: None,
        }],
    );
    let xml = edited
        .package()
        .unwrap()
        .xml("word/document.xml")
        .unwrap()
        .to_string();
    assert!(
        xml.contains(r#"<w:pgSz w:w="15840" w:h="12240" w:orient="landscape"/>"#),
        "{xml}"
    );
    assert!(xml.contains(r#"w:top="720" w:right="1080" w:bottom="720" w:left="1080""#));

    let a4 = DocxPageSetup {
        size: Some(DocxPageSize {
            width_twips: 11906,
            height_twips: 16838,
        }),
        ..DocxPageSetup::default()
    };
    let (resized, _) = apply(
        &edited,
        vec![DocxOperation::SetPageSetup {
            setup: a4,
            section: None,
        }],
    );
    assert!(resized
        .package()
        .unwrap()
        .xml("word/document.xml")
        .unwrap()
        .contains(r#"<w:pgSz w:w="16838" w:h="11906" w:orient="landscape"/>"#));

    assert!(refuse(
        &doc,
        DocxOperation::SetPageSetup {
            setup: DocxPageSetup::default(),
            section: None,
        },
        false
    )
    .contains("at least one"));
    let tiny = DocxPageSetup {
        size: Some(DocxPageSize {
            width_twips: 100,
            height_twips: 100,
        }),
        ..DocxPageSetup::default()
    };
    assert!(refuse(
        &doc,
        DocxOperation::SetPageSetup {
            setup: tiny,
            section: None,
        },
        false
    )
    .contains("1 to 22 inches"));
}

#[test]
fn the_new_operations_compose_in_one_transaction_with_correct_ordinals() {
    let doc = document(&["First", "Second"]);
    let (edited, receipt) = apply(
        &doc,
        vec![
            DocxOperation::InsertImage {
                after: Some(anchor_of(&doc, "First")),
                before: None,
                image: png(),
            },
            DocxOperation::InsertNote {
                kind: DocxNoteKind::Footnote,
                anchor: anchor_of(&doc, "Second"),
                offset: 6,
                text: "About the second.".into(),
            },
            DocxOperation::SetPageSetup {
                setup: DocxPageSetup {
                    orientation: Some(DocxOrientation::Landscape),
                    ..DocxPageSetup::default()
                },
                section: None,
            },
        ],
    );
    assert_eq!(main_texts(&edited), ["First", "", "Second"]);
    assert_eq!(receipt.steps.len(), 3);
    assert!(receipt.steps.iter().all(|step| step.verified));
}

#[test]
fn text_page_numbers_and_page_counts_make_a_header_or_footer_replaceable() {
    let part = |body: &str| format!(r#"<w:ftr xmlns:w="w">{body}</w:ftr>"#);
    let replaceable = |body: &str| parts::is_replaceable_header_footer(&part(body)).unwrap();
    // The corpus footer, and the complex-field form this module writes.
    assert!(replaceable(
        r#"<w:p><w:pPr><w:pStyle w:val="Footer"/></w:pPr><w:r><w:t xml:space="preserve">Page </w:t></w:r><w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple></w:p>"#
    ));
    assert!(replaceable(
        r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> PAGE \* MERGEFORMAT </w:instrText></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#
    ));
    // The page count is written back since page_count (header_footer
    // tests cover the leading picture).
    assert!(replaceable(
        r#"<w:p><w:fldSimple w:instr=" NUMPAGES "><w:r><w:t>9</w:t></w:r></w:fldSimple></w:p>"#
    ));
    // A field this operation cannot write back, an empty drawing, a table.
    assert!(!replaceable(
        r#"<w:p><w:r><w:instrText> DATE </w:instrText></w:r></w:p>"#
    ));
    assert!(!replaceable(r#"<w:p><w:r><w:drawing/></w:r></w:p>"#));
    assert!(!replaceable(
        r#"<w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>"#
    ));

    // And through the operation: the corpus report's page-numbered footer
    // is replaced in its own part rather than refused.
    let doc = report();
    let (edited, receipt) = apply(
        &doc,
        vec![DocxOperation::SetHeaderFooter {
            kind: DocxHeaderFooterKind::Footer,
            text: "Confidential — page ".into(),
            page_number: true,
            alignment: Some(DocxAlignment::Right),
            variant: Default::default(),
            section: None,
            lines: Vec::new(),
            page_count: false,
        }],
    );
    assert_eq!(receipt.steps[0].part, "word/footer1.xml");
    assert_eq!(
        edited.descriptor().structure.footer_count,
        doc.descriptor().structure.footer_count
    );
    assert!(edited
        .package()
        .unwrap()
        .xml("word/footer1.xml")
        .unwrap()
        .contains("Confidential — page "));
}

/// "Revenue grew 12%", its centred chart paragraph, then "Outlook".
fn charted() -> DocxDocument {
    let doc = DocxDocument::create(&DocxCreateSpec {
        paragraphs: ["Revenue grew 12%", "Outlook"]
            .map(|text| DocxNewParagraph {
                text: text.into(),
                style: None,
            })
            .to_vec(),
        body_images: vec![crate::glass_docx::DocxBodyImage {
            after_paragraph: 0,
            image: png(),
        }],
        ..DocxCreateSpec::default()
    })
    .unwrap();
    let chart = doc.descriptor().paragraphs[1].anchor.clone();
    apply(
        &doc,
        vec![DocxOperation::FormatParagraph {
            anchor: chart,
            format: DocxParagraphFormat {
                alignment: Some(DocxAlignment::Center),
                ..DocxParagraphFormat::default()
            },
        }],
    )
    .0
}

fn replacement() -> DocxImageSpec {
    DocxImageSpec {
        width_twips: 1440,
        height_twips: 1080,
        alt_text: "Replacement chart".into(),
        ..png()
    }
}

#[test]
fn replace_image_swaps_the_picture_and_keeps_its_paragraph() {
    let doc = charted();
    let placement = doc.image_placements().unwrap().placements[0].clone();
    assert!(placement.paragraph_image_only);
    let image = replacement();
    let (edited, receipt) = apply(
        &doc,
        vec![DocxOperation::ReplaceImage {
            anchor: placement.anchor,
            image: image.clone(),
            placement_index: None,
        }],
    );
    assert!(receipt.steps[0].verified, "{}", receipt.steps[0].detail);
    let reopened = DocxDocument::open(edited.source_bytes().to_vec()).unwrap();
    assert_eq!(main_texts(&reopened), ["Revenue grew 12%", "", "Outlook"]);
    assert_eq!(
        reopened.descriptor().paragraphs[1].alignment,
        Some(DocxAlignment::Center)
    );
    let placements = reopened.image_placements().unwrap().placements;
    assert_eq!(placements.len(), 1);
    let swapped = &placements[0];
    assert!(swapped.paragraph_image_only);
    assert_eq!(swapped.alt_text.as_deref(), Some("Replacement chart"));
    assert_eq!(
        swapped.geometry.edit_size_twips,
        Some(crate::glass_docx::DocxImageSizeTwips {
            width_twips: 1440,
            height_twips: 1080,
        })
    );
    assert_eq!(
        swapped.media.as_ref().unwrap().content_hash,
        format!("{:x}", Sha256::digest(&image.bytes))
    );
}

#[test]
fn replace_image_refuses_a_paragraph_that_holds_more_than_its_picture() {
    // Backspace at the chart's start joins it onto the sentence above:
    // one paragraph now reads text and shows the chart.
    let doc = charted();
    let chart = doc.descriptor().paragraphs[1].anchor.clone();
    let (mixed, _) = apply(&doc, vec![DocxOperation::JoinParagraph { anchor: chart }]);
    let placement = mixed.image_placements().unwrap().placements[0].clone();
    assert!(!placement.paragraph_image_only);
    let error = refuse(
        &mixed,
        DocxOperation::ReplaceImage {
            anchor: placement.anchor.clone(),
            image: replacement(),
            placement_index: None,
        },
        false,
    );
    assert!(error.contains("paragraph_image_only"), "{error}");
    // A floating picture is image-only, but an inline swap would move it.
    let xml = doc.package().unwrap().xml(MAIN_PART).unwrap().to_string();
    let patches = PartPatches::from([(
        MAIN_PART.to_string(),
        Some(
            xml.replace("<wp:inline ", "<wp:anchor ")
                .replace("</wp:inline>", "</wp:anchor>")
                .into_bytes(),
        ),
    )]);
    let floating =
        DocxDocument::open(package::save_patched(doc.source_bytes(), &patches).unwrap()).unwrap();
    let placement = floating.image_placements().unwrap().placements[0].clone();
    assert!(placement.paragraph_image_only);
    assert!(refuse(
        &floating,
        DocxOperation::ReplaceImage {
            anchor: placement.anchor,
            image: replacement(),
            placement_index: None,
        },
        false
    )
    .contains("floats"));
}

/// Ledger rows written before `set_header_footer` gained variants,
/// sections, lines and page counts replay to the same bytes: each row is
/// the JSON an older host stored, applied to the documents it could meet,
/// and the SHA-256 of every output part was taken at d0493bc3, before
/// the new fields existed.
#[test]
fn legacy_header_footer_rows_replay_to_the_bytes_they_first_wrote() {
    use sha2::{Digest, Sha256};
    let row =
        |value: serde_json::Value| -> DocxOperation { serde_json::from_value(value).unwrap() };
    let footer = row(
        serde_json::json!({"op": "set_header_footer", "kind": "footer", "text": "Page ", "page_number": true, "alignment": "center"}),
    );
    let header =
        row(serde_json::json!({"op": "set_header_footer", "kind": "header", "text": "Draft"}));
    let cover = DocxDocument::create(&DocxCreateSpec {
        paragraphs: vec![DocxNewParagraph {
            text: "Body".into(),
            style: None,
        }],
        first_page_header: Some(crate::glass_docx::DocxFirstPageHeader {
            text: Some("Cover".into()),
            image: None,
        }),
        ..DocxCreateSpec::default()
    })
    .unwrap();
    let (once, _) = apply(&document(&["Body"]), vec![footer.clone()]);
    let cases = [
        ("created footer", document(&["Body"]), footer.clone(), false),
        (
            "footer set again",
            once,
            row(
                serde_json::json!({"op": "set_header_footer", "kind": "footer", "text": "Sheet ", "page_number": true, "alignment": null}),
            ),
            false,
        ),
        ("created header", document(&["Body"]), header.clone(), false),
        ("tracked header", document(&["Body"]), header.clone(), true),
        ("report header", report(), header.clone(), false),
        (
            "report footer",
            report(),
            row(
                serde_json::json!({"op": "set_header_footer", "kind": "footer", "text": "Confidential — page ", "page_number": true, "alignment": "right"}),
            ),
            false,
        ),
        (
            "sections header",
            corpus("sections.docx"),
            header.clone(),
            false,
        ),
        (
            "sections footer",
            corpus("sections.docx"),
            footer.clone(),
            false,
        ),
        (
            "bare header",
            bare("<w:p><w:r><w:t>Body</w:t></w:r></w:p>"),
            header.clone(),
            false,
        ),
        ("cover footer", cover, footer, false),
    ];
    let digests: Vec<(&str, String)> = cases
        .into_iter()
        .map(|(name, doc, edit, tracked)| {
            let (edited, receipt) = doc.apply(&transaction(&doc, vec![edit], tracked)).unwrap();
            assert!(
                receipt.verification.passed,
                "{name}: {:?}",
                receipt.verification.checks_failed
            );
            // Every part, by name: a zip's own metadata (the bare package's
            // timestamps) is not what a row wrote.
            let package = edited.package().unwrap();
            let mut names: Vec<&str> = package.part_names().collect();
            names.sort_unstable();
            let mut hasher = Sha256::new();
            for name in names {
                hasher.update(name.as_bytes());
                hasher.update(package.part(name).unwrap());
            }
            (name, format!("{:x}", hasher.finalize())[..16].to_string())
        })
        .collect();
    let pinned: Vec<(&str, String)> = LEGACY_DIGESTS
        .iter()
        .map(|(name, digest)| (*name, digest.to_string()))
        .collect();
    assert_eq!(digests, pinned);
}

const LEGACY_DIGESTS: [(&str, &str); 10] = [
    ("created footer", "58ed1fac4ad98d55"),
    ("footer set again", "3e942190157d4552"),
    ("created header", "29929369ded76f82"),
    ("tracked header", "29929369ded76f82"),
    ("report header", "40978854b12705b0"),
    ("report footer", "e67f0328b6c29be5"),
    ("sections header", "5324b3dc69236432"),
    ("sections footer", "2da46f9eabb0d093"),
    ("bare header", "4fc6dc29656dcd44"),
    ("cover footer", "a5542298cb125a48"),
];
