//! Table editing (`edit_table`): add and remove rows, delete a table, mark
//! header rows and set column widths. The anchor is a paragraph directly in
//! a cell of a table that sits in the main document body; the row it is in
//! is the row an action starts from.
//!
//! Tracked row insertion and deletion write the shape Word for Mac 16.113
//! (16.113.920) wrote for the same edits, scripted with Track Changes on
//! (2026-09-29; the saves are the `native-word/table-rows-*` fixtures): an
//! inserted row carries `w:ins` in its `w:trPr` and an inserted paragraph
//! mark in each cell; a deleted row carries `w:del` in its `w:trPr`, and each
//! cell paragraph's mark and text runs are deletions. A deleted table is
//! every row deleted. Word records header-row and width changes as
//! `w:trPrChange`, `w:tcPrChange` and `w:tblGridChange` with grid
//! bookkeeping of its own; those two actions are written directly, and the
//! receipt says so when Track Changes is on.

use quick_xml::events::Event;
use quick_xml::Reader;
use serde::{Deserialize, Serialize};

use super::tables::WML_NAMESPACE;
use super::wml::{self, Actor, Span};
use super::{DocxAnchor, DocxChangeKind, DocxDescriptor, DocxParagraph, DocxVerticalMerge};

/// The most rows one `insert_rows` adds.
const MAX_INSERTED_ROWS: usize = 50;
/// Word's widest page, as `insert_table` bounds a table's widths.
const MAX_TABLE_WIDTH_TWIPS: u64 = 31_680;

/// One table edit, tagged by `kind`.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DocxTableAction {
    /// Add `count` (1–50) empty rows above or below the anchored row. Each
    /// copies that row's row and cell properties (header flag, cell widths,
    /// merges across columns, shading) and its first paragraph's formatting.
    InsertRows {
        position: DocxRowPosition,
        count: usize,
    },
    /// Remove `count` rows, starting with the anchored row and going down.
    /// Tracked, the rows stay as tracked deletions until reviewed.
    DeleteRows { count: usize },
    /// Remove the whole table. Tracked, every row is a tracked deletion.
    DeleteTable {},
    /// Make the first `count` rows repeat at the top of each page, and no
    /// other row. 0 turns header rows off.
    SetHeaderRows { count: usize },
    /// Set every grid column's width, left to right, in twips (1440 is one
    /// inch): one width per grid column, each at least 1, together at most
    /// 31680. Each cell takes the widths of the columns it spans.
    SetColumnWidths { widths_twips: Vec<u32> },
    /// Add an empty grid column left or right of the anchored cell. Its
    /// cells copy the cells of the column it pushes right (at the table's
    /// end, the last column's): width, shading and first paragraph's
    /// formatting, as Word does. Refused where a merged cell spans the new
    /// column's place.
    InsertColumn { position: DocxColumnPosition },
    /// Remove the grid columns under the anchored cell (one, or each one a
    /// merged cell spans) from every row. Refused where a merged cell spans
    /// part of them.
    DeleteColumn {},
    /// Merge a rectangle of cells into its first: `columns` cells of the
    /// anchored row, from the anchored cell rightwards (1–63), in `rows`
    /// rows from the anchored row down (1–50); two cells at least. Across
    /// columns the cell spans them (`w:gridSpan`); down rows it is merged
    /// vertically (`w:vMerge`). Every merged paragraph joins the first cell
    /// in reading order; an empty cell adds none, as in Word.
    MergeCells { rows: usize, columns: usize },
    /// Split the anchored cell, merged across grid columns, back into one
    /// cell per column. The first keeps its paragraphs; the others are
    /// empty.
    SplitCell {},
}

impl DocxTableAction {
    fn name(&self) -> &'static str {
        match self {
            Self::InsertRows { .. } => "insert_rows",
            Self::DeleteRows { .. } => "delete_rows",
            Self::DeleteTable {} => "delete_table",
            Self::SetHeaderRows { .. } => "set_header_rows",
            Self::SetColumnWidths { .. } => "set_column_widths",
            Self::InsertColumn { .. } => "insert_column",
            Self::DeleteColumn {} => "delete_column",
            Self::MergeCells { .. } => "merge_cells",
            Self::SplitCell {} => "split_cell",
        }
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxRowPosition {
    Above,
    Below,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxColumnPosition {
    Left,
    Right,
}

/// What one `edit_table` did to the main document part.
pub(super) struct TableEdit {
    /// The table element's span in the part, and its replacement.
    pub span: Span,
    pub xml: String,
    /// Paragraphs inserted (+) or removed (-), as the operations layer
    /// records shifts: part ordinal and delta.
    pub shifts: Vec<(usize, isize)>,
    pub warnings: Vec<String>,
    pub tracked: bool,
    pub expect: TableExpectation,
}

/// The post-state a step promises, checked on the reopened document.
pub(super) enum TableExpectation {
    /// The table whose first paragraph is at this part ordinal keeps the
    /// action's promise. Header rows and widths check only what they
    /// changed, so those two steps on one table both verify; a row, column
    /// or merge step checks the whole table's shape, so another step
    /// changing the same table's rows, grid or spans can fail it.
    Table {
        action: &'static str,
        part_ordinal: usize,
        promise: Promise,
    },
    /// An untracked `delete_table`: the part has this many paragraphs and
    /// this many tables (one fewer than before; the table held no other).
    Gone {
        expected_count: usize,
        expected_tables: usize,
    },
}

impl TableExpectation {
    /// Carry earlier row promises through a later insertion in the same table.
    /// The later promise identifies only its new rows; preserve the earlier
    /// rows' shapes and tracked authors instead of replacing them with `Kept`.
    pub(super) fn follow_rows(&mut self, later: &Self, descriptor: &DocxDescriptor, part: &str) {
        let (
            Self::Table {
                part_ordinal,
                promise: Promise::Rows(rows),
                ..
            },
            Self::Table {
                action: "insert_rows",
                part_ordinal: later_ordinal,
                promise: Promise::Rows(later_rows),
            },
        ) = (self, later)
        else {
            return;
        };
        let table_at = |ordinal| {
            descriptor
                .paragraphs
                .iter()
                .filter(|paragraph| paragraph.anchor.part == part)
                .nth(ordinal)
                .and_then(|paragraph| paragraph.table_ordinal)
        };
        if table_at(*part_ordinal).is_none() || table_at(*part_ordinal) != table_at(*later_ordinal)
        {
            return;
        }
        let inserted = later_rows
            .iter()
            .filter(|row| matches!(row.state, RowState::Inserted(_)))
            .count();
        if later_rows.len() != rows.len() + inserted {
            return;
        }
        let mut earlier = rows.iter();
        let composed = later_rows
            .iter()
            .map(|row| {
                if matches!(row.state, RowState::Inserted(_)) {
                    row.clone()
                } else {
                    earlier.next().expect("row counts checked").clone()
                }
            })
            .collect();
        *rows = composed;
    }

    pub(super) fn pinned(&mut self) -> Option<&mut usize> {
        match self {
            Self::Table { part_ordinal, .. } => Some(part_ordinal),
            Self::Gone { .. } => None,
        }
    }

    pub(super) fn shift_count(&mut self, delta: isize) {
        if let Self::Gone { expected_count, .. } = self {
            *expected_count = expected_count.saturating_add_signed(delta);
        }
    }

    /// Tables this step adds to its part: an untracked `delete_table`
    /// removes one; a tracked one leaves it until reviewed.
    pub(super) fn tables_added(&self) -> isize {
        match self {
            Self::Gone { .. } => -1,
            Self::Table { .. } => 0,
        }
    }

    /// A later step in the same part added (or removed) `delta` tables.
    pub(super) fn shift_tables(&mut self, delta: isize) {
        if let Self::Gone {
            expected_tables, ..
        } = self
        {
            *expected_tables = expected_tables.saturating_add_signed(delta);
        }
    }
}

pub(super) enum Promise {
    /// Every row's shape and state, in order.
    Rows(Vec<RowExpectation>),
    HeaderRows(usize),
    Widths(Vec<u32>),
    /// The grid, and every cell's span and vertical merge, row by row.
    Cells {
        grid: Vec<u32>,
        rows: Vec<Vec<CellExpectation>>,
    },
}

/// One cell after a column or merge edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CellExpectation {
    span: usize,
    merge: Option<DocxVerticalMerge>,
    /// The text of each paragraph, for a cell the step wrote; `None` for a
    /// cell it left alone, so a later step may still edit its text.
    paragraphs: Option<Vec<String>>,
}

#[derive(Clone)]
pub(super) struct RowExpectation {
    column_spans: Vec<usize>,
    state: RowState,
}

/// A row's own tracked insertion or deletion, with its author.
type RowMark = Option<(DocxChangeKind, Option<String>)>;

#[derive(Clone, PartialEq, Eq)]
enum RowState {
    /// A row this step left alone: only its shape is checked, so a later
    /// step may still edit its text.
    Kept,
    /// Inserted empty; tracked by this author when `Some`.
    Inserted(Option<String>),
    /// A tracked deletion by this author.
    Deleted(String),
}

/// The target table's markup, read from the part.
struct Site {
    table: Span,
    /// Direct `w:tr` children, absolute spans.
    rows: Vec<Span>,
    /// The row holding the anchor.
    row: usize,
    /// Every paragraph span in the part (reader order).
    paragraphs: Vec<Span>,
}

impl Site {
    /// The part ordinal of the first paragraph at or after `offset`.
    fn ordinal_at(&self, offset: usize) -> usize {
        self.paragraphs
            .iter()
            .filter(|span| span.end <= offset)
            .count()
    }

    /// Part ordinals of the paragraphs inside `span`.
    fn ordinals_in(&self, span: Span) -> std::ops::Range<usize> {
        let first = self.ordinal_at(span.start);
        first..first + self.paragraphs_in(span)
    }

    fn paragraphs_in(&self, span: Span) -> usize {
        self.paragraphs
            .iter()
            .filter(|p| p.start >= span.start && p.end <= span.end)
            .count()
    }
}

/// Apply `action` to the table holding `paragraph` (at `part_ordinal` of
/// the main part `xml`).
pub(super) fn apply(
    xml: &str,
    descriptor: &DocxDescriptor,
    paragraph: &DocxParagraph,
    part_ordinal: usize,
    action: &DocxTableAction,
    tracked: Option<&Actor<'_>>,
) -> Result<TableEdit, String> {
    let table = paragraph
        .table_ordinal
        .and_then(|ordinal| descriptor.tables.get(ordinal))
        .ok_or("edit_table needs an anchor in a table cell; this paragraph is not in a table")?;
    let site = site(xml, part_ordinal)?;
    if site.rows.len() != table.rows.len() {
        return Err("the table's rows could not be matched to its markup; edit it in Word".into());
    }
    let row = site.row;
    let columns: Vec<Vec<usize>> = table
        .rows
        .iter()
        .map(|row| row.cells.iter().map(|cell| cell.column_span).collect())
        .collect();
    let continues = |row: usize| {
        table.rows.get(row).is_some_and(|row| {
            row.cells
                .iter()
                .any(|cell| cell.vertical_merge == Some(DocxVerticalMerge::Continue))
        })
    };
    let first = site.ordinal_at(site.table.start);
    let mut rows: Vec<RowExpectation> = columns
        .iter()
        .map(|spans| RowExpectation {
            column_spans: spans.clone(),
            state: RowState::Kept,
        })
        .collect();
    let mut warnings = Vec::new();
    let mut next_id = tracked.map(|_| wml::next_id(&[xml])).transpose()?;
    let author = tracked.map(|actor| actor.author.to_string());
    let (replacement, shifts) = match action {
        DocxTableAction::InsertRows { position, count } => {
            if !(1..=MAX_INSERTED_ROWS).contains(count) {
                return Err(format!(
                    "insert_rows adds 1–{MAX_INSERTED_ROWS} rows; {count} requested"
                ));
            }
            let at = match position {
                DocxRowPosition::Above => row,
                DocxRowPosition::Below => row + 1,
            };
            if continues(at) {
                return Err(merge_refusal(at));
            }
            let source = &xml[site.rows[row].start..site.rows[row].end];
            let mut inserted = String::new();
            for _ in 0..*count {
                inserted.push_str(&cloned_row(source, tracked.zip(next_id.as_mut()))?);
            }
            let offset = match position {
                DocxRowPosition::Above => site.rows[row].start,
                DocxRowPosition::Below => site.rows[row].end,
            };
            rows.splice(
                at..at,
                std::iter::repeat_n(
                    RowExpectation {
                        column_spans: columns[row].clone(),
                        state: RowState::Inserted(author.clone()),
                    },
                    *count,
                ),
            );
            let added = count * cell_count(source)?;
            let table_xml = splice(xml, site.table, offset, offset, &inserted);
            (table_xml, vec![(site.ordinal_at(offset), added as isize)])
        }
        DocxTableAction::DeleteRows { count } => {
            // `count` comes from the wire: bound it before adding, so a huge
            // value is refused by name instead of overflowing.
            let available = site.rows.len() - row;
            if *count == 0 || *count > available {
                return Err(format!(
                    "delete_rows removes 1–{available} rows from the anchored row down; {count} \
                     requested"
                ));
            }
            let end = row + count;
            if *count == site.rows.len() {
                return Err(
                    "delete_rows would remove every row; use delete_table to remove the table"
                        .into(),
                );
            }
            if continues(row) {
                return Err(merge_refusal(row));
            }
            if continues(end) {
                return Err(merge_refusal(end));
            }
            let doomed = &site.rows[row..end];
            for span in doomed {
                refuse_anchored(&xml[span.start..span.end])?;
            }
            match (tracked, next_id.as_mut()) {
                (Some(actor), Some(next_id)) => {
                    let mut out = String::new();
                    let mut cursor = site.table.start;
                    for span in doomed {
                        out.push_str(&xml[cursor..span.start]);
                        out.push_str(&deleted_row(&xml[span.start..span.end], actor, next_id)?);
                        cursor = span.end;
                    }
                    out.push_str(&xml[cursor..site.table.end]);
                    for expectation in &mut rows[row..end] {
                        expectation.state = RowState::Deleted(actor.author.to_string());
                    }
                    (out, Vec::new())
                }
                _ => {
                    let mut out = String::new();
                    let mut cursor = site.table.start;
                    let mut shifts = Vec::new();
                    for span in doomed {
                        out.push_str(&xml[cursor..span.start]);
                        cursor = span.end;
                        shifts.extend(site.ordinals_in(*span).map(|ordinal| (ordinal, -1)));
                    }
                    out.push_str(&xml[cursor..site.table.end]);
                    rows.drain(row..end);
                    (out, shifts)
                }
            }
        }
        DocxTableAction::DeleteTable {} => {
            refuse_anchored(&xml[site.table.start..site.table.end])?;
            match (tracked, next_id.as_mut()) {
                (Some(actor), Some(next_id)) => {
                    let mut out = String::new();
                    let mut cursor = site.table.start;
                    for span in &site.rows {
                        if row_mark(&xml[span.start..span.end])?.is_some() {
                            return Err("a row of this table is already a tracked insertion or deletion; review it before deleting the table".into());
                        }
                        out.push_str(&xml[cursor..span.start]);
                        out.push_str(&deleted_row(&xml[span.start..span.end], actor, next_id)?);
                        cursor = span.end;
                    }
                    out.push_str(&xml[cursor..site.table.end]);
                    for expectation in &mut rows {
                        expectation.state = RowState::Deleted(actor.author.to_string());
                    }
                    (out, Vec::new())
                }
                _ => {
                    let removed = site.ordinals_in(site.table);
                    let mut shifts: Vec<_> = removed.clone().map(|ordinal| (ordinal, -1)).collect();
                    // Word merges tables that end up side by side, and a body
                    // needs a paragraph; either way a plain one takes the
                    // table's place.
                    let separator = needs_separator(xml, site.table)?;
                    if separator {
                        shifts.push((removed.start, 1));
                    }
                    let count = site.paragraphs.len() - removed.len() + usize::from(separator);
                    // `site` refuses a table holding another, so exactly
                    // one table of the part goes.
                    let tables = descriptor
                        .tables
                        .iter()
                        .filter(|other| other.part == table.part)
                        .count();
                    return Ok(TableEdit {
                        span: site.table,
                        xml: if separator {
                            format!(r#"<w:p xmlns:w="{WML_NAMESPACE}"></w:p>"#)
                        } else {
                            String::new()
                        },
                        shifts,
                        warnings,
                        tracked: false,
                        expect: TableExpectation::Gone {
                            expected_count: count,
                            expected_tables: tables - 1,
                        },
                    });
                }
            }
        }
        DocxTableAction::SetHeaderRows { count } => {
            if *count > site.rows.len() {
                return Err(format!(
                    "set_header_rows takes 0–{} rows; {count} requested",
                    site.rows.len()
                ));
            }
            if tracked.is_some() {
                warnings.push(direct_warning("header rows"));
            }
            let mut out = String::new();
            let mut cursor = site.table.start;
            for (index, span) in site.rows.iter().enumerate() {
                out.push_str(&xml[cursor..span.start]);
                out.push_str(&with_header_flag(
                    &xml[span.start..span.end],
                    index < *count,
                )?);
                cursor = span.end;
            }
            out.push_str(&xml[cursor..site.table.end]);
            (out, Vec::new())
        }
        DocxTableAction::SetColumnWidths { widths_twips } => {
            let grid = table.column_widths_twips.len();
            if widths_twips.len() != grid {
                return Err(format!(
                    "set_column_widths needs one width for each of the table's {grid} grid \
                     columns; {} given (a merged cell spans several columns)",
                    widths_twips.len()
                ));
            }
            if widths_twips.contains(&0)
                || widths_twips.iter().map(|w| u64::from(*w)).sum::<u64>() > MAX_TABLE_WIDTH_TWIPS
            {
                return Err(format!(
                    "column widths must each be at least 1 twip and together at most \
                     {MAX_TABLE_WIDTH_TWIPS} (22 inches)"
                ));
            }
            if tracked.is_some() {
                warnings.push(direct_warning("column widths"));
            }
            let table_xml = &xml[site.table.start..site.table.end];
            (with_widths(table_xml, widths_twips)?, Vec::new())
        }
        DocxTableAction::InsertColumn { .. }
        | DocxTableAction::DeleteColumn {}
        | DocxTableAction::MergeCells { .. }
        | DocxTableAction::SplitCell {} => {
            if tracked.is_some() {
                return Err(grid::tracked_refusal(action.name()));
            }
            let edit = grid::apply(xml, descriptor, table, &site, part_ordinal, action)?;
            return Ok(TableEdit {
                span: site.table,
                xml: edit.xml,
                shifts: edit.shifts,
                warnings,
                tracked: false,
                expect: TableExpectation::Table {
                    action: action.name(),
                    part_ordinal: first,
                    promise: edit.promise,
                },
            });
        }
    };
    if next_id.is_some_and(|id| id > u32::MAX as usize) {
        return Err("w:id space exhausted; repair the document in Word".into());
    }
    let row_tracked = tracked.is_some()
        && matches!(
            action,
            DocxTableAction::InsertRows { .. }
                | DocxTableAction::DeleteRows { .. }
                | DocxTableAction::DeleteTable {}
        );
    Ok(TableEdit {
        span: site.table,
        xml: replacement,
        shifts,
        warnings,
        tracked: row_tracked,
        expect: TableExpectation::Table {
            action: action.name(),
            part_ordinal: first,
            promise: match action {
                DocxTableAction::SetHeaderRows { count } => Promise::HeaderRows(*count),
                DocxTableAction::SetColumnWidths { widths_twips } => {
                    Promise::Widths(widths_twips.clone())
                }
                _ => Promise::Rows(rows),
            },
        },
    })
}

fn merge_refusal(row: usize) -> String {
    format!(
        "row {} continues a cell merged down from the row above; inserting or deleting rows \
         there would split the merged cell, so edit it in Word",
        row + 1
    )
}

fn direct_warning(what: &str) -> String {
    format!(
        "the table's {what} were changed directly; this change is not recorded as a tracked change"
    )
}

/// `xml`'s slice from `span.start` to `span.end` with `[start, end)` replaced.
fn splice(xml: &str, span: Span, start: usize, end: usize, with: &str) -> String {
    format!("{}{with}{}", &xml[span.start..start], &xml[end..span.end])
}

/// Locate the table that holds the paragraph at `part_ordinal` directly in
/// one of its cells, as a child of the body.
fn site(xml: &str, part_ordinal: usize) -> Result<Site, String> {
    let paragraphs = wml::paragraph_spans(xml)?;
    let paragraph = *paragraphs
        .get(part_ordinal)
        .ok_or("the anchored paragraph cannot be located in the part XML")?;
    let body = wml::child_spans(xml)?
        .into_iter()
        .find(|child| child.name == "body")
        .ok_or("the main document part has no w:body")?;
    let at = |span: Span| Span {
        start: body.span.start + span.start,
        end: body.span.start + span.end,
    };
    let table = wml::child_spans(&xml[body.span.start..body.span.end])?
        .into_iter()
        .map(|child| (child.name, at(child.span)))
        .find(|(_, span)| span.start <= paragraph.start && span.end >= paragraph.end)
        .filter(|(name, _)| name == "tbl")
        .map(|(_, span)| span)
        .ok_or(
            "edit_table edits a table placed directly in the document body; this one sits in \
             a content control, a text box or another table",
        )?;
    let children = children_at(xml, table)?;
    if children
        .iter()
        .any(|(name, _)| matches!(name.as_str(), "sdt" | "customXml"))
    {
        return Err("this table holds rows in a content control; edit it in Word".into());
    }
    let rows: Vec<Span> = children
        .into_iter()
        .filter(|(name, _)| name == "tr")
        .map(|(_, span)| span)
        .collect();
    let row = rows
        .iter()
        .position(|span| span.start <= paragraph.start && span.end >= paragraph.end)
        .ok_or("the anchored paragraph is not in a row of this table")?;
    let in_cell = children_at(xml, rows[row])?
        .into_iter()
        .filter(|(name, _)| name == "tc")
        .any(|(_, cell)| {
            children_at(xml, cell).is_ok_and(|blocks| {
                blocks
                    .iter()
                    .any(|(name, span)| name == "p" && *span == paragraph)
            })
        });
    if !in_cell {
        return Err(
            "edit_table needs a paragraph placed directly in a cell; this one sits in a nested \
             table, a content control or a text box"
                .into(),
        );
    }
    if nested_table(&xml[table.start..table.end])? {
        return Err(
            "this table holds a nested table; edit_table does not edit it, so use Word".into(),
        );
    }
    Ok(Site {
        table,
        rows,
        row,
        paragraphs,
    })
}

/// Direct children of the element at `span`, with absolute spans.
fn children_at(xml: &str, span: Span) -> Result<Vec<(String, Span)>, String> {
    Ok(wml::child_spans(&xml[span.start..span.end])?
        .into_iter()
        .map(|child| {
            (
                child.name,
                Span {
                    start: span.start + child.span.start,
                    end: span.start + child.span.end,
                },
            )
        })
        .collect())
}

/// Whether the table element `xml` holds another table.
fn nested_table(xml: &str) -> Result<bool, String> {
    let mut reader = Reader::from_str(xml);
    let mut tables = 0usize;
    loop {
        match reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
        {
            Event::Start(element) if element.local_name().as_ref() == b"tbl" => {
                tables += 1;
                if tables > 1 {
                    return Ok(true);
                }
            }
            Event::Eof => return Ok(false),
            _ => {}
        }
    }
}

/// Refuse removing markup that anchors a comment or a note: accepting or
/// making the removal would orphan it.
fn refuse_anchored(xml: &str) -> Result<(), String> {
    match anchored_what(xml)? {
        Some(what) => Err(format!(
            "the rows to remove anchor {what}; delete it first, or remove the rows in Word"
        )),
        None => Ok(()),
    }
}

/// The first comment or note anchor in `xml`, named for a refusal.
fn anchored_what(xml: &str) -> Result<Option<&'static str>, String> {
    let mut reader = Reader::from_str(xml);
    loop {
        match reader
            .read_event()
            .map_err(|error| format!("Invalid WordprocessingML: {error}"))?
        {
            Event::Start(element) | Event::Empty(element) => {
                return Ok(Some(match element.local_name().as_ref() {
                    b"commentRangeStart" | b"commentRangeEnd" | b"commentReference" => "a comment",
                    b"footnoteReference" => "a footnote reference",
                    b"endnoteReference" => "an endnote reference",
                    _ => continue,
                }));
            }
            Event::Eof => return Ok(None),
            _ => {}
        }
    }
}

/// The paragraphs a cloned row holds: one per cell.
fn cell_count(row: &str) -> Result<usize, String> {
    Ok(wml::child_spans(row)?
        .iter()
        .filter(|child| child.name == "tc")
        .count())
}

/// `element`'s inner children, minus the named ones, as XML.
fn kept_children(element: &str, drop: &[&str]) -> Result<String, String> {
    if element.ends_with("/>") {
        return Ok(String::new());
    }
    Ok(wml::child_spans(element)?
        .into_iter()
        .filter(|child| !drop.contains(&child.name.as_str()))
        .map(|child| &element[child.span.start..child.span.end])
        .collect())
}

/// A new empty row shaped like `source`: its row-property exceptions, row
/// properties and each cell's properties (a vertical merge aside, which a
/// new row never continues), one empty paragraph per cell formatted like the
/// cell's first paragraph. Tracked, the row and each paragraph mark are
/// insertions, as Word writes them.
fn cloned_row(source: &str, tracked: Option<(&Actor<'_>, &mut usize)>) -> Result<String, String> {
    let mut tracked = tracked;
    let children = wml::child_spans(source)?;
    let child = |name: &str| {
        children
            .iter()
            .find(|child| child.name == name)
            .map(|child| &source[child.span.start..child.span.end])
    };
    let mut out = format!(r#"<w:tr xmlns:w="{WML_NAMESPACE}">"#);
    if let Some(exceptions) = child("tblPrEx") {
        let kept = kept_children(exceptions, &["tblPrExChange"])?;
        if !kept.is_empty() {
            out.push_str(&format!("<w:tblPrEx>{kept}</w:tblPrEx>"));
        }
    }
    let mut row_properties = child("trPr")
        .map(|properties| kept_children(properties, &["ins", "del", "trPrChange"]))
        .transpose()?
        .unwrap_or_default();
    if let Some((actor, next_id)) = tracked.as_mut() {
        row_properties.push_str(&empty_mark("ins", actor, next_id));
    }
    if !row_properties.is_empty() {
        out.push_str(&format!("<w:trPr>{row_properties}</w:trPr>"));
    }
    for cell in children.iter().filter(|child| child.name == "tc") {
        let cell = &source[cell.span.start..cell.span.end];
        let blocks = wml::child_spans(cell)?;
        out.push_str("<w:tc>");
        if let Some(properties) = blocks.iter().find(|block| block.name == "tcPr") {
            let kept = kept_children(
                &cell[properties.span.start..properties.span.end],
                &["vMerge", "cellIns", "cellDel", "cellMerge", "tcPrChange"],
            )?;
            if !kept.is_empty() {
                out.push_str(&format!("<w:tcPr>{kept}</w:tcPr>"));
            }
        }
        let mark = tracked
            .as_mut()
            .map(|(actor, next_id)| empty_mark("ins", actor, next_id))
            .unwrap_or_default();
        out.push_str(&empty_paragraph(cell, &mark)?);
        out.push_str("</w:tc>");
    }
    out.push_str("</w:tr>");
    Ok(out)
}

/// One empty paragraph formatted like the first paragraph of `cell`: its
/// `w:pPr` (without section or history) and, as its mark's formatting, that
/// paragraph's mark face or first plain run's, after `mark` (a tracked
/// insertion of the mark, or nothing).
fn empty_paragraph(cell: &str, mark: &str) -> Result<String, String> {
    let first = wml::child_spans(cell)?
        .into_iter()
        .find(|block| block.name == "p")
        .map(|block| &cell[block.span.start..block.span.end]);
    let mut paragraph_properties = match first.and_then(|p| {
        wml::child_spans(p)
            .ok()?
            .into_iter()
            .find(|c| c.name == "pPr")
            .map(|c| (p, c))
    }) {
        Some((p, properties)) => kept_children(
            &p[properties.span.start..properties.span.end],
            &["rPr", "sectPr", "pPrChange"],
        )?,
        None => String::new(),
    };
    let face = first
        .and_then(wml::cloned_paragraph_face)
        .map(|face| kept_children(&face, &[]))
        .transpose()?
        .unwrap_or_default();
    if !face.is_empty() || !mark.is_empty() {
        paragraph_properties.push_str(&format!("<w:rPr>{mark}{face}</w:rPr>"));
    }
    Ok(if paragraph_properties.is_empty() {
        "<w:p></w:p>".to_string()
    } else {
        format!("<w:p><w:pPr>{paragraph_properties}</w:pPr></w:p>")
    })
}

/// A self-closing `w:ins`/`w:del` by `actor`, taking the next id.
fn empty_mark(tag: &str, actor: &Actor<'_>, next_id: &mut usize) -> String {
    let mark = wml::change_open(tag, actor, *next_id).replacen('>', "/>", 1);
    *next_id += 1;
    mark
}

/// The row's own tracked insertion or deletion (`w:trPr/w:ins|w:del`).
fn row_mark(row: &str) -> Result<RowMark, String> {
    let Some(properties) = wml::child_spans(row)?
        .into_iter()
        .find(|child| child.name == "trPr")
    else {
        return Ok(None);
    };
    let properties = &row[properties.span.start..properties.span.end];
    if properties.ends_with("/>") {
        return Ok(None);
    }
    wml::child_spans(properties)?
        .into_iter()
        .find(|child| matches!(child.name.as_str(), "ins" | "del"))
        .map(|child| {
            let kind = if child.name == "ins" {
                DocxChangeKind::Inserted
            } else {
                DocxChangeKind::Deleted
            };
            let author =
                wml::attribute_of(&properties[child.span.start..child.span.end], b"author")?;
            Ok((kind, author))
        })
        .transpose()
}

/// `row` as a tracked deletion by `actor`: `w:del` in its row properties,
/// and every cell paragraph deleted as `delete_paragraph` records one.
fn deleted_row(row: &str, actor: &Actor<'_>, next_id: &mut usize) -> Result<String, String> {
    if let Some((kind, _)) = row_mark(row)? {
        return Err(format!(
            "a row to delete is already a tracked {}; accept or reject it first",
            if kind == DocxChangeKind::Inserted {
                "insertion"
            } else {
                "deletion"
            }
        ));
    }
    let children = wml::child_spans(row)?;
    let mark = empty_mark("del", actor, next_id);
    let mut out = String::with_capacity(row.len() + 256);
    let mut cursor = wml::open_tag_end(row);
    out.push_str(&row[..cursor]);
    let properties = children.iter().find(|child| child.name == "trPr");
    if properties.is_none() {
        // CT_Row: w:tblPrEx, then w:trPr, then the cells.
        let at = children
            .iter()
            .find(|child| child.name == "tblPrEx")
            .map_or(cursor, |child| child.span.end);
        out.push_str(&row[cursor..at]);
        out.push_str(&format!("<w:trPr>{mark}</w:trPr>"));
        cursor = at;
    }
    for child in &children {
        match child.name.as_str() {
            "trPr" => {
                out.push_str(&row[cursor..child.span.start]);
                out.push_str(&with_row_mark(
                    &row[child.span.start..child.span.end],
                    &mark,
                )?);
                cursor = child.span.end;
            }
            "tc" => {
                let cell = &row[child.span.start..child.span.end];
                out.push_str(&row[cursor..child.span.start]);
                let mut inner = wml::open_tag_end(cell);
                out.push_str(&cell[..inner]);
                for block in wml::child_spans(cell)? {
                    out.push_str(&cell[inner..block.span.start]);
                    let xml = &cell[block.span.start..block.span.end];
                    match block.name.as_str() {
                        "p" if wml::contains_nested_paragraphs(xml)? => {
                            return Err(
                                "a row to delete holds a text box; delete it untracked or in Word"
                                    .into(),
                            )
                        }
                        // Word's empty `<w:p/>` takes its mark deletion
                        // like any paragraph, opened to hold it.
                        "p" => out.push_str(&wml::delete_paragraph_tracked(
                            &wml::opened(xml),
                            actor,
                            next_id,
                        )?),
                        "tcPr" | "bookmarkStart" | "bookmarkEnd" | "proofErr" | "permStart"
                        | "permEnd" => out.push_str(xml),
                        other => {
                            return Err(format!(
                                "a row to delete holds a w:{other} in a cell, which a tracked \
                                 deletion cannot record; delete it untracked or in Word"
                            ))
                        }
                    }
                    inner = block.span.end;
                }
                out.push_str(&cell[inner..]);
                cursor = child.span.end;
            }
            _ => {}
        }
    }
    out.push_str(&row[cursor..]);
    Ok(out)
}

/// `properties` (a `w:trPr`) with `mark` after its formatting and before a
/// `w:trPrChange`, as CT_TrPr orders them.
fn with_row_mark(properties: &str, mark: &str) -> Result<String, String> {
    if properties.ends_with("/>") {
        return Ok(format!("<w:trPr>{mark}</w:trPr>"));
    }
    let at = wml::child_spans(properties)?
        .into_iter()
        .find(|child| child.name == "trPrChange")
        .map_or_else(
            || wml::close_tag_start(properties),
            |child| child.span.start,
        );
    Ok(format!("{}{mark}{}", &properties[..at], &properties[at..]))
}

/// `row` repeating as a header row (`header`) or not. CT_TrPrBase is a
/// choice, so the flag may go anywhere before the row's own revisions.
fn with_header_flag(row: &str, header: bool) -> Result<String, String> {
    let children = wml::child_spans(row)?;
    let Some(properties) = children.iter().find(|child| child.name == "trPr") else {
        if !header {
            return Ok(row.to_string());
        }
        let at = children
            .iter()
            .find(|child| child.name == "tblPrEx")
            .map_or_else(|| wml::open_tag_end(row), |child| child.span.end);
        return Ok(format!(
            "{}<w:trPr><w:tblHeader/></w:trPr>{}",
            &row[..at],
            &row[at..]
        ));
    };
    let xml = &row[properties.span.start..properties.span.end];
    let mut rebuilt = String::new();
    if xml.ends_with("/>") {
        if header {
            rebuilt.push_str("<w:trPr><w:tblHeader/></w:trPr>");
        } else {
            rebuilt.push_str(xml);
        }
    } else {
        let open = wml::open_tag_end(xml);
        rebuilt.push_str(&xml[..open]);
        let parts = wml::child_spans(xml)?;
        let mut placed = !header;
        let mut cursor = open;
        for part in &parts {
            rebuilt.push_str(&xml[cursor..part.span.start]);
            cursor = part.span.end;
            if part.name == "tblHeader" {
                continue;
            }
            if !placed && matches!(part.name.as_str(), "ins" | "del" | "trPrChange") {
                rebuilt.push_str("<w:tblHeader/>");
                placed = true;
            }
            rebuilt.push_str(&xml[part.span.start..part.span.end]);
        }
        let close = wml::close_tag_start(xml);
        rebuilt.push_str(&xml[cursor..close]);
        if !placed {
            rebuilt.push_str("<w:tblHeader/>");
        }
        rebuilt.push_str(&xml[close..]);
    }
    Ok(format!(
        "{}{rebuilt}{}",
        &row[..properties.span.start],
        &row[properties.span.end..]
    ))
}

/// The table with its grid set to `widths`, a fixed `w:tblW` set to their
/// sum, and each cell's `w:tcW` set to the widths of the columns it spans
/// (after the row's `w:gridBefore`). A row that does not cover the grid
/// exactly is refused: its cells cannot be given widths that agree.
fn with_widths(table: &str, widths: &[u32]) -> Result<String, String> {
    let children = wml::child_spans(table)?;
    let mut out = String::with_capacity(table.len() + 256);
    let mut cursor = 0;
    let mut row_number = 0;
    for child in &children {
        let xml = &table[child.span.start..child.span.end];
        let replacement = match child.name.as_str() {
            "tblPr" => with_table_width(xml, widths.iter().sum())?,
            "tblGrid" => {
                let history = kept_children(xml, &["gridCol"])?;
                let columns: String = widths
                    .iter()
                    .map(|width| format!(r#"<w:gridCol w:w="{width}"/>"#))
                    .collect();
                format!("<w:tblGrid>{columns}{history}</w:tblGrid>")
            }
            "tr" => {
                row_number += 1;
                row_with_widths(xml, widths, row_number)?
            }
            _ => continue,
        };
        out.push_str(&table[cursor..child.span.start]);
        out.push_str(&replacement);
        cursor = child.span.end;
    }
    out.push_str(&table[cursor..]);
    Ok(out)
}

/// A `w:tblPr` whose `w:tblW`, when fixed (`dxa`), is `total`.
fn with_table_width(properties: &str, total: u32) -> Result<String, String> {
    let Some(width) = wml::child_spans(properties)?
        .into_iter()
        .find(|child| child.name == "tblW")
    else {
        return Ok(properties.to_string());
    };
    let xml = &properties[width.span.start..width.span.end];
    if wml::attribute_of(xml, b"type")?.as_deref() != Some("dxa") {
        return Ok(properties.to_string());
    }
    Ok(format!(
        r#"{}<w:tblW w:w="{total}" w:type="dxa"/>{}"#,
        &properties[..width.span.start],
        &properties[width.span.end..]
    ))
}

/// A row's `w:gridBefore` or `w:gridAfter` (`name`): grid columns it leaves
/// empty before its first cell or after its last. 0 when absent.
fn grid_offset(row: &str, children: &[wml::Child], name: &str) -> Result<usize, String> {
    let Some(properties) = children.iter().find(|child| child.name == "trPr") else {
        return Ok(0);
    };
    let properties = &row[properties.span.start..properties.span.end];
    if properties.ends_with("/>") {
        return Ok(0);
    }
    Ok(wml::child_spans(properties)?
        .into_iter()
        .find(|child| child.name == name)
        .map(|child| wml::attribute_of(&properties[child.span.start..child.span.end], b"val"))
        .transpose()?
        .flatten()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0))
}

fn row_with_widths(row: &str, widths: &[u32], number: usize) -> Result<String, String> {
    let children = wml::child_spans(row)?;
    let grid_value = |name: &str| grid_offset(row, &children, name);
    // The grid values come from the file: saturate, so a crafted count
    // reads as a row that does not cover the grid instead of overflowing.
    let mut column = grid_value("gridBefore")?;
    let mut out = String::with_capacity(row.len() + 64);
    let mut cursor = 0;
    for child in children.iter().filter(|child| child.name == "tc") {
        let cell = &row[child.span.start..child.span.end];
        let span = cell_span(cell)?;
        let width: u32 = widths
            .get(column..column.saturating_add(span))
            .map_or(0, |w| w.iter().sum());
        column = column.saturating_add(span);
        if column > widths.len() {
            break;
        }
        out.push_str(&row[cursor..child.span.start]);
        out.push_str(&cell_with_width(cell, width)?);
        cursor = child.span.end;
    }
    let covered = column.saturating_add(grid_value("gridAfter")?);
    if covered != widths.len() {
        return Err(format!(
            "row {number} covers {covered} grid columns but the table grid has {}; its merged \
             cells do not match the grid, so widths cannot be set here; use Word",
            widths.len()
        ));
    }
    out.push_str(&row[cursor..]);
    Ok(out)
}

/// A cell's `w:gridSpan` (1 when absent), ignoring its change history.
fn cell_span(cell: &str) -> Result<usize, String> {
    let Some(properties) = wml::child_spans(cell)?
        .into_iter()
        .find(|child| child.name == "tcPr")
    else {
        return Ok(1);
    };
    let properties = &cell[properties.span.start..properties.span.end];
    if properties.ends_with("/>") {
        return Ok(1);
    }
    Ok(wml::child_spans(properties)?
        .into_iter()
        .find(|child| child.name == "gridSpan")
        .map(|child| wml::attribute_of(&properties[child.span.start..child.span.end], b"val"))
        .transpose()?
        .flatten()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(1))
}

/// A cell whose `w:tcW` is `width` twips. CT_TcPr puts `w:tcW` after an
/// optional `w:cnfStyle` and before everything else.
fn cell_with_width(cell: &str, width: u32) -> Result<String, String> {
    let tag = format!(r#"<w:tcW w:w="{width}" w:type="dxa"/>"#);
    let children = wml::child_spans(cell)?;
    let Some(properties) = children.iter().find(|child| child.name == "tcPr") else {
        let at = wml::open_tag_end(cell);
        return Ok(format!(
            "{}<w:tcPr>{tag}</w:tcPr>{}",
            &cell[..at],
            &cell[at..]
        ));
    };
    let xml = &cell[properties.span.start..properties.span.end];
    let rebuilt = if xml.ends_with("/>") {
        format!("<w:tcPr>{tag}</w:tcPr>")
    } else {
        let parts = wml::child_spans(xml)?;
        let (replace, at) = match parts.iter().find(|part| part.name == "tcW") {
            Some(existing) => (Some(existing.span), existing.span.start),
            None => (
                None,
                parts
                    .iter()
                    .find(|part| part.name == "cnfStyle")
                    .map_or_else(|| wml::open_tag_end(xml), |part| part.span.end),
            ),
        };
        let end = replace.map_or(at, |span| span.end);
        format!("{}{tag}{}", &xml[..at], &xml[end..])
    };
    Ok(format!(
        "{}{rebuilt}{}",
        &cell[..properties.span.start],
        &cell[properties.span.end..]
    ))
}

/// Whether deleting the table at `table` leaves two tables side by side
/// (Word would merge them on save) or a body without a paragraph.
fn needs_separator(xml: &str, table: Span) -> Result<bool, String> {
    let body = wml::child_spans(xml)?
        .into_iter()
        .find(|child| child.name == "body")
        .ok_or("the main document part has no w:body")?;
    let children = children_at(xml, body.span)?;
    let index = children
        .iter()
        .position(|(_, span)| *span == table)
        .ok_or("the table is not a body child")?;
    let before = index.checked_sub(1).map(|i| children[i].0.as_str());
    let after = children.get(index + 1).map(|(name, _)| name.as_str());
    let paragraphs_left = children
        .iter()
        .enumerate()
        .any(|(i, (name, _))| i != index && name == "p");
    Ok((before == Some("tbl") && after == Some("tbl")) || !paragraphs_left)
}

/// Check a step's promise against the reopened document.
pub(super) fn check(
    expectation: &TableExpectation,
    reopened: &DocxDescriptor,
    package: &Result<super::package::Package, String>,
    part: &str,
) -> (bool, Option<DocxAnchor>, String) {
    let (action, part_ordinal, promise) = match expectation {
        TableExpectation::Gone {
            expected_count,
            expected_tables,
        } => {
            let count = reopened
                .paragraphs
                .iter()
                .filter(|paragraph| paragraph.anchor.part == part)
                .count();
            let tables = reopened
                .tables
                .iter()
                .filter(|table| table.part == part)
                .count();
            return (
                count == *expected_count && tables == *expected_tables,
                None,
                format!(
                    "table removed; {part} has {count} paragraphs and {tables} tables, expected \
                     {expected_count} and {expected_tables}"
                ),
            );
        }
        TableExpectation::Table {
            action,
            part_ordinal,
            promise,
        } => (*action, *part_ordinal, promise),
    };
    let first = reopened
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == part)
        .nth(part_ordinal);
    let Some(table) = first
        .and_then(|paragraph| paragraph.table_ordinal)
        .and_then(|ordinal| reopened.tables.get(ordinal))
    else {
        return (
            false,
            None,
            format!("{action}: the edited table is missing after save"),
        );
    };
    let anchor = first.map(|paragraph| paragraph.anchor.clone());
    let (detail, problems) = match promise {
        Promise::HeaderRows(count) => (
            format!("{action}: {} header rows", table.header_rows),
            (table.header_rows != *count)
                .then(|| format!("expected {count} header rows"))
                .into_iter()
                .collect(),
        ),
        Promise::Widths(widths) => (
            format!("{action}: grid {:?}", table.column_widths_twips),
            (&table.column_widths_twips != widths)
                .then(|| format!("expected grid {widths:?}"))
                .into_iter()
                .collect(),
        ),
        Promise::Cells { grid, rows } => (
            format!(
                "{action}: {} rows, grid {:?}",
                table.rows.len(),
                table.column_widths_twips
            ),
            cell_problems(reopened, table, grid, rows),
        ),
        Promise::Rows(rows) => {
            let marks = match package
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|package| row_marks(package.xml(part)?, part_ordinal))
            {
                Ok(marks) => marks,
                Err(error) => {
                    return (
                        false,
                        anchor,
                        format!("{action}: the saved table cannot be read: {error}"),
                    )
                }
            };
            let inserted = rows
                .iter()
                .filter(|row| matches!(row.state, RowState::Inserted(_)))
                .count();
            let deleted = rows
                .iter()
                .filter(|row| matches!(row.state, RowState::Deleted(_)))
                .count();
            (
                format!(
                    "{action}: {} rows ({inserted} inserted, {deleted} marked deleted)",
                    table.rows.len()
                ),
                row_problems(reopened, table, rows, &marks),
            )
        }
    };
    if problems.is_empty() {
        return (true, anchor, detail);
    }
    (
        false,
        anchor,
        format!(
            "{detail}; {}; edit this table again in a subsequent transaction",
            problems.join("; ")
        ),
    )
}

/// Where the reopened rows differ from the promised ones.
fn row_problems(
    reopened: &DocxDescriptor,
    table: &super::DocxTable,
    rows: &[RowExpectation],
    marks: &[RowMark],
) -> Vec<String> {
    let mut problems = Vec::new();
    if table.rows.len() != rows.len() || marks.len() != rows.len() {
        problems.push(format!("expected {} rows", rows.len()));
        return problems;
    }
    let by_ordinal = |ordinal: &usize| reopened.paragraphs.get(*ordinal);
    for (index, (row, expected)) in table.rows.iter().zip(rows).enumerate() {
        let spans: Vec<usize> = row.cells.iter().map(|cell| cell.column_span).collect();
        if spans != expected.column_spans {
            problems.push(format!(
                "row {} spans {spans:?}, expected {:?}",
                index + 1,
                expected.column_spans
            ));
        }
        let paragraphs = || {
            row.cells
                .iter()
                .flat_map(|cell| cell.paragraph_ordinals.iter())
                .filter_map(by_ordinal)
        };
        let mark = marks[index].clone();
        let ok = match &expected.state {
            RowState::Kept => true,
            RowState::Inserted(author) => {
                row.cells
                    .iter()
                    .all(|cell| cell.text.is_empty() && cell.vertical_merge.is_none())
                    && match author {
                        None => mark.is_none(),
                        Some(author) => {
                            mark == Some((DocxChangeKind::Inserted, Some(author.clone())))
                                && paragraphs().all(|p| marked(p, DocxChangeKind::Inserted, author))
                        }
                    }
            }
            RowState::Deleted(author) => {
                mark == Some((DocxChangeKind::Deleted, Some(author.clone())))
                    && paragraphs().all(|p| {
                        marked(p, DocxChangeKind::Deleted, author)
                            && p.runs.iter().filter(|run| !run.text.is_empty()).all(|run| {
                                run.change.as_ref().is_some_and(|change| {
                                    change.kind == DocxChangeKind::Deleted
                                        && change.author.as_deref() == Some(author)
                                })
                            })
                    })
            }
        };
        if !ok {
            problems.push(format!(
                "row {} is not {}",
                index + 1,
                match &expected.state {
                    RowState::Kept => "kept".to_string(),
                    RowState::Inserted(None) => "an empty inserted row".to_string(),
                    RowState::Inserted(Some(author)) =>
                        format!("an empty row inserted by {author}"),
                    RowState::Deleted(author) => format!("a row deleted by {author}"),
                }
            ));
        }
    }
    problems
}

/// Where the reopened grid and cells differ from a column or merge edit's
/// promise.
fn cell_problems(
    reopened: &DocxDescriptor,
    table: &super::DocxTable,
    grid: &[u32],
    rows: &[Vec<CellExpectation>],
) -> Vec<String> {
    let mut problems = Vec::new();
    if table.column_widths_twips != grid {
        problems.push(format!("expected grid {grid:?}"));
    }
    if table.rows.len() != rows.len() {
        problems.push(format!("expected {} rows", rows.len()));
        return problems;
    }
    let merge = |merge: Option<DocxVerticalMerge>| match merge {
        None => "",
        Some(DocxVerticalMerge::Restart) => " restart",
        Some(DocxVerticalMerge::Continue) => " continue",
    };
    for (index, (row, expected)) in table.rows.iter().zip(rows).enumerate() {
        let read: Vec<String> = row
            .cells
            .iter()
            .map(|cell| format!("{}{}", cell.column_span, merge(cell.vertical_merge)))
            .collect();
        let wanted: Vec<String> = expected
            .iter()
            .map(|cell| format!("{}{}", cell.span, merge(cell.merge)))
            .collect();
        if read != wanted {
            problems.push(format!(
                "row {} spans [{}], expected [{}]",
                index + 1,
                read.join(", "),
                wanted.join(", ")
            ));
            continue;
        }
        for (column, (cell, want)) in row.cells.iter().zip(expected).enumerate() {
            let Some(paragraphs) = &want.paragraphs else {
                continue;
            };
            let texts: Vec<&str> = cell
                .paragraph_ordinals
                .iter()
                .filter_map(|ordinal| reopened.paragraphs.get(*ordinal))
                .map(|paragraph| paragraph.text.as_str())
                .collect();
            if texts != *paragraphs {
                problems.push(format!(
                    "row {} cell {} reads {texts:?}, expected {paragraphs:?}",
                    index + 1,
                    column + 1
                ));
            }
        }
    }
    problems
}

fn marked(paragraph: &DocxParagraph, kind: DocxChangeKind, author: &str) -> bool {
    paragraph
        .mark_change
        .as_ref()
        .is_some_and(|change| change.kind == kind && change.author.as_deref() == Some(author))
}

/// Each row's own tracked mark in the body table holding the paragraph at
/// `part_ordinal`: kind and author.
fn row_marks(xml: &str, part_ordinal: usize) -> Result<Vec<RowMark>, String> {
    site(xml, part_ordinal)?
        .rows
        .iter()
        .map(|span| row_mark(&xml[span.start..span.end]))
        .collect()
}

#[path = "table_grid.rs"]
mod grid;

#[cfg(test)]
#[path = "table_edit_tests.rs"]
mod tests;
