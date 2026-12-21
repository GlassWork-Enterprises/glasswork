//! Headers and footers: `set_header_footer`, `set_header_footer_image` and
//! `set_header_footer_options`.
//!
//! The first two address one SLOT: a section's header or footer of one
//! variant — `default`, `first` (the section's first page, under
//! `w:titlePg`) or `even` (even pages, under the document-wide
//! `w:evenAndOddHeaders`). A slot the section declares is rewritten in its
//! part, when the part holds only what these operations write
//! (`header_footer_layout`); one it does not declare gains a part of its
//! own, which later sections that declare none then inherit (ECMA-376
//! 17.10, Word's Link to Previous). The text and the leading picture are
//! separate: setting one keeps the other.
//!
//! A slot's variant only shows once its switch is on, so setting `first`
//! turns on the section's different first page and `even` turns on
//! different odd and even pages for the whole document. Each switch
//! changes more than the slot: the other kind's first page, every even
//! page. The receipt says what, and where it is now blank.
//!
//! `set_header_footer_options` flips those switches alone, on or off,
//! and touches no part: Word's Different First Page and Different Odd &
//! Even Pages. A blank default `set_header_footer` leaves the empty
//! paragraph a reader types into: it clears the text of the part the
//! section declares (Word's Remove Header), creates one where the section
//! shows none, and refuses where it inherits one.

use sha2::{Digest, Sha256};

use super::create_images::{self, DocxImageSpec, MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS};
use super::operations::{
    bind_relationship_prefix, body_append_offset, capitalized, relationship_target,
    run_texts_from_xml, splice_part, stage_image, style_defined,
};
use super::package::Package;
use super::wml::document_parts::{self as parts, HeaderFooterLayout};
use super::wml::{self, DocxAlignment, DocxHeaderFooterKind, DocxHeaderFooterVariant, Span};
use super::{relationships_for_part, DocxAnchor, DocxDescriptor};

#[cfg(test)]
#[path = "header_footer_tests.rs"]
mod tests;

const MAIN_PART: &str = "word/document.xml";
const SETTINGS_PART: &str = "word/settings.xml";
const DOCUMENT_RELS: &str = "word/_rels/document.xml.rels";
/// The most paragraphs of text `set_header_footer` writes.
const MAX_LINES: usize = 8;
/// The most Unicode scalars one line holds.
const MAX_LINE_CHARS: usize = 512;

/// The slot an operation names.
pub(super) struct Slot {
    pub kind: DocxHeaderFooterKind,
    pub variant: DocxHeaderFooterVariant,
    /// Zero-based; `None` is the first section.
    pub section: Option<usize>,
}

/// `set_header_footer`'s content fields, borrowed.
pub(super) struct Content<'a> {
    pub text: &'a str,
    pub lines: &'a [String],
    pub page_number: bool,
    pub page_count: bool,
    pub alignment: Option<DocxAlignment>,
}

/// What a step wrote, for `operations` to record.
pub(super) struct Applied {
    pub part: String,
    pub warnings: Vec<String>,
    pub expectation: Expectation,
}

/// What the reopened document must show for one step: the slot wired to
/// `part` with its switch on, and what the step wrote in it.
#[derive(Debug, Clone)]
pub(super) struct Expectation {
    part: String,
    kind: DocxHeaderFooterKind,
    variant: DocxHeaderFooterVariant,
    section: usize,
    /// The text paragraphs' run text, when this step wrote them.
    lines: Option<Vec<String>>,
    /// The picture this step placed.
    picture: Option<Picture>,
    /// The leading picture a text step found and left in place: the saved
    /// part must still hold it, or the picture a later step of the same
    /// transaction put there instead (`follow`).
    kept_picture: Option<Picture>,
}

impl Expectation {
    /// A later step of the same transaction placed a picture in this
    /// step's part: the picture this step kept is now that one.
    pub(super) fn follow(&mut self, later: &Expectation) {
        if later.part == self.part && later.picture.is_some() && self.kept_picture.is_some() {
            self.kept_picture.clone_from(&later.picture);
        }
    }
}

/// A leading picture as the saved package holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Picture {
    relation: String,
    media: String,
    sha256: String,
}

pub(super) fn set_content(
    package: &mut Package,
    touched: &mut std::collections::BTreeSet<String>,
    slot: &Slot,
    content: &Content<'_>,
    track_changes: bool,
) -> Result<Applied, String> {
    let lines = content_lines(content)?;
    let kind = slot.kind;
    let styled = style_defined(package, capitalized(kind.name()).as_str(), "paragraph");
    let paragraphs: String = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let last = index + 1 == lines.len();
            parts::header_footer_paragraph(
                kind,
                line,
                last && content.page_number,
                last && content.page_count,
                content.alignment,
                styled,
            )
        })
        .collect();
    let expected = run_texts_from_xml(&format!("<w:x>{paragraphs}</w:x>"))?;
    let target = Target::resolve(package, slot)?;
    // A blank default clears the part the section declares (Word's Remove
    // Header) or creates one where none shows. Where the section inherits
    // one, a part of its own would split it from the sections it is linked
    // to, so the blank goes to the section that declares it.
    let blank = lines.iter().all(|line| line.trim().is_empty()) && !content.page_number;
    if blank && slot.variant == DocxHeaderFooterVariant::Default {
        if let Some(from) = target.inherited_from(package)? {
            return Err(format!(
                "set_header_footer needs text, a page number, or both here: section {} inherits its default {} from section {}: clear it there",
                target.index + 1,
                kind.name(),
                from + 1
            ));
        }
    }
    let mut warnings = target.opening_warnings(package, track_changes)?;
    let (part, first_page_on, kept) = match &target.part {
        Some(part) => {
            let current = package.xml(part)?.to_string();
            let layout = layout_or_refuse(&current, kind)?;
            let kept = leading_picture(package, part, &current, layout.picture)?;
            splice_part(package, touched, part, &current, layout.text, &paragraphs);
            warnings.extend(target.shared_warnings(package, part)?);
            let first_page_on = target.write_section(package, touched, None)?;
            (part.clone(), first_page_on, kept)
        }
        None => {
            let part = new_part_name(package, kind)?;
            let first_page_on = target.create(package, touched, &part, &paragraphs)?;
            (part, first_page_on, None)
        }
    };
    warnings.extend(target.switch_on(package, touched, first_page_on)?);
    let mut expectation = target.expectation(&part, Some(expected), None);
    expectation.kept_picture = kept;
    Ok(Applied {
        expectation,
        part,
        warnings,
    })
}

pub(super) fn set_image(
    package: &mut Package,
    touched: &mut std::collections::BTreeSet<String>,
    slot: &Slot,
    image: &DocxImageSpec,
    track_changes: bool,
) -> Result<Applied, String> {
    create_images::validate_image(image, MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS)?;
    let target = Target::resolve(package, slot)?;
    let mut warnings = target.opening_warnings(package, track_changes)?;
    let id = next_drawing_id(package)?;
    let (part, picture, first_page_on) = match &target.part {
        Some(part) => {
            let current = package.xml(part)?.to_string();
            let layout = layout_or_refuse(&current, slot.kind)?;
            let (media, relation) = stage_image(package, touched, part, image)?;
            let paragraph =
                bind_relationship_prefix(create_images::paragraph(image, id, &relation));
            let span = layout.picture.unwrap_or(Span {
                start: layout.text.start,
                end: layout.text.start,
            });
            splice_part(package, touched, part, &current, span, &paragraph);
            warnings.extend(target.shared_warnings(package, part)?);
            let first_page_on = target.write_section(package, touched, None)?;
            (part.clone(), (relation, media), first_page_on)
        }
        None => {
            let part = new_part_name(package, slot.kind)?;
            let (media, relation) = stage_image(package, touched, &part, image)?;
            let paragraph =
                bind_relationship_prefix(create_images::paragraph(image, id, &relation));
            let first_page_on = target.create(package, touched, &part, &paragraph)?;
            (part, (relation, media), first_page_on)
        }
    };
    warnings.extend(target.switch_on(package, touched, first_page_on)?);
    let picture = Picture {
        relation: picture.0,
        media: picture.1,
        sha256: format!("{:x}", Sha256::digest(&image.bytes)),
    };
    Ok(Applied {
        expectation: target.expectation(&part, None, Some(picture)),
        part,
        warnings,
    })
}

/// The paragraphs' text: `lines`, or `text` as the one line. Blank — no
/// text, no page number — is a first-page or even-page variant's point,
/// and for a default one the empty header a reader types into
/// (`set_content`).
fn content_lines<'a>(content: &Content<'a>) -> Result<Vec<&'a str>, String> {
    if !content.lines.is_empty() && !content.text.is_empty() {
        return Err("set_header_footer takes its text as text or as lines, not both".into());
    }
    if content.page_count && !content.page_number {
        return Err("page_count follows the page number: set page_number too".into());
    }
    let lines: Vec<&str> = if content.lines.is_empty() {
        if content.text.chars().count() > MAX_LINE_CHARS || content.text.contains('\n') {
            return Err("header and footer text is one line of at most 512 characters".into());
        }
        vec![content.text]
    } else {
        if content.lines.len() > MAX_LINES {
            return Err(format!(
                "a header or footer holds at most {MAX_LINES} lines; this gave {}",
                content.lines.len()
            ));
        }
        if content
            .lines
            .iter()
            .any(|line| line.chars().count() > MAX_LINE_CHARS || line.contains(['\n', '\r']))
        {
            return Err(format!(
                "each header or footer line is at most {MAX_LINE_CHARS} characters with no line break; give each line as its own entry"
            ));
        }
        content.lines.iter().map(String::as_str).collect()
    };
    Ok(lines)
}

fn layout_or_refuse(part: &str, kind: DocxHeaderFooterKind) -> Result<HeaderFooterLayout, String> {
    parts::header_footer_layout(part)?
        .ok_or_else(|| super::operations::rich_header_footer_refusal(kind))
}

fn new_part_name(package: &Package, kind: DocxHeaderFooterKind) -> Result<String, String> {
    (1..)
        .map(|number| format!("word/{}{number}.xml", kind.name()))
        .find(|name| !package.has_part(name))
        .ok_or_else(|| "no free header/footer part name".into())
}

/// One past the largest drawing id in the main document, headers and
/// footers: Word wants every `wp:docPr` id unique across them.
pub(super) fn next_drawing_id(package: &Package) -> Result<usize, String> {
    let mut largest = 0;
    for name in package.part_names() {
        let file = name.strip_prefix("word/").unwrap_or_default();
        if name == MAIN_PART
            || (!file.contains('/')
                && file.ends_with(".xml")
                && (file.starts_with("header") || file.starts_with("footer")))
        {
            largest = largest.max(parts::max_drawing_id(package.xml(name)?));
        }
    }
    Ok(largest + 1)
}

/// How a variant reads in a sentence.
fn adjective(variant: DocxHeaderFooterVariant) -> &'static str {
    match variant {
        DocxHeaderFooterVariant::Default => "default",
        DocxHeaderFooterVariant::First => "first-page",
        DocxHeaderFooterVariant::Even => "even-page",
    }
}

fn other(kind: DocxHeaderFooterKind) -> DocxHeaderFooterKind {
    match kind {
        DocxHeaderFooterKind::Header => DocxHeaderFooterKind::Footer,
        DocxHeaderFooterKind::Footer => DocxHeaderFooterKind::Header,
    }
}

/// The slot, found in the document before the step changes it.
struct Target {
    kind: DocxHeaderFooterKind,
    variant: DocxHeaderFooterVariant,
    index: usize,
    /// The section's `w:sectPr`; `None` when the document declares none,
    /// and the step adds one at the end of the body.
    span: Option<Span>,
    /// The part the slot declares.
    part: Option<String>,
}

impl Target {
    fn resolve(package: &Package, slot: &Slot) -> Result<Self, String> {
        let xml = package.xml(MAIN_PART)?;
        let spans = parts::section_spans(xml)?;
        let index = slot.section.unwrap_or(0);
        let span = match spans.get(index) {
            Some(span) => Some(*span),
            None if spans.is_empty() && index == 0 => None,
            None => {
                return Err(format!(
                    "section {index} has no section properties to hold a {}: the document declares {} (zero-based, as inspection numbers sections)",
                    slot.kind.name(),
                    spans.len()
                ))
            }
        };
        let part = match span {
            Some(span) => parts::reference(&xml[span.start..span.end], slot.kind, slot.variant)?
                .map(|relation| relationship_target(package, DOCUMENT_RELS, &relation))
                .transpose()?,
            None => None,
        };
        if slot.variant == DocxHeaderFooterVariant::Even && !package.has_part(SETTINGS_PART) {
            return Err(format!(
                "an even-page {} needs different odd and even pages, which this document has no settings part (word/settings.xml) to turn on",
                slot.kind.name()
            ));
        }
        Ok(Self {
            kind: slot.kind,
            variant: slot.variant,
            index,
            span,
            part,
        })
    }

    /// The earlier section whose part this slot draws, when the section
    /// declares none of its own and inherits one.
    fn inherited_from(&self, package: &Package) -> Result<Option<usize>, String> {
        if self.part.is_some() {
            return Ok(None);
        }
        let sections = section_xml(package.xml(MAIN_PART)?)?;
        let upto = sections.get(..=self.index).unwrap_or_default();
        parts::declared_in(upto, self.kind, self.variant)
    }

    /// The tracked-changes disclosure, then where a default one does not
    /// show, read before the step changes anything.
    fn opening_warnings(
        &self,
        package: &Package,
        track_changes: bool,
    ) -> Result<Vec<String>, String> {
        let mut warnings = Vec::new();
        if track_changes {
            warnings.push(format!(
                "the {} was changed directly; header and footer changes are not recorded as tracked changes",
                self.kind.name()
            ));
        }
        if self.variant == DocxHeaderFooterVariant::Default {
            let settings = package.xml(SETTINGS_PART).ok();
            warnings.extend(parts::header_footer_scope_warnings(
                package.xml(MAIN_PART)?,
                settings,
                self.kind,
                self.index,
            )?);
        }
        Ok(warnings)
    }

    /// Add `part` holding `body`, and point the section at it. Returns
    /// whether that turned the section's different first page on.
    fn create(
        &self,
        package: &mut Package,
        touched: &mut std::collections::BTreeSet<String>,
        part: &str,
        body: &str,
    ) -> Result<bool, String> {
        let rels = package.xml(DOCUMENT_RELS).ok().map(str::to_string);
        let (rels, relation) = parts::add_relationship(
            rels.as_deref(),
            &self.kind.relationship(),
            part.trim_start_matches("word/"),
            false,
        );
        let reference = format!(
            r#"<w:{}Reference xmlns:r="{}" w:type="{}" r:id="{relation}"/>"#,
            self.kind.name(),
            parts::R_NS,
            self.variant.value()
        );
        let first_page_on = self.write_section(package, touched, Some(&reference))?;
        package.set_part(
            part,
            parts::header_footer_part(self.kind, body).into_bytes(),
        );
        package.set_part(DOCUMENT_RELS, rels.into_bytes());
        let content_types = package.xml("[Content_Types].xml")?.to_string();
        package.set_part(
            "[Content_Types].xml",
            wml::ensure_content_type(&content_types, part, &self.kind.content_type()).into_bytes(),
        );
        touched.extend([part, DOCUMENT_RELS, "[Content_Types].xml"].map(str::to_string));
        Ok(first_page_on)
    }

    /// Rewrite the section's properties once: a new reference, and for a
    /// first-page variant the different first page. Returns whether that
    /// was turned on.
    fn write_section(
        &self,
        package: &mut Package,
        touched: &mut std::collections::BTreeSet<String>,
        reference: Option<&str>,
    ) -> Result<bool, String> {
        let xml = package.xml(MAIN_PART)?.to_string();
        let element = format!("{}Reference", self.kind.name());
        let first = self.variant == DocxHeaderFooterVariant::First;
        let (span, original, mut section) = match self.span {
            Some(span) => {
                let original = &xml[span.start..span.end];
                (span, original, original.to_string())
            }
            None => {
                let at = body_append_offset(&xml)?;
                let span = Span { start: at, end: at };
                (
                    span,
                    "",
                    format!("<w:sectPr>{}</w:sectPr>", reference.unwrap_or_default()),
                )
            }
        };
        if let (Some(reference), Some(_)) = (reference, self.span) {
            section = parts::section_with(&section, &element, reference, false)?;
        }
        let turned_on = first && !parts::switched_on(&section, "titlePg")?;
        if turned_on {
            section = parts::section_with(&section, "titlePg", "<w:titlePg/>", true)?;
        }
        if section != original {
            splice_part(package, touched, MAIN_PART, &xml, span, &section);
        }
        Ok(turned_on)
    }

    /// Say what else the switch the slot's variant shows under changed:
    /// the section's different first page, which `write_section` turned on
    /// when `first_page_on`, or different odd and even pages, turned on
    /// here.
    fn switch_on(
        &self,
        package: &mut Package,
        touched: &mut std::collections::BTreeSet<String>,
        first_page_on: bool,
    ) -> Result<Vec<String>, String> {
        let number = self.index + 1;
        match self.variant {
            DocxHeaderFooterVariant::Default => Ok(Vec::new()),
            DocxHeaderFooterVariant::First => {
                if !first_page_on {
                    return Ok(Vec::new());
                }
                let shows = first_page_shows(package, self.index, other(self.kind))?;
                Ok(vec![format!(
                    "section {number} now has a different first page (w:titlePg), so its first page shows {shows}"
                )])
            }
            DocxHeaderFooterVariant::Even => {
                let settings = package.xml(SETTINGS_PART)?.to_string();
                if parts::switched_on(&settings, "evenAndOddHeaders")? {
                    return Ok(Vec::new());
                }
                package.set_part(
                    SETTINGS_PART,
                    settings_with_even_and_odd(&settings)?.into_bytes(),
                );
                touched.insert(SETTINGS_PART.to_string());
                Ok(vec![even_pages_on(package)?])
            }
        }
    }

    /// Every other slot that draws `part`: editing it in place changes them
    /// too.
    fn shared_warnings(&self, package: &Package, part: &str) -> Result<Vec<String>, String> {
        let xml = package.xml(MAIN_PART)?;
        let mut others = Vec::new();
        for (index, section) in section_xml(xml)?.into_iter().enumerate() {
            for kind in [DocxHeaderFooterKind::Header, DocxHeaderFooterKind::Footer] {
                for variant in DocxHeaderFooterVariant::ALL {
                    if (index, kind, variant) == (self.index, self.kind, self.variant) {
                        continue;
                    }
                    let Some(relation) = parts::reference(section, kind, variant)? else {
                        continue;
                    };
                    // A reference to a missing relationship draws nothing here.
                    let target = relationship_target(package, DOCUMENT_RELS, &relation).ok();
                    if target.as_deref() == Some(part) {
                        others.push(format!(
                            "section {}'s {} {}",
                            index + 1,
                            adjective(variant),
                            kind.name()
                        ));
                    }
                }
            }
        }
        Ok(if others.is_empty() {
            Vec::new()
        } else {
            vec![format!(
                "{part} is also {}, so this changed it there too",
                others.join(", ")
            )]
        })
    }

    fn expectation(
        &self,
        part: &str,
        lines: Option<Vec<String>>,
        picture: Option<Picture>,
    ) -> Expectation {
        Expectation {
            part: part.to_string(),
            kind: self.kind,
            variant: self.variant,
            section: self.index,
            lines,
            picture,
            kept_picture: None,
        }
    }
}

fn section_xml(xml: &str) -> Result<Vec<&str>, String> {
    Ok(parts::section_spans(xml)?
        .into_iter()
        .map(|span| &xml[span.start..span.end])
        .collect())
}

/// What the first page of section `index`, under its different first
/// page, shows of `kind`, as a receipt names it.
fn first_page_shows(
    package: &Package,
    index: usize,
    kind: DocxHeaderFooterKind,
) -> Result<String, String> {
    let sections = section_xml(package.xml(MAIN_PART)?)?;
    let upto = sections
        .get(..=index)
        .ok_or("the section lost its properties")?;
    let name = kind.name();
    Ok(
        match parts::declared_in(upto, kind, DocxHeaderFooterVariant::First)? {
            Some(from) if from == index => format!("its own first-page {name}"),
            Some(from) => format!("section {}'s first-page {name}", from + 1),
            None => format!(
                "no {name}: no section up to it defines a first-page {name}, so Word leaves it blank"
            ),
        },
    )
}

/// The receipt's warning once different odd and even pages are on: every
/// even page changes, and where no even-page part is defined it is blank.
fn even_pages_on(package: &Package) -> Result<String, String> {
    let sections = section_xml(package.xml(MAIN_PART)?)?;
    let mut blank = Vec::new();
    for kind in [DocxHeaderFooterKind::Header, DocxHeaderFooterKind::Footer] {
        let mut numbers = Vec::new();
        for index in 0..sections.len() {
            if parts::declared_in(&sections[..=index], kind, DocxHeaderFooterVariant::Even)?
                .is_none()
            {
                numbers.push((index + 1).to_string());
            }
        }
        if !numbers.is_empty() {
            blank.push(format!(
                "the {} in section(s) {}",
                kind.name(),
                numbers.join(", ")
            ));
        }
    }
    let mut warning = "odd and even pages now differ in the whole document (w:evenAndOddHeaders), so every section's even pages show its even-page header and footer, not the default ones".to_string();
    if !blank.is_empty() {
        warning.push_str(&format!(
            "; none is defined for {}, so Word leaves those even pages blank",
            blank.join(" and ")
        ));
    }
    Ok(warning)
}

/// `set_header_footer_options`' fields: an absent option is left alone.
pub(super) struct Options {
    /// Zero-based; `None` is the first section.
    pub section: Option<usize>,
    pub different_first_page: Option<bool>,
    pub different_odd_even: Option<bool>,
}

/// What a `set_header_footer_options` step wrote, for `operations`.
pub(super) struct OptionsApplied {
    /// The main document when the first page changed, else the settings.
    pub part: String,
    pub warnings: Vec<String>,
    pub expectation: OptionsExpectation,
}

/// The switches the reopened document must show: the ones the step set.
#[derive(Debug, Clone)]
pub(super) struct OptionsExpectation {
    section: usize,
    different_first_page: Option<bool>,
    different_odd_even: Option<bool>,
}

/// Word's Header & Footer > Options: turn a section's different first page
/// and the document's different odd and even pages on or off. Only the
/// switches change: no header or footer part is created, rewritten or
/// removed, so one turned off shows again when its switch is turned back
/// on, as in Word.
pub(super) fn set_options(
    package: &mut Package,
    touched: &mut std::collections::BTreeSet<String>,
    options: &Options,
    track_changes: bool,
) -> Result<OptionsApplied, String> {
    if options.different_first_page.is_none() && options.different_odd_even.is_none() {
        return Err(
            "set_header_footer_options needs different_first_page, different_odd_even, or both"
                .into(),
        );
    }
    let index = options.section.unwrap_or(0);
    let number = index + 1;
    let xml = package.xml(MAIN_PART)?.to_string();
    let spans = parts::section_spans(&xml)?;
    let span = match spans.get(index) {
        Some(span) => Some(*span),
        None if spans.is_empty() && index == 0 => None,
        None => {
            return Err(format!(
                "section {index} has no section properties to hold header and footer options: the document declares {} (zero-based, as inspection numbers sections)",
                spans.len()
            ))
        }
    };
    let mut warnings = Vec::new();
    if track_changes {
        warnings.push(
            "header and footer options were changed directly; they are not recorded as tracked changes"
                .to_string(),
        );
    }
    let mut unchanged = Vec::new();
    let mut part = None;
    if let Some(on) = options.different_first_page {
        let section = span.map(|span| &xml[span.start..span.end]);
        if section.map_or(Ok(false), |section| parts::switched_on(section, "titlePg"))? == on {
            unchanged.push(format!(
                "section {number} {} a different first page",
                if on { "already has" } else { "has no" }
            ));
        } else {
            let (at, rewritten) = match (span, section) {
                (Some(span), Some(section)) if on => (
                    span,
                    parts::section_with(section, "titlePg", "<w:titlePg/>", true)?,
                ),
                (Some(span), Some(section)) => (span, parts::section_without(section, "titlePg")?),
                // No section properties, so none is on: add the body's own.
                _ => {
                    let at = body_append_offset(&xml)?;
                    (
                        Span { start: at, end: at },
                        "<w:sectPr><w:titlePg/></w:sectPr>".to_string(),
                    )
                }
            };
            splice_part(package, touched, MAIN_PART, &xml, at, &rewritten);
            warnings.push(if on {
                format!(
                    "section {number} now has a different first page (w:titlePg), so its first page shows {} and {}",
                    first_page_shows(package, index, DocxHeaderFooterKind::Header)?,
                    first_page_shows(package, index, DocxHeaderFooterKind::Footer)?
                )
            } else {
                format!(
                    "section {number} no longer has a different first page, so its first page shows the section's default header and footer; any first-page header or footer stays in the document and shows again when the option is turned back on"
                )
            });
            part = Some(MAIN_PART);
        }
    }
    if let Some(on) = options.different_odd_even {
        let settings = package.xml(SETTINGS_PART).ok().map(str::to_string);
        let current = settings.as_deref().map_or(Ok(false), |settings| {
            parts::switched_on(settings, "evenAndOddHeaders")
        })?;
        if current == on {
            unchanged.push(format!(
                "odd and even pages already {}",
                if on { "differ" } else { "match" }
            ));
        } else {
            let settings = settings.ok_or(
                "different odd and even pages need a settings part (word/settings.xml), which this document does not have; turn them on in Word",
            )?;
            let rewritten = if on {
                settings_with_even_and_odd(&settings)?
            } else {
                settings_without_even_and_odd(&settings)?
            };
            package.set_part(SETTINGS_PART, rewritten.into_bytes());
            touched.insert(SETTINGS_PART.to_string());
            warnings.push(if on {
                even_pages_on(package)?
            } else {
                "odd and even pages no longer differ (w:evenAndOddHeaders), so every even page shows its section's default header and footer; the even-page ones stay in the document and show again when the option is turned back on".to_string()
            });
            part.get_or_insert(SETTINGS_PART);
        }
    }
    let Some(part) = part else {
        return Err(format!(
            "set_header_footer_options would change nothing: {}",
            unchanged.join(" and ")
        ));
    };
    Ok(OptionsApplied {
        part: part.to_string(),
        warnings,
        expectation: OptionsExpectation {
            section: index,
            different_first_page: options.different_first_page,
            different_odd_even: options.different_odd_even,
        },
    })
}

/// The reopened document shows each switch the step set as it set it: the
/// section's first page, and odd and even pages as every section's even
/// slots read them.
pub(super) fn check_options(
    expectation: &OptionsExpectation,
    reopened: &DocxDescriptor,
    package: &Result<Package, String>,
) -> (bool, Option<DocxAnchor>, String) {
    let sections = package
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|package| super::sections::read_sections(package, reopened));
    let sections = match sections {
        Ok(sections) => sections,
        Err(error) => return (false, None, error),
    };
    let Some(section) = sections.get(expectation.section) else {
        return (
            false,
            None,
            format!("section {} is gone", expectation.section + 1),
        );
    };
    let even_shown: Vec<bool> = sections
        .iter()
        .flat_map(|section| section.headers.iter().chain(&section.footers))
        .filter(|slot| slot.variant == DocxHeaderFooterVariant::Even)
        .map(|slot| slot.shown)
        .collect();
    let first_ok = expectation
        .different_first_page
        .is_none_or(|on| section.title_page == on);
    let even_ok = expectation
        .different_odd_even
        .is_none_or(|on| even_shown.iter().all(|shown| *shown == on));
    (
        first_ok && even_ok,
        None,
        format!(
            "section {} has a different first page: {}; even pages show their own header and footer: {even_shown:?}",
            expectation.section + 1,
            section.title_page
        ),
    )
}

/// `CT_Settings` children that come before `w:evenAndOddHeaders`
/// (ECMA-376 17.15.1.78); it goes after the last of them present.
const SETTINGS_BEFORE_EVEN_AND_ODD: &[&str] = &[
    "writeProtection",
    "view",
    "zoom",
    "removePersonalInformation",
    "removeDateAndTime",
    "doNotDisplayPageBoundaries",
    "displayBackgroundShape",
    "printPostScriptOverText",
    "printFractionalCharacterWidth",
    "printFormsData",
    "embedTrueTypeFonts",
    "embedSystemFonts",
    "saveSubsetFonts",
    "saveFormsData",
    "mirrorMargins",
    "alignBordersAndEdges",
    "bordersDoNotSurroundHeader",
    "bordersDoNotSurroundFooter",
    "gutterAtTop",
    "hideSpellingErrors",
    "hideGrammaticalErrors",
    "activeWritingStyle",
    "proofState",
    "formsDesign",
    "attachedTemplate",
    "linkStyles",
    "stylePaneFormatFilter",
    "stylePaneSortMethod",
    "documentType",
    "mailMerge",
    "revisionView",
    "trackRevisions",
    "doNotTrackMoves",
    "doNotTrackFormatting",
    "documentProtection",
    "autoFormatOverride",
    "styleLockTheme",
    "styleLockQFSet",
    "defaultTabStop",
    "autoHyphenation",
    "consecutiveHyphenLimit",
    "hyphenationZone",
    "doNotHyphenateCaps",
    "showEnvelope",
    "summaryLength",
    "clickAndTypeStyle",
    "defaultTableStyle",
];

/// The settings with `w:evenAndOddHeaders` on: a switched-off one is
/// replaced where it stands; otherwise one is added in schema order.
fn settings_with_even_and_odd(settings: &str) -> Result<String, String> {
    const ON: &str = "<w:evenAndOddHeaders/>";
    let children = wml::child_spans(settings)?;
    let span = match children
        .iter()
        .find(|child| child.name == "evenAndOddHeaders")
    {
        Some(existing) => existing.span,
        None => {
            let at = children
                .iter()
                .rfind(|child| SETTINGS_BEFORE_EVEN_AND_ODD.contains(&child.name.as_str()))
                .map(|child| child.span.end)
                .or_else(|| children.first().map(|child| child.span.start))
                .ok_or(
                    "the settings part is empty; turn on different odd and even pages in Word",
                )?;
            Span { start: at, end: at }
        }
    };
    let mut updated = String::with_capacity(settings.len() + ON.len());
    updated.push_str(&settings[..span.start]);
    updated.push_str(ON);
    updated.push_str(&settings[span.end..]);
    Ok(updated)
}

/// The settings with every `w:evenAndOddHeaders` removed: absent is off.
fn settings_without_even_and_odd(settings: &str) -> Result<String, String> {
    let mut updated = settings.to_string();
    // From the end, so earlier spans stay valid.
    for child in wml::child_spans(settings)?.iter().rev() {
        if child.name == "evenAndOddHeaders" {
            updated.replace_range(child.span.start..child.span.end, "");
        }
    }
    Ok(updated)
}

/// The reopened document shows the slot wired to the part, its switch on,
/// and what the step wrote there: the text paragraphs as the reader reads
/// them, and the picture's own bytes.
pub(super) fn check(
    expectation: &Expectation,
    reopened: &DocxDescriptor,
    package: &Result<Package, String>,
) -> (bool, Option<DocxAnchor>, String) {
    let part = &expectation.part;
    let paragraphs: Vec<_> = reopened
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == *part)
        .collect();
    let anchor = paragraphs.first().map(|paragraph| paragraph.anchor.clone());
    let facts = package
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|package| read_slot(expectation, package));
    let (wired, picture) = match &facts {
        Ok(facts) => facts.clone(),
        Err(error) => return (false, anchor, error.clone()),
    };
    let text: Vec<String> = paragraphs
        .iter()
        .skip(usize::from(picture.is_some()))
        .map(|paragraph| paragraph.runs.iter().map(|run| run.text.as_str()).collect())
        .collect();
    let text_ok = expectation
        .lines
        .as_ref()
        .is_none_or(|lines| *lines == text);
    let picture_ok = [&expectation.picture, &expectation.kept_picture]
        .into_iter()
        .all(|expected| match (expected, &picture) {
            (None, _) => true,
            (Some(expected), Some(found)) => expected == found,
            (Some(_), None) => false,
        });
    (
        wired.is_empty() && text_ok && picture_ok,
        anchor,
        format!(
            "section {} {} {} {}; {part} reads {text:?} after {}",
            expectation.section + 1,
            adjective(expectation.variant),
            expectation.kind.name(),
            if wired.is_empty() {
                "is wired to it with its switch on".to_string()
            } else {
                wired
            },
            match &picture {
                Some(picture) => format!("a picture of {}", picture.media),
                None => "no picture".to_string(),
            }
        ),
    )
}

/// Read back from the saved package: what is wrong with the slot's wiring
/// (empty when nothing), and the leading picture.
fn read_slot(
    expectation: &Expectation,
    package: &Package,
) -> Result<(String, Option<Picture>), String> {
    let xml = package.xml(MAIN_PART)?;
    let sections = section_xml(xml)?;
    let section = sections
        .get(expectation.section)
        .ok_or_else(|| format!("section {} is gone", expectation.section + 1))?;
    let mut wrong = Vec::new();
    match parts::reference(section, expectation.kind, expectation.variant)? {
        Some(relation) => {
            let target = relationship_target(package, DOCUMENT_RELS, &relation)?;
            if target != expectation.part {
                wrong.push(format!("points at {target}"));
            }
        }
        None => wrong.push("declares none".to_string()),
    }
    let switched = match expectation.variant {
        DocxHeaderFooterVariant::Default => true,
        DocxHeaderFooterVariant::First => parts::switched_on(section, "titlePg")?,
        DocxHeaderFooterVariant::Even => {
            package.has_part(SETTINGS_PART)
                && parts::switched_on(package.xml(SETTINGS_PART)?, "evenAndOddHeaders")?
        }
    };
    if !switched {
        wrong.push("is switched off".to_string());
    }
    let part = package.xml(&expectation.part)?;
    let layout = parts::header_footer_layout(part)?.ok_or_else(|| {
        format!(
            "{} holds more than these operations write",
            expectation.part
        )
    })?;
    let picture = leading_picture(package, &expectation.part, part, layout.picture)?;
    Ok((wrong.join(" and "), picture))
}

/// The leading picture at `span` in `part_name` (whose XML is `part`), as
/// the package holds it: its relationship, image part and bytes' hash.
fn leading_picture(
    package: &Package,
    part_name: &str,
    part: &str,
    span: Option<Span>,
) -> Result<Option<Picture>, String> {
    let Some(span) = span else {
        return Ok(None);
    };
    let paragraph = &part[span.start..span.end];
    let relationships = relationships_for_part(package, part_name)?;
    let found = relationships.iter().find(|(id, relationship)| {
        !relationship.external && paragraph.contains(&format!(r#"r:embed="{id}""#))
    });
    Ok(Some(match found {
        Some((id, relationship)) => {
            let bytes = package
                .part(&relationship.target)
                .ok_or_else(|| format!("{} is missing", relationship.target))?;
            Picture {
                relation: id.clone(),
                media: relationship.target.clone(),
                sha256: format!("{:x}", Sha256::digest(bytes)),
            }
        }
        // A picture whose image is not in the package.
        None => Picture {
            relation: String::new(),
            media: String::new(),
            sha256: String::new(),
        },
    }))
}
