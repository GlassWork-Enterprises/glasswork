//! Notes GlassWork added (`add_comment`, and `attach_source` citations as
//! "Source:" text: the rows `MODEL_NOTE_ROWS_SQL` reads, which the rebuild
//! writes too), written into the retained package
//! as Excel notes: a `<comment>` in the sheet's comments part and a Note
//! shape in its VML drawing, beside the sheet's own notes or in new parts
//! wired to it. The import never models a file's own notes, so every model
//! note is one GlassWork added, and a re-imported export holds it as the
//! file's own. A cell holds one note: one added where the original already
//! has one, or on a sheet whose note parts cannot be read, is not written
//! and comes back as an [`UnwrittenNote`] for the export message.

use std::collections::{BTreeMap, HashMap};

use quick_xml::events::Event;
use quick_xml::Reader;

use super::{
    attribute_value, current_package_text, empty_relationships_xml, escape_xstring, insert_before,
    insert_worksheet_element, next_relationship_id_number, parse_relationships, part_rels_name,
    resolve_part_relative_target, t_element, PackagePart, SurgeryResult, RELATIONSHIPS_XMLNS,
};
use crate::spreadsheet::a1::excel_cell_ref;
use crate::spreadsheet::package_wiring::{self, Wiring};
use crate::storage::spreadsheet_model::merge_note_comments;

const COMMENTS_RELATIONSHIP_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments";
const VML_RELATIONSHIP_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/vmlDrawing";
const COMMENTS_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.comments+xml";
const VML_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.vmlDrawing";
/// Declared on every inserted VML element: a retained drawing may bind
/// these namespaces under other prefixes (openpyxl writes `ns0`, `ns1`).
const VML_XMLNS: &str = " xmlns:v=\"urn:schemas-microsoft-com:vml\" \
     xmlns:o=\"urn:schemas-microsoft-com:office:office\" \
     xmlns:x=\"urn:schemas-microsoft-com:office:excel\"";
/// Excel's text-box shape type every Note shape names.
const NOTE_SHAPE_TYPE_ID: &str = "_x0000_t202";
/// VML shape ids come in blocks of 1024 per drawing (`o:idmap data`).
const SHAPES_PER_BLOCK: u32 = 1024;
/// Why a note whose address names no single cell in Excel's grid (a range,
/// a qualified address, one past XFD or row 1,048,576) is not written.
const NOT_ONE_CELL: &str = "its address is not one cell inside Excel's grid";

/// One text of a model note, as `MODEL_NOTE_ROWS_SQL` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NoteRow {
    pub(super) cell: String,
    pub(super) author: String,
    pub(super) body: String,
    /// An `attach_source` citation rather than an `add_comment`.
    pub(super) cites_source: bool,
}

/// One model note: what `add_comment` and `attach_source` recorded,
/// merged per cell the way the rebuilt workbook merges it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ModelNote {
    pub(super) cell: String,
    pub(super) author: String,
    pub(super) body: String,
    /// The note carries a source citation.
    pub(super) cites_source: bool,
}

/// A sheet's model notes from its rows in (created_at, ord) order within
/// each cell, in cell order: an address is grouped under its canonical cell
/// (`$g$7` with `G7`), and several texts on one cell become one note the
/// way the rebuilt workbook writes it ([`merge_note_comments`]). An address
/// that names no single cell stays as written, for the writer to name as
/// unwritten.
pub(super) fn merge_comments(rows: Vec<NoteRow>) -> Vec<ModelNote> {
    let mut rows: Vec<NoteRow> = rows
        .into_iter()
        .map(|row| NoteRow {
            cell: excel_cell_ref(&row.cell).map_or(row.cell, |(_, _, canonical)| canonical),
            ..row
        })
        .collect();
    // Stable: each cell's texts keep their order.
    rows.sort_by(|left, right| left.cell.cmp(&right.cell));
    let mut groups: Vec<Vec<NoteRow>> = Vec::new();
    for row in rows {
        match groups.last_mut() {
            Some(group) if group[0].cell == row.cell => group.push(row),
            _ => groups.push(vec![row]),
        }
    }
    groups
        .into_iter()
        .map(|group| {
            let cell = group[0].cell.clone();
            let cites_source = group.iter().any(|row| row.cites_source);
            let (author, body) = merge_note_comments(
                group
                    .into_iter()
                    .map(|row| (row.author, row.body))
                    .collect(),
            );
            ModelNote {
                cell,
                author,
                body,
                cites_source,
            }
        })
        .collect()
}

/// A note the export did not write, and why.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnwrittenNote {
    pub sheet: String,
    pub cell: String,
    pub reason: String,
    /// The note carries a source citation (`attach_source`).
    pub cites_source: bool,
}

/// The sheet whose notes to write: its current name and worksheet part.
pub(super) struct SheetNotes<'a> {
    pub(super) sheet: &'a str,
    pub(super) part: &'a str,
    pub(super) notes: &'a [ModelNote],
}

/// Write each sheet's model notes into the package (`replacements` holds
/// every part this export already rewrote). Returns the notes not written.
pub(super) fn write_model_notes(
    sheets: &[SheetNotes<'_>],
    parts: &[PackagePart],
    replacements: &mut BTreeMap<String, Vec<u8>>,
    content_types: &mut String,
) -> SurgeryResult<Vec<UnwrittenNote>> {
    let mut unwritten = Vec::new();
    let mut allocator = PartAllocator::new(parts)?;
    for sheet in sheets.iter().filter(|sheet| !sheet.notes.is_empty()) {
        match write_sheet_notes(sheet, parts, replacements, content_types, &mut allocator) {
            Ok(skipped) => unwritten.extend(skipped),
            Err(error) => unwritten.extend(sheet.notes.iter().map(|note| UnwrittenNote {
                sheet: sheet.sheet.to_string(),
                cell: note.cell.clone(),
                reason: format!("the sheet's note parts could not be read ({error})"),
                cites_source: note.cites_source,
            })),
        }
    }
    Ok(unwritten)
}

/// Fresh part numbers and VML shape-id blocks for parts this export adds.
struct PartAllocator {
    next_comments: u32,
    next_vml: u32,
    next_block: u32,
}

impl PartAllocator {
    fn new(parts: &[PackagePart]) -> SurgeryResult<Self> {
        let mut next_block = 1;
        for part in parts.iter().filter(|part| part.name.ends_with(".vml")) {
            let blocks = idmap_blocks(&String::from_utf8_lossy(&part.bytes()?));
            next_block = next_block.max(blocks.into_iter().max().unwrap_or(0) + 1);
        }
        Ok(Self {
            next_comments: super::next_numbered_part(parts, "xl/comments", ".xml"),
            next_vml: super::next_numbered_part(parts, "xl/drawings/vmlDrawing", ".vml"),
            next_block,
        })
    }
}

/// Every shape-id block a VML part claims (`<o:idmap data="1,3">`).
fn idmap_blocks(vml: &str) -> Vec<u32> {
    let mut blocks = Vec::new();
    let mut rest = vml;
    while let Some(found) = rest.find("idmap") {
        rest = &rest[found + "idmap".len()..];
        let Some(data) = rest.find("data=") else {
            break;
        };
        let value = &rest[data + "data=".len()..];
        let Some(quote) = value.chars().next() else {
            break;
        };
        let value = &value[1..];
        let end = value.find(quote).unwrap_or(value.len());
        blocks.extend(
            value[..end]
                .split(',')
                .filter_map(|block| block.trim().parse::<u32>().ok()),
        );
    }
    blocks
}

fn write_sheet_notes(
    sheet: &SheetNotes<'_>,
    parts: &[PackagePart],
    replacements: &mut BTreeMap<String, Vec<u8>>,
    content_types: &mut String,
    allocator: &mut PartAllocator,
) -> SurgeryResult<Vec<UnwrittenNote>> {
    let text = |name: &str, replacements: &BTreeMap<String, Vec<u8>>| {
        current_package_text(name, parts, replacements)
    };
    let mut sheet_xml = text(sheet.part, replacements)?;
    let rels_part = part_rels_name(sheet.part).ok_or("worksheet has no relationships name")?;
    let rels_exist =
        replacements.contains_key(&rels_part) || parts.iter().any(|part| part.name == rels_part);
    let mut rels_xml = if rels_exist {
        text(&rels_part, replacements)?
    } else {
        empty_relationships_xml()
    };
    let relationships = parse_relationships(&rels_xml)?;
    let target_of = |id: &str| {
        relationships
            .iter()
            .find(|relationship| relationship.id == id)
            .map(|relationship| resolve_part_relative_target(sheet.part, &relationship.target))
    };
    let comments_part = relationships
        .iter()
        .find(|relationship| relationship.kind.ends_with("/comments"))
        .map(|relationship| resolve_part_relative_target(sheet.part, &relationship.target));
    let vml_part = match legacy_drawing_id(&sheet_xml)? {
        Some(id) => Some(target_of(&id).ok_or("legacyDrawing names no relationship")?),
        None => None,
    };

    let comments_xml = match &comments_part {
        Some(part) => Some(text(part, replacements)?),
        None => None,
    };
    let existing = match &comments_xml {
        Some(xml) => comment_texts(xml)?,
        None => HashMap::new(),
    };
    // Each note under its canonical cell, which the collision check, the
    // comment's `ref` and the VML anchor all use.
    let mut unwritten = Vec::new();
    let mut accepted: Vec<(ModelNote, u32, u32)> = Vec::new();
    for note in sheet.notes {
        let unwritten_note = |cell: String, reason: &str| UnwrittenNote {
            sheet: sheet.sheet.to_string(),
            cell,
            reason: reason.to_string(),
            cites_source: note.cites_source,
        };
        let Some((column, row, cell)) = excel_cell_ref(&note.cell) else {
            unwritten.push(unwritten_note(note.cell.clone(), NOT_ONE_CELL));
            continue;
        };
        // The note an earlier export wrote for this very citation, back in
        // a reopened workbook, alone or merged with the cell's comments:
        // the text is already on the cell.
        if existing
            .get(&cell)
            .is_some_and(|text| text.contains(&note.body))
        {
            continue;
        }
        if existing.contains_key(&cell) {
            unwritten.push(unwritten_note(
                cell,
                "the cell already has a note in the original workbook",
            ));
            continue;
        }
        let note = ModelNote {
            cell,
            ..note.clone()
        };
        accepted.push((note, row as u32 - 1, column as u32 - 1));
    }
    let notes: Vec<(&ModelNote, u32, u32)> = accepted
        .iter()
        .map(|(note, row, column)| (note, *row, *column))
        .collect();
    if notes.is_empty() {
        return Ok(unwritten);
    }

    // The comments part: append to the sheet's own, or add one.
    let comments = match (comments_part, comments_xml) {
        (Some(part), Some(xml)) => (part, append_comments(&xml, &notes)?),
        _ => {
            let number = allocator.next_comments;
            allocator.next_comments += 1;
            let part = format!("xl/comments{number}.xml");
            let id = format!("rId{}", next_relationship_id_number(&rels_xml)?);
            rels_xml = package_wiring::append(
                &rels_xml,
                Wiring::Relationships,
                &format!(
                    "<Relationship Id=\"{id}\" Type=\"{COMMENTS_RELATIONSHIP_TYPE}\" \
                     Target=\"../comments{number}.xml\"/>"
                ),
            )?;
            *content_types = package_wiring::append(
                content_types,
                Wiring::ContentTypes,
                &format!(
                    "<Override PartName=\"/{part}\" ContentType=\"{COMMENTS_CONTENT_TYPE}\"/>"
                ),
            )?;
            (part, new_comments_part(&notes))
        }
    };
    // The VML drawing: append Note shapes to the sheet's own, or add one.
    let vml = match vml_part {
        Some(part) => {
            let xml = text(&part, replacements)?;
            let appended = append_note_shapes(&xml, &notes)?;
            (part, appended)
        }
        None => {
            let number = allocator.next_vml;
            allocator.next_vml += 1;
            let block = allocator.next_block;
            allocator.next_block += 1;
            let part = format!("xl/drawings/vmlDrawing{number}.vml");
            let id = format!("rId{}", next_relationship_id_number(&rels_xml)?);
            rels_xml = package_wiring::append(
                &rels_xml,
                Wiring::Relationships,
                &format!(
                    "<Relationship Id=\"{id}\" Type=\"{VML_RELATIONSHIP_TYPE}\" \
                     Target=\"../drawings/vmlDrawing{number}.vml\"/>"
                ),
            )?;
            let typed = package_wiring::entries(content_types, Wiring::ContentTypes)?
                .iter()
                .any(|entry| {
                    entry.local == "Default"
                        && entry
                            .attr("Extension")
                            .is_some_and(|extension| extension.eq_ignore_ascii_case("vml"))
                });
            if !typed {
                *content_types = package_wiring::append(
                    content_types,
                    Wiring::ContentTypes,
                    &format!("<Default Extension=\"vml\" ContentType=\"{VML_CONTENT_TYPE}\"/>"),
                )?;
            }
            sheet_xml = insert_worksheet_element(
                &sheet_xml,
                &format!("<legacyDrawing r:id=\"{id}\" xmlns:r=\"{RELATIONSHIPS_XMLNS}\"/>"),
                follows_legacy_drawing,
            )?;
            (part, new_vml_part(block, &notes))
        }
    };
    replacements.insert(comments.0, comments.1.into_bytes());
    replacements.insert(vml.0, vml.1.into_bytes());
    replacements.insert(rels_part, rels_xml.into_bytes());
    replacements.insert(sheet.part.to_string(), sheet_xml.into_bytes());
    Ok(unwritten)
}

/// Elements that follow `<legacyDrawing>` in the worksheet sequence.
fn follows_legacy_drawing(name: &[u8]) -> bool {
    matches!(
        name,
        b"legacyDrawingHF"
            | b"drawingHF"
            | b"picture"
            | b"oleObjects"
            | b"controls"
            | b"webPublishItems"
            | b"tableParts"
            | b"extLst"
    )
}

/// The relationship id of a worksheet's top-level `<legacyDrawing>`.
fn legacy_drawing_id(sheet_xml: &str) -> SurgeryResult<Option<String>> {
    let mut reader = Reader::from_str(sheet_xml);
    let mut depth = 0usize;
    loop {
        match reader.read_event()? {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth = depth.saturating_sub(1),
            Event::Empty(element)
                if depth == 1 && element.local_name().as_ref() == b"legacyDrawing" =>
            {
                for attribute in element.attributes() {
                    let attribute = attribute?;
                    if attribute.key.local_name().as_ref() == b"id" {
                        return Ok(Some(attribute_value(&attribute)?));
                    }
                }
                return Err("legacyDrawing has no relationship id".into());
            }
            Event::Eof => return Ok(None),
            _ => {}
        }
    }
}

/// The text of each note a comments part already holds, by its canonical
/// cell (`G7`).
fn comment_texts(xml: &str) -> SurgeryResult<HashMap<String, String>> {
    let mut reader = Reader::from_str(xml);
    let mut texts = HashMap::new();
    let mut open: Option<String> = None;
    loop {
        match reader.read_event()? {
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"comment" =>
            {
                for attribute in element.attributes() {
                    let attribute = attribute?;
                    if attribute.key.as_ref() == b"ref" {
                        let cell = attribute_value(&attribute)?;
                        let cell = excel_cell_ref(&cell)
                            .map_or_else(|| cell.to_ascii_uppercase(), |(_, _, cell)| cell);
                        texts.insert(cell.clone(), String::new());
                        open = Some(cell);
                    }
                }
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) => {
                if let Some(text) = open.as_ref().and_then(|cell| texts.get_mut(cell)) {
                    text.push_str(&crate::ooxml::event_text(&event)?);
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"comment" => {
                if let Some(text) = open.take().and_then(|cell| texts.get_mut(&cell)) {
                    *text = crate::ooxml::unescape_xstring(text).into_owned();
                }
            }
            Event::Eof => return Ok(texts),
            _ => {}
        }
    }
}

/// The authors a comments part names, in `authorId` order.
fn comment_authors(xml: &str) -> SurgeryResult<Vec<String>> {
    let mut reader = Reader::from_str(xml);
    let mut authors = Vec::new();
    let mut open: Option<String> = None;
    loop {
        match reader.read_event()? {
            Event::Start(element) if element.local_name().as_ref() == b"author" => {
                open = Some(String::new());
            }
            Event::Empty(element) if element.local_name().as_ref() == b"author" => {
                authors.push(String::new());
            }
            event @ (Event::Text(_) | Event::GeneralRef(_)) => {
                if let Some(author) = open.as_mut() {
                    author.push_str(&crate::ooxml::event_text(&event)?);
                }
            }
            Event::End(element) if element.local_name().as_ref() == b"author" => {
                if let Some(author) = open.take() {
                    authors.push(crate::ooxml::unescape_xstring(&author).into_owned());
                }
            }
            Event::Eof => return Ok(authors),
            _ => {}
        }
    }
}

/// `note.cell` is canonical: `write_sheet_notes` admits no other.
fn comment_xml(note: &ModelNote, author_id: usize) -> String {
    format!(
        "<comment ref=\"{}\" authorId=\"{author_id}\"><text>{}</text></comment>",
        note.cell,
        t_element(&note.body)
    )
}

fn new_comments_part(notes: &[(&ModelNote, u32, u32)]) -> String {
    let mut authors: Vec<&str> = Vec::new();
    let mut comments = String::new();
    for (note, _, _) in notes {
        let id = match authors.iter().position(|author| *author == note.author) {
            Some(id) => id,
            None => {
                authors.push(&note.author);
                authors.len() - 1
            }
        };
        comments.push_str(&comment_xml(note, id));
    }
    let authors: String = authors
        .iter()
        .map(|author| format!("<author>{}</author>", escape_xstring(author)))
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <comments xmlns=\"{}\"><authors>{authors}</authors><commentList>{comments}</commentList></comments>",
        super::SPREADSHEET_MAIN_XMLNS
    )
}

/// The sheet's own comments part with the notes appended: new authors
/// after its authors, new comments after its comments, every original byte
/// kept.
fn append_comments(xml: &str, notes: &[(&ModelNote, u32, u32)]) -> SurgeryResult<String> {
    let mut authors = comment_authors(xml)?;
    let known = authors.len();
    let mut comments = String::new();
    for (note, _, _) in notes {
        let id = match authors.iter().position(|author| *author == note.author) {
            Some(id) => id,
            None => {
                authors.push(note.author.clone());
                authors.len() - 1
            }
        };
        comments.push_str(&comment_xml(note, id));
    }
    let added: String = authors[known..]
        .iter()
        .map(|author| format!("<author>{}</author>", escape_xstring(author)))
        .collect();
    let mut out = xml.to_string();
    out = insert_into_container(&out, "authors", &added)?;
    insert_into_container(&out, "commentList", &comments)
}

/// `xml` with `content` added at the end of its first `name` element (a
/// self-closing one is opened), or the element added before the root's
/// close when the part has none.
fn insert_into_container(xml: &str, name: &str, content: &str) -> SurgeryResult<String> {
    if content.is_empty() {
        return Ok(xml.to_string());
    }
    let close = format!("</{name}>");
    if let Some(at) = xml.find(&close) {
        let mut out = xml.to_string();
        out.insert_str(at, content);
        return Ok(out);
    }
    let empty = format!("<{name}/>");
    if xml.contains(&empty) {
        return Ok(xml.replacen(&empty, &format!("<{name}>{content}</{name}>"), 1));
    }
    insert_before(xml, "</comments>", &format!("<{name}>{content}</{name}>"))
}

fn note_shape(id: u32, row: u32, column: u32) -> String {
    format!(
        "<v:shape{VML_XMLNS} id=\"_x0000_s{id}\" type=\"#{NOTE_SHAPE_TYPE_ID}\" \
         style=\"position:absolute;margin-left:59.25pt;margin-top:1.5pt;width:108pt;height:59.25pt;\
         z-index:1;visibility:hidden\" fillcolor=\"#ffffe1\" o:insetmode=\"auto\">\
         <v:fill color2=\"#ffffe1\"/><v:shadow on=\"t\" color=\"black\" obscured=\"t\"/>\
         <v:path o:connecttype=\"none\"/><v:textbox style=\"mso-direction-alt:auto\">\
         <div style=\"text-align:left\"></div></v:textbox><x:ClientData ObjectType=\"Note\">\
         <x:MoveWithCells/><x:SizeWithCells/><x:AutoFill>False</x:AutoFill>\
         <x:Row>{row}</x:Row><x:Column>{column}</x:Column></x:ClientData></v:shape>"
    )
}

fn note_shape_type() -> String {
    format!(
        "<v:shapetype{VML_XMLNS} id=\"{NOTE_SHAPE_TYPE_ID}\" coordsize=\"21600,21600\" \
         o:spt=\"202\" path=\"m,l,21600r21600,l21600,xe\"><v:stroke joinstyle=\"miter\"/>\
         <v:path gradientshapeok=\"t\" o:connecttype=\"rect\"/></v:shapetype>"
    )
}

fn new_vml_part(block: u32, notes: &[(&ModelNote, u32, u32)]) -> String {
    let shapes: String = notes
        .iter()
        .zip(1..)
        .map(|((_, row, column), offset)| {
            note_shape(block * SHAPES_PER_BLOCK + offset, *row, *column)
        })
        .collect();
    format!(
        "<xml{VML_XMLNS}><o:shapelayout v:ext=\"edit\"><o:idmap v:ext=\"edit\" data=\"{block}\"/>\
         </o:shapelayout>{}{shapes}</xml>",
        note_shape_type()
    )
}

/// The sheet's own VML drawing with Note shapes appended before its close,
/// numbered after its highest shape id, with Excel's note shape type added
/// when the drawing holds only other objects.
fn append_note_shapes(vml: &str, notes: &[(&ModelNote, u32, u32)]) -> SurgeryResult<String> {
    let highest = highest_shape_number(vml);
    let mut shapes = String::new();
    if !vml.contains(&format!("id=\"{NOTE_SHAPE_TYPE_ID}\"")) {
        shapes.push_str(&note_shape_type());
    }
    for ((_, row, column), offset) in notes.iter().zip(1..) {
        shapes.push_str(&note_shape(highest + offset, *row, *column));
    }
    let close = vml
        .rfind("</xml>")
        .ok_or("VML drawing has no </xml> close")?;
    let mut out = vml.to_string();
    out.insert_str(close, &shapes);
    Ok(out)
}

/// The highest `_x0000_sN` shape number in a VML part, or the start of
/// its first block when it holds none.
fn highest_shape_number(vml: &str) -> u32 {
    let mut highest = idmap_blocks(vml).first().copied().unwrap_or(1) * SHAPES_PER_BLOCK;
    let mut rest = vml;
    while let Some(found) = rest.find("_x0000_s") {
        rest = &rest[found + "_x0000_s".len()..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(number) = digits.parse::<u32>() {
            highest = highest.max(number);
        }
    }
    highest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(cell: &str, author: &str, body: &str) -> ModelNote {
        ModelNote {
            cell: cell.into(),
            author: author.into(),
            body: body.into(),
            cites_source: false,
        }
    }

    #[test]
    fn comments_on_one_cell_merge_into_one_note_naming_each_author() {
        let row = |cell: &str, author: &str, body: &str| NoteRow {
            cell: cell.into(),
            author: author.into(),
            body: body.into(),
            cites_source: author == "GlassWork",
        };
        // Rows arrive in cell-text order; an older ledger stored `$A$1`.
        let notes = merge_comments(vec![
            row("$A$1", "Ann", "anchored"),
            row("A1", "Jon", "first"),
            row("A1", "Ann", "second"),
            row("A1", "Jon", "third"),
            row("B2", "Ann", "alone"),
            row("C3", "Ann", "checked"),
            row("C3", "GlassWork", "Source: Filing"),
            row("D4:E5", "Ann", "range"),
        ]);
        assert_eq!(
            notes,
            [
                note(
                    "A1",
                    "GlassWork",
                    "Ann:\nanchored\n\nJon:\nfirst\n\nAnn:\nsecond\n\nJon:\nthird"
                ),
                note("B2", "Ann", "alone"),
                // A citation merges like a comment and marks its note.
                ModelNote {
                    cites_source: true,
                    ..note(
                        "C3",
                        "GlassWork",
                        "Ann:\nchecked\n\nGlassWork:\nSource: Filing"
                    )
                },
                note("D4:E5", "Ann", "range"),
            ]
        );
    }

    /// Ledgers written before `add_comment` checked its cell can hold a
    /// range, a qualified address or an anchored one. Each is written under
    /// its canonical reference or named as unwritten, never dropped while
    /// the export claims to be lossless.
    #[test]
    fn a_note_address_that_names_no_single_cell_is_named_not_dropped() {
        let part = PackagePart::held;
        let parts = [
            part(
                "xl/worksheets/sheet1.xml",
                "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
                 <sheetData/></worksheet>",
            ),
            part(
                "xl/worksheets/_rels/sheet1.xml.rels",
                &format!(
                    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" \
                     Type=\"{COMMENTS_RELATIONSHIP_TYPE}\" Target=\"../comments1.xml\"/>\
                     </Relationships>"
                ),
            ),
            part(
                "xl/comments1.xml",
                "<comments xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
                 <authors><author>Ann</author></authors><commentList><comment ref=\"A1\" \
                 authorId=\"0\"><text><t>original</t></text></comment></commentList></comments>",
            ),
        ];
        let notes = [
            note("D4:E5", "Jon", "range"),
            note("Plain!F6", "Jon", "qualified"),
            note("XFE1", "Jon", "outside the grid"),
            note("$a$1", "Jon", "collides"),
            note("$G$7", "Jon", "absolute"),
        ];
        let mut replacements = BTreeMap::new();
        let mut content_types =
            "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"></Types>"
                .to_string();
        let unwritten = write_model_notes(
            &[SheetNotes {
                sheet: "Plain",
                part: "xl/worksheets/sheet1.xml",
                notes: &notes,
            }],
            &parts,
            &mut replacements,
            &mut content_types,
        )
        .unwrap();
        let named: Vec<_> = unwritten
            .iter()
            .map(|note| (note.cell.as_str(), note.reason.as_str()))
            .collect();
        assert_eq!(
            named,
            [
                ("D4:E5", NOT_ONE_CELL),
                ("Plain!F6", NOT_ONE_CELL),
                ("XFE1", NOT_ONE_CELL),
                ("A1", "the cell already has a note in the original workbook"),
            ]
        );
        let comments = String::from_utf8(replacements["xl/comments1.xml"].clone()).unwrap();
        assert!(comments.contains("<comment ref=\"G7\""), "{comments}");
        assert!(!comments.contains('$'), "{comments}");
        let vml = String::from_utf8(replacements["xl/drawings/vmlDrawing1.vml"].clone()).unwrap();
        assert!(
            vml.contains("<x:Row>6</x:Row><x:Column>6</x:Column>"),
            "{vml}"
        );
        assert_eq!(vml.matches("<x:Row>").count(), 1, "{vml}");
    }

    #[test]
    fn appended_notes_keep_every_original_byte_and_number_after_the_drawing() {
        let original = "<comments xmlns=\"m\"><authors><author>Ann</author></authors>\
            <commentList><comment ref=\"A1\" authorId=\"0\"><text><t>x</t></text></comment>\
            </commentList></comments>";
        let notes = [note("C3", "Jon", "a & b"), note("D4", "Ann", " lead")];
        let rows: Vec<_> = notes.iter().map(|note| (note, 2, 2)).collect();
        let appended = append_comments(original, &rows).unwrap();
        assert_eq!(
            appended,
            "<comments xmlns=\"m\"><authors><author>Ann</author><author>Jon</author></authors>\
            <commentList><comment ref=\"A1\" authorId=\"0\"><text><t>x</t></text></comment>\
            <comment ref=\"C3\" authorId=\"1\"><text><t>a &amp; b</t></text></comment>\
            <comment ref=\"D4\" authorId=\"0\"><text><t xml:space=\"preserve\"> lead</t></text>\
            </comment></commentList></comments>"
        );
        assert_eq!(comment_texts(&appended).unwrap().len(), 3);

        let vml = "<xml xmlns:v=\"urn:schemas-microsoft-com:vml\"><o:idmap data=\"2\"/>\
            <v:shape id=\"_x0000_s2049\"/></xml>";
        let shapes = append_note_shapes(vml, &rows).unwrap();
        assert!(shapes.contains("id=\"_x0000_s2050\""), "{shapes}");
        assert!(shapes.contains("id=\"_x0000_s2051\""), "{shapes}");
        assert!(
            shapes.contains("id=\"_x0000_t202\""),
            "the shape type is added: {shapes}"
        );
        assert!(shapes.ends_with("</v:shape></xml>"));
        assert!(crate::ooxml::xml_part_problem(&new_vml_part(3, &rows)).is_none());
        assert!(crate::ooxml::xml_part_problem(&new_comments_part(&rows)).is_none());
        assert_eq!(idmap_blocks("<o:idmap v:ext='edit' data='1,4'/>"), [1, 4]);
    }
}
