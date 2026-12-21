//! Sections as typed objects: which paragraphs each holds, how it starts,
//! the page it declares, and the header and footer each of its page
//! variants draws.
//!
//! Read on demand, like image placements, and never kept in the per-edit
//! descriptor. OOXML gives a section no id, so a section is its ordinal
//! under the revision the caller inspected.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::package::Package;
use super::wml::{self, document_parts as parts};
use super::{
    relationships_for_part, DocxDescriptor, DocxDocument, DocxHeaderFooterKind,
    DocxHeaderFooterVariant, DocxPageSetup,
};

const MAIN_PART: &str = "word/document.xml";
const SETTINGS_PART: &str = "word/settings.xml";

/// How a section begins after the one before it (`w:type`, ECMA-376
/// 17.18.77).
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxSectionStart {
    /// On a new page: also a section with no `w:type`.
    NextPage,
    Continuous,
    EvenPage,
    OddPage,
    NextColumn,
}

/// The header or footer one page variant of a section draws.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxHeaderFooterRef {
    pub variant: DocxHeaderFooterVariant,
    /// Whether this section's pages use the variant: `default` always,
    /// `first` on its first page when `title_page`, `even` on even pages
    /// when the document has different odd and even pages.
    pub shown: bool,
    /// The section's own reference, else the nearest earlier section's
    /// (Word's inheritance, ECMA-376 17.10). `None` when no section up to
    /// this one declares the variant: where it is shown, Word draws it
    /// blank.
    pub part: Option<String>,
    /// The earlier section `part` is inherited from; `None` when this
    /// section declares the variant itself, or no section does.
    pub inherited_from: Option<usize>,
    /// The part holds only paragraphs of text with PAGE and NUMPAGES
    /// fields and at most one leading inline picture: what
    /// `set_header_footer` and `set_header_footer_image` write back, so
    /// setting either loses nothing. False without a part.
    pub replaceable: bool,
    /// The part's paragraphs as `paragraphs` reads them, one line each
    /// (a complex field's instruction included); empty without a part.
    pub text: String,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxSection {
    /// Zero-based, in document order.
    pub ordinal: usize,
    /// The main-document paragraphs the section holds, as reader ordinals
    /// (text-box paragraphs included); `None` when it holds none.
    pub first_paragraph_ordinal: Option<usize>,
    pub last_paragraph_ordinal: Option<usize>,
    pub start: DocxSectionStart,
    /// What the section itself declares about its page.
    pub page: DocxPageSetup,
    /// `w:titlePg`: the first page draws the `first` variant.
    pub title_page: bool,
    /// The `default`, `first` and `even` variants, in that order.
    pub headers: Vec<DocxHeaderFooterRef>,
    pub footers: Vec<DocxHeaderFooterRef>,
}

impl DocxDocument {
    /// Every section of the main document, in order. A section ends at the
    /// paragraph whose properties hold its `w:sectPr`; the body's own
    /// `w:sectPr` ends the last one. Paragraphs after the last `w:sectPr`,
    /// or a document with none, form a final section that declares
    /// nothing.
    pub fn sections(&self) -> Result<Vec<DocxSection>, String> {
        read_sections(&self.package()?, &self.descriptor)
    }
}

/// `DocxDocument::sections` over a package and the descriptor read from it,
/// for an edit that works on a package in progress. Section `i` of the
/// result holds the `i`th of `section_spans`, when there are that many.
pub(super) fn read_sections(
    package: &Package,
    descriptor: &DocxDescriptor,
) -> Result<Vec<DocxSection>, String> {
    let xml = package.xml(MAIN_PART)?;
    let relationships = relationships_for_part(package, MAIN_PART)?;
    let even_and_odd = package.has_part(SETTINGS_PART)
        && parts::switched_on(package.xml(SETTINGS_PART)?, "evenAndOddHeaders")?;

    let paragraphs: Vec<usize> = descriptor
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == MAIN_PART)
        .map(|paragraph| paragraph.ordinal)
        .collect();
    let spans = wml::paragraph_spans(xml)?;
    if spans.len() != paragraphs.len() {
        return Err("Section inspection paragraph mapping diverged".into());
    }
    // By where each opens: a text box's paragraphs close (and so are
    // numbered) before the paragraph around them, but open after it.
    let mut opened: Vec<(wml::Span, usize)> = spans.into_iter().zip(paragraphs.clone()).collect();
    opened.sort_by_key(|(span, _)| span.start);
    let end = paragraphs.last().map_or(0, |last| last + 1);
    let mut next = paragraphs.first().copied().unwrap_or(0);

    // Each section's `w:sectPr` and its half-open ordinal range.
    let mut ranges: Vec<(Option<&str>, usize, usize)> = Vec::new();
    let mut closed_by_body = false;
    for span in parts::section_spans(xml)? {
        let at = opened.partition_point(|(paragraph, _)| paragraph.start <= span.start);
        let owner = at
            .checked_sub(1)
            .map(|index| opened[index])
            .filter(|(paragraph, _)| span.end <= paragraph.end);
        let stop = owner.map_or(end, |(_, ordinal)| ordinal + 1);
        ranges.push((Some(&xml[span.start..span.end]), next, stop));
        next = next.max(stop);
        closed_by_body = owner.is_none();
    }
    if ranges.is_empty() || (!closed_by_body && next < end) {
        ranges.push((None, next, end));
    }

    let mut contents: HashMap<String, (String, bool)> = HashMap::new();
    let mut content = |part: &str| -> Result<(String, bool), String> {
        if let Some(known) = contents.get(part) {
            return Ok(known.clone());
        }
        let text = descriptor
            .paragraphs
            .iter()
            .filter(|paragraph| paragraph.anchor.part == part && !paragraph.is_alternate_fallback())
            .map(|paragraph| paragraph.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let replaceable = parts::is_replaceable_header_footer(package.xml(part)?)?;
        contents.insert(part.to_string(), (text.clone(), replaceable));
        Ok((text, replaceable))
    };
    // The latest declaration of each kind and variant: its part (none
    // when the reference names no part in the package) and section.
    let mut declared: HashMap<(bool, usize), (Option<String>, usize)> = HashMap::new();
    let mut sections = Vec::with_capacity(ranges.len());
    for (ordinal, (properties, first, stop)) in ranges.into_iter().enumerate() {
        let properties = properties.unwrap_or("<w:sectPr/>");
        let title_page = parts::switched_on(properties, "titlePg")?;
        let mut variants = |kind: DocxHeaderFooterKind| -> Result<Vec<_>, String> {
            let mut refs = Vec::new();
            for (index, variant) in DocxHeaderFooterVariant::ALL.into_iter().enumerate() {
                let key = (kind == DocxHeaderFooterKind::Header, index);
                if let Some(id) = parts::reference(properties, kind, variant)? {
                    let part = relationships
                        .get(&id)
                        .filter(|relationship| {
                            !relationship.external && package.has_part(&relationship.target)
                        })
                        .map(|relationship| relationship.target.clone());
                    declared.insert(key, (part, ordinal));
                }
                let (part, from) = declared.get(&key).cloned().unwrap_or((None, ordinal));
                let (text, replaceable) = match &part {
                    Some(part) => content(part)?,
                    None => (String::new(), false),
                };
                refs.push(DocxHeaderFooterRef {
                    variant,
                    shown: match variant {
                        DocxHeaderFooterVariant::Default => true,
                        DocxHeaderFooterVariant::First => title_page,
                        DocxHeaderFooterVariant::Even => even_and_odd,
                    },
                    part,
                    inherited_from: (from != ordinal).then_some(from),
                    replaceable,
                    text,
                });
            }
            Ok(refs)
        };
        let headers = variants(DocxHeaderFooterKind::Header)?;
        let footers = variants(DocxHeaderFooterKind::Footer)?;
        sections.push(DocxSection {
            ordinal,
            first_paragraph_ordinal: (first < stop).then_some(first),
            last_paragraph_ordinal: (first < stop).then(|| stop - 1),
            start: section_start(properties)?,
            page: parts::declared_page_setup(properties)?,
            title_page,
            headers,
            footers,
        });
    }
    Ok(sections)
}

fn section_start(properties: &str) -> Result<DocxSectionStart, String> {
    if properties.ends_with("/>") {
        return Ok(DocxSectionStart::NextPage);
    }
    for child in wml::child_spans(properties)? {
        if child.name == "type" {
            let value = wml::attribute_of(&properties[child.span.start..], b"val")?;
            return Ok(match value.as_deref() {
                Some("continuous") => DocxSectionStart::Continuous,
                Some("evenPage") => DocxSectionStart::EvenPage,
                Some("oddPage") => DocxSectionStart::OddPage,
                Some("nextColumn") => DocxSectionStart::NextColumn,
                // `nextPage`, no value, or one outside ST_SectionMark.
                _ => DocxSectionStart::NextPage,
            });
        }
    }
    Ok(DocxSectionStart::NextPage)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::glass_docx::{package, DocxCreateSpec, DocxOrientation, DocxPageSize};

    const NAMESPACES: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:v="urn:schemas-microsoft-com:vml""#;
    const RELATIONSHIPS: &str =
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

    /// A document with `body`, two headers (one plain line; two lines) and
    /// one footer to reference, and different odd and even pages on request.
    fn document(body: &str, even_and_odd: bool) -> DocxDocument {
        let part = |root: &str, body: &str| {
            Some(format!("<w:{root} {NAMESPACES}>{body}</w:{root}>").into_bytes())
        };
        let rels = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rH1" Type="{RELATIONSHIPS}/header" Target="header1.xml"/><Relationship Id="rH2" Type="{RELATIONSHIPS}/header" Target="header2.xml"/><Relationship Id="rF1" Type="{RELATIONSHIPS}/footer" Target="footer1.xml"/></Relationships>"#
        );
        let mut patches = BTreeMap::from([
            (
                "word/document.xml".to_string(),
                part("document", &format!("<w:body>{body}</w:body>")),
            ),
            ("word/_rels/document.xml.rels".into(), Some(rels.into_bytes())),
            (
                "word/header1.xml".into(),
                part("hdr", "<w:p><w:r><w:t>Plain</w:t></w:r></w:p>"),
            ),
            (
                "word/header2.xml".into(),
                part(
                    "hdr",
                    "<w:p><w:r><w:t>Line one</w:t></w:r></w:p><w:p><w:r><w:t>Line two</w:t></w:r></w:p>",
                ),
            ),
            (
                "word/footer1.xml".into(),
                part("ftr", "<w:p><w:r><w:t>Footer</w:t></w:r></w:p>"),
            ),
        ]);
        if even_and_odd {
            patches.insert(
                "word/settings.xml".into(),
                part("settings", "<w:evenAndOddHeaders/>"),
            );
        }
        let base = DocxDocument::create(&DocxCreateSpec::default()).unwrap();
        DocxDocument::open(package::save_patched(base.source_bytes(), &patches).unwrap()).unwrap()
    }

    fn drawn(reference: &DocxHeaderFooterRef) -> (bool, Option<&str>, Option<usize>) {
        (
            reference.shown,
            reference.part.as_deref(),
            reference.inherited_from,
        )
    }

    /// ECMA-376 17.10.1-17.10.5: a variant a section shows but does not
    /// declare comes from the nearest earlier section that declares it, and
    /// is blank when none does — including a first page switched on after
    /// the section that declared it.
    #[test]
    fn typed_sections_inherit_undeclared_variants_and_draw_never_declared_ones_blank() {
        let document = document(
            r#"<w:p><w:r><w:t>One</w:t></w:r></w:p>
<w:p><w:pPr><w:sectPr><w:headerReference w:type="first" r:id="rH2"/><w:footerReference w:type="default" r:id="rF1"/></w:sectPr></w:pPr></w:p>
<w:p><w:r><w:t>Two</w:t></w:r></w:p>
<w:p><w:pPr><w:sectPr><w:type w:val="evenPage"/><w:titlePg/></w:sectPr></w:pPr></w:p>
<w:p><w:r><w:t>Three</w:t></w:r></w:p>
<w:sectPr><w:headerReference w:type="default" r:id="rH1"/><w:titlePg w:val="0"/></w:sectPr>"#,
            true,
        );
        let sections = document.sections().unwrap();
        assert_eq!(
            sections
                .iter()
                .map(|section| (
                    section.first_paragraph_ordinal,
                    section.last_paragraph_ordinal,
                    section.start,
                    section.title_page
                ))
                .collect::<Vec<_>>(),
            [
                (Some(0), Some(1), DocxSectionStart::NextPage, false),
                (Some(2), Some(3), DocxSectionStart::EvenPage, true),
                (Some(4), Some(4), DocxSectionStart::NextPage, false)
            ]
        );
        let headers: Vec<Vec<_>> = sections
            .iter()
            .map(|section| section.headers.iter().map(drawn).collect())
            .collect();
        assert_eq!(
            headers,
            [
                // Default and even shown, never declared: blank.
                [
                    (true, None, None),
                    (false, Some("word/header2.xml"), None),
                    (true, None, None)
                ],
                // The title page shows the first-page header section one declared.
                [
                    (true, None, None),
                    (true, Some("word/header2.xml"), Some(0)),
                    (true, None, None)
                ],
                [
                    (true, Some("word/header1.xml"), None),
                    (false, Some("word/header2.xml"), Some(0)),
                    (true, None, None)
                ],
            ]
        );
        let footers: Vec<_> = sections
            .iter()
            .map(|section| drawn(&section.footers[0]))
            .collect();
        assert_eq!(
            footers,
            [
                (true, Some("word/footer1.xml"), None),
                (true, Some("word/footer1.xml"), Some(0)),
                (true, Some("word/footer1.xml"), Some(0))
            ]
        );
        // Lines of text are what set_header_footer writes back.
        let two_lines = &sections[1].headers[1];
        assert_eq!(two_lines.text, "Line one\nLine two");
        assert!(two_lines.replaceable);
        assert_eq!(sections[2].headers[0].text, "Plain");
        assert!(sections[2].headers[0].replaceable);
        // Without different odd and even pages no section shows `even`.
        let plain = self::document(r#"<w:p><w:r><w:t>One</w:t></w:r></w:p><w:sectPr/>"#, false);
        assert!(!plain.sections().unwrap()[0].headers[2].shown);
    }

    #[test]
    fn typed_sections_end_at_their_break_and_trailing_paragraphs_form_a_final_section() {
        // A section break with no body `w:sectPr` after it, a negative
        // margin the typed page cannot hold, and a text box whose paragraph
        // closes (and is numbered) before the paragraph around it.
        let document = document(
            r#"<w:p><w:r><w:t>A</w:t></w:r></w:p>
<w:p><w:pPr><w:sectPr><w:type w:val="oddPage"/><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="-720" w:right="1440" w:bottom="1440" w:left="1440"/></w:sectPr></w:pPr><w:r><w:pict><v:textbox><w:txbxContent><w:p><w:r><w:t>Box one</w:t></w:r></w:p><w:p><w:r><w:t>Box two</w:t></w:r></w:p><w:p><w:r><w:t>Box three</w:t></w:r></w:p></w:txbxContent></v:textbox></w:pict></w:r><w:r><w:t>B</w:t></w:r></w:p>
<w:p><w:r><w:t>C</w:t></w:r></w:p>"#,
            false,
        );
        let texts: Vec<&str> = document
            .descriptor()
            .paragraphs
            .iter()
            .filter(|paragraph| paragraph.anchor.part == MAIN_PART)
            .map(|paragraph| paragraph.text.as_str())
            .collect();
        // Numbered as they close, so the box's lines come before "B".
        assert_eq!(texts, ["A", "Box one", "Box two", "Box three", "B", "C"]);
        let sections = document.sections().unwrap();
        assert_eq!(sections.len(), 2);
        assert_eq!(
            (
                sections[0].first_paragraph_ordinal,
                sections[0].last_paragraph_ordinal
            ),
            (Some(0), Some(4))
        );
        assert_eq!(sections[0].start, DocxSectionStart::OddPage);
        assert_eq!(
            sections[0].page,
            DocxPageSetup {
                orientation: Some(DocxOrientation::Portrait),
                size: Some(DocxPageSize {
                    width_twips: 11906,
                    height_twips: 16838
                }),
                margins: None,
            }
        );
        assert_eq!(
            (
                sections[1].first_paragraph_ordinal,
                sections[1].last_paragraph_ordinal
            ),
            (Some(5), Some(5))
        );
        assert_eq!(sections[1].start, DocxSectionStart::NextPage);
        assert_eq!(sections[1].page, DocxPageSetup::default());

        let bare = self::document(r#"<w:p><w:r><w:t>Only</w:t></w:r></w:p>"#, false);
        let sections = bare.sections().unwrap();
        assert_eq!(sections.len(), 1);
        assert_eq!(
            (
                sections[0].first_paragraph_ordinal,
                sections[0].last_paragraph_ordinal
            ),
            (Some(0), Some(0))
        );
        assert!(sections[0]
            .headers
            .iter()
            .all(|header| header.part.is_none()));
    }
}
