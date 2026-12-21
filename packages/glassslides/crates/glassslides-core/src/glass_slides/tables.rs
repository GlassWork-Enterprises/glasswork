//! Tables: a graphic frame's `a:tbl`, read into its grid of cells, which
//! the preview draws and `set_table_cell_text` edits one cell at a time.
//!
//! A cell's text resolves like a text box's (its own list style, then the
//! master's other text style and the presentation's default). Table styles
//! (`tableStyleId`) are not applied: a cell shows only its own fill and
//! borders, text formatting from the table style is not drawn, and warnings
//! say so. In a table with a style, a text colour the cell does not set
//! itself is unresolved, since the style's would win over the master's. A table the reader cannot map onto its grid, or one past
//! `MAX_TABLE_CELLS`, stays a retained table with a warning saying why.
use super::limits::MAX_TABLE_CELLS;
use super::xml::Element;
use super::{
    emu, read_paragraphs, ShapeSource, SlideParagraph, SlideTextAnchor, SlideTextAutofit,
    SlideTextBody, SlideTextColorSource, UNRESOLVED_TEXT_COLOR,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// A table's grid: its columns and its rows of cells.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideTable {
    /// Each grid column's width in points (`a:gridCol`), left to right. The
    /// preview places columns by these, from the frame's left edge.
    pub columns: Vec<f64>,
    pub rows: Vec<SlideTableRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideTableRow {
    /// The stored height in points (`a:tr h`). PowerPoint and LibreOffice
    /// grow a row whose text needs more room; the preview keeps the stored
    /// height and warns when text overflows it.
    pub height: f64,
    /// One cell per grid column, merged ones included.
    pub cells: Vec<SlideTableCell>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideTableCell {
    /// Grid columns and rows the cell covers from its slot (`gridSpan`,
    /// `rowSpan`), each at least 1. A merged cell's own spans are ignored.
    pub grid_span: u32,
    pub row_span: u32,
    /// Another cell's span covers this slot (a merge continuation, marked
    /// `hMerge` or `vMerge` by PowerPoint): it is not drawn, and the text
    /// it keeps is hidden.
    pub merged: bool,
    /// Where the cell's text sits: insets from its margins (`marL`, `marR`,
    /// `marT`, `marB`) and its vertical anchor. Cell text always wraps and
    /// never autofits.
    pub text_body: SlideTextBody,
    pub paragraphs: Vec<SlideParagraph>,
    /// The cell's own solid fill as `#RRGGBB`; `None` without one, for
    /// `noFill`, and for other fills, which warn.
    pub fill: Option<String>,
    pub borders: SlideTableBorders,
    /// `set_table_cell_text` can rewrite this cell: it is not merged, it
    /// sits on a slide (not in layout or master artwork or a group), and its
    /// text holds no field or hyperlink a plain-text rewrite would drop.
    pub editable_text: bool,
}

impl SlideTableCell {
    /// The cell's text: its runs, paragraphs joined by line feeds.
    pub fn text(&self) -> String {
        self.paragraphs
            .iter()
            .map(|paragraph| {
                paragraph
                    .runs
                    .iter()
                    .map(|run| run.text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// A cell's own edges (`lnL`, `lnR`, `lnT`, `lnB`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideTableBorders {
    pub left: SlideTableBorder,
    pub right: SlideTableBorder,
    pub top: SlideTableBorder,
    pub bottom: SlideTableBorder,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideTableBorder {
    pub kind: SlideTableBorderKind,
    /// `#RRGGBB`, exactly when `kind` is `solid`.
    pub color: Option<String>,
    /// Points; 1 when a solid edge stores no width, 0 unless `kind` is
    /// `solid`.
    pub width: f64,
}

/// What a cell edge draws. `unset` and `unsupported` edges preview as thin
/// grey lines, with a warning, so the grid stays visible.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlideTableBorderKind {
    /// The cell does not set the edge's line; a table style may.
    Unset,
    /// `a:noFill`: no line.
    None,
    /// A solid line in a colour the preview resolves.
    Solid,
    /// A gradient or pattern line, or a colour the preview cannot resolve.
    Unsupported,
}

/// The frame's `a:tbl` read into cells, with the warnings it adds; the
/// reason, when it cannot be, that the table stays retained. Why cell text
/// colours were not resolved goes into `unresolved_colours`.
pub(super) fn read_table(
    source: &ShapeSource,
    frame: &Element,
    name: &str,
    unresolved_colours: &mut BTreeSet<String>,
) -> Result<(SlideTable, Vec<String>), String> {
    let table = frame
        .child("graphic")
        .and_then(|graphic| graphic.child("graphicData"))
        .and_then(|data| data.child("tbl"))
        .ok_or("its frame holds no a:tbl")?;
    let columns = table
        .child("tblGrid")
        .map(|grid| {
            grid.children
                .iter()
                .filter(|node| node.name == "gridCol")
                .map(|column| length(column.attr("w")))
                .collect::<Option<Vec<_>>>()
        })
        .unwrap_or_default()
        .ok_or("a grid column has no readable width")?;
    let row_nodes: Vec<&Element> = table.children.iter().filter(|n| n.name == "tr").collect();
    if columns.is_empty() || row_nodes.is_empty() {
        return Err("it has no grid columns or no rows".into());
    }
    if columns.len().saturating_mul(row_nodes.len()) > MAX_TABLE_CELLS {
        return Err(format!(
            "its {} rows by {} columns exceed the {MAX_TABLE_CELLS}-cell limit",
            row_nodes.len(),
            columns.len()
        ));
    }
    let mut warnings = BTreeSet::new();
    let mut covered = vec![vec![false; columns.len()]; row_nodes.len()];
    let mut rows = Vec::with_capacity(row_nodes.len());
    for (row_index, row) in row_nodes.iter().enumerate() {
        let height = length(row.attr("h")).ok_or("a row has no readable height")?;
        let cell_nodes: Vec<&Element> = row.children.iter().filter(|n| n.name == "tc").collect();
        if cell_nodes.len() != columns.len() {
            return Err(format!(
                "row {} has {} cells for {} grid columns",
                row_index + 1,
                cell_nodes.len(),
                columns.len()
            ));
        }
        let mut cells = Vec::with_capacity(cell_nodes.len());
        for (column_index, cell) in cell_nodes.into_iter().enumerate() {
            let grid_span =
                span(cell.attr("gridSpan")).ok_or("a cell's gridSpan is not a count")?;
            let row_span = span(cell.attr("rowSpan")).ok_or("a cell's rowSpan is not a count")?;
            let merged = covered[row_index][column_index];
            if !merged {
                cover(&mut covered, row_index, column_index, row_span, grid_span)?;
            }
            cells.push(read_cell(
                source,
                cell,
                (grid_span, row_span, merged),
                (name, &mut warnings),
                unresolved_colours,
            ));
        }
        rows.push(SlideTableRow { height, cells });
    }
    let properties = table.child("tblPr");
    if let Some(style) = properties.and_then(|properties| {
        properties
            .child("tableStyleId")
            .map(|id| match id.text.trim() {
                // A style id is a braced GUID; anything else is not quoted.
                guid if is_guid(guid) => format!("table style {guid}"),
                _ => "a table style".to_owned(),
            })
            .or_else(|| {
                properties
                    .child("tableStyle")
                    .map(|_| "an inline table style".to_owned())
            })
    }) {
        warnings.insert(format!(
            "'{name}' uses {style}, which the preview does not apply: its fills, borders and text formatting are not drawn"
        ));
        let runs = rows
            .iter_mut()
            .flat_map(|row| &mut row.cells)
            .flat_map(|cell| &mut cell.paragraphs)
            .flat_map(|paragraph| paragraph.runs.iter_mut().chain(paragraph.mark.as_mut()));
        for run in runs {
            if matches!(
                run.color_source,
                SlideTextColorSource::Master | SlideTextColorSource::Presentation
            ) {
                run.color = UNRESOLVED_TEXT_COLOR.into();
                run.color_source = SlideTextColorSource::Unresolved;
            }
        }
    }
    let unset = rows
        .iter()
        .flat_map(|row| &row.cells)
        .filter(|cell| !cell.merged)
        .flat_map(|cell| {
            let edges = &cell.borders;
            [&edges.left, &edges.right, &edges.top, &edges.bottom]
        })
        .any(|edge| {
            matches!(
                edge.kind,
                SlideTableBorderKind::Unset | SlideTableBorderKind::Unsupported
            )
        });
    if unset {
        warnings.insert(format!(
            "'{name}' has cell edges without a solid line of their own; the preview draws them as thin grey lines"
        ));
    }
    Ok((SlideTable { columns, rows }, warnings.into_iter().collect()))
}

/// `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` in hex digits.
fn is_guid(text: &str) -> bool {
    let Some(inner) = text
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
    else {
        return false;
    };
    let groups: Vec<&str> = inner.split('-').collect();
    groups.iter().map(|group| group.len()).eq([8, 4, 4, 4, 12])
        && groups
            .iter()
            .all(|group| group.chars().all(|ch| ch.is_ascii_hexdigit()))
}

/// A non-negative OOXML length in points.
fn length(value: Option<&str>) -> Option<f64> {
    emu(value).ok().filter(|points| *points >= 0.0)
}

/// A span count: absent is 1; otherwise a whole number of at least 1.
fn span(value: Option<&str>) -> Option<u32> {
    match value {
        None => Some(1),
        Some(value) => value.parse::<u32>().ok().filter(|count| *count >= 1),
    }
}

/// Marks the slots a cell at `row`, `column` spans as covered, the cell's
/// own slot included; refuses a span past the grid or over another cell's.
fn cover(
    covered: &mut [Vec<bool>],
    row: usize,
    column: usize,
    row_span: u32,
    grid_span: u32,
) -> Result<(), String> {
    let (rows, columns) = (covered.len(), covered[row].len());
    let row_end = usize::try_from(row_span)
        .ok()
        .and_then(|span| row.checked_add(span))
        .filter(|end| *end <= rows)
        .ok_or("a merged cell reaches past the last row")?;
    let column_end = usize::try_from(grid_span)
        .ok()
        .and_then(|span| column.checked_add(span))
        .filter(|end| *end <= columns)
        .ok_or("a merged cell reaches past the last column")?;
    for slots in &mut covered[row..row_end] {
        for slot in &mut slots[column..column_end] {
            if *slot {
                return Err("two merged cells overlap".into());
            }
            *slot = true;
        }
    }
    Ok(())
}

fn read_cell(
    source: &ShapeSource,
    cell: &Element,
    (grid_span, row_span, merged): (u32, u32, bool),
    (name, warnings): (&str, &mut BTreeSet<String>),
    unresolved_colours: &mut BTreeSet<String>,
) -> SlideTableCell {
    let properties = cell.child("tcPr");
    let attr = |key| properties.and_then(|properties| properties.attr(key));
    let margin = |key, default_emu: f64| {
        attr(key)
            .and_then(|value| emu(Some(value)).ok())
            .unwrap_or(default_emu / 12700.0)
    };
    let text_body = SlideTextBody {
        left_inset: margin("marL", 91_440.0),
        top_inset: margin("marT", 45_720.0),
        right_inset: margin("marR", 91_440.0),
        bottom_inset: margin("marB", 45_720.0),
        anchor: match attr("anchor") {
            Some("ctr") => SlideTextAnchor::Middle,
            Some("b") => SlideTextAnchor::Bottom,
            _ => SlideTextAnchor::Top,
        },
        wrap: true,
        horizontal_single_column: matches!(attr("vert"), None | Some("horz")),
        autofit: SlideTextAutofit::None,
        font_scale: 100.0,
        line_spacing_reduction: 0.0,
    };
    if !text_body.horizontal_single_column {
        warnings.insert(format!(
            "'{name}' has a cell with vertical text, which previews horizontally"
        ));
    }
    let mut edge = |key| {
        border(
            source,
            properties.and_then(|p| p.child(key)),
            (name, warnings),
        )
    };
    let borders = SlideTableBorders {
        left: edge("lnL"),
        right: edge("lnR"),
        top: edge("lnT"),
        bottom: edge("lnB"),
    };
    let diagonal = properties.is_some_and(|properties| {
        ["lnTlToBr", "lnBlToTr"].iter().any(|key| {
            properties
                .child(key)
                .is_some_and(|line| line.child("noFill").is_none())
        })
    });
    if diagonal {
        warnings.insert(format!(
            "'{name}' has a cell diagonal line the preview does not draw"
        ));
    }
    let fill = properties.and_then(|properties| {
        properties
            .children
            .iter()
            .find_map(|child| match child.name.as_str() {
                "solidFill" => source
                    .palette
                    .fill_colour(child)
                    .map_err(|reason| {
                        warnings.insert(format!(
                            "'{name}' has a cell fill the preview does not draw ({reason})"
                        ))
                    })
                    .ok(),
                "gradFill" | "blipFill" | "pattFill" | "grpFill" => {
                    warnings.insert(format!(
                        "'{name}' has a cell {} fill the preview does not draw",
                        match child.name.as_str() {
                            "gradFill" => "gradient",
                            "blipFill" => "picture",
                            "pattFill" => "pattern",
                            _ => "group",
                        }
                    ));
                    None
                }
                _ => None,
            })
    });
    let paragraphs = read_paragraphs(
        cell,
        &source.styles.shape(cell),
        (&source.palette, source.rels),
        unresolved_colours,
    );
    let linked = paragraphs
        .iter()
        .flat_map(|paragraph| &paragraph.runs)
        .any(|run| run.hyperlink.is_some());
    SlideTableCell {
        grid_span,
        row_span,
        merged,
        text_body,
        editable_text: !merged && !source.read_only() && !linked && cell.first("fld").is_none(),
        paragraphs,
        fill,
        borders,
    }
}

/// One cell edge's line (`a:lnL` and its siblings).
fn border(
    source: &ShapeSource,
    line: Option<&Element>,
    (name, warnings): (&str, &mut BTreeSet<String>),
) -> SlideTableBorder {
    let border = |kind, color, width| SlideTableBorder { kind, color, width };
    let Some(line) = line else {
        return border(SlideTableBorderKind::Unset, None, 0.0);
    };
    let fill = line.children.iter().find(|child| {
        matches!(
            child.name.as_str(),
            "noFill" | "solidFill" | "gradFill" | "pattFill"
        )
    });
    match fill.map(|fill| (fill.name.as_str(), fill)) {
        None => border(SlideTableBorderKind::Unset, None, 0.0),
        Some(("noFill", _)) => border(SlideTableBorderKind::None, None, 0.0),
        Some(("solidFill", fill)) => match source.palette.fill_colour(fill) {
            Ok(color) => {
                let dashed = line.child("custDash").is_some()
                    || line
                        .child("prstDash")
                        .is_some_and(|dash| dash.attr("val").unwrap_or("solid") != "solid");
                let compound = line.attr("cmpd").is_some_and(|cmpd| cmpd != "sng");
                if dashed || compound {
                    warnings.insert(format!(
                        "'{name}' has a dashed or double cell edge the preview draws as a single solid line"
                    ));
                }
                border(
                    SlideTableBorderKind::Solid,
                    Some(color),
                    length(line.attr("w")).unwrap_or(1.0),
                )
            }
            Err(reason) => {
                warnings.insert(format!(
                    "'{name}' has a cell edge colour the preview does not draw ({reason})"
                ));
                border(SlideTableBorderKind::Unsupported, None, 0.0)
            }
        },
        Some(_) => {
            warnings.insert(format!(
                "'{name}' has a gradient or pattern cell edge the preview does not draw"
            ));
            border(SlideTableBorderKind::Unsupported, None, 0.0)
        }
    }
}
