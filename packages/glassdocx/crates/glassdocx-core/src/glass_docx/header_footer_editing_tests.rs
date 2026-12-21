//! Body operations acting in a header or footer, as Word's ribbon acts
//! there: character and paragraph formatting, a picture after or before a
//! line, a link, and deleting a line — through apply, surgical save,
//! reopen and verify, tracked and not, on the real corpus.

use std::io::Cursor;

use super::*;
use crate::glass_docx::{DocxHighlight, DocxImageFormat};

const HEADER: &str = "word/header1.xml";
const FOOTER: &str = "word/footer1.xml";
const HEADER_LINE: &str = "GlassDocx corpus — header";

fn report() -> DocxDocument {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx/report.docx");
    DocxDocument::open(std::fs::read(path).unwrap()).unwrap()
}

fn transaction(doc: &DocxDocument, edits: Vec<DocxOperation>, tracked: bool) -> DocxTransaction {
    DocxTransaction {
        base_revision: Some(doc.revision().clone()),
        author: Some("Author".into()),
        date: Some("2026-10-04T00:00:00Z".into()),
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

fn refuse(doc: &DocxDocument, edit: DocxOperation, tracked: bool) -> String {
    doc.apply(&transaction(doc, vec![edit], tracked))
        .unwrap_err()
}

/// The paragraphs of `part`, as the reader reads them.
fn in_part<'a>(doc: &'a DocxDocument, part: &str) -> Vec<&'a DocxParagraph> {
    doc.descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == part)
        .collect()
}

fn texts(doc: &DocxDocument, part: &str) -> Vec<String> {
    in_part(doc, part)
        .iter()
        .map(|paragraph| paragraph.text.clone())
        .collect()
}

fn first_anchor(doc: &DocxDocument, part: &str) -> DocxAnchor {
    in_part(doc, part)[0].anchor.clone()
}

fn xml(doc: &DocxDocument, part: &str) -> String {
    doc.package().unwrap().xml(part).unwrap().to_string()
}

/// A footnote's text paragraph: a part the page-text operations refuse.
fn footnote_anchor(doc: &DocxDocument) -> DocxAnchor {
    doc.descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| {
            paragraph.part_kind == DocxPartKind::Footnotes && !paragraph.text.is_empty()
        })
        .expect("report.docx has a footnote")
        .anchor
        .clone()
}

fn png(height_twips: u32) -> DocxImageSpec {
    let pixels = image::RgbImage::from_pixel(4, 3, image::Rgb([20, 90, 160]));
    let mut bytes = Cursor::new(Vec::new());
    pixels
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    DocxImageSpec {
        bytes: bytes.into_inner(),
        format: DocxImageFormat::Png,
        width_twips: 1440,
        height_twips,
        alt_text: "Company logo".into(),
    }
}

fn picture(
    after: Option<DocxAnchor>,
    before: Option<DocxAnchor>,
    image: DocxImageSpec,
) -> DocxOperation {
    DocxOperation::InsertImage {
        after,
        before,
        image,
    }
}

/// Home > Font and Paragraph on header and footer text, as on body text:
/// the core already took these anchors; this pins it.
#[test]
fn character_and_paragraph_formatting_act_in_headers_and_footers() {
    let doc = report();
    let footer_text = texts(&doc, FOOTER).remove(0);
    for tracked in [false, true] {
        let (edited, receipt) = apply_as(
            &doc,
            vec![
                DocxOperation::FormatTextRange {
                    anchor: first_anchor(&doc, HEADER),
                    start: 0,
                    end: 9,
                    expected_text: "GlassDocx".into(),
                    format: DocxRunFormat {
                        bold: Some(true),
                        underline: Some(true),
                        color: Some("C00000".into()),
                        highlight: Some(DocxHighlight::Yellow),
                        font_size_half_points: Some(28),
                        ..DocxRunFormat::default()
                    },
                },
                DocxOperation::FormatParagraph {
                    anchor: first_anchor(&doc, HEADER),
                    format: DocxParagraphFormat {
                        alignment: Some(DocxAlignment::Center),
                        ..DocxParagraphFormat::default()
                    },
                },
                DocxOperation::FormatTextRange {
                    anchor: first_anchor(&doc, FOOTER),
                    start: 0,
                    end: 4,
                    expected_text: "Page".into(),
                    format: DocxRunFormat {
                        italic: Some(true),
                        ..DocxRunFormat::default()
                    },
                },
                DocxOperation::FormatParagraph {
                    anchor: first_anchor(&doc, FOOTER),
                    format: DocxParagraphFormat {
                        alignment: Some(DocxAlignment::Right),
                        list: Some(DocxListKind::Bullet),
                        ..DocxParagraphFormat::default()
                    },
                },
            ],
            tracked,
        );
        let parts: Vec<&str> = receipt
            .steps
            .iter()
            .map(|step| step.part.as_str())
            .collect();
        assert_eq!(parts, [HEADER, HEADER, FOOTER, FOOTER]);
        assert!(receipt.steps.iter().all(|step| step.tracked == tracked));

        let header = in_part(&edited, HEADER)[0];
        assert_eq!(header.text, HEADER_LINE);
        assert_eq!(header.alignment, Some(DocxAlignment::Center));
        let run = &header.runs[0];
        assert_eq!(run.text, "GlassDocx");
        assert!(run.bold && run.underline);
        assert_eq!(run.color.as_deref(), Some("C00000"));
        assert_eq!(run.highlight, Some(DocxHighlight::Yellow));
        assert_eq!(run.font_size_half_points, Some(28));
        let header_xml = xml(&edited, HEADER);
        for markup in [
            "<w:b/>",
            r#"<w:u w:val="single"/>"#,
            r#"<w:color w:val="C00000"/>"#,
            r#"<w:highlight w:val="yellow"/>"#,
            r#"<w:sz w:val="28"/>"#,
            r#"<w:jc w:val="center"/>"#,
        ] {
            assert!(header_xml.contains(markup), "{markup}: {header_xml}");
        }
        assert_eq!(header_xml.contains("<w:rPrChange"), tracked);
        assert_eq!(header_xml.contains("<w:pPrChange"), tracked);

        let footer = in_part(&edited, FOOTER)[0];
        assert_eq!(footer.text, footer_text);
        assert_eq!(footer.alignment, Some(DocxAlignment::Right));
        assert!(footer.numbering_id.is_some());
        assert!(footer.runs[0].italic && footer.runs[0].text == "Page");
        // The body is untouched.
        assert_eq!(
            xml(&edited, MAIN_PART),
            xml(&doc, MAIN_PART),
            "tracked={tracked}"
        );
    }
}

/// Insert > Pictures with the caret in a header: the picture lands in the
/// header's own part, related from it, with a drawing id no body, header
/// or footer picture holds; at the start of a line it goes above it.
#[test]
fn a_picture_goes_after_or_before_a_header_line_in_the_headers_own_part() {
    let doc = report();
    let largest = doc
        .package()
        .unwrap()
        .part_names()
        .filter(|name| name.starts_with("word/") && name.ends_with(".xml"))
        .map(|name| parts::max_drawing_id(doc.package().unwrap().xml(name).unwrap()))
        .max()
        .unwrap();
    let (after, receipt) = apply_as(
        &doc,
        vec![picture(Some(first_anchor(&doc, HEADER)), None, png(720))],
        false,
    );
    assert_eq!(receipt.steps[0].part, HEADER);
    assert_eq!(texts(&after, HEADER), [HEADER_LINE, ""]);
    let header = xml(&after, HEADER);
    let rels = xml(&after, "word/_rels/header1.xml.rels");
    let at = header.find(r#"r:embed=""#).unwrap() + r#"r:embed=""#.len();
    let relation = &header[at..at + header[at..].find('"').unwrap()];
    assert!(
        rels.contains(&format!(r#"Id="{relation}""#)) && rels.contains("/image"),
        "{rels}"
    );
    assert_eq!(parts::max_drawing_id(&header), largest + 1);
    assert_eq!(xml(&after, MAIN_PART), xml(&doc, MAIN_PART));
    assert_eq!(
        xml(&after, "word/_rels/document.xml.rels"),
        xml(&doc, "word/_rels/document.xml.rels")
    );

    let (before, _) = apply_as(
        &doc,
        vec![picture(None, Some(first_anchor(&doc, HEADER)), png(720))],
        false,
    );
    assert_eq!(texts(&before, HEADER), ["", HEADER_LINE]);

    // Tracked, the picture's paragraph is the author's insertion there.
    let (tracked, receipt) = apply_as(
        &doc,
        vec![picture(None, Some(first_anchor(&doc, FOOTER)), png(720))],
        true,
    );
    assert!(receipt.steps[0].tracked);
    assert_eq!(receipt.steps[0].part, FOOTER);
    assert!(xml(&tracked, FOOTER).contains("<w:ins "));
}

#[test]
fn before_puts_a_body_picture_ahead_of_its_paragraph() {
    let doc = report();
    let anchor = doc
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| {
            paragraph.part_kind == DocxPartKind::MainDocument
                && !paragraph.text.is_empty()
                && !paragraph.in_table
                && paragraph.parent_paragraph_id.is_none()
        })
        .unwrap()
        .clone();
    let (edited, _) = apply_as(
        &doc,
        vec![picture(None, Some(anchor.anchor.clone()), png(2160))],
        false,
    );
    let main: Vec<String> = texts(&edited, MAIN_PART);
    let at = main.iter().position(|text| *text == anchor.text).unwrap();
    assert_eq!(main[at - 1], "");
    assert_eq!(main.len(), texts(&doc, MAIN_PART).len() + 1);
}

#[test]
fn a_header_picture_is_at_most_an_inch_tall_and_names_one_side() {
    let doc = report();
    let header = first_anchor(&doc, HEADER);
    let error = refuse(&doc, picture(Some(header.clone()), None, png(2160)), false);
    assert!(
        error.contains("height 1..=1440 twips")
            && error.contains("word/header1.xml, a header or footer"),
        "{error}"
    );
    let error = refuse(
        &doc,
        picture(Some(header.clone()), Some(header), png(720)),
        false,
    );
    assert!(error.contains("not both"), "{error}");
    let error = refuse(
        &doc,
        picture(Some(footnote_anchor(&doc)), None, png(720)),
        false,
    );
    assert!(
        error.contains("main body, a header or a footer; this paragraph is in the footnotes part"),
        "{error}"
    );
}

/// Insert > Link on footer text: the relationship is the footer's own,
/// so the document's relationships are untouched.
#[test]
fn a_footer_link_is_related_from_the_footers_own_part() {
    let doc = report();
    let link = |anchor: DocxAnchor| DocxOperation::InsertHyperlink {
        anchor,
        start: 0,
        end: 4,
        expected_text: "Page".into(),
        url: "https://example.com/pages".into(),
    };
    let (edited, receipt) = apply_as(&doc, vec![link(first_anchor(&doc, FOOTER))], false);
    assert_eq!(receipt.steps[0].part, FOOTER);
    let rels = xml(&edited, "word/_rels/footer1.xml.rels");
    assert!(
        rels.contains(r#"Target="https://example.com/pages" TargetMode="External""#),
        "{rels}"
    );
    assert_eq!(
        xml(&edited, "word/_rels/document.xml.rels"),
        xml(&doc, "word/_rels/document.xml.rels")
    );
    let footer = in_part(&edited, FOOTER)[0];
    assert_eq!(
        footer.runs[0].hyperlink.as_deref(),
        Some("https://example.com/pages")
    );
    assert!(refuse(&doc, link(first_anchor(&doc, FOOTER)), true).contains("cannot be tracked"));
    let note = DocxOperation::InsertHyperlink {
        anchor: footnote_anchor(&doc),
        start: 0,
        end: 1,
        expected_text: in_part(&doc, "word/footnotes.xml")
            .iter()
            .find(|paragraph| !paragraph.text.is_empty())
            .unwrap()
            .text
            .chars()
            .take(1)
            .collect(),
        url: "https://example.com".into(),
    };
    assert!(refuse(&doc, note, false).contains("main body, a header or a footer"));
}

/// A header keeps a paragraph to click into; with two, either goes.
#[test]
fn a_header_or_footer_keeps_its_last_paragraph() {
    let doc = report();
    for tracked in [false, true] {
        for (part, kind) in [(HEADER, "header"), (FOOTER, "footer")] {
            let error = refuse(
                &doc,
                DocxOperation::DeleteParagraph {
                    anchor: first_anchor(&doc, part),
                },
                tracked,
            );
            assert!(
                error.contains(&format!(
                    "a {kind} keeps at least one paragraph; clear its text instead"
                )),
                "{error}"
            );
        }
    }
    let (split, _) = apply_as(
        &doc,
        vec![DocxOperation::SplitParagraph {
            anchor: first_anchor(&doc, HEADER),
            offset: 9,
        }],
        false,
    );
    assert_eq!(texts(&split, HEADER), ["GlassDocx", " corpus — header"]);
    let (deleted, _) = apply_as(
        &split,
        vec![DocxOperation::DeleteParagraph {
            anchor: in_part(&split, HEADER)[1].anchor.clone(),
        }],
        false,
    );
    assert_eq!(texts(&deleted, HEADER), ["GlassDocx"]);
}
