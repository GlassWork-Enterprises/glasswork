//! `set_table_cell_text` and `insert_table`: one table cell's text,
//! rewritten like `set_text` rewrites a text box, and a new table.
//!
//! The cell is addressed by its zero-based row and grid column, as
//! `SlideShape::table` lists them. Its first paragraph's properties and
//! first run's properties carry over to every new paragraph (see
//! `rewrite_text_body`); a cell without a text body gets one. A merged
//! continuation cell, a cell holding a field or a hyperlink, and anything
//! but a table the reader maps onto its grid refuse, so nothing is dropped.
//!
//! A new table goes on top of the slide in a graphic frame of its own at
//! the requested box (see `authoring::insert`), named "Table" and its id.
//! Its columns share the box's width and its rows its height, each within
//! one EMU of the others; every cell holds its text, one paragraph per
//! line, with no formatting of its own. It names PowerPoint's default
//! table style, Medium Style 2 - Accent 1, by id, as PowerPoint does for a
//! table it inserts, with banded rows and, when `header` is set, a styled
//! first row. PowerPoint and LibreOffice know that style without a
//! definition in the package; the preview does not apply table styles, and
//! the reader's warning says so. Nothing else is added to the package.
use super::authoring::{added_shape, insert, placed, validate_box, Element};
use super::geometry::emu;
use super::patch::{shape_node, sibling_name, with_first_child, ApplyContext};
use super::text::{rewrite_text_body, validate_text};
use super::{find_slide, OpOutcome};
use crate::glass_slides::limits::{MAX_TABLE_CELLS, MAX_TEXT_BYTES};
use crate::glass_slides::{
    follow_text_colour_warning, xml, Package, SlideRect, SlideShape, SlideTable,
    SlideTableBorderKind, SlideTableCell, SlidesAnchor, SlidesDocument, SlidesError,
    SlidesErrorKind, LIMITS,
};

/// The table style a new table names: PowerPoint's default for a table it
/// inserts, "Medium Style 2 - Accent 1", which PowerPoint and LibreOffice
/// build in.
const DEFAULT_TABLE_STYLE: &str = "{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}";

/// The `a:graphicData` URI of a graphic frame holding a table.
const TABLE_URI: &str = "http://schemas.openxmlformats.org/drawingml/2006/table";

/// Where `set_table_cell_text` writes: a zero-based row and grid column.
pub(super) struct CellText<'a> {
    pub row: usize,
    pub column: usize,
    pub text: &'a str,
}

fn refused(message: impl Into<String>) -> SlidesError {
    SlidesError::new(SlidesErrorKind::RefusedEdit, message)
}

/// The table and the addressed cell, or why the cell cannot be rewritten.
fn editable_cell<'a>(
    shape: &'a SlideShape,
    edit: &CellText,
) -> Result<&'a SlideTableCell, SlidesError> {
    let table = shape.table.as_ref().filter(|_| shape.kind == "table").ok_or_else(|| {
        refused(format!(
            "'{}' is not a table the engine reads into cells (kind `table`); set_table_cell_text needs one",
            shape.name
        ))
    })?;
    let cell = table
        .rows
        .get(edit.row)
        .and_then(|row| row.cells.get(edit.column))
        .ok_or_else(|| {
            refused(format!(
                "'{}' has {} rows and {} columns; row {} and column {} are zero-based and must lie inside it",
                shape.name,
                table.rows.len(),
                table.columns.len(),
                edit.row,
                edit.column
            ))
        })?;
    if cell.merged {
        let owner = merge_owner(table, edit.row, edit.column)
            .map(|(row, column)| format!("; its text is in row {row}, column {column}"))
            .unwrap_or_default();
        return Err(refused(format!(
            "Row {}, column {} of '{}' is covered by a merged cell{owner}",
            edit.row, edit.column, shape.name
        )));
    }
    if !cell.editable_text {
        return Err(refused(format!(
            "Row {}, column {} of '{}' holds a field or hyperlink, which a plain-text rewrite would drop",
            edit.row, edit.column, shape.name
        )));
    }
    Ok(cell)
}

/// The zero-based row and column of the unmerged cell whose span covers
/// `row`, `column`.
fn merge_owner(table: &SlideTable, row: usize, column: usize) -> Option<(usize, usize)> {
    table
        .rows
        .iter()
        .enumerate()
        .take(row + 1)
        .find_map(|(r, cells)| {
            cells
                .cells
                .iter()
                .enumerate()
                .take(column + 1)
                .find_map(|(c, cell)| {
                    let spans = |start: usize, span: u32, at: usize| {
                        at < start.saturating_add(usize::try_from(span).unwrap_or(usize::MAX))
                    };
                    (!cell.merged
                        && spans(r, cell.row_span, row)
                        && spans(c, cell.grid_span, column))
                    .then_some((r, c))
                })
        })
}

pub(super) fn set_table_cell_text(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
    edit: &CellText,
) -> Result<OpOutcome, SlidesError> {
    let part = &anchor.part;
    find_slide(current, part)?;
    validate_text(edit.text)?;
    let shape = current.shape(anchor)?;
    if editable_cell(shape, edit)?.text() == edit.text {
        // The cell already reads this: a true no-op, left byte-identical.
        return Ok(OpOutcome::Skipped);
    }
    let source = context.package.xml(part)?.to_string();
    let root = xml::parse(&source)?;
    let frame = shape_node(&root, &anchor.shape_id)?;
    // The same path, rows and cells `tables::read_table` read.
    let cell = frame
        .child("graphic")
        .and_then(|graphic| graphic.child("graphicData"))
        .and_then(|data| data.child("tbl"))
        .and_then(|table| {
            table
                .children
                .iter()
                .filter(|n| n.name == "tr")
                .nth(edit.row)
        })
        .and_then(|row| {
            row.children
                .iter()
                .filter(|n| n.name == "tc")
                .nth(edit.column)
        })
        .ok_or_else(|| {
            SlidesError::new(
                SlidesErrorKind::Malformed,
                "The table's XML no longer matches its cells",
            )
        })?;
    let note = format!(
        "row {}, column {} of '{}' rewritten",
        edit.row, edit.column, shape.name
    );
    match cell.child("txBody") {
        Some(body) => {
            let replacement = rewrite_text_body(&source, body, edit.text)?;
            context.splice(part, &source, body.span.clone(), &replacement);
        }
        None => {
            // A text body leads the cell's children (`a:tcPr` follows it).
            let name = |local| sibling_name(&cell.qualified, local);
            let paragraphs: String = edit
                .text
                .split('\n')
                .map(|line| {
                    format!(
                        "<{p}><{r}><{t} xml:space=\"preserve\">{}</{t}></{r}></{p}>",
                        xml::escape(line),
                        p = name("p"),
                        r = name("r"),
                        t = name("t"),
                    )
                })
                .collect();
            let body = format!(
                "<{b}><{pr}/><{ls}/>{paragraphs}</{b}>",
                b = name("txBody"),
                pr = name("bodyPr"),
                ls = name("lstStyle"),
            );
            let replacement = with_first_child(&source, cell, &body)?;
            context.splice(part, &source, cell.span.clone(), &replacement);
        }
    }
    Ok(OpOutcome::noted(part, Some(note)))
}

/// The reopened cell reads the text, and nothing else about the table or
/// its frame changed: the grid, every other cell, and the addressed cell's
/// own properties (spans, margins, anchor, fill and edges). Its paragraphs
/// are taken as reopened; the formatting they carry over is pinned by the
/// unit tests, not checked here.
pub(super) fn verify_set_table_cell_text(
    document: &SlidesDocument,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
    edit: &CellText,
) -> Result<bool, SlidesError> {
    let after = document.shape(anchor)?;
    let Some(cell) = after
        .table
        .as_ref()
        .and_then(|table| table.rows.get(edit.row))
        .and_then(|row| row.cells.get(edit.column))
    else {
        return Ok(false);
    };
    if cell.text() != edit.text {
        return Ok(false);
    }
    let mut expected = current.shape(anchor)?.clone();
    if let Some(slot) = expected
        .table
        .as_mut()
        .and_then(|table| table.rows.get_mut(edit.row))
        .and_then(|row| row.cells.get_mut(edit.column))
    {
        slot.paragraphs = cell.paragraphs.clone();
    }
    // The frame's read-only overview text derives from every cell's text,
    // and its warning naming unresolved text colours from their runs.
    expected.retained_text = after.retained_text.clone();
    follow_text_colour_warning(&mut expected, after);
    if after != &expected {
        return Err(SlidesError::new(
            SlidesErrorKind::VerificationFailed,
            "Table cell edit changed other cells or table properties",
        ));
    }
    Ok(true)
}

// Insert only empty XML, never duplicate embedded content, fields or IDs.
// Splitting the selected dimension keeps the frame and every other size.
pub(super) fn insert_band(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
    index: usize,
    column: bool,
) -> Result<OpOutcome, SlidesError> {
    let part = &anchor.part;
    find_slide(current, part)?;
    let shape = current.shape(anchor)?;
    let table = shape
        .table
        .as_ref()
        .ok_or_else(|| refused("Select a native table"))?;
    if table
        .rows
        .iter()
        .flat_map(|r| &r.cells)
        .any(|c| c.merged || c.grid_span != 1 || c.row_span != 1)
    {
        return Err(refused(
            "Unmerge the table before inserting rows or columns",
        ));
    }
    if (table.rows.len() + usize::from(!column)) * (table.columns.len() + usize::from(column))
        > MAX_TABLE_CELLS
    {
        return Err(refused("The expanded table exceeds the cell limit"));
    }
    let source = context.package.xml(part)?.to_owned();
    let root = xml::parse(&source)?;
    let invalid = || refused("The selected table position is unavailable");
    let tbl = shape_node(&root, &anchor.shape_id)?
        .child("graphic")
        .and_then(|g| g.child("graphicData"))
        .and_then(|d| d.child("tbl"))
        .ok_or_else(invalid)?;
    let rows: Vec<_> = tbl.children.iter().filter(|e| e.name == "tr").collect();
    let (band, attr) = if column {
        (
            tbl.child("tblGrid")
                .and_then(|g| g.children.iter().filter(|e| e.name == "gridCol").nth(index))
                .ok_or_else(invalid)?,
            "w",
        )
    } else {
        (*rows.get(index).ok_or_else(invalid)?, "h")
    };
    let size = band
        .attr(attr)
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(invalid)?;
    let half = std::num::NonZeroU64::new(size / 2)
        .ok_or_else(invalid)?
        .get();
    let updated =
        super::patch::rewrite_attributes(&source, band, &[(attr, (size - half).to_string())])?;
    let ns = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main""#;
    let cell = format!(
        r#"<a:tc {ns}><a:txBody><a:bodyPr/><a:lstStyle/><a:p/></a:txBody><a:tcPr/></a:tc>"#
    );
    let mut output = updated;
    let mut cursor = band.span.end;
    if column {
        output.push_str(&format!(r#"<a:gridCol {ns} w="{}"/>"#, half));
        for row in rows {
            let existing = row
                .children
                .iter()
                .filter(|e| e.name == "tc")
                .nth(index)
                .ok_or_else(invalid)?;
            if existing.span.end <= cursor {
                return Err(invalid());
            }
            output.push_str(&source[cursor..existing.span.end]);
            output.push_str(&cell);
            cursor = existing.span.end;
        }
    } else {
        output.push_str(&format!(
            r#"<a:tr {ns} h="{}">{}</a:tr>"#,
            half,
            cell.repeat(table.columns.len())
        ));
    }
    context.splice(part, &source, band.span.start..cursor, &output);
    let kind = if column { "column" } else { "row" };
    Ok(OpOutcome::noted(
        part,
        Some(format!(
            "Blank {kind} inserted after {index} in '{}'",
            shape.name
        )),
    ))
}

pub(super) fn verify_insert_band(
    document: &SlidesDocument,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
    index: usize,
    column: bool,
) -> Result<bool, SlidesError> {
    let old = current.shape(anchor)?;
    let new = document.shape(anchor)?;
    let (Some(before), Some(after)) = (&old.table, &new.table) else {
        return Ok(false);
    };
    if old.rect != new.rect
        || after.rows.len() != before.rows.len() + usize::from(!column)
        || after.columns.len() != before.columns.len() + usize::from(column)
    {
        return Ok(false);
    }
    let mut restored = after.clone();
    if column {
        for row in &mut restored.rows {
            if !row.cells.remove(index + 1).text().is_empty() {
                return Ok(false);
            }
        }
        let added = restored.columns.remove(index + 1);
        restored.columns[index] += added;
        if emu(restored.columns[index]) != emu(before.columns[index]) {
            return Ok(false);
        }
        restored.columns[index] = before.columns[index];
    } else {
        let added = restored.rows.remove(index + 1);
        if added.cells.iter().any(|cell| !cell.text().is_empty())
            || emu(restored.rows[index].height + added.height) != emu(before.rows[index].height)
        {
            return Ok(false);
        }
        restored.rows[index].height = before.rows[index].height;
    }
    Ok(&restored == before)
}

/// What `insert_table` writes: its box, each row's cell texts, and whether
/// the table style styles the first row as a header.
pub(super) struct NewTable<'a> {
    pub rect: &'a SlideRect,
    pub rows: &'a [Vec<String>],
    pub header: bool,
}

/// A new table's grid in EMU: each column's width and each row's height,
/// the box's width and height shared out so the first ones take the
/// remainder, one EMU each. Refuses a table that is empty, ragged, past
/// the reader's `MAX_TABLE_CELLS`, holding more than `MAX_TEXT_BYTES` of
/// text in all, or so small a column or row gets no EMU at all.
fn new_grid(table: &NewTable) -> Result<(Vec<u64>, Vec<u64>), SlidesError> {
    let columns = table.rows.first().map_or(0, Vec::len);
    if columns == 0 || table.rows.iter().any(|row| row.len() != columns) {
        return Err(refused(
            "A table needs at least one row, and every row the same number of cells, at least one",
        ));
    }
    if table.rows.len().saturating_mul(columns) > MAX_TABLE_CELLS {
        return Err(refused(format!(
            "A table may have at most {MAX_TABLE_CELLS} cells (rows times columns); this one has {} rows by {columns} columns",
            table.rows.len()
        )));
    }
    let mut bytes = 0usize;
    for text in table.rows.iter().flatten() {
        validate_text(text)?;
        bytes = bytes.saturating_add(text.len());
    }
    if bytes > MAX_TEXT_BYTES {
        return Err(refused(format!(
            "A table's cells may hold at most {MAX_TEXT_BYTES} bytes of text in all"
        )));
    }
    let share = |points: f64, count: usize| -> Result<Vec<u64>, SlidesError> {
        // `validate_box` bounds the box, so the product is a small whole
        // number of EMU.
        let total = (points * 12700.0).round() as u64;
        let count = count as u64;
        if total < count {
            return Err(refused(
                "The table's box is too small to give every column and row a width and height",
            ));
        }
        let (each, extra) = (total / count, total % count);
        Ok((0..count).map(|at| each + u64::from(at < extra)).collect())
    };
    Ok((
        share(table.rect.width, columns)?,
        share(table.rect.height, table.rows.len())?,
    ))
}

pub(super) fn insert_table(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    part: &str,
    request: &NewTable,
) -> Result<OpOutcome, SlidesError> {
    find_slide(current, part)?;
    // PowerPoint neither rotates a table nor writes a turned one.
    if request.rect.rotation != 0.0 {
        return Err(refused(
            "A table cannot be rotated: give its box a rotation of 0",
        ));
    }
    validate_box(current, request.rect)?;
    let (widths, heights) = new_grid(request)?;
    let mut name = String::new();
    let outcome = insert(context, part, Element::GraphicFrame, |id, [p, a, _]| {
        name = format!("Table {id}");
        let grid: String = widths
            .iter()
            .map(|width| format!(r#"<{a}gridCol w="{width}"/>"#))
            .collect();
        let rows: String = request
            .rows
            .iter()
            .zip(&heights)
            .map(|(cells, height)| {
                let cells: String = cells
                    .iter()
                    .map(|text| {
                        let paragraphs: String = text
                            .split('\n')
                            .map(|line| match line {
                                "" => format!("<{a}p/>"),
                                line => format!(
                                    "<{a}p><{a}r><{a}t>{}</{a}t></{a}r></{a}p>",
                                    xml::escape(line)
                                ),
                            })
                            .collect();
                        format!("<{a}tc><{a}txBody><{a}bodyPr/><{a}lstStyle/>{paragraphs}</{a}txBody><{a}tcPr/></{a}tc>")
                    })
                    .collect();
                format!(r#"<{a}tr h="{height}">{cells}</{a}tr>"#)
            })
            .collect();
        let header = if request.header {
            r#" firstRow="1""#
        } else {
            ""
        };
        let (x, y) = (emu(request.rect.x), emu(request.rect.y));
        let (cx, cy) = (widths.iter().sum::<u64>(), heights.iter().sum::<u64>());
        (
            name.clone(),
            format!(
                r#"<{p}nvGraphicFramePr><{p}cNvPr id="{id}" name="{name}"/><{p}cNvGraphicFramePr><{a}graphicFrameLocks noGrp="1"/></{p}cNvGraphicFramePr><{p}nvPr/></{p}nvGraphicFramePr><{p}xfrm><{a}off x="{x}" y="{y}"/><{a}ext cx="{cx}" cy="{cy}"/></{p}xfrm><{a}graphic><{a}graphicData uri="{TABLE_URI}"><{a}tbl><{a}tblPr{header} bandRow="1"><{a}tableStyleId>{DEFAULT_TABLE_STYLE}</{a}tableStyleId></{a}tblPr><{a}tblGrid>{grid}</{a}tblGrid>{rows}</{a}tbl></{a}graphicData></{a}graphic>"#
            ),
        )
    })?;
    // Every table on a slide shares its part's XML element budget: refuse
    // the one that passes it here, by name, not when the output reopens.
    xml::parse(context.package.xml(part)?).map_err(|error| {
        SlidesError::new(
            error.kind,
            format!(
                "{name} does not fit in {part}: {}; put fewer or smaller tables on this slide",
                error.message
            ),
        )
    })?;
    Ok(outcome.with_note_suffix(format!(
        ", {} rows by {} columns{} in PowerPoint's default table style, which the preview does not draw",
        heights.len(),
        widths.len(),
        if request.header {
            " with a header row"
        } else {
            ""
        }
    )))
}

/// The reopened slide is the slide as it was plus one table on top, named
/// for its id, at the box asked for: the grid shared out as `new_grid`
/// shares it, every cell unmerged, editable and holding its text with no
/// fill or edge of its own, and the table style, banding and header flag
/// as written.
pub(super) fn verify_insert_table(
    document: &SlidesDocument,
    current: &SlidesDocument,
    part: &str,
    request: &NewTable,
) -> Result<bool, SlidesError> {
    let Some(shape) = added_shape(document, current, part)? else {
        return Ok(false);
    };
    let Some(table) = shape.table.as_ref().filter(|_| shape.kind == "table") else {
        return Ok(false);
    };
    let (widths, heights) = new_grid(request)?;
    // The reader's points are the stored EMU over 12,700, so they convert
    // back to exactly the EMU written.
    let sized = |actual: &[f64], emu: &[u64]| {
        actual.len() == emu.len()
            && actual
                .iter()
                .zip(emu)
                .all(|(points, emu)| (points * 12700.0).round() == *emu as f64)
    };
    let row_heights: Vec<f64> = table.rows.iter().map(|row| row.height).collect();
    let cells = table.rows.len() == request.rows.len()
        && table.rows.iter().zip(request.rows).all(|(row, texts)| {
            row.cells.len() == texts.len()
                && row
                    .cells
                    .iter()
                    .zip(texts)
                    .all(|(cell, text)| plain_cell(cell) && cell.text() == *text)
        });
    Ok(placed(shape, request.rect, "rect")
        && shape.name == format!("Table {}", shape.anchor.shape_id)
        && sized(&table.columns, &widths)
        && sized(&row_heights, &heights)
        && cells
        && table_style(document, &shape.anchor)?
            == Some((request.header, DEFAULT_TABLE_STYLE.to_owned())))
}

/// A cell as `insert_table` writes it: one grid slot, editable, with no
/// fill or edge of its own.
fn plain_cell(cell: &SlideTableCell) -> bool {
    let edges = &cell.borders;
    !cell.merged
        && (cell.grid_span, cell.row_span) == (1, 1)
        && cell.editable_text
        && cell.fill.is_none()
        && [&edges.left, &edges.right, &edges.top, &edges.bottom]
            .iter()
            .all(|edge| edge.kind == SlideTableBorderKind::Unset)
}

/// Whether the table `anchor` names styles its first row, and the style
/// id it names, read from the package; `None` unless its `a:tblPr` holds
/// exactly that flag (when set), `bandRow` and one `a:tableStyleId`.
fn table_style(
    document: &SlidesDocument,
    anchor: &SlidesAnchor,
) -> Result<Option<(bool, String)>, SlidesError> {
    let package = Package::open(document.source_bytes(), LIMITS)?;
    let root = xml::parse(package.xml(&anchor.part)?)?;
    let properties = shape_node(&root, &anchor.shape_id)?
        .child("graphic")
        .and_then(|graphic| graphic.child("graphicData"))
        .and_then(|data| data.child("tbl"))
        .and_then(|table| table.child("tblPr"));
    let Some(properties) = properties else {
        return Ok(None);
    };
    let flags: Vec<(&str, &str)> = properties
        .attrs
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    let header = match flags.as_slice() {
        [("bandRow", "1")] => false,
        [("bandRow", "1"), ("firstRow", "1")] => true,
        _ => return Ok(None),
    };
    Ok(match properties.children.as_slice() {
        [style] if style.name == "tableStyleId" => Some((header, style.text.trim().to_owned())),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::{verify_insert_table, verify_set_table_cell_text, CellText, NewTable};
    use crate::glass_slides::inherit_tests::{report, shape, SLIDE2};
    use crate::glass_slides::structure_tests::{apply, REPORT, SLIDE_1};
    use crate::glass_slides::{
        Package, SlideRect, SlidesDocument, SlidesErrorKind, SlidesOperation, LIMITS,
    };
    use crate::opc_package::{self, PartPatches};

    /// report.pptx with each cell text replaced as `cells` says.
    fn edited(cells: &[(&str, &str)]) -> SlidesDocument {
        let rewrite = |source: &str| {
            cells.iter().fold(source.to_owned(), |xml, (old, new)| {
                xml.replace(&format!("<a:t>{old}</a:t>"), &format!("<a:t>{new}</a:t>"))
            })
        };
        report(&[(SLIDE2, &rewrite)])
    }

    /// The written cell must read the text, and no other cell or table
    /// property may change with it.
    #[test]
    fn a_cell_edit_that_changes_another_cell_or_the_grid_fails_verification() {
        let current = report(&[]);
        let anchor = shape(&current, 1, "Table 2").anchor.clone();
        let edit = CellText {
            row: 1,
            column: 1,
            text: "125",
        };
        let verify = |document: &SlidesDocument| {
            verify_set_table_cell_text(document, &current, &anchor, &edit)
        };
        assert!(verify(&edited(&[("120", "125")])).unwrap());
        assert!(!verify(&edited(&[("120", "126")])).unwrap());
        for other in [
            edited(&[("120", "125"), ("Metric", "Metrics")]),
            report(&[(SLIDE2, &|source: &str| {
                source.replace("<a:t>120</a:t>", "<a:t>125</a:t>").replacen(
                    r#"<a:gridCol w="2286000"/>"#,
                    r#"<a:gridCol w="2743200"/>"#,
                    1,
                )
            })]),
        ] {
            let error = verify(&other).unwrap_err();
            assert_eq!(error.kind, SlidesErrorKind::VerificationFailed, "{error:?}");
        }
    }

    /// `document` with `find` replaced once in slide 1.
    fn tampered(document: &SlidesDocument, find: &str, replace: &str) -> SlidesDocument {
        let package = Package::open(document.source_bytes(), LIMITS).unwrap();
        let xml = package.xml(SLIDE_1).unwrap();
        assert_eq!(xml.matches(find).count(), 1, "{find}");
        let patches: PartPatches = [(
            SLIDE_1.to_owned(),
            Some(xml.replacen(find, replace, 1).into_bytes()),
        )]
        .into_iter()
        .collect();
        SlidesDocument::open(opc_package::save_patched(document.source_bytes(), &patches).unwrap())
            .unwrap()
    }

    /// Verification reads the reopened deck: a deck without the table, or
    /// with its style, flags, grid, a cell, its box or name written
    /// otherwise, or with another object on the slide changed, fails.
    #[test]
    fn a_table_written_otherwise_fails_verification() {
        let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
        let rect = SlideRect {
            x: 72.0,
            y: 120.0,
            width: 432.0,
            height: 90.0,
            rotation: 0.0,
        };
        let rows = vec![
            vec!["Metric".to_owned(), "Q3".to_owned()],
            vec!["Revenue".to_owned(), "120".to_owned()],
        ];
        let request = NewTable {
            rect: &rect,
            rows: &rows,
            header: true,
        };
        let (output, receipt) = apply(
            REPORT,
            vec![SlidesOperation::InsertTable {
                part: SLIDE_1.into(),
                rect,
                rows: rows.clone(),
                header: true,
            }],
        )
        .unwrap();
        assert!(receipt.verification.passed);
        assert!(verify_insert_table(&output, &source, SLIDE_1, &request).unwrap());
        for (index, deck) in [
            source.clone(),
            tampered(&output, r#" firstRow="1""#, ""),
            tampered(&output, r#"bandRow="1""#, r#"bandRow="1" bandCol="1""#),
            tampered(
                &output,
                "{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}",
                "{073A0DAA-6AF3-43AB-8588-CEC1D06C72B9}",
            ),
            tampered(&output, "<a:t>Q3</a:t>", "<a:t>Q4</a:t>"),
            tampered(
                &output,
                r#"<a:gridCol w="2743200"/><a:gridCol w="2743200"/>"#,
                r#"<a:gridCol w="2743201"/><a:gridCol w="2743199"/>"#,
            ),
            tampered(
                &output,
                r#"</a:tr><a:tr h="571500">"#,
                r#"</a:tr><a:tr h="571501">"#,
            ),
            tampered(
                &output,
                r#"<a:off x="914400" y="1524000"/>"#,
                r#"<a:off x="914400" y="1536700"/>"#,
            ),
            tampered(&output, r#"name="Table 6""#, r#"name="Table 7""#),
            tampered(
                &output,
                "<a:tcPr/></a:tc></a:tr></a:tbl>",
                r#"<a:tcPr><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></a:tcPr></a:tc></a:tr></a:tbl>"#,
            ),
            tampered(
                &output,
                "<a:tcPr/></a:tc></a:tr></a:tbl>",
                r#"<a:tcPr><a:lnB w="12700"><a:solidFill><a:srgbClr val="000000"/></a:solidFill></a:lnB></a:tcPr></a:tc></a:tr></a:tbl>"#,
            ),
            tampered(&output, "Revenue increased 12%", "Revenue increased 13%"),
        ]
        .iter()
        .enumerate()
        {
            assert!(
                !verify_insert_table(deck, &source, SLIDE_1, &request).unwrap(),
                "tampered deck {index} passed"
            );
        }
    }
}
