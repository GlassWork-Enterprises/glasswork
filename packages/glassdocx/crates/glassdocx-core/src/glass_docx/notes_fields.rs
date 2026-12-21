//! Notes, bookmarks and fields as typed objects, read on demand like image
//! placements and never kept in the per-edit descriptor.
//!
//! One walk per paragraph part finds them beside the reader and leaves the
//! reader's text alone: a complex field's `w:instrText` still reads as run
//! text in `paragraphs` (the offsets edits count), while a field here
//! carries its instruction and cached result apart. Comments are not
//! walked, and the legacy copy of a text box Word saved twice is left out,
//! as search leaves it out.

use std::collections::{HashMap, HashSet};

use quick_xml::events::Event;
use quick_xml::Reader;
use serde::{Deserialize, Serialize};

use super::package::Package;
use super::wml;
use super::{attribute, DocxAnchor, DocxDescriptor, DocxDocument, DocxNoteKind, DocxParagraph};

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxNote {
    pub kind: DocxNoteKind,
    /// The note's `w:id` as written; Word renumbers notes when it saves.
    pub id: String,
    /// The note's first paragraph, the anchor a text edit to it takes.
    pub anchor: Option<DocxAnchor>,
    pub paragraph_ordinals: Vec<usize>,
    /// The note's paragraphs as `paragraphs` reads them, one line each.
    pub text: String,
    /// The paragraph holding the first reference to the note; `None` when
    /// nothing references it.
    pub reference_paragraph_ordinal: Option<usize>,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxBookmark {
    pub name: String,
    pub id: String,
    pub part: String,
    /// The paragraph the bookmarked range starts in: the one holding its
    /// `w:bookmarkStart`, or the next one when the start sits between
    /// paragraphs; `None` when no paragraph follows it in its part.
    pub paragraph_ordinal: Option<usize>,
}

/// `w:fldSimple`, or the `w:fldChar` begin/separate/end form.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxFieldForm {
    Simple,
    Complex,
}

/// The field type, from the first word of the instruction.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxFieldKind {
    Page,
    NumPages,
    SectionPages,
    Date,
    Time,
    Ref,
    PageRef,
    Toc,
    DocProperty,
    Hyperlink,
    Seq,
    Other,
}

impl DocxFieldKind {
    fn of(name: &str) -> Self {
        match name {
            "PAGE" => Self::Page,
            "NUMPAGES" => Self::NumPages,
            "SECTIONPAGES" => Self::SectionPages,
            "DATE" => Self::Date,
            "TIME" => Self::Time,
            "REF" => Self::Ref,
            "PAGEREF" => Self::PageRef,
            "TOC" => Self::Toc,
            "DOCPROPERTY" => Self::DocProperty,
            "HYPERLINK" => Self::Hyperlink,
            "SEQ" => Self::Seq,
            _ => Self::Other,
        }
    }
}

/// The field type's name: the instruction's first word, upper-cased.
fn field_name(instruction: &str) -> String {
    instruction
        .split(|c: char| c.is_whitespace() || c == '\\')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase()
}

/// Word derives the result from pagination: page numbers and counts, page
/// references, the tables and indexes that list pages, and STYLEREF, which
/// reads the heading on its own page.
fn paginated(name: &str) -> bool {
    matches!(
        name,
        "PAGE" | "NUMPAGES" | "SECTIONPAGES" | "PAGEREF" | "TOC" | "TOA" | "INDEX" | "STYLEREF"
    )
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxField {
    pub part: String,
    /// The paragraph the field begins in.
    pub paragraph_ordinal: usize,
    pub form: DocxFieldForm,
    /// The field code, trimmed: `w:fldSimple/@w:instr`, or the field's own
    /// `w:instrText` (a nested field's code is not included).
    pub instruction: String,
    pub kind: DocxFieldKind,
    /// The result the saving application stored, with nested fields'
    /// results, tabs, breaks and each paragraph end ("\n") as the reader
    /// reads them; `None` when the field stores no result. GlassDocx never
    /// recomputes a field.
    pub cached_result: Option<String>,
    /// The result depends on pagination, so it is only as current as the
    /// last layout the saving application ran: PAGE, NUMPAGES,
    /// SECTIONPAGES, PAGEREF, TOC, TOA, INDEX and STYLEREF, and any field
    /// whose code or result nests one (an IF over a PAGE). False otherwise.
    pub layout_dependent: bool,
}

impl DocxDocument {
    /// Footnotes and endnotes, in part order then document order; the
    /// separator notes Word keeps in each notes part are left out.
    pub fn notes(&self) -> Result<Vec<DocxNote>, String> {
        let package = self.package()?;
        let found = walk(&self.descriptor, &package)?;
        let mut notes = Vec::new();
        for kind in [DocxNoteKind::Footnote, DocxNoteKind::Endnote] {
            let part = kind.part();
            if !package.has_part(part) {
                continue;
            }
            let xml = package.xml(part)?;
            let mut opened = paragraphs_by_opening(&self.descriptor, part, xml)?;
            opened.sort_by_key(|(start, _)| *start);
            for child in wml::child_spans(xml)? {
                if child.name != kind.element() {
                    continue;
                }
                let note = &xml[child.span.start..child.span.end];
                if matches!(
                    wml::attribute_of(note, b"type")?.as_deref(),
                    Some("separator" | "continuationSeparator" | "continuationNotice")
                ) {
                    continue;
                }
                let id = wml::attribute_of(note, b"id")?.unwrap_or_default();
                let from = opened.partition_point(|(start, _)| *start < child.span.start);
                let to = opened.partition_point(|(start, _)| *start < child.span.end);
                let mut own: Vec<&DocxParagraph> = opened[from..to]
                    .iter()
                    .map(|(_, paragraph)| *paragraph)
                    .collect();
                own.sort_by_key(|paragraph| paragraph.ordinal);
                let read: Vec<&DocxParagraph> = own
                    .iter()
                    .copied()
                    .filter(|paragraph| !paragraph.is_alternate_fallback())
                    .collect();
                notes.push(DocxNote {
                    kind,
                    anchor: read.first().map(|paragraph| paragraph.anchor.clone()),
                    paragraph_ordinals: own.iter().map(|paragraph| paragraph.ordinal).collect(),
                    text: read
                        .iter()
                        .map(|paragraph| paragraph.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n"),
                    reference_paragraph_ordinal: found
                        .references
                        .get(&(kind.element(), id.clone()))
                        .copied(),
                    id,
                });
            }
        }
        Ok(notes)
    }

    /// Every `w:bookmarkStart` with a name, in part order then document
    /// order, hidden ones (`_Toc…`, `_GoBack`) included. Unlike
    /// `structure.bookmark_count`, this counts a start between paragraphs.
    pub fn bookmarks(&self) -> Result<Vec<DocxBookmark>, String> {
        Ok(walk(&self.descriptor, &self.package()?)?.bookmarks)
    }

    /// Every field, simple and complex, in the order they begin: part order,
    /// then document order, so a field nested in another follows it.
    /// Fields in deleted or move-source content are left out.
    pub fn fields(&self) -> Result<Vec<DocxField>, String> {
        read_fields(&self.package()?, &self.descriptor)
    }
}

/// `DocxDocument::fields` over a package and the descriptor read from it,
/// for the receipt check of an edit that wrote a field.
pub(super) fn read_fields(
    package: &Package,
    descriptor: &DocxDescriptor,
) -> Result<Vec<DocxField>, String> {
    Ok(walk(descriptor, package)?.fields)
}

/// Each paragraph of `part`, keyed by where it opens in `xml`.
fn paragraphs_by_opening<'a>(
    descriptor: &'a DocxDescriptor,
    part: &str,
    xml: &str,
) -> Result<Vec<(usize, &'a DocxParagraph)>, String> {
    let paragraphs: Vec<&DocxParagraph> = descriptor
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == part)
        .collect();
    let spans = wml::paragraph_spans(xml)?;
    if spans.len() != paragraphs.len() {
        return Err(format!("Inspection paragraph mapping diverged in {part}"));
    }
    Ok(spans
        .iter()
        .map(|span| span.start)
        .zip(paragraphs)
        .collect())
}

#[derive(Default)]
struct Found {
    fields: Vec<DocxField>,
    bookmarks: Vec<DocxBookmark>,
    /// The paragraph of each note's first reference, by element and id.
    references: HashMap<(&'static str, String), usize>,
    /// By field index: the nearest recorded field around that field.
    enclosing: Vec<Option<usize>>,
}

/// A field the walk is inside: where its record is (none when it began
/// outside a paragraph), and whether its result has started.
struct OpenField {
    record: Option<usize>,
    simple: bool,
    result: bool,
    /// Paragraphs that ended inside the result since its last text: the
    /// next result text starts that many lines on.
    breaks: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Capture {
    Instruction,
    Result,
}

fn walk(descriptor: &DocxDescriptor, package: &Package) -> Result<Found, String> {
    let mut found = Found::default();
    for paragraphs in descriptor
        .paragraphs
        .chunk_by(|left, right| left.anchor.part == right.anchor.part)
    {
        let part = paragraphs[0].anchor.part.as_str();
        let xml = package.xml(part)?;
        let ordinals: HashMap<usize, usize> = paragraphs_by_opening(descriptor, part, xml)?
            .into_iter()
            .map(|(start, paragraph)| (start, paragraph.ordinal))
            .collect();
        walk_part(xml, part, &ordinals, &mut found)?;
    }
    for field in &mut found.fields {
        field.instruction = field.instruction.trim().to_string();
        let name = field_name(&field.instruction);
        field.kind = DocxFieldKind::of(&name);
        field.layout_dependent = paginated(&name);
    }
    // A field nested in another's code or result begins after it, so one
    // pass from the last carries pagination out through every level.
    for index in (0..found.fields.len()).rev() {
        if let (true, Some(outer)) = (found.fields[index].layout_dependent, found.enclosing[index])
        {
            found.fields[outer].layout_dependent = true;
        }
    }
    let legacy: HashSet<usize> = descriptor
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.is_alternate_fallback())
        .map(|paragraph| paragraph.ordinal)
        .collect();
    found
        .fields
        .retain(|field| !legacy.contains(&field.paragraph_ordinal));
    found.bookmarks.retain(|bookmark| {
        bookmark
            .paragraph_ordinal
            .is_none_or(|ordinal| !legacy.contains(&ordinal))
    });
    Ok(found)
}

fn walk_part(
    xml: &str,
    part: &str,
    ordinals: &HashMap<usize, usize>,
    found: &mut Found,
) -> Result<(), String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    // Open paragraphs' ordinals, innermost last.
    let mut paragraphs: Vec<usize> = Vec::new();
    // Bookmarks that started between paragraphs, waiting for the next one.
    let mut unplaced: Vec<usize> = Vec::new();
    let mut fields: Vec<OpenField> = Vec::new();
    // Inside deleted or move-source content, or a property-change record.
    let mut history = 0usize;
    let mut runs = 0usize;
    let mut capture: Option<Capture> = None;
    loop {
        let before = reader.buffer_position() as usize;
        let event = reader
            .read_event()
            .map_err(|error| format!("Invalid XML in {part}: {error}"))?;
        let (element, open) = match &event {
            Event::Start(element) => (element, true),
            Event::Empty(element) => (element, false),
            Event::End(element) => {
                match element.local_name().as_ref() {
                    b"p" => {
                        paragraphs.pop();
                        for field in fields.iter_mut().filter(|field| field.result) {
                            field.breaks += 1;
                        }
                    }
                    b"r" => runs = runs.saturating_sub(1),
                    b"del" | b"moveFrom" => history = history.saturating_sub(1),
                    name if super::is_change_record(name) => history = history.saturating_sub(1),
                    b"instrText" | b"t" => capture = None,
                    b"fldSimple" if history == 0 => {
                        if let Some(at) = fields.iter().rposition(|field| field.simple) {
                            fields.remove(at);
                        }
                    }
                    _ => {}
                }
                continue;
            }
            Event::Text(_) | Event::GeneralRef(_) => {
                let Some(capture) = capture else {
                    continue;
                };
                let text = super::event_text(&event)
                    .map_err(|error| format!("Invalid text in {part}: {error}"))?;
                append(capture, &text, &mut fields, &mut found.fields);
                continue;
            }
            Event::Eof => return Ok(()),
            _ => continue,
        };
        match element.local_name().as_ref() {
            b"p" if open => {
                let ordinal = *ordinals
                    .get(&before)
                    .ok_or_else(|| format!("Inspection paragraph mapping diverged in {part}"))?;
                paragraphs.push(ordinal);
                for index in unplaced.drain(..) {
                    found.bookmarks[index].paragraph_ordinal = Some(ordinal);
                }
            }
            b"r" if open => runs += 1,
            b"del" | b"moveFrom" if open => history += 1,
            name if open && super::is_change_record(name) => history += 1,
            b"bookmarkStart" => {
                if let Some(name) = attribute(element, b"name")? {
                    let paragraph_ordinal = paragraphs.last().copied();
                    if paragraph_ordinal.is_none() {
                        unplaced.push(found.bookmarks.len());
                    }
                    found.bookmarks.push(DocxBookmark {
                        name,
                        id: attribute(element, b"id")?.unwrap_or_default(),
                        part: part.to_string(),
                        paragraph_ordinal,
                    });
                }
            }
            name @ (b"footnoteReference" | b"endnoteReference") => {
                let kind = if name == b"footnoteReference" {
                    DocxNoteKind::Footnote
                } else {
                    DocxNoteKind::Endnote
                };
                if let (Some(id), Some(ordinal)) =
                    (attribute(element, b"id")?, paragraphs.last().copied())
                {
                    found
                        .references
                        .entry((kind.element(), id))
                        .or_insert(ordinal);
                }
            }
            _ if history > 0 => {}
            b"fldChar" => match attribute(element, b"fldCharType")?.as_deref() {
                Some("begin") => {
                    let record = begin(
                        found,
                        &fields,
                        part,
                        paragraphs.last().copied(),
                        DocxFieldForm::Complex,
                        String::new(),
                        None,
                    );
                    fields.push(OpenField {
                        record,
                        simple: false,
                        result: false,
                        breaks: 0,
                    });
                }
                Some("separate") => {
                    if let Some(field) = fields.iter_mut().rev().find(|field| !field.simple) {
                        field.result = true;
                        if let Some(record) = field.record {
                            found.fields[record].cached_result = Some(String::new());
                        }
                    }
                }
                Some("end") => {
                    if let Some(at) = fields.iter().rposition(|field| !field.simple) {
                        fields.remove(at);
                    }
                }
                _ => {}
            },
            b"fldSimple" => {
                let instruction = attribute(element, b"instr")?.unwrap_or_default();
                let record = begin(
                    found,
                    &fields,
                    part,
                    paragraphs.last().copied(),
                    DocxFieldForm::Simple,
                    instruction,
                    open.then(String::new),
                );
                if open {
                    fields.push(OpenField {
                        record,
                        simple: true,
                        result: true,
                        breaks: 0,
                    });
                }
            }
            b"instrText" if open => capture = Some(Capture::Instruction),
            b"t" if open && runs > 0 => capture = Some(Capture::Result),
            // A tab or break is text only inside a run, as the reader reads it.
            b"tab" if runs > 0 => append(Capture::Result, "\t", &mut fields, &mut found.fields),
            b"br" | b"cr" if runs > 0 => {
                append(Capture::Result, "\n", &mut fields, &mut found.fields)
            }
            _ => {}
        }
    }
}

/// Record a field that begins here, inside the `open` ones; `None` outside
/// a paragraph.
fn begin(
    found: &mut Found,
    open: &[OpenField],
    part: &str,
    paragraph_ordinal: Option<usize>,
    form: DocxFieldForm,
    instruction: String,
    cached_result: Option<String>,
) -> Option<usize> {
    let paragraph_ordinal = paragraph_ordinal?;
    found
        .enclosing
        .push(open.iter().rev().find_map(|field| field.record));
    found.fields.push(DocxField {
        part: part.to_string(),
        paragraph_ordinal,
        form,
        instruction,
        kind: DocxFieldKind::Other,
        cached_result,
        layout_dependent: false,
    });
    Some(found.fields.len() - 1)
}

/// Instruction text belongs to the innermost complex field still reading
/// its code; result text to every open field showing its result.
fn append(capture: Capture, text: &str, open: &mut [OpenField], records: &mut [DocxField]) {
    match capture {
        Capture::Instruction => {
            if let Some(field) = open.iter().rev().find(|field| !field.simple) {
                if let (false, Some(record)) = (field.result, field.record) {
                    records[record].instruction.push_str(text);
                }
            }
        }
        Capture::Result => {
            for field in open.iter_mut().filter(|field| field.result) {
                let Some(result) = field
                    .record
                    .and_then(|record| records[record].cached_result.as_mut())
                else {
                    continue;
                };
                result.push_str(&"\n".repeat(std::mem::take(&mut field.breaks)));
                result.push_str(text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::glass_docx::{package, DocxCreateSpec};

    const NAMESPACES: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006""#;

    fn document(body: &str, footnotes: Option<&str>) -> DocxDocument {
        let mut patches = BTreeMap::from([(
            "word/document.xml".to_string(),
            Some(
                format!("<w:document {NAMESPACES}><w:body>{body}</w:body></w:document>")
                    .into_bytes(),
            ),
        )]);
        if let Some(notes) = footnotes {
            patches.insert(
                "word/footnotes.xml".into(),
                Some(format!("<w:footnotes {NAMESPACES}>{notes}</w:footnotes>").into_bytes()),
            );
        }
        let base = DocxDocument::create(&DocxCreateSpec::default()).unwrap();
        DocxDocument::open(package::save_patched(base.source_bytes(), &patches).unwrap()).unwrap()
    }

    #[test]
    fn fields_read_split_codes_nested_and_multi_paragraph_results_and_skip_deleted_ones() {
        let document = document(
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> HYPERLINK </w:instrText></w:r><w:r><w:instrText xml:space="preserve">"https://example.com" </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t xml:space="preserve">Visit </w:t></w:r><w:fldSimple w:instr=" PAGE "><w:r><w:t>7</w:t></w:r></w:fldSimple></w:p>
<w:p><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr><w:r><w:tab/><w:t>now</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>
<w:del w:id="1" w:author="A"><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:delInstrText> DATE </w:delInstrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:delText>old</w:delText></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:del>
<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> XE "term" </w:instrText></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:fldSimple w:instr=" SECTIONPAGES "/><w:r><w:t>Kept</w:t></w:r></w:p>
<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> TOC \o </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>A</w:t></w:r></w:p>
<w:p><w:pPr><w:pStyle w:val="TOC1"/></w:pPr></w:p>
<w:p><w:r><w:t>B</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>
<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> IF </w:instrText></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:r><w:instrText xml:space="preserve"> = 1 "first" "later" </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>first</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>
<w:fldSimple w:instr=" STYLEREF &quot;Heading 1&quot; "><w:r><w:t>Intro</w:t></w:r></w:fldSimple></w:p><w:sectPr/>"#,
            None,
        );
        use DocxFieldForm::{Complex, Simple};
        let fields: Vec<_> = document
            .fields()
            .unwrap()
            .into_iter()
            .map(|field| {
                (
                    field.paragraph_ordinal,
                    field.form,
                    field.kind,
                    field.instruction,
                    field.cached_result,
                    field.layout_dependent,
                )
            })
            .collect();
        assert_eq!(
            fields,
            [
                (
                    0,
                    Complex,
                    DocxFieldKind::Hyperlink,
                    r#"HYPERLINK "https://example.com""#.to_string(),
                    // The nested PAGE result, the paragraph end, and the
                    // run's tab (not the tab-stop definition) are the result;
                    // holding a page number, it changes with pagination.
                    Some("Visit 7\n\tnow".to_string()),
                    true
                ),
                (
                    0,
                    Simple,
                    DocxFieldKind::Page,
                    "PAGE".into(),
                    Some("7".into()),
                    true
                ),
                (
                    1,
                    Complex,
                    DocxFieldKind::Other,
                    r#"XE "term""#.into(),
                    None,
                    false
                ),
                (
                    1,
                    Simple,
                    DocxFieldKind::SectionPages,
                    "SECTIONPAGES".into(),
                    None,
                    true
                ),
                // Each paragraph end is a line, a blank paragraph included.
                (
                    2,
                    Complex,
                    DocxFieldKind::Toc,
                    r"TOC \o".into(),
                    Some("A\n\nB".into()),
                    true
                ),
                // An IF over a PAGE: the nested code is not the IF's, but
                // its pagination is.
                (
                    4,
                    Complex,
                    DocxFieldKind::Other,
                    r#"IF  = 1 "first" "later""#.into(),
                    Some("first".into()),
                    true
                ),
                (
                    4,
                    Complex,
                    DocxFieldKind::Page,
                    "PAGE".into(),
                    Some("1".into()),
                    true
                ),
                // A running head reads the heading on its own page.
                (
                    4,
                    Simple,
                    DocxFieldKind::Other,
                    r#"STYLEREF "Heading 1""#.into(),
                    Some("Intro".into()),
                    true
                ),
            ]
        );
    }

    #[test]
    fn bookmarks_and_notes_place_starts_between_paragraphs_and_skip_the_legacy_text_box_copy() {
        let boxed = r#"<w:p><w:bookmarkStart w:id="2" w:name="boxed"/><w:r><w:t>Box</w:t></w:r><w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple></w:p>"#;
        let document = document(
            &format!(
                r#"<w:bookmarkStart w:id="1" w:name="before"/><w:p><w:r><w:t>First</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p><w:p><w:r><mc:AlternateContent><mc:Choice Requires="wps"><w:drawing><w:txbxContent>{boxed}</w:txbxContent></w:drawing></mc:Choice><mc:Fallback><w:pict><w:txbxContent>{boxed}</w:txbxContent></w:pict></mc:Fallback></mc:AlternateContent></w:r></w:p><w:p><w:r><w:t>Again</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p><w:bookmarkStart w:id="3" w:name="after"/><w:sectPr/>"#
            ),
            Some(
                r#"<w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote><w:footnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote><w:footnote w:id="1"><w:p><w:r><w:t>Orphan</w:t></w:r></w:p></w:footnote><w:footnote w:id="2"><w:p><w:r><w:t>Two lines</w:t></w:r></w:p><w:p><w:r><w:t>second</w:t></w:r></w:p></w:footnote>"#,
            ),
        );
        let paragraphs = &document.descriptor().paragraphs;
        assert!(paragraphs[2].is_alternate_fallback(), "{paragraphs:?}");
        assert_eq!(
            document
                .bookmarks()
                .unwrap()
                .into_iter()
                .map(|bookmark| (bookmark.name, bookmark.paragraph_ordinal))
                .collect::<Vec<_>>(),
            [
                ("before".to_string(), Some(0)),
                ("boxed".into(), Some(1)),
                ("after".into(), None)
            ]
        );
        let fields = document.fields().unwrap();
        assert_eq!(
            fields.len(),
            1,
            "one PAGE field, read in the copy Word shows"
        );
        assert_eq!(fields[0].paragraph_ordinal, 1);

        let notes: Vec<_> = document
            .notes()
            .unwrap()
            .into_iter()
            .map(|note| {
                (
                    note.id,
                    note.text,
                    note.paragraph_ordinals.len(),
                    note.reference_paragraph_ordinal,
                )
            })
            .collect();
        assert_eq!(
            notes,
            [
                ("1".to_string(), "Orphan".to_string(), 1, None),
                // Referenced twice: the first reference's paragraph.
                ("2".into(), "Two lines\nsecond".into(), 2, Some(0))
            ]
        );
    }
}
