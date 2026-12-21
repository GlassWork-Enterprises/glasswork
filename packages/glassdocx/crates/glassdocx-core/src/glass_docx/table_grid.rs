//! Column and merge edits for `edit_table`: insert and delete grid columns,
//! merge a rectangle of cells, split a merge across columns. Each writes the
//! markup Word for Mac 16.113 (16.113.920) wrote for the same edit made
//! untracked through its AppleScript dictionary (2026-09-29; the saves are
//! the `native-word/table-column-*`, `table-merge-*` and `table-split`
//! fixtures):
//!
//! - A merge spans the rectangle's columns with `w:gridSpan` and its rows
//!   with `w:vMerge` (`restart`, then `continue` cells holding an empty
//!   `<w:p/>`), each cell's `w:tcW` the rectangle's width. The first cell
//!   takes every merged cell's paragraphs in reading order; a cell whose only
//!   content is one empty paragraph adds none, the first included.
//! - A split undoes a `w:gridSpan`: one cell per grid column, each as wide as
//!   its column; the first keeps the paragraphs.
//! - A new column copies the column it pushes right (the last column at the
//!   table's end); a deleted column leaves the grid. A fixed (`dxa`) table
//!   width follows the grid's total.
//!
//! With Track Changes on Word records none of these as a change that
//! rejecting could undo: a merge or split is not recorded at all, and a
//! column only as property changes (`w:tcPrChange`, `w:tblGridChange`) while
//! its cells come and go untracked. So all four refuse a tracked request.

use super::super::{DocxDescriptor, DocxTable, DocxVerticalMerge};
use super::wml::{self, Span};
use super::{
    anchored_what, cell_span, children_at, empty_paragraph, grid_offset, kept_children, row_mark,
    CellExpectation, DocxColumnPosition, DocxTableAction, Promise, Site, MAX_TABLE_WIDTH_TWIPS,
    WML_NAMESPACE,
};

/// Word's widest table grid, as `insert_table` bounds it.
const MAX_GRID_COLUMNS: usize = 63;
/// The most rows one `merge_cells` merges.
const MAX_MERGED_ROWS: usize = 50;

/// A cell's properties a new, merged or split cell never copies: its
/// place in a merge and its revision records.
const MERGE_AND_HISTORY: [&str; 7] = [
    "gridSpan",
    "hMerge",
    "vMerge",
    "cellIns",
    "cellDel",
    "cellMerge",
    "tcPrChange",
];

pub(super) fn tracked_refusal(action: &str) -> String {
    format!(
        "{action} cannot be tracked: Word records column, merge and split edits only as \
         property changes that rejecting cannot undo; turn Track Changes off to make this \
         edit directly"
    )
}

/// A column or merge edit: the table's new XML, the paragraph shifts (part
/// ordinal and delta, removals before insertions at one ordinal) and what
/// the step promises.
pub(super) struct GridEdit {
    pub xml: String,
    pub shifts: Vec<(usize, isize)>,
    pub promise: Promise,
}

/// One cell, placed on the table grid.
struct GridCell {
    /// Absolute span in the part.
    span: Span,
    /// The first grid column it covers, and how many.
    start: usize,
    width: usize,
    merge: Option<DocxVerticalMerge>,
}

impl GridCell {
    fn end(&self) -> usize {
        self.start.saturating_add(self.width)
    }
}

struct GridRow {
    span: Span,
    /// `w:gridBefore` and `w:gridAfter`.
    before: usize,
    after: usize,
    cells: Vec<GridCell>,
}

impl GridRow {
    fn cell_at(&self, paragraph: Span) -> Option<usize> {
        self.cells
            .iter()
            .position(|cell| cell.span.start <= paragraph.start && cell.span.end >= paragraph.end)
    }
}

/// The table's rows on its grid, matched cell for cell with the reader's.
fn grid_rows(xml: &str, site: &Site, table: &DocxTable) -> Result<Vec<GridRow>, String> {
    refuse_history(&xml[site.table.start..site.table.end])?;
    let mut rows = Vec::with_capacity(site.rows.len());
    for (index, (span, read)) in site.rows.iter().zip(&table.rows).enumerate() {
        let row = &xml[span.start..span.end];
        let children = wml::child_spans(row)?;
        let before = grid_offset(row, &children, "gridBefore")?;
        let after = grid_offset(row, &children, "gridAfter")?;
        let mut column = before;
        let mut cells = Vec::new();
        for (name, cell_span_at) in children_at(xml, *span)? {
            if name != "tc" {
                continue;
            }
            let cell = &xml[cell_span_at.start..cell_span_at.end];
            let width = cell_span(cell)?;
            cells.push(GridCell {
                span: cell_span_at,
                start: column,
                width,
                merge: cell_merge(cell)?,
            });
            column = column.saturating_add(width);
        }
        if cells.len() != read.cells.len() {
            return Err(format!(
                "row {}'s cells could not be matched to its markup (a cell in a content \
                 control?); edit this table in Word",
                index + 1
            ));
        }
        rows.push(GridRow {
            span: *span,
            before,
            after,
            cells,
        });
    }
    Ok(rows)
}

/// Refuse a table carrying revisions of its cells or grid, or Word 97's
/// horizontal merge: an edit that moves cells would leave them describing
/// cells that are gone.
fn refuse_history(table: &str) -> Result<(), String> {
    let mut reader = quick_xml::Reader::from_str(table);
    loop {
        match reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
        {
            quick_xml::events::Event::Start(element) | quick_xml::events::Event::Empty(element) => {
                let name = wml::local_name(element.name().as_ref());
                if name == "hMerge" {
                    return Err(
                        "this table merges cells the Word 97 way (w:hMerge); edit it in Word"
                            .into(),
                    );
                }
                if matches!(
                    name.as_str(),
                    "tblGridChange" | "tcPrChange" | "cellIns" | "cellDel" | "cellMerge"
                ) {
                    return Err(format!(
                        "this table has tracked changes to its cells or grid (w:{name}); \
                         accept or reject them first"
                    ));
                }
            }
            quick_xml::events::Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

/// A cell's `w:vMerge`, outside its change history.
fn cell_merge(cell: &str) -> Result<Option<DocxVerticalMerge>, String> {
    let Some(properties) = properties_of(cell)? else {
        return Ok(None);
    };
    wml::child_spans(properties)?
        .into_iter()
        .find(|child| child.name == "vMerge")
        .map(|child| {
            Ok(
                match wml::attribute_of(&properties[child.span.start..child.span.end], b"val")?
                    .as_deref()
                {
                    Some("restart") => DocxVerticalMerge::Restart,
                    _ => DocxVerticalMerge::Continue,
                },
            )
        })
        .transpose()
}

/// A cell's `w:tcPr`, when it has children.
fn properties_of(cell: &str) -> Result<Option<&str>, String> {
    Ok(wml::child_spans(cell)?
        .into_iter()
        .find(|child| child.name == "tcPr")
        .map(|child| &cell[child.span.start..child.span.end])
        .filter(|properties| !properties.ends_with("/>")))
}

/// A cell's `w:tcW` width, when it is fixed (`dxa`).
fn fixed_width(cell: &str) -> Result<Option<u32>, String> {
    let Some(properties) = properties_of(cell)? else {
        return Ok(None);
    };
    let Some(width) = wml::child_spans(properties)?
        .into_iter()
        .find(|child| child.name == "tcW")
        .map(|child| &properties[child.span.start..child.span.end])
    else {
        return Ok(None);
    };
    if wml::attribute_of(width, b"type")?.as_deref() != Some("dxa") {
        return Ok(None);
    }
    Ok(wml::attribute_of(width, b"w")?.and_then(|value| value.parse().ok()))
}

/// `source`'s `w:tcPr` as a new cell's: without a merge or history, with
/// `span` columns, the `merge` given and, when its width is fixed, `width`
/// twips. CT_TcPr orders `w:cnfStyle`, `w:tcW`, `w:gridSpan`, `w:vMerge`,
/// then the rest.
fn cell_properties(
    source: &str,
    span: usize,
    merge: Option<DocxVerticalMerge>,
    width: Option<u32>,
) -> Result<String, String> {
    let mut first = String::new();
    let mut rest = String::new();
    if let Some(properties) = properties_of(source)? {
        for child in wml::child_spans(properties)? {
            let xml = &properties[child.span.start..child.span.end];
            match child.name.as_str() {
                "cnfStyle" => first.insert_str(0, xml),
                "tcW" => match width {
                    Some(width) if wml::attribute_of(xml, b"type")?.as_deref() == Some("dxa") => {
                        first.push_str(&with_attribute(xml, "w", &width.to_string())?)
                    }
                    _ => first.push_str(xml),
                },
                name if MERGE_AND_HISTORY.contains(&name) => {}
                _ => rest.push_str(xml),
            }
        }
    }
    if span > 1 {
        first.push_str(&format!(r#"<w:gridSpan w:val="{span}"/>"#));
    }
    match merge {
        Some(DocxVerticalMerge::Restart) => first.push_str(r#"<w:vMerge w:val="restart"/>"#),
        Some(DocxVerticalMerge::Continue) => first.push_str("<w:vMerge/>"),
        None => {}
    }
    first.push_str(&rest);
    Ok(if first.is_empty() {
        String::new()
    } else {
        format!("<w:tcPr>{first}</w:tcPr>")
    })
}

/// A new cell: `properties` and `content`, binding the namespace itself.
fn new_cell(properties: &str, content: &str) -> String {
    format!(r#"<w:tc xmlns:w="{WML_NAMESPACE}">{properties}{content}</w:tc>"#)
}

/// An empty cell shaped like `source` (one column, unmerged, `width` twips
/// when fixed), holding one empty paragraph formatted like its first.
fn empty_cell(source: &str, width: Option<u32>) -> Result<String, String> {
    Ok(new_cell(
        &cell_properties(source, 1, None, width)?,
        &empty_paragraph(source, "")?,
    ))
}

/// A cell's content: every child but its properties.
fn content_of(cell: &str) -> Result<String, String> {
    kept_children(cell, &["tcPr"])
}

/// Whether a cell holds nothing but one paragraph without content: only
/// properties and runs with no text, break, tab, drawing or field. Word's
/// merge adds nothing from such a cell. A revision mark, bookmark or comment
/// anchor is content.
fn is_empty_cell(cell: &str) -> Result<bool, String> {
    let blocks: Vec<_> = wml::child_spans(cell)?
        .into_iter()
        .filter(|block| block.name != "tcPr")
        .collect();
    let [block] = blocks.as_slice() else {
        return Ok(false);
    };
    if block.name != "p" {
        return Ok(false);
    }
    let paragraph = &cell[block.span.start..block.span.end];
    let mut reader = quick_xml::Reader::from_str(paragraph);
    // Depth inside `w:pPr` or `w:rPr`, where only revision records count.
    let mut properties = 0usize;
    let mut in_text = false;
    loop {
        let (name, opens) = match reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
        {
            quick_xml::events::Event::Start(element) => {
                (wml::local_name(element.name().as_ref()), true)
            }
            quick_xml::events::Event::Empty(element) => {
                (wml::local_name(element.name().as_ref()), false)
            }
            quick_xml::events::Event::Text(text) if in_text && !text.is_empty() => {
                return Ok(false);
            }
            quick_xml::events::Event::GeneralRef(_) if in_text => return Ok(false),
            quick_xml::events::Event::End(_) => {
                properties = properties.saturating_sub(1);
                in_text = false;
                continue;
            }
            quick_xml::events::Event::Eof => return Ok(true),
            _ => continue,
        };
        let content = if properties > 0 {
            matches!(
                name.as_str(),
                "ins" | "del" | "moveFrom" | "moveTo" | "pPrChange" | "rPrChange"
            )
        } else {
            !matches!(name.as_str(), "p" | "r" | "t" | "pPr" | "rPr")
        };
        if content {
            return Ok(false);
        }
        in_text = opens && properties == 0 && name == "t";
        if opens && (properties > 0 || matches!(name.as_str(), "pPr" | "rPr")) {
            properties += 1;
        }
    }
}

/// Replace absolute spans of the part (`start == end` inserts) inside
/// `within`, and return `within`'s new XML. Edits must not overlap.
fn rewrite(xml: &str, within: Span, mut edits: Vec<(Span, String)>) -> String {
    edits.sort_by_key(|(span, _)| (span.start, span.end));
    let mut out = String::with_capacity(within.end - within.start + 256);
    let mut cursor = within.start;
    for (span, with) in edits {
        out.push_str(&xml[cursor..span.start]);
        out.push_str(&with);
        cursor = span.end;
    }
    out.push_str(&xml[cursor..within.end]);
    out
}

/// The table's `columns` grid columns (`w:gridCol`), as absolute spans.
fn grid_columns(xml: &str, site: &Site, columns: usize) -> Result<Vec<Span>, String> {
    let grid = children_at(xml, site.table)?
        .into_iter()
        .find(|(name, _)| name == "tblGrid")
        .map(|(_, span)| span)
        .ok_or("the table has no grid (w:tblGrid); edit it in Word")?;
    let spans: Vec<Span> = children_at(xml, grid)?
        .into_iter()
        .filter(|(name, _)| name == "gridCol")
        .map(|(_, span)| span)
        .collect();
    if spans.len() != columns {
        return Err(
            "the table's grid columns could not be matched to its markup; edit it in Word".into(),
        );
    }
    Ok(spans)
}

/// `widths` summed, refused by name beyond Word's widest table. Widths come
/// from the file (up to `u32::MAX` each), so the sum is taken in `u64`: a
/// `u32` sum would panic in a debug build and wrap in a release one.
fn total_width(widths: &[u32], what: &str) -> Result<u32, String> {
    let total: u64 = widths.iter().map(|width| u64::from(*width)).sum();
    match u32::try_from(total) {
        Ok(total) if u64::from(total) <= MAX_TABLE_WIDTH_TWIPS => Ok(total),
        _ => Err(format!(
            "{what} would be {total} twips wide, beyond Word's {MAX_TABLE_WIDTH_TWIPS} \
             (22 inches); narrow its columns first"
        )),
    }
}

/// The edit setting the table's fixed (`dxa`) `w:tblW` to the total of
/// `grid`; none for an automatic or relative width.
fn table_width_edit(
    xml: &str,
    site: &Site,
    grid: &[u32],
) -> Result<Option<(Span, String)>, String> {
    let Some((_, properties)) = children_at(xml, site.table)?
        .into_iter()
        .find(|(name, _)| name == "tblPr")
    else {
        return Ok(None);
    };
    let Some((_, width)) = children_at(xml, properties)?
        .into_iter()
        .find(|(name, _)| name == "tblW")
    else {
        return Ok(None);
    };
    let element = &xml[width.start..width.end];
    if wml::attribute_of(element, b"type")?.as_deref() != Some("dxa") {
        return Ok(None);
    }
    let total = total_width(grid, "the table")?;
    Ok(Some((
        width,
        with_attribute(element, "w", &total.to_string())?,
    )))
}

/// `element` with the attribute named `local` (never a namespace
/// declaration) set to `value`, in place: its prefix, order and the
/// element's own prefix stay the file's. Readers look attributes up by
/// local name, so a new element declaring `xmlns:w` beside `w:w` would read
/// as a width of the namespace URI.
fn with_attribute(element: &str, local: &str, value: &str) -> Result<String, String> {
    let tag = &element[..wml::open_tag_end(element)];
    let mut reader = quick_xml::Reader::from_str(tag);
    let start = match reader
        .read_event()
        .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
    {
        quick_xml::events::Event::Start(start) | quick_xml::events::Event::Empty(start) => {
            start.into_owned()
        }
        _ => return Err("expected an element".into()),
    };
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        let key = String::from_utf8_lossy(attribute.key.as_ref()).into_owned();
        if key == "xmlns" || key.starts_with("xmlns:") || wml::local_name(key.as_bytes()) != local {
            continue;
        }
        let bytes = tag.as_bytes();
        let at = tag
            .match_indices(key.as_str())
            .map(|(at, _)| at)
            .find(|at| {
                bytes[at - 1].is_ascii_whitespace()
                    && tag[at + key.len()..].trim_start().starts_with('=')
            })
            .ok_or("an attribute could not be located")?;
        let rest = &tag[at + key.len()..];
        let open = rest.find(['"', '\'']).ok_or("an attribute has no value")?;
        let quote = rest.as_bytes()[open] as char;
        let close = rest[open + 1..]
            .find(quote)
            .ok_or("an attribute value is not closed")?;
        let from = at + key.len() + open + 1;
        let to = from + close;
        return Ok(format!(
            "{}{}{}",
            &element[..from],
            wml::escape_text(value),
            &element[to..]
        ));
    }
    Err(format!("the element has no {local} attribute"))
}

/// Every row's cells as they read now, texts unchecked.
fn kept_cells(table: &DocxTable) -> Vec<Vec<CellExpectation>> {
    table
        .rows
        .iter()
        .map(|row| {
            row.cells
                .iter()
                .map(|cell| CellExpectation {
                    span: cell.column_span,
                    merge: cell.vertical_merge,
                    paragraphs: None,
                })
                .collect()
        })
        .collect()
}

fn written(
    span: usize,
    merge: Option<DocxVerticalMerge>,
    paragraphs: Vec<String>,
) -> CellExpectation {
    CellExpectation {
        span,
        merge,
        paragraphs: Some(paragraphs),
    }
}

/// Refuse a row that leaves grid columns empty (`w:gridBefore`,
/// `w:gridAfter`) or does not cover the grid: a column edit could not place
/// its cells.
fn refuse_uneven(rows: &[GridRow], columns: usize, action: &str) -> Result<(), String> {
    for (index, row) in rows.iter().enumerate() {
        if row.before > 0 || row.after > 0 {
            return Err(format!(
                "row {} leaves grid columns without cells (w:gridBefore/w:gridAfter); {action} \
                 cannot place its cells, so edit this table in Word",
                index + 1
            ));
        }
        let covered = row.cells.last().map_or(0, GridCell::end);
        if covered != columns {
            return Err(format!(
                "row {} covers {covered} grid columns but the table grid has {columns}; \
                 {action} cannot place its cells, so edit this table in Word",
                index + 1
            ));
        }
    }
    Ok(())
}

fn crossing_refusal(row: usize, cell: usize, crossing: &GridCell, what: &str) -> String {
    format!(
        "row {} cell {} is merged across grid columns {}–{}, {what}; that would split the \
         merged cell, so edit it in Word",
        row + 1,
        cell + 1,
        crossing.start + 1,
        crossing.end()
    )
}

/// Apply a column or merge `action` to the table at `site`: its new XML,
/// the paragraph shifts and what the step promises.
pub(super) fn apply(
    xml: &str,
    descriptor: &DocxDescriptor,
    table: &DocxTable,
    site: &Site,
    part_ordinal: usize,
    action: &DocxTableAction,
) -> Result<GridEdit, String> {
    let rows = grid_rows(xml, site, table)?;
    let paragraph = site.paragraphs[part_ordinal];
    let anchored = rows[site.row]
        .cell_at(paragraph)
        .ok_or("the anchored paragraph is not in a cell of its row")?;
    let grid = table.column_widths_twips.clone();
    if grid.is_empty() {
        return Err("the table has no grid columns (w:gridCol); edit it in Word".into());
    }
    match action {
        DocxTableAction::InsertColumn { position } => {
            insert_column(xml, site, table, &rows, anchored, *position, grid)
        }
        DocxTableAction::DeleteColumn {} => delete_column(xml, site, table, &rows, anchored, grid),
        DocxTableAction::MergeCells {
            rows: count,
            columns,
        } => merge_cells(
            xml, descriptor, site, table, &rows, anchored, *count, *columns, grid,
        ),
        DocxTableAction::SplitCell {} => split_cell(xml, site, table, &rows, anchored, grid),
        _ => Err(format!("{} is not a column or merge edit", action.name())),
    }
}

fn insert_column(
    xml: &str,
    site: &Site,
    table: &DocxTable,
    rows: &[GridRow],
    anchored: usize,
    position: DocxColumnPosition,
    mut grid: Vec<u32>,
) -> Result<GridEdit, String> {
    let columns = grid.len();
    refuse_uneven(rows, columns, "insert_column")?;
    if columns >= MAX_GRID_COLUMNS {
        return Err(format!(
            "the table has {columns} grid columns, Word's most; insert_column cannot add another"
        ));
    }
    let cell = &rows[site.row].cells[anchored];
    let at = match position {
        DocxColumnPosition::Left => cell.start,
        DocxColumnPosition::Right => cell.end(),
    };
    for (index, row) in rows.iter().enumerate() {
        if let Some((number, crossing)) = row
            .cells
            .iter()
            .enumerate()
            .find(|(_, cell)| cell.start < at && at < cell.end())
        {
            return Err(crossing_refusal(
                index,
                number,
                crossing,
                &format!("where insert_column would add grid column {}", at + 1),
            ));
        }
    }
    // Word's new column copies the column it pushes right; at the end, the
    // last one.
    let width = grid[at.min(columns - 1)];
    grid.insert(at, width);
    total_width(&grid, "the table")?;
    let source_column = grid_columns(xml, site, columns)?[at.min(columns - 1)];
    let column_at = if at < columns {
        source_column.start
    } else {
        source_column.end
    };
    // The new grid column copies the one it copies the cells of.
    let mut edits = vec![(
        Span {
            start: column_at,
            end: column_at,
        },
        xml[source_column.start..source_column.end].to_string(),
    )];
    edits.extend(table_width_edit(xml, site, &grid)?);
    let mut shifts = Vec::new();
    let mut expected = kept_cells(table);
    for (row, cells) in rows.iter().zip(expected.iter_mut()) {
        let (index, source) = match row.cells.iter().position(|cell| cell.start == at) {
            Some(index) => (index, &row.cells[index]),
            None => (row.cells.len(), &row.cells[row.cells.len() - 1]),
        };
        let offset = if index < row.cells.len() {
            source.span.start
        } else {
            source.span.end
        };
        let new = empty_cell(&xml[source.span.start..source.span.end], Some(width))?;
        edits.push((
            Span {
                start: offset,
                end: offset,
            },
            new,
        ));
        shifts.push((site.ordinal_at(offset), 1));
        cells.insert(index, written(1, None, vec![String::new()]));
    }
    Ok(GridEdit {
        xml: rewrite(xml, site.table, edits),
        shifts,
        promise: Promise::Cells {
            grid,
            rows: expected,
        },
    })
}

fn delete_column(
    xml: &str,
    site: &Site,
    table: &DocxTable,
    rows: &[GridRow],
    anchored: usize,
    mut grid: Vec<u32>,
) -> Result<GridEdit, String> {
    let columns = grid.len();
    refuse_uneven(rows, columns, "delete_column")?;
    let cell = &rows[site.row].cells[anchored];
    let (from, to) = (cell.start, cell.end());
    if from == 0 && to == columns {
        return Err(
            "delete_column would remove every column; use delete_table to remove the table".into(),
        );
    }
    let mut edits: Vec<(Span, String)> = grid_columns(xml, site, columns)?[from..to]
        .iter()
        .map(|span| (*span, String::new()))
        .collect();
    grid.drain(from..to);
    edits.extend(table_width_edit(xml, site, &grid)?);
    let mut shifts = Vec::new();
    let mut expected = kept_cells(table);
    for (index, (row, cells)) in rows.iter().zip(expected.iter_mut()).enumerate() {
        let mut doomed = Vec::new();
        for (number, cell) in row.cells.iter().enumerate() {
            let crosses =
                (cell.start < from && from < cell.end()) || (cell.start < to && to < cell.end());
            if crosses {
                return Err(crossing_refusal(
                    index,
                    number,
                    cell,
                    &format!(
                        "beyond the grid columns {}–{} delete_column would remove",
                        from + 1,
                        to
                    ),
                ));
            }
            if cell.start >= from && cell.end() <= to {
                doomed.push(number);
            }
        }
        for number in doomed.iter().rev() {
            let span = row.cells[*number].span;
            if let Some(what) = anchored_what(&xml[span.start..span.end])? {
                return Err(format!(
                    "the column to remove holds {what} in row {}; delete it first, or remove \
                     the column in Word",
                    index + 1
                ));
            }
            edits.push((span, String::new()));
            shifts.extend(site.ordinals_in(span).map(|ordinal| (ordinal, -1)));
            cells.remove(*number);
        }
    }
    Ok(GridEdit {
        xml: rewrite(xml, site.table, edits),
        shifts,
        promise: Promise::Cells {
            grid,
            rows: expected,
        },
    })
}

#[allow(clippy::too_many_arguments)]
fn merge_cells(
    xml: &str,
    descriptor: &DocxDescriptor,
    site: &Site,
    table: &DocxTable,
    rows: &[GridRow],
    anchored: usize,
    count: usize,
    columns: usize,
    grid: Vec<u32>,
) -> Result<GridEdit, String> {
    if !(1..=MAX_MERGED_ROWS).contains(&count) || !(1..=MAX_GRID_COLUMNS).contains(&columns) {
        return Err(format!(
            "merge_cells takes 1–{MAX_MERGED_ROWS} rows and 1–{MAX_GRID_COLUMNS} columns; \
             {count} and {columns} requested"
        ));
    }
    if count * columns < 2 {
        return Err("merge_cells needs two cells at least; set rows or columns above 1".into());
    }
    let first_row = site.row;
    let top = &rows[first_row];
    let available = top.cells.len() - anchored;
    if columns > available {
        return Err(format!(
            "row {} has {available} cells from the anchored one rightwards; merge_cells asked \
             for {columns}",
            first_row + 1
        ));
    }
    if first_row + count > rows.len() {
        return Err(format!(
            "the table has {} rows from the anchored one down; merge_cells asked for {count}",
            rows.len() - first_row
        ));
    }
    let (left, right) = (
        top.cells[anchored].start,
        top.cells[anchored + columns - 1].end(),
    );
    if right > grid.len() {
        return Err(format!(
            "the cells to merge reach grid column {right} but the table grid has {}; edit this \
             table in Word",
            grid.len()
        ));
    }
    // Each row's cells under the rectangle: they must cover it exactly.
    let mut picked = Vec::with_capacity(count);
    for (index, row) in rows.iter().enumerate().skip(first_row).take(count) {
        if let Some((kind, _)) = row_mark(&xml[row.span.start..row.span.end])? {
            return Err(format!(
                "row {} is a tracked {}; accept or reject it before merging its cells",
                index + 1,
                if kind == super::DocxChangeKind::Inserted {
                    "insertion"
                } else {
                    "deletion"
                }
            ));
        }
        let mut under = Vec::new();
        for (number, cell) in row.cells.iter().enumerate() {
            if (cell.start < left && left < cell.end())
                || (cell.start < right && right < cell.end())
            {
                return Err(crossing_refusal(
                    index,
                    number,
                    cell,
                    &format!(
                        "across the edge of the merge (grid columns {}–{right})",
                        left + 1
                    ),
                ));
            }
            if cell.start >= left && cell.end() <= right {
                under.push(number);
            }
        }
        let covered: usize = under.iter().map(|number| row.cells[*number].width).sum();
        let (Some(&first), Some(&last)) = (under.first(), under.last()) else {
            return Err(gap_refusal(index, left, right));
        };
        if covered != right - left {
            return Err(gap_refusal(index, left, right));
        }
        // Row-level markup between the cells (a bookmark end, a permission
        // range) would be lost with the cells it sits between.
        let (from, to) = (row.cells[first].span.start, row.cells[last].span.end);
        if let Some((name, _)) = children_at(xml, row.span)?
            .into_iter()
            .find(|(name, span)| name != "tc" && span.start > from && span.end < to)
        {
            return Err(format!(
                "row {} holds a w:{name} between the cells to merge; edit it in Word",
                index + 1
            ));
        }
        picked.push(first..last + 1);
    }
    if let Some(number) = picked[0]
        .clone()
        .find(|number| top.cells[*number].merge == Some(DocxVerticalMerge::Continue))
    {
        return Err(format!(
            "row {} cell {} continues a cell merged down from the row above; merge from that \
             cell's first row, or edit it in Word",
            first_row + 1,
            number + 1
        ));
    }
    if let Some(below) = rows.get(first_row + count) {
        if let Some((number, _)) = below.cells.iter().enumerate().find(|(_, cell)| {
            cell.merge == Some(DocxVerticalMerge::Continue)
                && cell.start < right
                && left < cell.end()
        }) {
            return Err(format!(
                "row {} cell {} continues a merged cell from inside the merge; include that \
                 row, or edit it in Word",
                first_row + count + 1,
                number + 1
            ));
        }
    }

    // The first cell takes every non-empty cell's content in reading order;
    // when every cell is empty, it keeps its own.
    let cells: Vec<(usize, usize)> = picked
        .iter()
        .enumerate()
        .flat_map(|(offset, range)| {
            range
                .clone()
                .map(move |number| (first_row + offset, number))
        })
        .collect();
    let mut empty = Vec::with_capacity(cells.len());
    for (index, number) in &cells {
        let span = rows[*index].cells[*number].span;
        empty.push(is_empty_cell(&xml[span.start..span.end])?);
    }
    let all_empty = empty.iter().all(|empty| *empty);
    let first_cell = &rows[first_row].cells[anchored];
    let mut content = String::new();
    let mut texts = Vec::new();
    let mut removed = Vec::new();
    let mut moved = 0usize;
    for (position, ((index, number), empty)) in cells.iter().zip(&empty).enumerate() {
        let cell = &rows[*index].cells[*number];
        let kept = if all_empty { position == 0 } else { !empty };
        if kept {
            content.push_str(&content_of(&xml[cell.span.start..cell.span.end])?);
            texts.extend(
                table.rows[*index].cells[*number]
                    .paragraph_ordinals
                    .iter()
                    .filter_map(|ordinal| descriptor.paragraphs.get(*ordinal))
                    .map(|paragraph| paragraph.text.clone()),
            );
        }
        if position == 0 && kept {
            continue;
        }
        removed.extend(site.ordinals_in(cell.span));
        if kept {
            moved += site.paragraphs_in(cell.span);
        }
    }
    // Removals first: at one ordinal, a removal must land before an insertion.
    let at = site.ordinal_at(first_cell.span.end);
    let mut shifts: Vec<(usize, isize)> =
        removed.into_iter().map(|ordinal| (ordinal, -1)).collect();
    shifts.extend(std::iter::repeat_n((at, 1), moved));

    // Every row's merged cell is as wide as the rectangle's top row.
    let width = picked[0]
        .clone()
        .map(|number| {
            let span = top.cells[number].span;
            fixed_width(&xml[span.start..span.end])
        })
        .collect::<Result<Option<Vec<u32>>, String>>()?
        .map(|widths| total_width(&widths, "the merged cell"))
        .transpose()?;
    let span = right - left;
    let mut edits = Vec::with_capacity(count);
    let mut expected = kept_cells(table);
    for (offset, range) in picked.iter().enumerate() {
        let row = &rows[first_row + offset];
        let source = &row.cells[range.start];
        let source = &xml[source.span.start..source.span.end];
        let (merge, cell, paragraphs) = if offset == 0 {
            let merge = (count > 1).then_some(DocxVerticalMerge::Restart);
            (merge, content.as_str(), std::mem::take(&mut texts))
        } else {
            // A continue cell holds one empty paragraph, as Word writes
            // it: it takes the ordinal where the row's merged cells stood.
            shifts.push((site.ordinal_at(row.cells[range.start].span.start), 1));
            (
                Some(DocxVerticalMerge::Continue),
                "<w:p/>",
                vec![String::new()],
            )
        };
        edits.push((
            Span {
                start: row.cells[range.start].span.start,
                end: row.cells[range.end - 1].span.end,
            },
            new_cell(&cell_properties(source, span, merge, width)?, cell),
        ));
        expected[first_row + offset].splice(range.clone(), [written(span, merge, paragraphs)]);
    }
    Ok(GridEdit {
        xml: rewrite(xml, site.table, edits),
        shifts,
        promise: Promise::Cells {
            grid,
            rows: expected,
        },
    })
}

fn gap_refusal(row: usize, left: usize, right: usize) -> String {
    format!(
        "row {} has no cell under some of grid columns {}–{right}; merge_cells cannot merge \
         across the gap, so edit this table in Word",
        row + 1,
        left + 1
    )
}

fn split_cell(
    xml: &str,
    site: &Site,
    table: &DocxTable,
    rows: &[GridRow],
    anchored: usize,
    grid: Vec<u32>,
) -> Result<GridEdit, String> {
    let cell = &rows[site.row].cells[anchored];
    if cell.width < 2 {
        return Err(
            "split_cell splits a cell merged across grid columns; this cell spans one column"
                .into(),
        );
    }
    if cell.merge.is_some() {
        return Err(
            "this cell is also merged down (w:vMerge); split_cell splits a merge across columns \
             only, so edit it in Word"
                .into(),
        );
    }
    if cell.end() > grid.len() {
        return Err(format!(
            "the cell reaches grid column {} but the table grid has {}; edit this table in Word",
            cell.end(),
            grid.len()
        ));
    }
    let source = &xml[cell.span.start..cell.span.end];
    let mut replacement = new_cell(
        &cell_properties(source, 1, None, Some(grid[cell.start]))?,
        &content_of(source)?,
    );
    for width in &grid[cell.start + 1..cell.end()] {
        replacement.push_str(&empty_cell(source, Some(*width))?);
    }
    let added = cell.width - 1;
    let mut expected = kept_cells(table);
    let first = CellExpectation {
        span: 1,
        merge: None,
        paragraphs: None,
    };
    expected[site.row].splice(
        anchored..anchored + 1,
        std::iter::once(first).chain(std::iter::repeat_n(
            written(1, None, vec![String::new()]),
            added,
        )),
    );
    Ok(GridEdit {
        xml: rewrite(xml, site.table, vec![(cell.span, replacement)]),
        shifts: vec![(site.ordinal_at(cell.span.end), added as isize)],
        promise: Promise::Cells {
            grid,
            rows: expected,
        },
    })
}
