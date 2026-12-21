//! The package-level pieces an insertion needs beyond its paragraph: a
//! relationship, a content type, a notes or header/footer part, and the
//! section properties that point at them or size the page.

use serde::{Deserialize, Serialize};

use super::formatting::DocxAlignment;
use super::{child_spans, close_tag_start, escape_text, open_tag_attribute, open_tag_end};

pub(in crate::glass_docx) const R_NS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const EMPTY_RELATIONSHIPS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#;

/// Add a relationship — always a new one, unlike `ensure_relationship`,
/// because two images or two links are two relationships. Returns the part
/// and the new id.
pub(in crate::glass_docx) fn add_relationship(
    rels: Option<&str>,
    rel_type: &str,
    target: &str,
    external: bool,
) -> (String, String) {
    let existing = rels.unwrap_or(EMPTY_RELATIONSHIPS);
    let next = 1 + existing
        .match_indices("Id=\"rId")
        .filter_map(|(index, _)| {
            let value = &existing[index + 7..];
            value[..value.find('"')?].parse::<usize>().ok()
        })
        .max()
        .unwrap_or(0);
    let id = format!("rId{next}");
    let relationship = format!(
        r#"<Relationship Id="{id}" Type="{rel_type}" Target="{}"{}/>"#,
        escape_text(target),
        if external {
            r#" TargetMode="External""#
        } else {
            ""
        }
    );
    let xml = if existing.contains("</Relationships>") {
        existing.replacen(
            "</Relationships>",
            &format!("{relationship}</Relationships>"),
            1,
        )
    } else {
        existing.replacen("/>", &format!(">{relationship}</Relationships>"), 1)
    };
    (xml, id)
}

/// `<Default Extension=…>` for a media type, which the schema wants before
/// every `<Override>`.
pub(in crate::glass_docx) fn ensure_default_content_type(
    content_types: &str,
    extension: &str,
    content_type: &str,
) -> String {
    let lower = content_types.to_ascii_lowercase();
    if lower.contains(&format!(
        r#"extension="{}""#,
        extension.to_ascii_lowercase()
    )) {
        return content_types.to_string();
    }
    let default = format!(r#"<Default Extension="{extension}" ContentType="{content_type}"/>"#);
    match content_types.find("<Override") {
        Some(at) => format!("{}{default}{}", &content_types[..at], &content_types[at..]),
        None => content_types.replacen("</Types>", &format!("{default}</Types>"), 1),
    }
}

/// The highest `wp:docPr id` in a part: drawing ids must be unique.
pub(in crate::glass_docx) fn max_drawing_id(xml: &str) -> usize {
    xml.match_indices("docPr ")
        .filter_map(|(index, _)| {
            let tag = &xml[index..xml[index..].find('>').map(|end| index + end)?];
            let at = tag.find(" id=\"")? + 5;
            tag[at..at + tag[at..].find('"')?].parse::<usize>().ok()
        })
        .max()
        .unwrap_or(0)
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxNoteKind {
    Footnote,
    Endnote,
}

impl DocxNoteKind {
    pub(in crate::glass_docx) fn element(self) -> &'static str {
        match self {
            Self::Footnote => "footnote",
            Self::Endnote => "endnote",
        }
    }

    pub(in crate::glass_docx) fn part(self) -> &'static str {
        match self {
            Self::Footnote => "word/footnotes.xml",
            Self::Endnote => "word/endnotes.xml",
        }
    }

    pub(in crate::glass_docx) fn target(self) -> &'static str {
        match self {
            Self::Footnote => "footnotes.xml",
            Self::Endnote => "endnotes.xml",
        }
    }

    pub(in crate::glass_docx) fn relationship(self) -> String {
        format!("{R_NS}/{}s", self.element())
    }

    pub(in crate::glass_docx) fn content_type(self) -> String {
        format!(
            "application/vnd.openxmlformats-officedocument.wordprocessingml.{}s+xml",
            self.element()
        )
    }

    fn reference_style(self) -> &'static str {
        match self {
            Self::Footnote => "FootnoteReference",
            Self::Endnote => "EndnoteReference",
        }
    }

    fn text_style(self) -> &'static str {
        match self {
            Self::Footnote => "FootnoteText",
            Self::Endnote => "EndnoteText",
        }
    }
}

/// Which note styles the document defines. A reference to an undefined
/// style is a repair prompt in Word, so an undefined one is never named.
#[derive(Clone, Copy)]
pub(in crate::glass_docx) struct NoteStyles {
    pub reference: bool,
    pub text: bool,
}

fn reference_properties(kind: DocxNoteKind, styles: NoteStyles) -> String {
    if styles.reference {
        format!(
            r#"<w:rPr><w:rStyle w:val="{}"/></w:rPr>"#,
            kind.reference_style()
        )
    } else {
        r#"<w:rPr><w:vertAlign w:val="superscript"/></w:rPr>"#.to_string()
    }
}

/// The run in the body that points at note `id`.
pub(in crate::glass_docx) fn note_reference_run(
    kind: DocxNoteKind,
    id: usize,
    styles: NoteStyles,
) -> String {
    format!(
        r#"<w:r>{}<w:{}Reference w:id="{id}"/></w:r>"#,
        reference_properties(kind, styles),
        kind.element()
    )
}

/// A notes part holding a new note, and the id it was given. A part that
/// does not exist yet starts with the two separator notes Word expects at
/// -1 and 0. The id is only unique here; `renumber_notes` gives the part
/// its final order and ids. `insertion`, a `<w:ins …>` start tag, records
/// the note as Word for Mac tracks one
/// (`fixtures/docx/native-word/footnote-tracked-insert.docx`): its number
/// mark and text in that one insertion, its paragraph mark untracked.
pub(in crate::glass_docx) fn with_note(
    notes: Option<&str>,
    kind: DocxNoteKind,
    text: &str,
    styles: NoteStyles,
    insertion: Option<&str>,
) -> Result<(String, usize), String> {
    let element = kind.element();
    let notes = notes.map(str::to_string).unwrap_or_else(|| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:{element}s xmlns:w="{W_NS}"><w:{element} w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:{element}><w:{element} w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:{element}></w:{element}s>"#
        )
    });
    let mut highest = 0usize;
    for child in child_spans(&notes)? {
        if child.name == element {
            if let Some(id) = open_tag_attribute(&notes[child.span.start..], b"id")? {
                highest = highest.max(id.parse::<usize>().unwrap_or(0));
            }
        }
    }
    let id = highest + 1;
    let paragraph_style = if styles.text {
        format!(
            r#"<w:pPr><w:pStyle w:val="{}"/></w:pPr>"#,
            kind.text_style()
        )
    } else {
        String::new()
    };
    // Word writes the note's own number mark, then a space, then the text.
    let body = super::run_xml(&format!(" {text}"), None, "t");
    let runs = format!(
        r#"<w:r>{}<w:{element}Ref/></w:r>{body}"#,
        reference_properties(kind, styles)
    );
    let runs = match insertion {
        Some(open) => format!("{open}{runs}</w:ins>"),
        None => runs,
    };
    let note =
        format!(r#"<w:{element} w:id="{id}"><w:p>{paragraph_style}{runs}</w:p></w:{element}>"#);
    let at = close_tag_start(&notes);
    Ok((format!("{}{note}{}", &notes[..at], &notes[at..]), id))
}

/// Byte ranges of the `w:id` VALUE inside every `w:{kind}Reference` tag,
/// in document order, with the id each holds.
fn reference_ids(document: &str, kind: DocxNoteKind) -> Vec<(std::ops::Range<usize>, String)> {
    let tag = format!("<w:{}Reference", kind.element());
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = document[from..].find(&tag) {
        let start = from + offset;
        let after = start + tag.len();
        let end = document[start..]
            .find('>')
            .map_or(document.len(), |close| start + close);
        from = end;
        // `w:footnoteReference`, not some longer element name sharing its start.
        if !document[after..].starts_with([' ', '/', '>']) {
            continue;
        }
        if let Some(attribute) = document[start..end].find(" w:id=\"") {
            let value = start + attribute + 7;
            if let Some(length) = document[value..end].find('"') {
                found.push((
                    value..value + length,
                    document[value..value + length].to_string(),
                ));
            }
        }
    }
    found
}

/// Give the notes of `kind` the ids and order Word gives them: numbered in
/// the order their references appear in the document, and listed that way.
///
/// The `w:id` alone links a note to its reference, so any unique id is
/// valid — but Word renumbers on every save, and readers lean on it:
/// LibreOffice pairs notes with references by ASCENDING ID, so a note added
/// ahead of an existing one, given the next free id, showed the other
/// note's text under it (measured against LibreOffice 26.8; ids 5 and 9 in
/// reference order pair correctly, ids 2 and 1 do not). Returns the new
/// document and notes parts, and the new id for each old one.
pub(in crate::glass_docx) fn renumber_notes(
    document: &str,
    notes: &str,
    kind: DocxNoteKind,
) -> Result<(String, String, std::collections::HashMap<String, usize>), String> {
    let element = kind.element();
    let mut separators = Vec::new();
    let mut ordinary: Vec<(String, super::Span)> = Vec::new();
    let mut first = 1i64;
    let children = child_spans(notes)?;
    for child in children.iter().filter(|child| child.name == element) {
        let xml = &notes[child.span.start..];
        let id = open_tag_attribute(xml, b"id")?.unwrap_or_default();
        if open_tag_attribute(xml, b"type")?.is_none_or(|kind| kind == "normal") {
            ordinary.push((id, child.span));
        } else {
            first = first.max(id.parse::<i64>().unwrap_or(0) + 1);
            separators.push(child.span);
        }
    }
    let references = reference_ids(document, kind);
    // Reference order first; a note nothing points at keeps its place after.
    let mut order: Vec<&str> = Vec::new();
    for (_, id) in &references {
        if !order.contains(&id.as_str()) {
            order.push(id);
        }
    }
    for (id, _) in &ordinary {
        if !order.contains(&id.as_str()) {
            order.push(id);
        }
    }
    let mapping: std::collections::HashMap<String, usize> = order
        .iter()
        .enumerate()
        .map(|(index, id)| ((*id).to_string(), first as usize + index))
        .collect();

    let mut renumbered = document.to_string();
    for (range, id) in references.iter().rev() {
        renumbered.replace_range(range.clone(), &mapping[id].to_string());
    }

    let (Some(head), Some(tail)) = (
        children.iter().find(|child| child.name == element),
        children.iter().rfind(|child| child.name == element),
    ) else {
        return Ok((renumbered, notes.to_string(), mapping));
    };
    ordinary.sort_by_key(|(id, _)| mapping[id]);
    let mut part = notes[..head.span.start].to_string();
    for span in &separators {
        part.push_str(&notes[span.start..span.end]);
    }
    for (id, span) in &ordinary {
        let xml = &notes[span.start..span.end];
        let open = open_tag_end(xml);
        part.push_str(&xml[..open].replacen(
            &format!(r#"w:id="{id}""#),
            &format!(r#"w:id="{}""#, mapping[id]),
            1,
        ));
        part.push_str(&xml[open..]);
    }
    part.push_str(&notes[tail.span.end..]);
    Ok((renumbered, part, mapping))
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxHeaderFooterKind {
    Header,
    Footer,
}

impl DocxHeaderFooterKind {
    pub(in crate::glass_docx) fn name(self) -> &'static str {
        match self {
            Self::Header => "header",
            Self::Footer => "footer",
        }
    }

    fn root(self) -> &'static str {
        match self {
            Self::Header => "hdr",
            Self::Footer => "ftr",
        }
    }

    fn style(self) -> &'static str {
        match self {
            Self::Header => "Header",
            Self::Footer => "Footer",
        }
    }

    pub(in crate::glass_docx) fn relationship(self) -> String {
        format!("{R_NS}/{}", self.name())
    }

    pub(in crate::glass_docx) fn content_type(self) -> String {
        format!(
            "application/vnd.openxmlformats-officedocument.wordprocessingml.{}+xml",
            self.name()
        )
    }
}

const PAGE_FIELD: &str = r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#;
const NUMPAGES_FIELD: &str = r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> NUMPAGES </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#;

/// One paragraph of header/footer content: text, then a live page number,
/// then — with `page_count` — " of " and the live page count.
pub(in crate::glass_docx) fn header_footer_paragraph(
    kind: DocxHeaderFooterKind,
    text: &str,
    page_number: bool,
    page_count: bool,
    alignment: Option<DocxAlignment>,
    styled: bool,
) -> String {
    let style = if styled {
        format!(r#"<w:pStyle w:val="{}"/>"#, kind.style())
    } else {
        String::new()
    };
    let alignment = alignment
        .map(|alignment| format!(r#"<w:jc w:val="{}"/>"#, alignment.value()))
        .unwrap_or_default();
    let properties = if style.is_empty() && alignment.is_empty() {
        String::new()
    } else {
        format!("<w:pPr>{style}{alignment}</w:pPr>")
    };
    let run = if text.is_empty() {
        String::new()
    } else {
        super::run_xml(text, None, "t")
    };
    let mut fields = String::new();
    if page_number {
        fields.push_str(PAGE_FIELD);
        if page_count {
            fields.push_str(&super::run_xml(" of ", None, "t"));
            fields.push_str(NUMPAGES_FIELD);
        }
    }
    format!("<w:p>{properties}{run}{fields}</w:p>")
}

/// Where a header/footer part that `set_header_footer` and
/// `set_header_footer_image` can rewrite keeps each thing: its leading
/// picture paragraph, if any, and the text paragraphs after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::glass_docx) struct HeaderFooterLayout {
    pub picture: Option<super::Span>,
    /// From the first text paragraph to the end of the last; empty, at the
    /// picture's end, when the picture is all there is.
    pub text: super::Span,
}

/// The layout of a header/footer part holding nothing the two header
/// operations cannot write back: paragraphs of text with PAGE and NUMPAGES
/// fields, and at most one leading paragraph holding only an inline
/// picture. That is exactly what they write, so a header they set can be
/// set again. `None` for anything more — a table, a floating shape or text
/// box, a second picture, text beside the picture, another field (a date,
/// a section's page count) — which replacing would lose.
pub(in crate::glass_docx) fn header_footer_layout(
    part: &str,
) -> Result<Option<HeaderFooterLayout>, String> {
    let children = child_spans(part)?;
    let (Some(first), Some(last)) = (children.first(), children.last()) else {
        return Ok(None);
    };
    if children.iter().any(|child| child.name != "p") {
        return Ok(None);
    }
    let mut picture = None;
    for (index, child) in children.iter().enumerate() {
        match paragraph_content(&part[child.span.start..child.span.end])? {
            Some(ParagraphContent::Text) => {}
            Some(ParagraphContent::Picture) if index == 0 => picture = Some(child.span),
            _ => return Ok(None),
        }
    }
    let start = match (picture, children.get(1)) {
        (None, _) => first.span.start,
        (Some(_), Some(second)) => second.span.start,
        (Some(picture), None) => picture.end,
    };
    Ok(Some(HeaderFooterLayout {
        picture,
        text: super::Span {
            start,
            end: last.span.end.max(start),
        },
    }))
}

/// Whether a header/footer part is one `header_footer_layout` reads.
pub(in crate::glass_docx) fn is_replaceable_header_footer(part: &str) -> Result<bool, String> {
    Ok(header_footer_layout(part)?.is_some())
}

enum ParagraphContent {
    Text,
    Picture,
}

/// Elements an inline picture may hold, as GlassDocx, python-docx and Word
/// for Mac 16.113 inserting one by script write it
/// (`native-word/header-logo-word.docx`). A floating one (`wp:anchor`), a
/// shape or a text box is anything else. Word's Insert Picture may add
/// `a16:creationId` and Mark as decorative adds `adec:decorative`; no Word
/// save in the corpus holds either, so such a logo still refuses.
const PICTURE_ELEMENTS: &[&[u8]] = &[
    b"inline",
    b"extent",
    b"effectExtent",
    b"docPr",
    b"cNvGraphicFramePr",
    b"graphicFrameLocks",
    b"graphic",
    b"graphicData",
    b"pic",
    b"nvPicPr",
    b"cNvPr",
    b"cNvPicPr",
    b"picLocks",
    b"blipFill",
    b"blip",
    b"extLst",
    b"ext",
    b"useLocalDpi",
    b"svgBlip",
    b"srcRect",
    b"stretch",
    b"fillRect",
    b"spPr",
    b"xfrm",
    b"off",
    b"prstGeom",
    b"avLst",
    b"ln",
    b"noFill",
];

/// One header/footer paragraph: text and PAGE/NUMPAGES fields, one inline
/// picture alone, or (`None`) anything else.
fn paragraph_content(paragraph: &str) -> Result<Option<ParagraphContent>, String> {
    use quick_xml::events::Event;
    let invalid = |error: quick_xml::Error| format!("Invalid header/footer part: {error}");
    let mut reader = quick_xml::Reader::from_str(paragraph);
    reader.config_mut().trim_text(false);
    let mut instruction = String::new();
    let mut in_instruction = false;
    let mut in_text = false;
    let mut has_text = false;
    let mut instructions = Vec::new();
    let mut drawings = 0usize;
    let mut drawing_depth = 0usize;
    // An inline picture: `wp:inline` around one `pic:pic`.
    let mut inline = false;
    let mut pictures = 0usize;
    loop {
        match reader.read_event().map_err(invalid)? {
            Event::Start(element) if drawing_depth > 0 => {
                let name = element.local_name();
                if !PICTURE_ELEMENTS.contains(&name.as_ref()) {
                    return Ok(None);
                }
                inline |= name.as_ref() == b"inline";
                pictures += usize::from(name.as_ref() == b"pic");
                drawing_depth += 1;
            }
            Event::Empty(element) if drawing_depth > 0 => {
                if !PICTURE_ELEMENTS.contains(&element.local_name().as_ref()) {
                    return Ok(None);
                }
            }
            Event::End(_) if drawing_depth > 0 => drawing_depth -= 1,
            Event::Start(element) => match element.local_name().as_ref() {
                b"drawing" => {
                    drawings += 1;
                    drawing_depth = 1;
                }
                b"instrText" => in_instruction = true,
                b"t" => in_text = true,
                b"fldSimple" => instructions
                    .push(super::super::attribute(&element, b"instr")?.unwrap_or_default()),
                name if TEXT_ELEMENTS.contains(&name) => {}
                _ => return Ok(None),
            },
            Event::Empty(element) => match element.local_name().as_ref() {
                b"drawing" => drawings += 1,
                b"fldSimple" => instructions
                    .push(super::super::attribute(&element, b"instr")?.unwrap_or_default()),
                b"instrText" | b"t" => {}
                name if TEXT_ELEMENTS.contains(&name) => {}
                _ => return Ok(None),
            },
            event @ (Event::Text(_) | Event::GeneralRef(_)) if in_instruction => {
                instruction.push_str(&super::super::event_text(&event).map_err(invalid)?)
            }
            Event::Text(text) if in_text => has_text |= !text.is_empty(),
            Event::GeneralRef(_) if in_text => has_text = true,
            Event::End(element) => match element.local_name().as_ref() {
                b"instrText" => {
                    in_instruction = false;
                    instructions.push(std::mem::take(&mut instruction));
                }
                b"t" => in_text = false,
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    let fields_known = instructions.iter().all(|field| {
        field.split_whitespace().next().is_some_and(|name| {
            name.eq_ignore_ascii_case("PAGE") || name.eq_ignore_ascii_case("NUMPAGES")
        })
    });
    Ok(match drawings {
        0 if fields_known => Some(ParagraphContent::Text),
        1 if inline && pictures == 1 && !has_text && instructions.is_empty() => {
            Some(ParagraphContent::Picture)
        }
        _ => None,
    })
}

/// Elements a text paragraph of a header or footer may hold.
const TEXT_ELEMENTS: &[&[u8]] = &[
    b"p",
    b"pPr",
    b"pStyle",
    b"jc",
    b"spacing",
    b"ind",
    b"tabs",
    b"tab",
    b"r",
    b"rPr",
    b"t",
    b"br",
    b"fldChar",
    b"proofErr",
    b"bookmarkStart",
    b"bookmarkEnd",
    b"noProof",
    b"lang",
    b"rFonts",
    b"sz",
    b"szCs",
    b"b",
    b"bCs",
    b"i",
    b"iCs",
    b"color",
    b"rStyle",
];

pub(in crate::glass_docx) fn header_footer_part(
    kind: DocxHeaderFooterKind,
    paragraph: &str,
) -> String {
    let root = kind.root();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:{root} xmlns:w="{W_NS}" xmlns:r="{R_NS}">{paragraph}</w:{root}>"#
    )
}

/// `CT_SectPr` child order, as far as this module writes into it.
const SECTION_ORDER: &[&str] = &[
    "headerReference",
    "footerReference",
    "footnotePr",
    "endnotePr",
    "type",
    "pgSz",
    "pgMar",
    "paperSrc",
    "pgBorders",
    "lnNumType",
    "pgNumType",
    "cols",
    "formProt",
    "vAlign",
    "noEndnote",
    "titlePg",
    "textDirection",
    "bidi",
    "rtlGutter",
    "docGrid",
    "printerSettings",
    "sectPrChange",
];

fn section_rank(name: &str) -> usize {
    SECTION_ORDER
        .iter()
        .position(|candidate| *candidate == name)
        .unwrap_or(SECTION_ORDER.len() - 2)
}

/// Which pages of a section a header or footer reference covers: the
/// `w:type` of `w:headerReference`/`w:footerReference` (ECMA-376 17.18.36).
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxHeaderFooterVariant {
    /// Every page the other two do not claim.
    #[default]
    Default,
    /// A section's first page, when the section has `w:titlePg`.
    First,
    /// Even pages, when the settings have `w:evenAndOddHeaders`.
    Even,
}

impl DocxHeaderFooterVariant {
    pub(in crate::glass_docx) const ALL: [Self; 3] = [Self::Default, Self::First, Self::Even];

    pub(in crate::glass_docx) fn value(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::First => "first",
            Self::Even => "even",
        }
    }
}

/// The relationship id of a section's header or footer of `variant`. A
/// reference with no `w:type` is the default one.
pub(in crate::glass_docx) fn reference(
    section: &str,
    kind: DocxHeaderFooterKind,
    variant: DocxHeaderFooterVariant,
) -> Result<Option<String>, String> {
    if section.ends_with("/>") {
        return Ok(None);
    }
    let element = format!("{}Reference", kind.name());
    for child in child_spans(section)? {
        if child.name != element {
            continue;
        }
        let xml = &section[child.span.start..];
        let applies = open_tag_attribute(xml, b"type")?;
        if applies.as_deref().unwrap_or("default") == variant.value() {
            return open_tag_attribute(xml, b"id");
        }
    }
    Ok(None)
}

/// The relationship id of a section's DEFAULT header or footer.
pub(in crate::glass_docx) fn default_reference(
    section: &str,
    kind: DocxHeaderFooterKind,
) -> Result<Option<String>, String> {
    reference(section, kind, DocxHeaderFooterVariant::Default)
}

/// Whether the first element among `parent`'s children named `name` is on:
/// present, with an `ST_OnOff` value that is not `0`, `false` or `off`.
pub(in crate::glass_docx) fn switched_on(parent: &str, name: &str) -> Result<bool, String> {
    if parent.ends_with("/>") {
        return Ok(false);
    }
    match child_spans(parent)?
        .into_iter()
        .find(|child| child.name == name)
    {
        Some(child) => Ok(!matches!(
            open_tag_attribute(&parent[child.span.start..], b"val")?.as_deref(),
            Some("0" | "false" | "off")
        )),
        None => Ok(false),
    }
}

/// Where a default header or footer set on section `section` (zero-based;
/// the first unless an edit names another) does not show, as receipt
/// warnings (ECMA-376 17.10.1-17.10.5). A section with a different first
/// page (`w:titlePg`) shows its first-page one on its first page; with
/// `w:evenAndOddHeaders` in the settings, even pages show the even one; a
/// later section shows its own default, and every section after it
/// inherits that. A variant a section turns on but does not declare is
/// inherited from the nearest section before that declares it — and where
/// none does, Word draws it BLANK. LibreOffice 26.8 agrees on page 1 and
/// even pages but not on a later section's different first page, where it
/// shows the previous section's default (2026-09-28 header-scope evidence);
/// the warnings state Word's behavior. `sections()` reads the same rules as
/// typed objects, and the set_header_footer tests check that both agree on
/// every document they warn about.
pub(in crate::glass_docx) fn header_footer_scope_warnings(
    document: &str,
    settings: Option<&str>,
    kind: DocxHeaderFooterKind,
    section: usize,
) -> Result<Vec<String>, String> {
    let name = kind.name();
    let spans = section_spans(document)?;
    let sections: Vec<&str> = spans
        .iter()
        .map(|span| &document[span.start..span.end])
        .collect();
    let Some(own_section) = sections.get(section) else {
        return Ok(Vec::new());
    };
    let later = &sections[section + 1..];
    let number = section + 1;
    let mut warnings = Vec::new();
    if switched_on(own_section, "titlePg")? {
        let declared = declared_in(&sections[..=section], kind, DocxHeaderFooterVariant::First)?;
        warnings.push(match (section, declared) {
            (0, Some(_)) => {
                format!("page 1 keeps its own first-page {name}; this set the default {name}")
            }
            (0, None) => format!(
                "page 1 shows no {name}: the first section has a different first page but no first-page {name}, so Word leaves it blank; this set the default {name}"
            ),
            (_, Some(from)) if from == section => format!(
                "the first page of section {number} keeps its own first-page {name}; this set the default {name}"
            ),
            (_, Some(from)) => format!(
                "the first page of section {number} shows section {}'s first-page {name}; this set the default {name}",
                from + 1
            ),
            (_, None) => format!(
                "the first page of section {number} shows no {name}: it has a different first page but no section up to it defines a first-page {name}, so Word leaves it blank; this set the default {name}"
            ),
        });
    }
    if settings.map_or(Ok(false), |settings| {
        switched_on(settings, "evenAndOddHeaders")
    })? {
        let declared = declared_in(&sections[..=section], kind, DocxHeaderFooterVariant::Even)?;
        warnings.push(match (section, declared) {
            (0, Some(_)) => format!(
                "even pages keep their own even-page {name}; this set the default {name}, which shows on odd pages"
            ),
            (0, None) => format!(
                "even pages in the first section show no {name}: the document has different odd and even pages but no even-page {name}, so Word leaves them blank; this set the default {name}, which shows on odd pages"
            ),
            (_, Some(from)) if from == section => format!(
                "even pages in section {number} keep its own even-page {name}; this set the default {name}, which shows on odd pages"
            ),
            (_, Some(from)) => format!(
                "even pages in section {number} show section {}'s even-page {name}; this set the default {name}, which shows on odd pages",
                from + 1
            ),
            (_, None) => format!(
                "even pages in section {number} show no {name}: the document has different odd and even pages but no section up to it defines an even-page {name}, so Word leaves them blank; this set the default {name}, which shows on odd pages"
            ),
        });
    }
    // Later sections inherit this default until one declares its own.
    let mut own = Vec::new();
    let mut inherited_first_pages = 0usize;
    for (index, later_section) in later.iter().enumerate() {
        if reference(later_section, kind, DocxHeaderFooterVariant::Default)?.is_some() {
            own.push(number + index + 1);
        } else if own.is_empty() && switched_on(later_section, "titlePg")? {
            inherited_first_pages += 1;
        }
    }
    if inherited_first_pages > 0 {
        warnings.push(format!(
            "the first page of {inherited_first_pages} later section(s) is a different first page: Word shows a first-page {name} there (blank when none is defined), not this one"
        ));
    }
    if let Some(from) = own.first() {
        warnings.push(format!(
            "{} later section(s) declare their own {name}, so pages from section {from} on do not show this one",
            own.len()
        ));
    }
    Ok(warnings)
}

/// The last of `sections` that declares `kind` in `variant`: the one the
/// last section draws, by inheritance. `None` when none does, so Word
/// draws it blank wherever it is shown.
pub(in crate::glass_docx) fn declared_in(
    sections: &[&str],
    kind: DocxHeaderFooterKind,
    variant: DocxHeaderFooterVariant,
) -> Result<Option<usize>, String> {
    for (index, section) in sections.iter().enumerate().rev() {
        if reference(section, kind, variant)?.is_some() {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

/// A section with `child` placed by the schema's order. `replace` removes
/// every existing child of that name first (page size and margins are
/// single); a header or footer reference is added beside the others.
pub(in crate::glass_docx) fn section_with(
    section: &str,
    name: &str,
    child: &str,
    replace: bool,
) -> Result<String, String> {
    let (open, mut children): (String, Vec<(String, String)>) =
        if let Some(empty) = section.strip_suffix("/>") {
            (format!("{}>", empty.trim_end()), Vec::new())
        } else {
            (
                section[..open_tag_end(section)].to_string(),
                child_spans(section)?
                    .into_iter()
                    .map(|existing| {
                        let xml = section[existing.span.start..existing.span.end].to_string();
                        (existing.name, xml)
                    })
                    .collect(),
            )
        };
    if replace {
        children.retain(|(existing, _)| existing != name);
    }
    let rank = section_rank(name);
    let at = children
        .iter()
        .position(|(existing, _)| section_rank(existing) > rank)
        .unwrap_or(children.len());
    children.insert(at, (name.to_string(), child.to_string()));
    let body: String = children.into_iter().map(|(_, xml)| xml).collect();
    Ok(format!("{open}{body}</w:sectPr>"))
}

/// A section with every child named `name` removed.
pub(in crate::glass_docx) fn section_without(section: &str, name: &str) -> Result<String, String> {
    if section.ends_with("/>") {
        return Ok(section.to_string());
    }
    let mut updated = section.to_string();
    // From the end, so earlier spans stay valid.
    for child in child_spans(section)?.iter().rev() {
        if child.name == name {
            updated.replace_range(child.span.start..child.span.end, "");
        }
    }
    Ok(updated)
}

/// Every live `w:sectPr` of a part, in document order: the ones ending a
/// section inside a paragraph's properties, then the body's own. A
/// `w:sectPr` inside a `w:sectPrChange` is history and is left out.
pub(in crate::glass_docx) fn section_spans(xml: &str) -> Result<Vec<super::Span>, String> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut spans = Vec::new();
    let mut history = 0usize;
    loop {
        let before = reader.buffer_position() as usize;
        match reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
        {
            Event::Start(element) => match element.local_name().as_ref() {
                b"sectPrChange" => history += 1,
                b"sectPr" if history == 0 => spans.push(super::Span {
                    start: before,
                    end: super::element_end(xml, before)?,
                }),
                _ => {}
            },
            Event::Empty(element) if history == 0 && element.local_name().as_ref() == b"sectPr" => {
                spans.push(super::Span {
                    start: before,
                    end: reader.buffer_position() as usize,
                });
            }
            Event::End(element) if element.local_name().as_ref() == b"sectPrChange" => {
                history = history.saturating_sub(1);
            }
            Event::Eof => return Ok(spans),
            _ => {}
        }
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxOrientation {
    Portrait,
    Landscape,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxPageSize {
    /// Twentieths of a point, as the page is held: width is the short side
    /// of a portrait page. Letter is 12240 x 15840, A4 11906 x 16838.
    pub width_twips: u32,
    pub height_twips: u32,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxPageMargins {
    pub top_twips: u32,
    pub right_twips: u32,
    pub bottom_twips: u32,
    pub left_twips: u32,
}

/// Page setup to change in every section, or in one when `set_page_setup`
/// names a `section`; an absent field is left alone.
/// `set_page_setup` takes a size either way round and turns it to the
/// orientation given, else the section's own. The `sections` inspection
/// reads each section's own declaration back in this shape, where an
/// absent field is one the section does not declare: `size` is `w:pgSz` as
/// declared, so a landscape page reads wider than tall, and `orientation`
/// is `w:orient`, portrait when absent even on a wider-than-tall page
/// (ECMA-376 17.6.13).
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxPageSetup {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orientation: Option<DocxOrientation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<DocxPageSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margins: Option<DocxPageMargins>,
}

/// The page a section ends up with: what verification reads back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::glass_docx) struct PageGeometry {
    pub width: u32,
    pub height: u32,
    pub landscape: bool,
    pub margins: Option<(u32, u32, u32, u32)>,
}

const MIN_PAGE_TWIPS: u32 = 1440;
/// Word's own ceiling: 22 inches.
const MAX_PAGE_TWIPS: u32 = 31680;
const LETTER: (u32, u32) = (12240, 15840);

fn attribute_u32(xml: &str, name: &[u8]) -> Result<Option<u32>, String> {
    Ok(open_tag_attribute(xml, name)?.and_then(|value| value.parse::<u32>().ok()))
}

/// Read a section's page geometry from its `w:pgSz`/`w:pgMar`.
pub(in crate::glass_docx) fn page_geometry(section: &str) -> Result<PageGeometry, String> {
    let mut geometry = PageGeometry {
        width: LETTER.0,
        height: LETTER.1,
        landscape: false,
        margins: None,
    };
    if section.ends_with("/>") {
        return Ok(geometry);
    }
    for child in child_spans(section)? {
        let xml = &section[child.span.start..];
        match child.name.as_str() {
            "pgSz" => {
                geometry.width = attribute_u32(xml, b"w")?.unwrap_or(geometry.width);
                geometry.height = attribute_u32(xml, b"h")?.unwrap_or(geometry.height);
                geometry.landscape =
                    open_tag_attribute(xml, b"orient")?.as_deref() == Some("landscape");
            }
            "pgMar" => {
                geometry.margins = Some((
                    attribute_u32(xml, b"top")?.unwrap_or(1440),
                    attribute_u32(xml, b"right")?.unwrap_or(1440),
                    attribute_u32(xml, b"bottom")?.unwrap_or(1440),
                    attribute_u32(xml, b"left")?.unwrap_or(1440),
                ));
            }
            _ => {}
        }
    }
    Ok(geometry)
}

/// What a section itself declares about its page, in the shape
/// `set_page_setup` takes: size and orientation from `w:pgSz`, the four
/// margins from `w:pgMar`. A field is absent when the section does not
/// declare it (the application's default page applies) or declares it
/// in a form these fields cannot hold (a negative margin).
pub(in crate::glass_docx) fn declared_page_setup(section: &str) -> Result<DocxPageSetup, String> {
    let mut setup = DocxPageSetup::default();
    if section.ends_with("/>") {
        return Ok(setup);
    }
    for child in child_spans(section)? {
        let xml = &section[child.span.start..];
        match child.name.as_str() {
            "pgSz" => {
                setup.orientation = Some(
                    if open_tag_attribute(xml, b"orient")?.as_deref() == Some("landscape") {
                        DocxOrientation::Landscape
                    } else {
                        DocxOrientation::Portrait
                    },
                );
                if let (Some(width_twips), Some(height_twips)) =
                    (attribute_u32(xml, b"w")?, attribute_u32(xml, b"h")?)
                {
                    setup.size = Some(DocxPageSize {
                        width_twips,
                        height_twips,
                    });
                }
            }
            "pgMar" => {
                if let (Some(top_twips), Some(right_twips), Some(bottom_twips), Some(left_twips)) = (
                    attribute_u32(xml, b"top")?,
                    attribute_u32(xml, b"right")?,
                    attribute_u32(xml, b"bottom")?,
                    attribute_u32(xml, b"left")?,
                ) {
                    setup.margins = Some(DocxPageMargins {
                        top_twips,
                        right_twips,
                        bottom_twips,
                        left_twips,
                    });
                }
            }
            _ => {}
        }
    }
    Ok(setup)
}

/// Apply page setup to one section, returning it and the geometry it now
/// declares. Header, footer and gutter distances in `w:pgMar` are kept.
pub(in crate::glass_docx) fn section_with_page_setup(
    section: &str,
    setup: &DocxPageSetup,
) -> Result<(String, PageGeometry), String> {
    let mut geometry = page_geometry(section)?;
    if let Some(size) = setup.size {
        // A size is given as a portrait page; the section's orientation
        // decides which way round it is held.
        let (short, long) = (
            size.width_twips.min(size.height_twips),
            size.width_twips.max(size.height_twips),
        );
        (geometry.width, geometry.height) = if geometry.landscape {
            (long, short)
        } else {
            (short, long)
        };
    }
    if let Some(orientation) = setup.orientation {
        let landscape = orientation == DocxOrientation::Landscape;
        if landscape != (geometry.width > geometry.height) {
            std::mem::swap(&mut geometry.width, &mut geometry.height);
        }
        geometry.landscape = landscape;
    }
    for side in [geometry.width, geometry.height] {
        if !(MIN_PAGE_TWIPS..=MAX_PAGE_TWIPS).contains(&side) {
            return Err(format!(
                "page sides must be {MIN_PAGE_TWIPS}..={MAX_PAGE_TWIPS} twips (1 to 22 inches)"
            ));
        }
    }
    if let Some(margins) = setup.margins {
        geometry.margins = Some((
            margins.top_twips,
            margins.right_twips,
            margins.bottom_twips,
            margins.left_twips,
        ));
    }
    if let Some((top, right, bottom, left)) = geometry.margins {
        // u64: four u32 margins can exceed u32 before the comparison.
        if u64::from(left) + u64::from(right) + 720 > u64::from(geometry.width)
            || u64::from(top) + u64::from(bottom) + 720 > u64::from(geometry.height)
        {
            return Err(
                "margins leave less than half an inch of page for text; reduce them".into(),
            );
        }
    }
    let mut updated = section.to_string();
    if setup.size.is_some() || setup.orientation.is_some() {
        let orient = if geometry.landscape {
            r#" w:orient="landscape""#
        } else {
            ""
        };
        let size = format!(
            r#"<w:pgSz w:w="{}" w:h="{}"{orient}/>"#,
            geometry.width, geometry.height
        );
        updated = section_with(&updated, "pgSz", &size, true)?;
    }
    if let (Some(_), Some((top, right, bottom, left))) = (setup.margins, geometry.margins) {
        let mut kept = String::new();
        if !section.ends_with("/>") {
            if let Some(existing) = child_spans(section)?
                .into_iter()
                .find(|child| child.name == "pgMar")
            {
                let xml = &section[existing.span.start..];
                for name in ["header", "footer", "gutter"] {
                    if let Some(value) = attribute_u32(xml, name.as_bytes())? {
                        kept.push_str(&format!(r#" w:{name}="{value}""#));
                    }
                }
            }
        }
        if kept.is_empty() {
            kept = r#" w:header="720" w:footer="720" w:gutter="0""#.to_string();
        }
        let margins = format!(
            r#"<w:pgMar w:top="{top}" w:right="{right}" w:bottom="{bottom}" w:left="{left}"{kept}/>"#
        );
        updated = section_with(&updated, "pgMar", &margins, true)?;
    }
    Ok((updated, geometry))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relationships_are_always_new_and_media_defaults_precede_overrides() {
        let (first, a) = add_relationship(None, "t/image", "media/image1.png", false);
        let (second, b) =
            add_relationship(Some(&first), "t/hyperlink", "https://x.test/?a=1&b=2", true);
        assert_eq!((a.as_str(), b.as_str()), ("rId1", "rId2"));
        assert!(second.contains(r#"Target="https://x.test/?a=1&amp;b=2" TargetMode="External""#));
        let types = r#"<Types><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="x"/></Types>"#;
        let with_png = ensure_default_content_type(types, "png", "image/png");
        assert!(with_png.find(r#"Extension="png""#).unwrap() < with_png.find("<Override").unwrap());
        assert_eq!(
            ensure_default_content_type(&with_png, "PNG", "image/png"),
            with_png
        );
    }

    #[test]
    fn a_new_notes_part_carries_the_separators_and_numbers_from_one() {
        let styles = NoteStyles {
            reference: true,
            text: true,
        };
        let (created, first) =
            with_note(None, DocxNoteKind::Footnote, "A source.", styles, None).unwrap();
        assert_eq!(first, 1);
        assert!(created.contains(r#"<w:footnote w:type="separator" w:id="-1">"#));
        assert!(created
            .contains(r#"<w:footnoteRef/></w:r><w:r><w:t xml:space="preserve"> A source.</w:t>"#));
        let plain = NoteStyles {
            reference: false,
            text: false,
        };
        let (extended, second) =
            with_note(Some(&created), DocxNoteKind::Footnote, "Next", plain, None).unwrap();
        assert_eq!(second, 2);
        assert!(extended.contains(r#"<w:footnote w:id="2"><w:p><w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:footnoteRef/>"#));
        assert_eq!(
            note_reference_run(DocxNoteKind::Endnote, 3, styles),
            r#"<w:r><w:rPr><w:rStyle w:val="EndnoteReference"/></w:rPr><w:endnoteReference w:id="3"/></w:r>"#
        );
    }

    /// The defect this exists for: a note added AHEAD of an existing one took
    /// the next free id, and a reader pairing by ascending id showed the
    /// other note's text under it.
    #[test]
    fn notes_are_numbered_and_listed_in_the_order_they_are_referenced() {
        let document = r#"<w:body><w:p><w:r><w:footnoteReference w:id="2"/></w:r></w:p><w:p><w:r><w:endnoteReference w:id="1"/></w:r><w:r><w:footnoteReference w:customMarkFollows="1" w:id="1"/></w:r></w:p></w:body>"#;
        let notes = r#"<w:footnotes><w:footnote w:type="separator" w:id="-1"><w:p/></w:footnote><w:footnote w:type="continuationSeparator" w:id="0"><w:p/></w:footnote><w:footnote w:id="1"><w:p><w:r><w:t>late</w:t></w:r></w:p></w:footnote><w:footnote w:id="2"><w:p><w:r><w:t>early</w:t></w:r></w:p></w:footnote><w:footnote w:id="7"><w:p><w:r><w:t>orphan</w:t></w:r></w:p></w:footnote></w:footnotes>"#;
        let (renumbered, part, mapping) =
            renumber_notes(document, notes, DocxNoteKind::Footnote).unwrap();
        // Footnote references only: the endnote reference keeps its id.
        assert_eq!(
            renumbered,
            document
                .replace(
                    r#"footnoteReference w:id="2""#,
                    r#"footnoteReference w:id="1""#
                )
                .replace(
                    r#"w:customMarkFollows="1" w:id="1""#,
                    r#"w:customMarkFollows="1" w:id="2""#
                )
        );
        assert!(renumbered.contains(r#"<w:endnoteReference w:id="1"/>"#));
        assert_eq!((mapping["2"], mapping["1"], mapping["7"]), (1, 2, 3));
        let order: Vec<usize> = ["early", "late", "orphan"]
            .iter()
            .map(|text| part.find(text).unwrap())
            .collect();
        assert!(order[0] < order[1] && order[1] < order[2], "{part}");
        assert!(part.contains(r#"<w:footnote w:id="1"><w:p><w:r><w:t>early"#));
        assert!(part.find("continuationSeparator").unwrap() < order[0]);
        // Already in order: nothing moves.
        let (same_document, same_part, _) =
            renumber_notes(&renumbered, &part, DocxNoteKind::Footnote).unwrap();
        assert_eq!((same_document, same_part), (renumbered, part));
    }

    #[test]
    fn separators_numbered_zero_and_one_push_the_first_note_to_two() {
        let document = r#"<w:p><w:r><w:footnoteReference w:id="9"/></w:r></w:p>"#;
        let notes = r#"<w:footnotes><w:footnote w:type="separator" w:id="0"><w:p/></w:footnote><w:footnote w:type="continuationSeparator" w:id="1"><w:p/></w:footnote><w:footnote w:id="9"><w:p/></w:footnote></w:footnotes>"#;
        let (renumbered, part, _) =
            renumber_notes(document, notes, DocxNoteKind::Footnote).unwrap();
        assert!(renumbered.contains(r#"w:id="2""#) && part.contains(r#"<w:footnote w:id="2">"#));
    }

    #[test]
    fn section_children_are_placed_by_the_schema_and_references_come_first() {
        let section = r#"<w:sectPr w:rsidR="1"><w:pgSz w:w="12240" w:h="15840"/><w:cols w:space="720"/></w:sectPr>"#;
        let with_footer = section_with(
            section,
            "footerReference",
            r#"<w:footerReference w:type="default" r:id="rId9"/>"#,
            false,
        )
        .unwrap();
        assert!(with_footer.starts_with(r#"<w:sectPr w:rsidR="1"><w:footerReference"#));
        assert_eq!(
            default_reference(&with_footer, DocxHeaderFooterKind::Footer)
                .unwrap()
                .as_deref(),
            Some("rId9")
        );
        assert_eq!(
            default_reference(&with_footer, DocxHeaderFooterKind::Header).unwrap(),
            None
        );
        assert_eq!(
            section_with("<w:sectPr/>", "pgSz", "<w:pgSz/>", true).unwrap(),
            "<w:sectPr><w:pgSz/></w:sectPr>"
        );
    }

    #[test]
    fn landscape_turns_the_page_and_a_size_respects_the_way_it_is_held() {
        let section = r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="708" w:footer="708" w:gutter="0"/></w:sectPr>"#;
        let landscape = DocxPageSetup {
            orientation: Some(DocxOrientation::Landscape),
            ..DocxPageSetup::default()
        };
        let (turned, geometry) = section_with_page_setup(section, &landscape).unwrap();
        assert!(turned.contains(r#"<w:pgSz w:w="15840" w:h="12240" w:orient="landscape"/>"#));
        assert!(geometry.landscape);
        let a4 = DocxPageSetup {
            size: Some(DocxPageSize {
                width_twips: 11906,
                height_twips: 16838,
            }),
            ..DocxPageSetup::default()
        };
        let (resized, _) = section_with_page_setup(&turned, &a4).unwrap();
        assert!(resized.contains(r#"<w:pgSz w:w="16838" w:h="11906" w:orient="landscape"/>"#));
        let narrow = DocxPageSetup {
            margins: Some(DocxPageMargins {
                top_twips: 720,
                right_twips: 720,
                bottom_twips: 720,
                left_twips: 720,
            }),
            ..DocxPageSetup::default()
        };
        let (margined, _) = section_with_page_setup(section, &narrow).unwrap();
        assert!(margined.contains(r#"<w:pgMar w:top="720" w:right="720" w:bottom="720" w:left="720" w:header="708" w:footer="708" w:gutter="0"/>"#));
        let absurd = DocxPageSetup {
            margins: Some(DocxPageMargins {
                top_twips: 1,
                right_twips: 9000,
                bottom_twips: 1,
                left_twips: 9000,
            }),
            ..DocxPageSetup::default()
        };
        assert!(section_with_page_setup(section, &absurd)
            .unwrap_err()
            .contains("half an inch"));
    }

    #[test]
    fn a_footer_paragraph_carries_a_live_page_field() {
        let paragraph = header_footer_paragraph(
            DocxHeaderFooterKind::Footer,
            "Page ",
            true,
            false,
            Some(DocxAlignment::Center),
            true,
        );
        assert!(paragraph.starts_with(r#"<w:p><w:pPr><w:pStyle w:val="Footer"/><w:jc w:val="center"/></w:pPr><w:r><w:t xml:space="preserve">Page </w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/>"#));
        assert_eq!(
            max_drawing_id(r#"<wp:docPr id="4" name="a"/><wp:docPr id="12" name="b"/>"#),
            12
        );
    }
}
