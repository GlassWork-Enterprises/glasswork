//! What a document refuses, or where an edit reaches less or more than it
//! names, read once when the document opens: the typed list a host shows
//! and an agent reads before editing. `digitally_signed`, the `rich_*`
//! codes and `legacy_comment_compatibility` restate a refusal or warning
//! through the refusing operation's own check, so the list and the edit
//! cannot disagree. `first_page_header_footer`, `even_page_header_footer`
//! and `multiple_sections` read the same section and settings flags as the
//! receipt's scope warnings, but state the document's facts: the receipt
//! warns only about pages the edit it made reaches.
//!
//! Each check runs on its own: a part one check cannot read never hides
//! another check's entry. A check that could not run is reported, never
//! read as "nothing to know".

use super::comments::{require_modern_comment_format, LEGACY_COMMENT_FORMAT_REFUSAL};
use super::operations::{default_header_footer_part, rich_header_footer_refusal};
use super::package::{self, Package};
use super::wml::document_parts as parts;
use super::wml::DocxHeaderFooterKind;
use super::{DocxLimitation, DocxLimitationCode, DocxStructure};

const MAIN_PART: &str = "word/document.xml";
const SETTINGS_PART: &str = "word/settings.xml";

/// The limitations found, and one message per check that could not run,
/// naming its code. The list is complete only when there are no messages.
pub(super) fn read(
    package: &Package,
    structure: &DocxStructure,
) -> (Vec<DocxLimitation>, Vec<String>) {
    use DocxLimitationCode::*;
    let mut found = Vec::new();
    let mut unchecked = Vec::new();
    let mut check = |code, result: Result<Option<String>, String>| match result {
        Ok(Some(detail)) => found.push(DocxLimitation { code, detail }),
        Ok(None) => {}
        Err(error) => unchecked.push(format!(
            "limitation {} could not be checked: {error}",
            serde_json::to_string(&code).unwrap_or_default()
        )),
    };
    check(
        DigitallySigned,
        Ok(package::digitally_signed(package).then(|| package::SIGNED_EDIT_WARNING.to_string())),
    );
    // A package with no main document has no section for a check to find.
    let document = package
        .has_part(MAIN_PART)
        .then(|| package.xml(MAIN_PART).map_err(|error| error.to_string()));
    let in_document = |read: &dyn Fn(&str) -> Result<Option<String>, String>| match &document {
        None => Ok(None),
        Some(Ok(xml)) => read(xml),
        Some(Err(error)) => Err(error.clone()),
    };
    for (kind, code) in [
        (DocxHeaderFooterKind::Header, RichDefaultHeader),
        (DocxHeaderFooterKind::Footer, RichDefaultFooter),
    ] {
        check(code, in_document(&|xml| rich_default(package, xml, kind)));
    }
    check(
        FirstPageHeaderFooter,
        in_document(&|xml| first_pages(xml, structure.section_count)),
    );
    check(EvenPageHeaderFooter, even_pages(package));
    check(
        MultipleSections,
        Ok(multiple_sections(structure.section_count)),
    );
    check(LegacyCommentCompatibility, legacy_comments(package));
    (found, unchecked)
}

fn rich_default(
    package: &Package,
    document: &str,
    kind: DocxHeaderFooterKind,
) -> Result<Option<String>, String> {
    let Some(part) = default_header_footer_part(package, document, kind)? else {
        return Ok(None);
    };
    let replaceable = parts::is_replaceable_header_footer(package.xml(&part)?)?;
    Ok((!replaceable).then(|| {
        format!(
            "Setting the {} is refused: {}.",
            kind.name(),
            rich_header_footer_refusal(kind)
        )
    }))
}

/// One-based, as Word's status bar numbers sections.
fn first_pages(document: &str, section_count: usize) -> Result<Option<String>, String> {
    let mut first_pages = Vec::new();
    for (index, span) in parts::section_spans(document)?.iter().enumerate() {
        if parts::switched_on(&document[span.start..span.end], "titlePg")? {
            first_pages.push(index + 1);
        }
    }
    if first_pages.is_empty() {
        return Ok(None);
    }
    let pages = if section_count == 1 {
        "Page 1 is a different first page".to_string()
    } else {
        let list = first_pages
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let noun = if first_pages.len() == 1 {
            "section"
        } else {
            "sections"
        };
        format!("The first page of {noun} {list} is a different first page")
    };
    Ok(Some(format!(
        "{pages}: Word shows the first-page header and footer there (blank where the document \
         defines none), not the default ones; a header or footer edit reaches them only as the \
         first-page variant."
    )))
}

fn even_pages(package: &Package) -> Result<Option<String>, String> {
    if !package.has_part(SETTINGS_PART)
        || !parts::switched_on(package.xml(SETTINGS_PART)?, "evenAndOddHeaders")?
    {
        return Ok(None);
    }
    Ok(Some(
        "Odd and even pages differ: Word shows the even-page header and footer on even pages \
         (blank where the document defines none) and the default ones on odd pages; a header \
         or footer edit reaches even pages only as the even-page variant."
            .to_string(),
    ))
}

fn multiple_sections(sections: usize) -> Option<String> {
    (sections > 1).then(|| {
        format!(
            "The document has {sections} sections. Page setup changes all {sections} unless it \
             names one. A header or footer edit sets one section's (section 1's unless it names another), which \
             later sections that declare none inherit and a later section that declares its \
             own does not show."
        )
    })
}

/// Listed only for the format refusal itself: any other error is a part
/// the check could not read, which leaves the list incomplete.
fn legacy_comments(package: &Package) -> Result<Option<String>, String> {
    match require_modern_comment_format(package) {
        Ok(()) => Ok(None),
        Err(refusal) if refusal == LEGACY_COMMENT_FORMAT_REFUSAL => Ok(Some(refusal)),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read, Write};

    use super::super::{
        DocxCreateSpec, DocxDocument, DocxFirstPageHeader, DocxLimitationCode, DocxNewParagraph,
        DocxOperation, DocxPageSetup, DocxPageSize, DocxTransaction,
    };
    use super::*;
    use DocxLimitationCode::*;

    fn fixture(name: &str) -> Vec<u8> {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/docx")
            .join(name);
        std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    }

    fn codes(document: &DocxDocument) -> Vec<DocxLimitationCode> {
        document
            .descriptor()
            .limitations
            .iter()
            .map(|limitation| limitation.code)
            .collect()
    }

    fn edit(edit: DocxOperation) -> DocxTransaction {
        DocxTransaction {
            base_revision: None,
            track_changes: false,
            author: None,
            date: None,
            edits: vec![edit],
        }
    }

    /// Every corpus file, and what its package carries: review.docx's second
    /// `w:sectPr` is a tracked change's original, not a section.
    /// Every corpus file declares compatibility mode 14 (Word 2010), so
    /// each lists the comment-format limitation.
    const CORPUS: [(&str, &[DocxLimitationCode]); 13] = [
        ("report.docx", &[LegacyCommentCompatibility]),
        ("report.docm", &[LegacyCommentCompatibility]),
        ("review.docx", &[LegacyCommentCompatibility]),
        ("long.docx", &[LegacyCommentCompatibility]),
        ("moves.docx", &[LegacyCommentCompatibility]),
        (
            "alternatecontent-textbox.docx",
            &[LegacyCommentCompatibility],
        ),
        ("nested-textbox.docx", &[LegacyCommentCompatibility]),
        // Its footer reads "Page PAGE of NUMPAGES", which
        // set_header_footer writes back with page_count.
        ("notes-fields.docx", &[LegacyCommentCompatibility]),
        // Its footer holds a table.
        (
            "letterhead.docx",
            &[RichDefaultFooter, LegacyCommentCompatibility],
        ),
        ("drawings.docx", &[LegacyCommentCompatibility]),
        ("scripts-lists.docx", &[LegacyCommentCompatibility]),
        // One default header and footer, drawn on all three pages.
        ("running-header.docx", &[LegacyCommentCompatibility]),
        // Section 1 has titlePg, the settings evenAndOddHeaders.
        (
            "sections.docx",
            &[
                FirstPageHeaderFooter,
                EvenPageHeaderFooter,
                MultipleSections,
                LegacyCommentCompatibility,
            ],
        ),
    ];

    #[test]
    fn the_corpus_lists_what_each_package_carries_and_nothing_else() {
        for (name, expected) in CORPUS {
            let document = DocxDocument::open(fixture(name)).unwrap();
            assert_eq!(codes(&document), expected, "{name}");
            assert!(document.descriptor().limitations_complete, "{name}");
            assert!(document.descriptor().review_warnings.is_empty(), "{name}");
        }
        let sections = DocxDocument::open(fixture("sections.docx")).unwrap();
        let details: Vec<&str> = sections
            .descriptor()
            .limitations
            .iter()
            .map(|limitation| limitation.detail.as_str())
            .collect();
        assert!(details[0].starts_with("The first page of section 1 is a different first page"));
        assert!(details[2].starts_with(
            "The document has 3 sections. Page setup changes all 3 unless it names one."
        ));
    }

    /// The list and `set_header_footer` share one lookup, so a header or
    /// footer is listed as refused exactly when setting it refuses.
    #[test]
    fn a_rich_header_or_footer_is_listed_exactly_when_setting_it_refuses() {
        let mut refusals = 0;
        for (name, _) in CORPUS {
            let document = DocxDocument::open(fixture(name)).unwrap();
            for (kind, code) in [
                (DocxHeaderFooterKind::Header, RichDefaultHeader),
                (DocxHeaderFooterKind::Footer, RichDefaultFooter),
            ] {
                let result = document.apply(&edit(DocxOperation::SetHeaderFooter {
                    kind,
                    text: "Draft".to_string(),
                    page_number: false,
                    alignment: None,
                    variant: Default::default(),
                    section: None,
                    lines: Vec::new(),
                    page_count: false,
                }));
                let refused = match result {
                    Ok(_) => false,
                    Err(error) => {
                        assert!(
                            error.ends_with(&rich_header_footer_refusal(kind)),
                            "{name}: {error}"
                        );
                        true
                    }
                };
                refusals += usize::from(refused);
                assert_eq!(codes(&document).contains(&code), refused, "{name} {kind:?}");
            }
        }
        assert_eq!(refusals, 1, "the corpus has one rich default footer");
    }

    /// Read on every open, so a saved edit's document lists its own, not the
    /// empty list the descriptor an edit step rebuilds carries.
    #[test]
    fn a_created_different_first_page_is_listed_before_and_after_an_edit() {
        let created = DocxDocument::create(&DocxCreateSpec {
            title: None,
            creator: None,
            created: None,
            paragraphs: vec![DocxNewParagraph {
                text: "Body".to_string(),
                style: None,
            }],
            body_images: Vec::new(),
            first_page_header: Some(DocxFirstPageHeader {
                text: Some("Board".to_string()),
                image: None,
            }),
        })
        .unwrap();
        assert_eq!(codes(&created), [FirstPageHeaderFooter]);
        assert!(created.descriptor().limitations_complete);
        assert!(created.descriptor().limitations[0]
            .detail
            .starts_with("Page 1 is a different first page"));
        let (edited, _) = created
            .apply(&edit(DocxOperation::SetPageSetup {
                setup: DocxPageSetup {
                    size: Some(DocxPageSize {
                        width_twips: 11906,
                        height_twips: 16838,
                    }),
                    ..DocxPageSetup::default()
                },
                section: None,
            }))
            .unwrap();
        assert_eq!(codes(&edited), [FirstPageHeaderFooter]);
        assert!(edited.descriptor().limitations_complete);
    }

    /// A settings part the reader cannot parse still opens. Only the
    /// checks that read it fail, each named in its own warning: the
    /// signature, which needs no parse, is still listed, and the comment
    /// check's parse error is not mistaken for the format refusal.
    #[test]
    fn an_unreadable_part_marks_the_list_incomplete_and_keeps_every_other_entry() {
        let source = fixture("report.docx");
        let mut archive = zip::ZipArchive::new(Cursor::new(&source)).unwrap();
        let mut output = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut output);
            for index in 0..archive.len() {
                let mut entry = archive.by_index(index).unwrap();
                let name = entry.name().unwrap().into_owned();
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).unwrap();
                if name == SETTINGS_PART {
                    bytes = b"<w:settings><w:evenAndOddHeaders></w:settings>".to_vec();
                }
                if name == "_rels/.rels" {
                    let rels = String::from_utf8(bytes).unwrap().replace(
                        "</Relationships>",
                        r#"<Relationship Id="rIdSig" Type="http://schemas.openxmlformats.org/package/2006/relationships/digital-signature/origin" Target="_xmlsignatures/origin.sigs"/></Relationships>"#,
                    );
                    bytes = rels.into_bytes();
                }
                zip.start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(&bytes).unwrap();
            }
            zip.finish().unwrap();
        }
        let document = DocxDocument::open(output.into_inner()).unwrap();
        let descriptor = document.descriptor();
        assert_eq!(codes(&document), [DigitallySigned]);
        assert!(!descriptor.limitations_complete);
        let unchecked: Vec<&str> = descriptor
            .review_warnings
            .iter()
            .filter_map(|warning| warning.strip_prefix("limitation "))
            .filter_map(|rest| rest.split_once(" could not be checked: "))
            .map(|(code, _)| code)
            .collect();
        assert_eq!(
            unchecked,
            [
                r#""even_page_header_footer""#,
                r#""legacy_comment_compatibility""#
            ],
            "{:?}",
            descriptor.review_warnings
        );
    }
}
