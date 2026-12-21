//! `set_header_footer` and `set_header_footer_image` over created
//! documents, the sections corpus and hand-built packages: variants,
//! sections, lines, Page X of Y, the logo, and what each switch changes.

use std::io::Cursor;

use super::super::package::{self, PartPatches};
use super::super::wml::document_parts as parts;
use super::super::{
    DocxAlignment, DocxCreateSpec, DocxDocument, DocxEditReceipt, DocxHeaderFooterKind,
    DocxHeaderFooterRef, DocxHeaderFooterVariant, DocxImageFormat, DocxImageSpec, DocxNewParagraph,
    DocxOperation, DocxSection, DocxTransaction,
};
use DocxHeaderFooterKind::{Footer, Header};
use DocxHeaderFooterVariant::{Default, Even, First};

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

/// A copy of `doc` with parts replaced.
fn patched(doc: &DocxDocument, parts: &[(&str, String)]) -> DocxDocument {
    let patches: PartPatches = parts
        .iter()
        .map(|(name, xml)| (name.to_string(), Some(xml.clone().into_bytes())))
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

fn refuse(doc: &DocxDocument, edit: DocxOperation) -> String {
    doc.apply(&transaction(doc, vec![edit], false)).unwrap_err()
}

/// `set_header_footer` with one line and nothing else set.
fn set(kind: DocxHeaderFooterKind, text: &str) -> Edit {
    Edit {
        kind,
        text: text.into(),
        page_number: false,
        alignment: None,
        variant: Default,
        section: None,
        lines: Vec::new(),
        page_count: false,
    }
}

/// The operation's fields, so a test changes only the ones it is about.
#[derive(Clone)]
struct Edit {
    kind: DocxHeaderFooterKind,
    text: String,
    page_number: bool,
    alignment: Option<DocxAlignment>,
    variant: DocxHeaderFooterVariant,
    section: Option<usize>,
    lines: Vec<String>,
    page_count: bool,
}

impl Edit {
    fn variant(mut self, variant: DocxHeaderFooterVariant) -> Self {
        self.variant = variant;
        self
    }
    fn section(mut self, section: usize) -> Self {
        self.section = Some(section);
        self
    }
    fn lines(mut self, lines: &[&str]) -> Self {
        self.text.clear();
        self.lines = lines.iter().map(|line| line.to_string()).collect();
        self
    }
    fn page_of_pages(mut self) -> Self {
        self.page_number = true;
        self.page_count = true;
        self
    }
    fn op(self) -> DocxOperation {
        DocxOperation::SetHeaderFooter {
            kind: self.kind,
            text: self.text,
            page_number: self.page_number,
            alignment: self.alignment,
            variant: self.variant,
            section: self.section,
            lines: self.lines,
            page_count: self.page_count,
        }
    }
}

fn png(colour: [u8; 3]) -> DocxImageSpec {
    let pixels = image::RgbImage::from_pixel(4, 2, image::Rgb(colour));
    let mut bytes = Cursor::new(Vec::new());
    pixels
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    DocxImageSpec {
        bytes: bytes.into_inner(),
        format: DocxImageFormat::Png,
        width_twips: 1440,
        height_twips: 720,
        alt_text: "Company logo".into(),
    }
}

fn logo(
    kind: DocxHeaderFooterKind,
    variant: DocxHeaderFooterVariant,
    section: Option<usize>,
    colour: [u8; 3],
) -> DocxOperation {
    DocxOperation::SetHeaderFooterImage {
        kind,
        variant,
        section,
        image: png(colour),
    }
}

/// The paragraphs the reader reads in `part`.
fn texts(doc: &DocxDocument, part: &str) -> Vec<String> {
    doc.descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == part)
        .map(|paragraph| paragraph.text.clone())
        .collect()
}

fn slot(
    section: &DocxSection,
    kind: DocxHeaderFooterKind,
    variant: DocxHeaderFooterVariant,
) -> DocxHeaderFooterRef {
    let refs = match kind {
        Header => &section.headers,
        Footer => &section.footers,
    };
    refs.iter()
        .find(|reference| reference.variant == variant)
        .cloned()
        .unwrap()
}

fn drawn(
    doc: &DocxDocument,
    kind: DocxHeaderFooterKind,
    variant: DocxHeaderFooterVariant,
) -> Vec<(Option<String>, Option<usize>)> {
    doc.sections()
        .unwrap()
        .iter()
        .map(|section| {
            let reference = slot(section, kind, variant);
            (reference.part, reference.inherited_from)
        })
        .collect()
}

fn warnings(receipt: &DocxEditReceipt) -> Vec<String> {
    receipt.steps[0].warnings.clone()
}

#[test]
fn the_sections_corpus_takes_its_first_even_and_later_section_slots_in_their_own_parts() {
    let doc = fixture("sections.docx");
    let before = xml(&doc, "word/document.xml");

    // Section 1's first page: replaced in its part; titlePg was on already.
    let (first, receipt) = apply(&doc, vec![set(Header, "Cover").variant(First).op()]);
    assert_eq!(receipt.steps[0].part, "word/header2.xml");
    assert_eq!(texts(&first, "word/header2.xml"), ["Cover"]);
    assert_eq!(texts(&first, "word/header1.xml"), ["Default header"]);
    assert_eq!(xml(&first, "word/document.xml"), before);
    assert_eq!(warnings(&receipt), Vec::<String>::new());

    // Even pages: settings already say odd and even differ.
    let (even, receipt) = apply(&doc, vec![set(Header, "Left page").variant(Even).op()]);
    assert_eq!(receipt.steps[0].part, "word/header3.xml");
    assert_eq!(texts(&even, "word/header3.xml"), ["Left page"]);
    assert_eq!(
        xml(&even, "word/settings.xml"),
        xml(&doc, "word/settings.xml")
    );
    assert_eq!(warnings(&receipt), Vec::<String>::new());

    // Section 3's own default footer, by ordinal: its even pages still show
    // no footer, since no section up to it defines an even-page one.
    let (third, receipt) = apply(&doc, vec![set(Footer, "Appendix").section(2).op()]);
    assert_eq!(receipt.steps[0].part, "word/footer1.xml");
    assert_eq!(texts(&third, "word/footer1.xml"), ["Appendix"]);
    assert_eq!(
        warnings(&receipt),
        ["even pages in section 3 show no footer: the document has different odd and even pages but no section up to it defines an even-page footer, so Word leaves them blank; this set the default footer, which shows on odd pages"]
    );
}

#[test]
fn a_section_without_its_own_header_gains_one_and_only_later_sections_inherit_it() {
    let doc = fixture("sections.docx");
    let (edited, receipt) = apply(&doc, vec![set(Header, "Landscape").section(1).op()]);
    let part = receipt.steps[0].part.clone();
    assert_eq!(part, "word/header4.xml");
    assert_eq!(texts(&edited, &part), ["Landscape"]);
    // Section 1 keeps its own; section 2 now declares the new one; section
    // 3, which declares none, inherits it from section 2 instead of 1.
    assert_eq!(
        drawn(&doc, Header, Default),
        [
            (Some("word/header1.xml".into()), None),
            (Some("word/header1.xml".into()), Some(0)),
            (Some("word/header1.xml".into()), Some(0)),
        ]
    );
    assert_eq!(
        drawn(&edited, Header, Default),
        [
            (Some("word/header1.xml".into()), None),
            (Some(part.clone()), None),
            (Some(part.clone()), Some(1)),
        ]
    );
    // The first-page and even-page chains are untouched.
    for variant in [First, Even] {
        assert_eq!(
            drawn(&edited, Header, variant),
            drawn(&doc, Header, variant)
        );
    }
    // Section 2's even pages show section 1's even-page header: said, with
    // the section numbered.
    assert_eq!(
        warnings(&receipt),
        ["even pages in section 2 show section 1's even-page header; this set the default header, which shows on odd pages"]
    );
    // What the receipt says and what the typed sections read agree.
    let section = &edited.sections().unwrap()[1];
    let even = slot(section, Header, Even);
    assert!(even.shown && even.inherited_from == Some(0));
}

#[test]
fn several_lines_and_page_x_of_y_are_paragraphs_and_live_fields() {
    let doc = created(&["Body"]);
    let (edited, receipt) = apply(
        &doc,
        vec![set(Footer, "")
            .lines(&["Acme Holdings", "Confidential", "Page "])
            .page_of_pages()
            .op()],
    );
    let part = receipt.steps[0].part.clone();
    // The reader counts a field's instruction as run text.
    assert_eq!(
        texts(&edited, &part),
        [
            "Acme Holdings",
            "Confidential",
            "Page  PAGE 1 of  NUMPAGES 1"
        ]
    );
    let fields: Vec<(String, bool)> = edited
        .fields()
        .unwrap()
        .into_iter()
        .filter(|field| field.part == part)
        .map(|field| (field.instruction, field.layout_dependent))
        .collect();
    assert_eq!(fields, [("PAGE".into(), true), ("NUMPAGES".into(), true)]);
    let footer = xml(&edited, &part);
    assert_eq!(footer.matches("<w:p>").count(), 3, "{footer}");
    assert!(footer.contains(r#"<w:t xml:space="preserve"> of </w:t>"#));
}

#[test]
fn text_and_logo_are_set_apart_and_each_can_be_set_again() {
    let doc = fixture("report.docx");
    let header = "word/header1.xml";
    // A logo above the report's plain header line: the line stays.
    let (placed, receipt) = apply(&doc, vec![logo(Header, Default, None, [200, 30, 30])]);
    assert_eq!(receipt.steps[0].part, header);
    let before_text = texts(&doc, header);
    assert_eq!(
        texts(&placed, header),
        [vec![String::new()], before_text.clone()].concat()
    );
    let placements = placed.image_placements().unwrap().placements;
    let in_header: Vec<_> = placements
        .iter()
        .filter(|image| image.anchor.part == header)
        .collect();
    assert_eq!(in_header.len(), 1);

    // Three lines of text under it: the logo stays.
    let (lined, _) = apply(
        &placed,
        vec![set(Header, "")
            .lines(&["Acme", "Quarterly report", "Draft"])
            .op()],
    );
    assert_eq!(
        texts(&lined, header),
        ["", "Acme", "Quarterly report", "Draft"]
    );
    let logo_paragraph = |doc: &DocxDocument| {
        let part = xml(doc, header);
        let layout = parts::header_footer_layout(&part).unwrap().unwrap();
        let span = layout.picture.unwrap();
        part[span.start..span.end].to_string()
    };
    assert_eq!(logo_paragraph(&lined), logo_paragraph(&placed));

    // A new logo replaces the old one; the text stays; one picture.
    let (swapped, receipt) = apply(&lined, vec![logo(Header, Default, None, [30, 30, 200])]);
    assert!(receipt.steps[0].verified, "{}", receipt.steps[0].detail);
    assert_eq!(texts(&swapped, header), texts(&lined, header));
    assert_ne!(logo_paragraph(&swapped), logo_paragraph(&lined));
    let in_header = swapped
        .image_placements()
        .unwrap()
        .placements
        .into_iter()
        .filter(|image| image.anchor.part == header)
        .count();
    assert_eq!(in_header, 1);

    // Both in one transaction: each step checks only what it wrote.
    let (both, receipt) = apply(
        &doc,
        vec![
            set(Header, "Letterhead").op(),
            logo(Header, Default, None, [10, 120, 10]),
        ],
    );
    assert_eq!(texts(&both, header), ["", "Letterhead"]);
    assert!(receipt.steps.iter().all(|step| step.verified));
}

#[test]
fn a_logo_needs_a_part_and_ids_that_are_its_own() {
    // No header yet: a part holding only the picture.
    let doc = created(&["Body"]);
    let (edited, receipt) = apply(&doc, vec![logo(Header, Default, None, [9, 9, 9])]);
    let part = receipt.steps[0].part.clone();
    assert_eq!(texts(&edited, &part), [""]);
    let header = xml(&edited, &part);
    let layout = parts::header_footer_layout(&header).unwrap().unwrap();
    assert!(layout.picture.is_some());
    // A second picture, in the footer, takes the next drawing id.
    let (both, _) = apply(&edited, vec![logo(Footer, Default, None, [8, 8, 8])]);
    let ids: Vec<usize> = ["word/header1.xml", "word/footer1.xml"]
        .iter()
        .map(|part| parts::max_drawing_id(&xml(&both, part)))
        .collect();
    assert_eq!(ids, [1, 2]);
    // Too tall for a header.
    let mut tall = png([1, 2, 3]);
    tall.height_twips = 20_000;
    assert!(!refuse(
        &doc,
        DocxOperation::SetHeaderFooterImage {
            kind: Header,
            variant: Default,
            section: None,
            image: tall,
        }
    )
    .is_empty());
}

/// Logo first, then text: the part holds only the picture, so the text
/// goes after it. The receipt checks that the logo is still there, and
/// follows a logo a later step of the same transaction puts in its place.
#[test]
fn text_set_on_a_logo_only_part_goes_under_the_logo() {
    let (placed, receipt) = apply(
        &created(&["Body"]),
        vec![logo(Header, Default, None, [40, 90, 160])],
    );
    let header = receipt.steps[0].part.clone();
    let logo_paragraph = |doc: &DocxDocument| {
        let part = xml(doc, &header);
        let span = parts::header_footer_layout(&part)
            .unwrap()
            .unwrap()
            .picture
            .unwrap();
        part[span.start..span.end].to_string()
    };
    let lines = ["Acme Ltd", "1 Main Street"];
    let (lined, receipt) = apply(&placed, vec![set(Header, "").lines(&lines).op()]);
    assert_eq!(receipt.steps[0].part, header);
    assert_eq!(texts(&lined, &header), ["", "Acme Ltd", "1 Main Street"]);
    assert_eq!(logo_paragraph(&lined), logo_paragraph(&placed));

    // Text, then a new logo, in one transaction: the text step's kept
    // logo is the new one, and both steps verify.
    let (both, receipt) = apply(
        &placed,
        vec![
            set(Header, "").lines(&lines).op(),
            logo(Header, Default, None, [160, 90, 40]),
        ],
    );
    assert!(receipt.steps.iter().all(|step| step.verified));
    assert_eq!(texts(&both, &header), ["", "Acme Ltd", "1 Main Street"]);
    assert_ne!(logo_paragraph(&both), logo_paragraph(&placed));
}

/// Word's own logo header: Word for Mac 16.113.2 inserted the picture and
/// a line under it by script (`native-word/README.md`). Both operations
/// take it and keep the other's half.
#[test]
fn a_logo_header_word_inserted_takes_new_lines_and_a_new_logo() {
    let doc = fixture("native-word/header-logo-word.docx");
    let header = slot(&doc.sections().unwrap()[0], Header, Default);
    assert!(header.replaceable, "{header:?}");
    let part = header.part.unwrap();
    assert_eq!(texts(&doc, &part), ["", "Acme Ltd, 1 Main Street"]);
    let logo_paragraph = |doc: &DocxDocument| {
        let xml = xml(doc, &part);
        let span = parts::header_footer_layout(&xml)
            .unwrap()
            .unwrap()
            .picture
            .unwrap();
        xml[span.start..span.end].to_string()
    };
    let (lined, _) = apply(
        &doc,
        vec![set(Header, "").lines(&["Acme Ltd", "1 Main Street"]).op()],
    );
    assert_eq!(texts(&lined, &part), ["", "Acme Ltd", "1 Main Street"]);
    assert_eq!(logo_paragraph(&lined), logo_paragraph(&doc));
    let (swapped, _) = apply(&doc, vec![logo(Header, Default, None, [7, 7, 7])]);
    assert_eq!(texts(&swapped, &part), texts(&doc, &part));
    assert_ne!(logo_paragraph(&swapped), logo_paragraph(&doc));
}

#[test]
fn a_first_page_header_turns_on_the_first_page_and_says_the_footer_there_is_blank() {
    let doc = created(&["Body"]);
    // Blank, which only a first-page or even-page variant may be.
    let (edited, receipt) = apply(&doc, vec![set(Header, "").variant(First).op()]);
    let part = receipt.steps[0].part.clone();
    assert_eq!(texts(&edited, &part), [""]);
    let document = xml(&edited, "word/document.xml");
    assert!(document.contains("<w:titlePg/>"), "{document}");
    assert_eq!(
        warnings(&receipt),
        ["section 1 now has a different first page (w:titlePg), so its first page shows no footer: no section up to it defines a first-page footer, so Word leaves it blank"]
    );
    let section = &edited.sections().unwrap()[0];
    assert!(section.title_page);
    assert_eq!(slot(section, Header, First).part, Some(part));
    let footer = slot(section, Footer, First);
    assert!(footer.shown && footer.part.is_none());

    // Once the first page is on, a first-page footer says nothing more.
    let (_, receipt) = apply(&edited, vec![set(Footer, "Title page").variant(First).op()]);
    assert_eq!(warnings(&receipt), Vec::<String>::new());

    // A section with a first-page reference but titlePg off gets it on.
    let sections = fixture("sections.docx");
    let off = patched(
        &sections,
        &[(
            "word/document.xml",
            xml(&sections, "word/document.xml").replacen("<w:titlePg/>", "", 1),
        )],
    );
    let (on, receipt) = apply(&off, vec![set(Header, "Cover").variant(First).op()]);
    assert_eq!(receipt.steps[0].part, "word/header2.xml");
    assert!(on.sections().unwrap()[0].title_page);
    assert_eq!(
        warnings(&receipt),
        ["section 1 now has a different first page (w:titlePg), so its first page shows no footer: no section up to it defines a first-page footer, so Word leaves it blank"]
    );
}

#[test]
fn an_even_page_header_turns_on_odd_and_even_pages_for_the_whole_document() {
    let doc = created(&["Body"]);
    let (edited, receipt) = apply(&doc, vec![set(Header, "Left").variant(Even).op()]);
    let settings = xml(&edited, "word/settings.xml");
    // After defaultTabStop, before characterSpacingControl (CT_Settings).
    assert!(
        settings.contains(
            r#"<w:defaultTabStop w:val="720"/><w:evenAndOddHeaders/><w:characterSpacingControl"#
        ),
        "{settings}"
    );
    assert_eq!(
        warnings(&receipt),
        ["odd and even pages now differ in the whole document (w:evenAndOddHeaders), so every section's even pages show its even-page header and footer, not the default ones; none is defined for the footer in section(s) 1, so Word leaves those even pages blank"]
    );
    // A switched-off setting is switched on where it stands.
    let off = patched(
        &doc,
        &[(
            "word/settings.xml",
            xml(&doc, "word/settings.xml").replace(
                "<w:compat>",
                r#"<w:evenAndOddHeaders w:val="false"/><w:compat>"#,
            ),
        )],
    );
    let (on, _) = apply(&off, vec![set(Footer, "Left").variant(Even).op()]);
    let settings = xml(&on, "word/settings.xml");
    assert_eq!(
        settings.matches("evenAndOddHeaders").count(),
        1,
        "{settings}"
    );
    assert!(settings.contains("<w:evenAndOddHeaders/><w:compat>"));
}

#[test]
fn setting_the_default_of_a_later_section_warns_as_the_first_sections_does() {
    // The sections corpus's section 2 has no titlePg: switch it on.
    let doc = fixture("sections.docx");
    let document = xml(&doc, "word/document.xml");
    let second_start = document.match_indices("<w:sectPr>").nth(1).unwrap().0;
    let with_title_page = format!(
        "{}{}",
        &document[..second_start],
        document[second_start..].replacen("<w:docGrid", "<w:titlePg/><w:docGrid", 1)
    );
    let doc = patched(&doc, &[("word/document.xml", with_title_page)]);
    let (_, receipt) = apply(&doc, vec![set(Header, "Landscape").section(1).op()]);
    assert_eq!(
        warnings(&receipt),
        [
            "the first page of section 2 shows section 1's first-page header; this set the default header",
            "even pages in section 2 show section 1's even-page header; this set the default header, which shows on odd pages",
        ]
    );
}

/// A later section that declares its own first-page and even-page headers
/// keeps them, as `sections()` reads them: setting its default says so.
#[test]
fn a_later_sections_own_first_page_and_even_page_headers_are_named_as_kept() {
    let doc = fixture("sections.docx");
    let document = xml(&doc, "word/document.xml");
    let second_start = document.match_indices("<w:sectPr>").nth(1).unwrap().0;
    let own = format!(
        "{}{}",
        &document[..second_start],
        document[second_start..]
            .replacen(
                "<w:sectPr>",
                r#"<w:sectPr><w:headerReference w:type="first" r:id="rId10"/><w:headerReference w:type="even" r:id="rId11"/>"#,
                1
            )
            .replacen("<w:docGrid", "<w:titlePg/><w:docGrid", 1)
    );
    let doc = patched(&doc, &[("word/document.xml", own)]);
    let second = &doc.sections().unwrap()[1];
    for variant in [First, Even] {
        let reference = slot(second, Header, variant);
        assert!(
            reference.shown && reference.part.is_some() && reference.inherited_from.is_none(),
            "{reference:?}"
        );
    }
    let (_, receipt) = apply(&doc, vec![set(Header, "Landscape").section(1).op()]);
    assert_eq!(
        warnings(&receipt),
        [
            "the first page of section 2 keeps its own first-page header; this set the default header",
            "even pages in section 2 keep its own even-page header; this set the default header, which shows on odd pages",
        ]
    );
}

#[test]
fn a_part_two_slots_share_is_named_as_changed_in_both() {
    let doc = fixture("sections.docx");
    let document = xml(&doc, "word/document.xml");
    let second_start = document.match_indices("<w:sectPr>").nth(1).unwrap().0;
    let shared = format!(
        "{}{}",
        &document[..second_start],
        document[second_start..].replacen(
            "<w:sectPr>",
            r#"<w:sectPr><w:headerReference w:type="default" r:id="rId9"/>"#,
            1
        )
    );
    let doc = patched(&doc, &[("word/document.xml", shared)]);
    let (_, receipt) = apply(&doc, vec![set(Header, "Both").section(1).op()]);
    assert!(
        warnings(&receipt).iter().any(|warning| warning
            == "word/header1.xml is also section 1's default header, so this changed it there too"),
        "{:?}",
        warnings(&receipt)
    );
}

#[test]
fn a_header_holding_a_table_or_a_floating_picture_still_refuses() {
    let doc = fixture("report.docx");
    let header = xml(&doc, "word/header1.xml");
    let with = |body: &str| {
        let root_end = header
            .find("<w:p>")
            .or_else(|| header.find("<w:p "))
            .unwrap();
        patched(
            &doc,
            &[(
                "word/header1.xml",
                format!("{}{body}{}", &header[..root_end], &header[root_end..]),
            )],
        )
    };
    let table = with("<w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>");
    for edit in [
        set(Header, "Flat").op(),
        logo(Header, Default, None, [1, 1, 1]),
    ] {
        let error = refuse(&table, edit);
        assert!(error.contains("holds more than lines of text"), "{error}");
    }
    // The other slots of the same document are still editable.
    apply(&table, vec![set(Footer, "Footer").op()]);
}

#[test]
fn replaceable_parts_are_exactly_what_the_two_operations_write() {
    let part = |body: &str| {
        format!(
            r#"<w:hdr xmlns:w="w" xmlns:wp="wp" xmlns:a="a" xmlns:pic="pic" xmlns:r="r">{body}</w:hdr>"#
        )
    };
    let picture = r#"<w:p><w:r><w:drawing><wp:inline><wp:extent cx="1" cy="1"/><wp:docPr id="1" name="Logo"/><a:graphic><a:graphicData uri="u"><pic:pic><pic:nvPicPr><pic:cNvPr id="0" name="Logo"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rId1"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1" cy="1"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#;
    let line = r#"<w:p><w:r><w:t>Acme</w:t></w:r></w:p>"#;
    let page_of_pages = r#"<w:p><w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple><w:r><w:t xml:space="preserve"> of </w:t></w:r><w:fldSimple w:instr=" NUMPAGES \* MERGEFORMAT "><w:r><w:t>9</w:t></w:r></w:fldSimple></w:p>"#;
    let replaceable = |body: &str| parts::is_replaceable_header_footer(&part(body)).unwrap();
    assert!(replaceable(&format!("{picture}{line}{page_of_pages}")));
    assert!(replaceable(picture));
    assert!(replaceable(&format!("{line}{line}{line}")));
    // A picture after the first paragraph, two pictures, text beside it.
    assert!(!replaceable(&format!("{line}{picture}")));
    assert!(!replaceable(&format!("{picture}{picture}")));
    assert!(!replaceable(&picture.replace(
        "</w:r></w:p>",
        "</w:r><w:r><w:t>Acme</w:t></w:r></w:p>"
    )));
    // A floating picture, an empty drawing, a text box shape.
    assert!(!replaceable(&picture.replace("wp:inline", "wp:anchor")));
    assert!(!replaceable(r#"<w:p><w:r><w:drawing/></w:r></w:p>"#));
    assert!(!replaceable(&picture.replace(
        "<pic:pic>",
        "<wps:wsp><wps:txbx/></wps:wsp><pic:pic>"
    )));
    // Another field, a table, nothing at all.
    assert!(!replaceable(
        r#"<w:p><w:r><w:instrText> DATE </w:instrText></w:r></w:p>"#
    ));
    assert!(!replaceable(
        r#"<w:p><w:fldSimple w:instr=" SECTIONPAGES "/></w:p>"#
    ));
    assert!(!replaceable(
        r#"<w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>"#
    ));
    assert!(!replaceable(""));
}

#[test]
fn what_set_header_footer_refuses_and_why() {
    let doc = created(&["Body"]);
    let refused = |edit: Edit| refuse(&doc, edit.op());
    let mut both = set(Header, "One").lines(&["Two"]);
    both.text = "One".into();
    assert!(refused(both).contains("text or as lines, not both"));
    let nine: Vec<String> = (1..=9).map(|n| n.to_string()).collect();
    let nine: Vec<&str> = nine.iter().map(String::as_str).collect();
    assert!(refused(set(Header, "").lines(&nine)).contains("at most 8 lines"));
    assert!(refused(set(Header, "").lines(&["One\nTwo"])).contains("no line break"));
    let mut count_only = set(Footer, "Page ");
    count_only.page_count = true;
    assert!(refused(count_only).contains("set page_number too"));
    assert!(
        refused(set(Header, "Draft").section(1)).contains("section 1 has no section properties")
    );
    // A section ordinal is only good for the revision it was read from.
    let unguarded = DocxTransaction {
        base_revision: None,
        ..transaction(&doc, vec![set(Header, "Draft").section(0).op()], false)
    };
    assert!(doc
        .apply(&unguarded)
        .unwrap_err()
        .contains("section-addressed operations require base_revision"));
    // Without a settings part there is nowhere to turn on even pages.
    let bare = bare_document();
    assert!(refuse(&bare, set(Header, "Left").variant(Even).op()).contains("no settings part"));
}

/// A body and nothing else: no styles, settings or sections.
fn bare_document() -> DocxDocument {
    use std::io::Write;
    let mut bytes = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut bytes);
        let options =
            zip::write::SimpleFileOptions::default().last_modified_time(zip::DateTime::default());
        for (name, content) in [
            (
                "[Content_Types].xml",
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
            ),
            (
                "word/document.xml",
                r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Body</w:t></w:r></w:p></w:body></w:document>"#,
            ),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    DocxDocument::open(bytes.into_inner()).unwrap()
}

#[test]
fn a_first_page_header_in_a_package_with_no_section_gains_one_section() {
    let doc = bare_document();
    let (edited, _) = apply(&doc, vec![set(Header, "Cover").variant(First).op()]);
    let document = xml(&edited, "word/document.xml");
    assert_eq!(document.matches("<w:sectPr>").count(), 1, "{document}");
    assert!(document.contains(r#"w:type="first""#) && document.contains("<w:titlePg/>"));
    assert_eq!(edited.sections().unwrap().len(), 1);
}

#[test]
fn another_writers_logo_header_takes_new_text_and_a_new_logo_and_its_table_footer_refuses() {
    let doc = fixture("letterhead.docx");
    let header = "word/header1.xml";
    assert_eq!(texts(&doc, header), ["", "Acme Holdings"]);
    let (text_set, _) = apply(
        &doc,
        vec![set(Header, "").lines(&["Acme", "Est. 1901"]).op()],
    );
    assert_eq!(texts(&text_set, header), ["", "Acme", "Est. 1901"]);
    let original = xml(&doc, header);
    let picture = parts::header_footer_layout(&original)
        .unwrap()
        .unwrap()
        .picture
        .unwrap();
    assert!(xml(&text_set, header).contains(&original[picture.start..picture.end]));

    let (swapped, _) = apply(&text_set, vec![logo(Header, Default, None, [0, 90, 0])]);
    assert_eq!(texts(&swapped, header), ["", "Acme", "Est. 1901"]);
    assert!(!xml(&swapped, header).contains(&original[picture.start..picture.end]));

    let error = refuse(&doc, set(Footer, "Flat").op());
    assert!(error.contains("holds more than lines of text"), "{error}");
}

#[test]
fn a_page_x_of_y_footer_another_writer_saved_is_set_again() {
    // "Page PAGE of NUMPAGES" in Word's complex-field form.
    let doc = fixture("notes-fields.docx");
    let (edited, receipt) = apply(&doc, vec![set(Footer, "Sheet ").page_of_pages().op()]);
    assert_eq!(receipt.steps[0].part, "word/footer1.xml");
    assert_eq!(
        texts(&edited, "word/footer1.xml"),
        ["Sheet  PAGE 1 of  NUMPAGES 1"]
    );
    // And again: what it wrote it reads as its own.
    apply(&edited, vec![set(Footer, "Page ").page_of_pages().op()]);
}

/// The receipt check reads the saved document, so an expectation the file
/// does not meet fails: other text, another picture, another slot, a
/// switch that is off.
#[test]
fn the_check_fails_whatever_the_saved_slot_does_not_show() {
    let doc = created(&["Body"]);
    let (edited, receipt) = apply(
        &doc,
        vec![
            set(Header, "Cover").variant(First).op(),
            logo(Header, First, None, [5, 5, 5]),
        ],
    );
    let part = receipt.steps[0].part.clone();
    let package = edited.package();
    let expected =
        |lines: Option<Vec<String>>, picture: Option<super::Picture>| super::Expectation {
            part: part.clone(),
            kind: Header,
            variant: First,
            section: 0,
            lines,
            picture,
            kept_picture: None,
        };
    let verdict = |expectation: &super::Expectation| {
        super::check(expectation, edited.descriptor(), &package).0
    };
    let written = expected(Some(vec!["Cover".into()]), None);
    assert!(verdict(&written));
    assert!(!verdict(&expected(Some(vec!["Other".into()]), None)));
    assert!(!verdict(&expected(
        None,
        Some(super::Picture {
            relation: "rId1".into(),
            media: "word/media/image1.png".into(),
            sha256: "0".repeat(64),
        })
    )));
    // A text step that kept a logo: the saved part must still hold it.
    let found = super::read_slot(&written, package.as_ref().unwrap())
        .unwrap()
        .1
        .unwrap();
    assert!(verdict(&super::Expectation {
        kept_picture: Some(found.clone()),
        ..written.clone()
    }));
    assert!(!verdict(&super::Expectation {
        kept_picture: Some(super::Picture {
            sha256: "0".repeat(64),
            ..found
        }),
        ..written.clone()
    }));
    for wrong in [
        super::Expectation {
            variant: Default,
            ..written.clone()
        },
        super::Expectation {
            section: 1,
            ..written.clone()
        },
        super::Expectation {
            kind: Footer,
            ..written.clone()
        },
    ] {
        assert!(!verdict(&wrong));
    }
    let off = patched(
        &edited,
        &[(
            "word/document.xml",
            xml(&edited, "word/document.xml").replace("<w:titlePg/>", ""),
        )],
    );
    assert!(!super::check(&written, off.descriptor(), &off.package()).0);
}

/// Word's double-click on a page with no header: an empty one to type in.
/// Only where the section shows none; one it inherits would be split from
/// the sections it is linked to. One it declares is cleared (see
/// a_blank_default_set_clears_the_text_of_a_declared_part).
#[test]
fn a_blank_default_header_or_footer_is_created_only_where_none_shows() {
    let doc = fixture("review.docx");
    assert_eq!(doc.descriptor().structure.header_count, 0);
    for kind in [Header, Footer] {
        let (edited, receipt) = apply(&doc, vec![set(kind, "").op()]);
        let part = receipt.steps[0].part.clone();
        assert_eq!(part, format!("word/{}1.xml", kind.name()));
        assert_eq!(texts(&edited, &part), [""]);
        assert_eq!(xml(&edited, &part).matches("<w:p>").count(), 1);
        let section = &edited.sections().unwrap()[0];
        assert_eq!(slot(section, kind, Default).part.as_deref(), Some(&*part));
        assert!(xml(&edited, "[Content_Types].xml").contains(&format!(r#"PartName="/{part}""#)));
        assert!(xml(&edited, "word/_rels/document.xml.rels")
            .contains(&format!(r#"Target="{}1.xml""#, kind.name())));

        // The empty paragraph takes typing, as any header line does.
        let anchor = edited
            .descriptor()
            .paragraphs
            .iter()
            .find(|paragraph| paragraph.anchor.part == part)
            .unwrap()
            .anchor
            .clone();
        let (typed, _) = apply(
            &edited,
            vec![DocxOperation::InsertText {
                anchor,
                offset: 0,
                text: "Acme".into(),
                after_objects: None,
            }],
        );
        assert_eq!(texts(&typed, &part), ["Acme"]);
    }

    // Inherited: section 2 draws section 1's header, and a part of its own
    // would split it off.
    let sections = fixture("sections.docx");
    let error = refuse(&sections, set(Header, "").section(1).op());
    assert!(
        error.contains("section 2 inherits its default header from section 1: clear it there"),
        "{error}"
    );
    assert_eq!(
        drawn(&sections, Header, Default)[1],
        (Some("word/header1.xml".into()), Some(0))
    );
    // Section 1 declares no footer and none before it does: it gains one,
    // and section 2 inherits it, as text would.
    let (footed, receipt) = apply(&sections, vec![set(Footer, "").op()]);
    let part = receipt.steps[0].part.clone();
    assert_eq!(
        drawn(&footed, Footer, Default),
        [
            (Some(part.clone()), None),
            (Some(part), Some(0)),
            (Some("word/footer1.xml".into()), None),
        ]
    );
}

/// Word's Remove Header and Remove Footer: a blank default set over a
/// part the section declares clears its text, page numbers included, to
/// the one empty paragraph a reader types into. A leading picture stays,
/// as setting text always keeps it; a richer part still refuses.
#[test]
fn a_blank_default_set_clears_the_text_of_a_declared_part() {
    let report = fixture("report.docx");
    let footer = "word/footer1.xml";
    assert!(xml(&report, footer).contains("PAGE"));
    let (cleared, receipt) = apply(&report, vec![set(Footer, "").op()]);
    assert!(receipt.steps[0].verified, "{}", receipt.steps[0].detail);
    assert_eq!(receipt.steps[0].part, footer);
    assert_eq!(texts(&cleared, footer), [""]);
    assert!(!xml(&cleared, footer).contains("PAGE"));
    assert_eq!(
        slot(&cleared.sections().unwrap()[0], Footer, Default)
            .part
            .as_deref(),
        Some(footer)
    );
    assert_eq!(cleared.descriptor().structure.footer_count, 1);
    // The empty line takes typing, as the new part's does.
    let anchor = cleared
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.anchor.part == footer)
        .unwrap()
        .anchor
        .clone();
    let (typed, _) = apply(
        &cleared,
        vec![DocxOperation::InsertText {
            anchor,
            offset: 0,
            text: "Confidential".into(),
            after_objects: None,
        }],
    );
    assert_eq!(texts(&typed, footer), ["Confidential"]);

    // A logo above the header's line stays; the line goes.
    let header = "word/header1.xml";
    let (placed, _) = apply(&report, vec![logo(Header, Default, None, [200, 30, 30])]);
    let (cleared, receipt) = apply(&placed, vec![set(Header, "").op()]);
    assert!(receipt.steps[0].verified, "{}", receipt.steps[0].detail);
    assert_eq!(texts(&cleared, header), ["", ""]);
    let pictures = |doc: &DocxDocument| {
        doc.image_placements()
            .unwrap()
            .placements
            .iter()
            .filter(|image| image.anchor.part == header)
            .count()
    };
    assert_eq!(pictures(&cleared), 1);

    // A footer holding a table is not cleared: that would discard it.
    let letterhead = fixture("letterhead.docx");
    let error = refuse(&letterhead, set(Footer, "").op());
    assert!(error.contains("holds more than lines of text"), "{error}");
}

fn options(
    section: Option<usize>,
    different_first_page: Option<bool>,
    different_odd_even: Option<bool>,
) -> DocxOperation {
    DocxOperation::SetHeaderFooterOptions {
        section,
        different_first_page,
        different_odd_even,
    }
}

fn even_shown(doc: &DocxDocument) -> Vec<bool> {
    doc.sections()
        .unwrap()
        .iter()
        .flat_map(|section| [slot(section, Header, Even), slot(section, Footer, Even)])
        .map(|reference| reference.shown)
        .collect()
}

/// Word's Different First Page and Different Odd & Even Pages: each flips
/// its switch and nothing else, so a first-page or even-page header turned
/// off stays wired and shows again when turned back on.
#[test]
fn header_footer_options_flip_their_switches_and_keep_every_part() {
    let doc = fixture("sections.docx");
    assert!(doc.sections().unwrap()[0].title_page);

    let (off, receipt) = apply(&doc, vec![options(Some(0), Some(false), None)]);
    assert!(!off.sections().unwrap()[0].title_page);
    assert!(!xml(&off, "word/document.xml").contains("titlePg"));
    for variant in [Default, First, Even] {
        assert_eq!(drawn(&off, Header, variant), drawn(&doc, Header, variant));
    }
    assert!(off.package().unwrap().has_part("word/header2.xml"));
    assert_eq!(
        (receipt.steps[0].part.as_str(), receipt.steps[0].tracked),
        ("word/document.xml", false)
    );
    assert_eq!(
        warnings(&receipt),
        ["section 1 no longer has a different first page, so its first page shows the section's default header and footer; any first-page header or footer stays in the document and shows again when the option is turned back on"]
    );
    let (on, receipt) = apply(&off, vec![options(Some(0), Some(true), None)]);
    assert!(on.sections().unwrap()[0].title_page);
    assert_eq!(
        slot(&on.sections().unwrap()[0], Header, First)
            .part
            .as_deref(),
        Some("word/header2.xml")
    );
    assert_eq!(
        warnings(&receipt),
        ["section 1 now has a different first page (w:titlePg), so its first page shows its own first-page header and no footer: no section up to it defines a first-page footer, so Word leaves it blank"]
    );

    assert!(even_shown(&doc).iter().all(|shown| *shown));
    let (single, receipt) = apply(&doc, vec![options(None, None, Some(false))]);
    assert_eq!(receipt.steps[0].part, "word/settings.xml");
    assert!(even_shown(&single).iter().all(|shown| !shown));
    assert!(!xml(&single, "word/settings.xml").contains("evenAndOddHeaders"));
    assert_eq!(drawn(&single, Header, Even), drawn(&doc, Header, Even));
    assert!(warnings(&receipt)[0].starts_with("odd and even pages no longer differ"));
    let (double, receipt) = apply(&single, vec![options(None, None, Some(true))]);
    assert!(even_shown(&double).iter().all(|shown| *shown));
    assert!(warnings(&receipt)[0].starts_with("odd and even pages now differ"));

    // Both at once, tracked: written directly, and said.
    let (both, receipt) = doc
        .apply(&transaction(
            &doc,
            vec![options(Some(0), Some(false), Some(false))],
            true,
        ))
        .unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    assert!(!receipt.steps[0].tracked);
    assert!(warnings(&receipt)[0].contains("not recorded as tracked changes"));
    assert!(!both.sections().unwrap()[0].title_page);
    assert!(even_shown(&both).iter().all(|shown| !shown));

    // A later section's first page, with none defined there.
    let (later, receipt) = apply(&doc, vec![options(Some(2), Some(true), None)]);
    assert!(later.sections().unwrap()[2].title_page);
    assert_eq!(
        warnings(&receipt),
        ["section 3 now has a different first page (w:titlePg), so its first page shows section 1's first-page header and no footer: no section up to it defines a first-page footer, so Word leaves it blank"]
    );
}

#[test]
fn what_set_header_footer_options_refuses_and_why() {
    let doc = fixture("sections.docx");
    let error = refuse(&doc, options(None, None, None));
    assert!(
        error.contains("needs different_first_page, different_odd_even, or both"),
        "{error}"
    );
    let error = refuse(&doc, options(Some(0), Some(true), Some(true)));
    assert!(
        error.contains(
            "would change nothing: section 1 already has a different first page and odd and even pages already differ"
        ),
        "{error}"
    );
    let error = refuse(&doc, options(Some(3), Some(true), None));
    assert!(
        error.contains("section 3 has no section properties"),
        "{error}"
    );
    let unguarded = DocxTransaction {
        base_revision: None,
        ..transaction(&doc, vec![options(Some(0), Some(false), None)], false)
    };
    assert!(doc
        .apply(&unguarded)
        .unwrap_err()
        .contains("section-addressed operations require base_revision"));
    // It is a section edit: a section break must be alone.
    let anchor = doc
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| {
            paragraph.anchor.part == "word/document.xml" && !paragraph.text.is_empty()
        })
        .unwrap()
        .anchor
        .clone();
    let error = refuse_all(
        &doc,
        vec![
            options(Some(0), Some(false), None),
            DocxOperation::InsertBreak {
                anchor,
                offset: 0,
                kind: super::super::DocxBreakKind::SectionNextPage,
            },
        ],
    );
    assert!(
        error.contains("its transaction's only section edit"),
        "{error}"
    );
    // No settings part: nowhere to turn odd and even pages on; the first
    // page gains the body's section properties.
    let bare = bare_document();
    let error = refuse(&bare, options(None, None, Some(true)));
    assert!(error.contains("need a settings part"), "{error}");
    let (titled, _) = apply(&bare, vec![options(None, Some(true), None)]);
    assert!(xml(&titled, "word/document.xml").contains("<w:sectPr><w:titlePg/></w:sectPr>"));
    assert!(titled.sections().unwrap()[0].title_page);
}

fn refuse_all(doc: &DocxDocument, edits: Vec<DocxOperation>) -> String {
    doc.apply(&transaction(doc, edits, false)).unwrap_err()
}

/// The options check reads the saved switches: one the file does not
/// show fails.
#[test]
fn the_options_check_fails_when_the_saved_switch_differs() {
    let doc = fixture("sections.docx");
    let (off, _) = apply(&doc, vec![options(Some(0), Some(false), Some(false))]);
    let verdict = |first: Option<bool>, even: Option<bool>| {
        super::check_options(
            &super::OptionsExpectation {
                section: 0,
                different_first_page: first,
                different_odd_even: even,
            },
            off.descriptor(),
            &off.package(),
        )
        .0
    };
    assert!(verdict(Some(false), Some(false)));
    assert!(!verdict(Some(true), None));
    assert!(!verdict(None, Some(true)));
}
