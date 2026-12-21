//! Tables (`tables.rs`): reading a graphic frame's `a:tbl` into its grid of
//! cells, and drawing it.
use super::limits::MAX_TABLE_CELLS;
use super::*;
use crate::opc_package::{save_patched, PartPatches};

const REPORT: &[u8] = include_bytes!("../../fixtures/slides/report.pptx");
const SLIDE2: &str = "ppt/slides/slide2.xml";

/// report.pptx with slide 2's table replaced by `table` (an `a:tbl`).
pub(super) fn with_table(table: &str) -> Vec<u8> {
    let package = Package::open(REPORT, LIMITS).unwrap();
    let source = package.xml(SLIDE2).unwrap();
    let start = source.find("<a:tbl>").unwrap();
    let end = source.find("</a:tbl>").unwrap() + "</a:tbl>".len();
    let rewritten = format!("{}{table}{}", &source[..start], &source[end..]);
    let mut patches = PartPatches::new();
    patches.insert(SLIDE2.into(), Some(rewritten.into_bytes()));
    save_patched(REPORT, &patches).unwrap()
}

pub(super) fn table_shape(document: &SlidesDocument) -> &SlideShape {
    document.descriptor().slides[1]
        .shapes
        .iter()
        .find(|shape| shape.name == "Table 2")
        .unwrap()
}

pub(super) fn texts(table: &SlideTable) -> Vec<Vec<String>> {
    table
        .rows
        .iter()
        .map(|row| row.cells.iter().map(SlideTableCell::text).collect())
        .collect()
}

/// A cell with `attributes` on `a:tc` and `properties` its `a:tcPr`.
pub(super) fn cell(attributes: &str, text: &str, properties: &str) -> String {
    format!(
        r#"<a:tc{attributes}><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US"/><a:t>{text}</a:t></a:r></a:p></a:txBody>{properties}</a:tc>"#
    )
}

pub(super) const NO_PROPERTIES: &str = "<a:tcPr/>";

pub(super) fn row(height: &str, cells: &[String]) -> String {
    format!(r#"<a:tr h="{height}">{}</a:tr>"#, cells.concat())
}

pub(super) fn grid(widths: &[&str], rows: &[String]) -> String {
    let columns: String = widths
        .iter()
        .map(|width| format!(r#"<a:gridCol w="{width}"/>"#))
        .collect();
    format!(
        r#"<a:tbl><a:tblPr/><a:tblGrid>{columns}</a:tblGrid>{}</a:tbl>"#,
        rows.concat()
    )
}

const SOLID_RED_BOTTOM: &str =
    r#"<a:lnB w="25400"><a:solidFill><a:srgbClr val="C00000"/></a:solidFill></a:lnB>"#;

/// Three columns and rows with no table style: a header merged across two
/// columns (its continuation keeps hidden text), a cell merged down two
/// rows, cells' own solid, theme and unsupported fills, solid, absent,
/// removed and unsupported edges, margins and anchors.
pub(super) fn merged_table() -> String {
    let height = "457200";
    grid(
        &["1828800", "1371600", "1371600"],
        &[
            row(
                height,
                &[
                    cell(
                        r#" gridSpan="2""#,
                        "Merged header",
                        &format!(
                            r#"<a:tcPr>{SOLID_RED_BOTTOM}<a:solidFill><a:srgbClr val="1F497D"/></a:solidFill></a:tcPr>"#
                        ),
                    ),
                    cell(r#" hMerge="1""#, "Hidden", NO_PROPERTIES),
                    cell(
                        "",
                        "Right",
                        r#"<a:tcPr anchor="ctr"><a:solidFill><a:schemeClr val="accent2"/></a:solidFill></a:tcPr>"#,
                    ),
                ],
            ),
            row(
                height,
                &[
                    cell(
                        "",
                        "North",
                        r#"<a:tcPr marL="182880"><a:lnL><a:noFill/></a:lnL></a:tcPr>"#,
                    ),
                    // An edge with a width and no line fill leaves the line unset.
                    cell("", "12", r#"<a:tcPr><a:lnT w="12700"/></a:tcPr>"#),
                    cell(
                        r#" rowSpan="2""#,
                        "Tall",
                        r#"<a:tcPr anchor="b"><a:solidFill><a:srgbClr val="EEECE1"/></a:solidFill></a:tcPr>"#,
                    ),
                ],
            ),
            row(
                height,
                &[
                    cell(
                        "",
                        "South",
                        r#"<a:tcPr><a:gradFill><a:gsLst><a:gs pos="0"><a:srgbClr val="000000"/></a:gs><a:gs pos="100000"><a:srgbClr val="FFFFFF"/></a:gs></a:gsLst></a:gradFill></a:tcPr>"#,
                    ),
                    cell(
                        "",
                        "34",
                        r#"<a:tcPr><a:lnR><a:pattFill prst="dkDnDiag"/></a:lnR></a:tcPr>"#,
                    ),
                    cell(r#" vMerge="1""#, "Hidden too", NO_PROPERTIES),
                ],
            ),
        ],
    )
}

/// report.pptx slide 2's table (python-pptx's two-by-two grid with the
/// Medium Style 2 id) reads into its columns, rows and cells: the text, the
/// default cell margins, the text box's typography chain, and the style it
/// does not apply, named in a warning. It is a `table`, not a retained
/// object; its cells stay searchable read-only text on the frame.
#[test]
fn report_table_reads_as_a_grid_of_cells_with_its_text_and_boxes() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let shape = table_shape(&document);
    assert_eq!(shape.kind, "table");
    assert_eq!(shape.opaque_kind, None);
    assert!(!shape.editable_text && shape.geometry_editable);
    assert_eq!(shape.retained_text, "Metric\nValue\nRevenue\n120");
    let table = shape.table.as_ref().unwrap();
    assert_eq!(table.columns, [180.0, 180.0]);
    assert_eq!(
        table.rows.iter().map(|row| row.height).collect::<Vec<_>>(),
        [54.0, 54.0]
    );
    assert_eq!(texts(table), [["Metric", "Value"], ["Revenue", "120"]]);
    for cell in table.rows.iter().flat_map(|row| &row.cells) {
        assert_eq!((cell.grid_span, cell.row_span, cell.merged), (1, 1, false));
        assert_eq!(cell.fill, None);
        let body = &cell.text_body;
        assert_eq!(
            (
                body.left_inset,
                body.top_inset,
                body.right_inset,
                body.bottom_inset
            ),
            (7.2, 3.6, 7.2, 3.6)
        );
        assert_eq!(body.anchor, SlideTextAnchor::Top);
        assert!(body.wrap && body.horizontal_single_column);
        assert_eq!(cell.borders.left.kind, SlideTableBorderKind::Unset);
        // No run sets a size: the master's other text style gives 18 pt.
        let run = &cell.paragraphs[0].runs[0];
        assert_eq!(
            (run.size, run.size_source, run.source_family.as_str()),
            (18.0, SlideTextSizeSource::Master, "Calibri")
        );
    }
    assert!(shape.warnings.contains(&"'Table 2' uses table style {5C22544A-7EE6-4342-B048-85BDC9FD1C3A}, which the preview does not apply: its fills, borders and text formatting are not drawn".to_owned()));
    assert!(shape
        .warnings
        .iter()
        .any(|warning| warning.contains("thin grey lines")));
    assert!(shape
        .warnings
        .iter()
        .all(|warning| !warning.contains("retained")));
    // Every object is a table exactly when it carries one.
    for shape in document
        .descriptor()
        .slides
        .iter()
        .flat_map(|slide| &slide.shapes)
    {
        assert_eq!(
            shape.table.is_some(),
            shape.kind == "table",
            "{}",
            shape.name
        );
    }
}

/// The preview draws report.pptx's table cell by cell from the frame's
/// corner: each cell's text at its column and row, inset by its margins,
/// and the unset edges as thin grey lines, once each. No retained box.
#[test]
fn report_table_draws_its_cells_text_and_grid_not_a_retained_box() {
    let document = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let render = document.render(1).unwrap();
    let svg = &render.svg;
    assert!(!svg.contains("(Table, retained)"), "{svg}");
    assert!(svg
        .contains(r#"<g transform="translate(36 86.4) rotate(0 180 54)"><g id="shape-1-table">"#));
    for (row, column, x, y, text) in [
        (0, 0, 0, 0, "Metric"),
        (0, 1, 180, 0, "Value"),
        (1, 0, 0, 54, "Revenue"),
        (1, 1, 180, 54, "120"),
    ] {
        let drawn = format!(
            r#"<g transform="translate({x} {y})"><g id="shape-1-cell-{row}-{column}-text"><text id="shape-1-cell-{row}-{column}-line-0" x="7.2" y="21.6" xml:space="preserve"><tspan font-family="'Carlito'" font-size="18""#
        );
        assert!(svg.contains(&drawn), "missing {drawn} in {svg}");
        assert!(svg.contains(&format!(">{text}</tspan>")));
    }
    // Two columns and two rows: 3 vertical and 3 horizontal edges, 2 cell
    // edges long each, drawn once.
    assert_eq!(
        svg.matches(r##"stroke="#9ca3af" stroke-width="0.75""##)
            .count(),
        12
    );
    assert_eq!(
        svg.matches(r#"<line x1="180" y1="0" x2="180" y2="54""#)
            .count(),
        1
    );
    assert!(render.text_fit.iter().all(|fit| fit.shape_id != "3"));
    let png = document.render_png(1, 720).unwrap();
    assert!(png.starts_with(b"\x89PNG"));
}

/// Merged cells: a header spanning two columns hides its continuation
/// (whose text stays in the package and the descriptor, never drawn), and a
/// cell spanning two rows covers the one below whatever its merge flags.
/// Each cell keeps its own margins, anchor, solid and theme fills and
/// edges; a gradient fill and a pattern edge warn and are not drawn.
#[test]
fn merged_cells_hide_their_continuations_and_cells_keep_their_own_fills_and_edges() {
    let document = SlidesDocument::open(with_table(&merged_table())).unwrap();
    let shape = table_shape(&document);
    assert_eq!(shape.kind, "table", "{:?}", shape.warnings);
    let table = shape.table.as_ref().unwrap();
    assert_eq!(table.columns, [144.0, 108.0, 108.0]);
    assert_eq!(
        texts(table),
        [
            ["Merged header", "Hidden", "Right"],
            ["North", "12", "Tall"],
            ["South", "34", "Hidden too"]
        ]
    );
    let merged: Vec<Vec<bool>> = table
        .rows
        .iter()
        .map(|row| row.cells.iter().map(|cell| cell.merged).collect())
        .collect();
    assert_eq!(
        merged,
        [
            [false, true, false],
            [false, false, false],
            [false, false, true]
        ]
    );
    let at = |row: usize, column: usize| &table.rows[row].cells[column];
    assert_eq!((at(0, 0).grid_span, at(1, 2).row_span), (2, 2));
    assert_eq!(at(0, 0).fill.as_deref(), Some("#1F497D"));
    // accent2 of the Office theme.
    assert_eq!(at(0, 2).fill.as_deref(), Some("#C0504D"));
    assert_eq!(at(1, 2).fill.as_deref(), Some("#EEECE1"));
    assert_eq!(at(2, 0).fill, None);
    assert_eq!(
        at(0, 0).borders.bottom,
        SlideTableBorder {
            kind: SlideTableBorderKind::Solid,
            color: Some("#C00000".into()),
            width: 2.0
        }
    );
    assert_eq!(at(1, 0).borders.left.kind, SlideTableBorderKind::None);
    assert_eq!(at(1, 1).borders.top.kind, SlideTableBorderKind::Unset);
    assert_eq!(
        at(2, 1).borders.right.kind,
        SlideTableBorderKind::Unsupported
    );
    assert_eq!(at(1, 0).text_body.left_inset, 14.4);
    assert_eq!(at(0, 2).text_body.anchor, SlideTextAnchor::Middle);
    assert_eq!(at(1, 2).text_body.anchor, SlideTextAnchor::Bottom);
    for warning in [
        "'Table 2' has a cell gradient fill the preview does not draw",
        "'Table 2' has a gradient or pattern cell edge the preview does not draw",
    ] {
        assert!(
            shape.warnings.contains(&warning.to_owned()),
            "{:?}",
            shape.warnings
        );
    }
    // No table style is named, so none is disclosed.
    assert!(shape
        .warnings
        .iter()
        .all(|warning| !warning.contains("table style")));
    // A style id that is not a GUID is disclosed without being quoted.
    let hostile = format!(
        "<a:tblPr><a:tableStyleId>{}</a:tableStyleId></a:tblPr>",
        "x".repeat(4096)
    );
    let styled = SlidesDocument::open(with_table(&merged_table().replacen(
        "<a:tblPr/>",
        &hostile,
        1,
    )))
    .unwrap();
    assert!(table_shape(&styled).warnings.contains(&"'Table 2' uses a table style, which the preview does not apply: its fills, borders and text formatting are not drawn".to_owned()));
    // Solid edges alone raise no dash warning; a dashed or double edge
    // still reads as a solid line of its width, and says it draws as one.
    let dash_warning =
        "'Table 2' has a dashed or double cell edge the preview draws as a single solid line";
    assert!(!shape.warnings.contains(&dash_warning.to_owned()));
    for edge in [
        r#"<a:lnB w="25400"><a:solidFill><a:srgbClr val="C00000"/></a:solidFill><a:prstDash val="dash"/></a:lnB>"#,
        r#"<a:lnB w="25400"><a:solidFill><a:srgbClr val="C00000"/></a:solidFill><a:custDash><a:ds d="100000" sp="100000"/></a:custDash></a:lnB>"#,
        r#"<a:lnB w="25400" cmpd="dbl"><a:solidFill><a:srgbClr val="C00000"/></a:solidFill><a:prstDash val="solid"/></a:lnB>"#,
    ] {
        let dashed = SlidesDocument::open(with_table(&merged_table().replacen(
            SOLID_RED_BOTTOM,
            edge,
            1,
        )))
        .unwrap();
        let dashed = table_shape(&dashed);
        let bottom = &dashed.table.as_ref().unwrap().rows[0].cells[0]
            .borders
            .bottom;
        assert_eq!(
            (bottom.kind, bottom.width),
            (SlideTableBorderKind::Solid, 2.0),
            "{edge}"
        );
        assert!(
            dashed.warnings.contains(&dash_warning.to_owned()),
            "{edge}: {:?}",
            dashed.warnings
        );
    }

    let svg = document.render(1).unwrap().svg;
    assert!(
        !svg.contains(">Hidden<") && !svg.contains(">Hidden too<"),
        "{svg}"
    );
    for fill in [
        r##"<rect x="0" y="0" width="252" height="36" fill="#1F497D"/>"##,
        r##"<rect x="252" y="0" width="108" height="36" fill="#C0504D"/>"##,
        r##"<rect x="252" y="36" width="108" height="72" fill="#EEECE1"/>"##,
    ] {
        assert!(svg.contains(fill), "missing {fill}");
    }
    assert_eq!(svg.matches("<rect x=").count(), 3);
    // The solid edge draws after (over) the grey ones, in its own colour.
    let red = r##"<line x1="0" y1="36" x2="252" y2="36" stroke="#C00000" stroke-width="2"/>"##;
    let red_at = svg.find(red).expect("the header's bottom edge is drawn");
    assert!(svg.rfind(r##"stroke="#9ca3af""##).unwrap() < red_at);
    // The removed edge is not drawn; the right column's merged cell draws
    // its text at the bottom of its two rows.
    assert!(!svg.contains(r#"<line x1="0" y1="36" x2="0" y2="72""#));
    assert!(svg.contains(r#"<g transform="translate(252 36)"><g id="shape-1-cell-1-2-text">"#));
    let tall = svg
        .split(r#"<g id="shape-1-cell-1-2-text">"#)
        .nth(1)
        .unwrap();
    let baseline: f64 = tall
        .split(" y=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap()
        .parse()
        .unwrap();
    assert!(baseline > 36.0 && baseline < 72.0, "{baseline}");
    // The indented cell's text starts at its own margin.
    assert!(svg.contains(r#"<text id="shape-1-cell-1-0-line-0" x="14.4""#));
}

/// A table the reader cannot map onto its grid is not guessed at: it stays
/// a retained table, boxed in the preview, with a warning saying why, and
/// search still finds its text. Covers malformed and hostile grids: no
/// `a:tbl`, no columns or rows, unreadable or out-of-range widths and
/// heights, rows with too few or too many cells, spans that are not counts
/// or reach past the grid, and merges that overlap.
#[test]
fn tables_the_reader_cannot_map_stay_retained_and_say_why() {
    let plain = |text: &str| cell("", text, NO_PROPERTIES);
    let two_by_two = |first: String| {
        grid(
            &["914400", "914400"],
            &[
                row("370840", &[first, plain("B")]),
                row("370840", &[plain("C"), plain("D")]),
            ],
        )
    };
    let cases: Vec<(&str, String)> = vec![
        ("its frame holds no a:tbl", "<a:tbl-missing/>".into()),
        (
            "it has no grid columns or no rows",
            grid(&[], &[row("370840", &[plain("A")])]),
        ),
        ("it has no grid columns or no rows", grid(&["914400"], &[])),
        (
            "a grid column has no readable width",
            grid(&["-5"], &[row("370840", &[plain("A")])]),
        ),
        (
            "a grid column has no readable width",
            grid(&["1270000001"], &[row("370840", &[plain("A")])]),
        ),
        (
            "a grid column has no readable width",
            grid(&["wide"], &[row("370840", &[plain("A")])]),
        ),
        (
            "a row has no readable height",
            grid(&["914400"], &[row("tall", &[plain("A")])]),
        ),
        (
            "row 1 has 1 cells for 2 grid columns",
            grid(&["914400", "914400"], &[row("370840", &[plain("A")])]),
        ),
        (
            "row 1 has 3 cells for 2 grid columns",
            grid(
                &["914400", "914400"],
                &[row("370840", &[plain("A"), plain("B"), plain("C")])],
            ),
        ),
        (
            "a cell's gridSpan is not a count",
            two_by_two(cell(r#" gridSpan="0""#, "A", NO_PROPERTIES)),
        ),
        (
            "a cell's gridSpan is not a count",
            two_by_two(cell(r#" gridSpan="-1""#, "A", NO_PROPERTIES)),
        ),
        (
            "a cell's gridSpan is not a count",
            two_by_two(cell(r#" gridSpan="4294967296""#, "A", NO_PROPERTIES)),
        ),
        (
            "a cell's rowSpan is not a count",
            two_by_two(cell(r#" rowSpan="two""#, "A", NO_PROPERTIES)),
        ),
        (
            "a merged cell reaches past the last column",
            two_by_two(cell(r#" gridSpan="4294967295""#, "A", NO_PROPERTIES)),
        ),
        (
            "a merged cell reaches past the last row",
            two_by_two(cell(r#" rowSpan="3""#, "A", NO_PROPERTIES)),
        ),
        (
            "two merged cells overlap",
            grid(
                &["914400", "914400"],
                &[
                    row(
                        "370840",
                        &[plain("A"), cell(r#" rowSpan="2""#, "B", NO_PROPERTIES)],
                    ),
                    row(
                        "370840",
                        &[cell(r#" gridSpan="2""#, "C", NO_PROPERTIES), plain("D")],
                    ),
                ],
            ),
        ),
    ];
    for (reason, table) in cases {
        let document = SlidesDocument::open(with_table(&table)).unwrap();
        let shape = table_shape(&document);
        assert_eq!(shape.kind, "retained_opaque", "{reason}");
        assert_eq!(shape.opaque_kind, Some(SlidesOpaqueKind::Table), "{reason}");
        assert!(shape.table.is_none(), "{reason}");
        assert!(
            shape
                .warnings
                .contains(&format!("'Table 2' is not previewed as a table: {reason}")),
            "{reason}: {:?}",
            shape.warnings
        );
        let render = document.render(1).unwrap();
        assert!(render.svg.contains("Table 2 (Table, retained)"), "{reason}");
        if table.contains("<a:t>A</a:t>") {
            assert!(shape.retained_text.starts_with('A'), "{reason}");
            assert!(
                document
                    .search("a", 20)
                    .iter()
                    .any(|hit| hit.anchor == shape.anchor
                        && hit.source == SlidesSearchSource::RetainedText),
                "{reason}"
            );
        }
    }
}

/// A table reads at exactly `MAX_TABLE_CELLS` grid slots and stays a
/// retained table one row past it, with a warning quoting the limit.
#[test]
fn a_table_reads_at_the_cell_limit_and_stays_retained_just_past_it() {
    let columns = 100;
    let widths = vec!["91440"; columns];
    let cells: Vec<String> = (0..columns).map(|_| cell("", "x", NO_PROPERTIES)).collect();
    let rows_at = MAX_TABLE_CELLS / columns;
    let table = |rows: usize| grid(&widths, &vec![row("91440", &cells); rows]);
    let at = SlidesDocument::open(with_table(&table(rows_at))).unwrap();
    let read = table_shape(&at).table.as_ref().expect("read at the limit");
    assert_eq!(read.rows.len() * read.columns.len(), MAX_TABLE_CELLS);
    let past = SlidesDocument::open(with_table(&table(rows_at + 1))).unwrap();
    let shape = table_shape(&past);
    assert_eq!(shape.opaque_kind, Some(SlidesOpaqueKind::Table));
    assert!(shape.warnings.contains(&format!(
        "'Table 2' is not previewed as a table: its {} rows by {columns} columns exceed the {MAX_TABLE_CELLS}-cell limit",
        rows_at + 1
    )));
    assert_eq!(past.descriptor().limits.max_table_cells, MAX_TABLE_CELLS);
}

/// Rows keep their stored heights in the preview. Text taller than its row
/// is drawn unclipped past it, with a warning that PowerPoint and
/// LibreOffice grow such rows.
#[test]
fn overflowing_cells_keep_stored_row_heights_and_warn() {
    let long = "Revenue grew in every region across the whole of the year";
    let table = grid(
        &["914400", "914400"],
        &[row(
            "91440",
            &[
                cell("", long, NO_PROPERTIES),
                cell("", "Short", NO_PROPERTIES),
            ],
        )],
    );
    let document = SlidesDocument::open(with_table(&table)).unwrap();
    assert_eq!(
        table_shape(&document).table.as_ref().unwrap().rows[0].height,
        7.2
    );
    let render = document.render(1).unwrap();
    assert!(render.warnings.contains(&"'Table 2' has 2 cells whose text overflows the stored row height, measured in Carlito for Calibri; PowerPoint and LibreOffice grow those rows, and the preview does not".to_owned()), "{:?}", render.warnings);
    // One overflowing cell is one cell; a cell whose typeface has no
    // metric-compatible face names the Inter substitute.
    let single = grid(
        &["914400"],
        &[row(
            "91440",
            &[cell("", long, NO_PROPERTIES).replace(
                r#"<a:rPr lang="en-US"/>"#,
                r#"<a:rPr lang="en-US"><a:latin typeface="Futura"/></a:rPr>"#,
            )],
        )],
    );
    let single = SlidesDocument::open(with_table(&single)).unwrap();
    let render = single.render(1).unwrap();
    assert!(render.warnings.contains(&"'Table 2' has 1 cell whose text overflows the stored row height, measured in Inter for Futura; PowerPoint and LibreOffice grow those rows, and the preview does not".to_owned()), "{:?}", render.warnings);
    let report = SlidesDocument::open(REPORT.to_vec()).unwrap();
    assert!(report
        .render(1)
        .unwrap()
        .warnings
        .iter()
        .all(|warning| !warning.contains("overflows the stored row height")));
}

/// A three-cell row `set_table_cell_text` probes, filling report.pptx's
/// table frame: a cell with paragraph and run formatting, an empty cell
/// whose end mark holds its size, and a cell with no text body.
fn edit_probe_table() -> String {
    grid(
        &["1828800", "1371600", "1371600"],
        &[row(
            "1371600",
            &[
                r#"<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:pPr algn="ctr"/><a:r><a:rPr lang="en-US" sz="1400" b="1"/><a:t>Old</a:t></a:r></a:p></a:txBody><a:tcPr/></a:tc>"#.into(),
                r#"<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:endParaRPr lang="en-US" sz="1100"/></a:p></a:txBody><a:tcPr/></a:tc>"#.into(),
                r#"<a:tc><a:tcPr/></a:tc>"#.into(),
            ],
        )],
    )
}

/// With `GLASSSLIDES_PREVIEW_OUTPUT` set, writes the decks
/// `fixtures/slides/libreoffice_table_probe.py` compares, each with
/// GlassSlides' reading of its tables beside it (`<deck>.tables.json`):
/// report.pptx as it is, report.pptx with slide 2's table replaced by the
/// merged, filled and edged grid above, and three decks
/// `set_table_cell_text` wrote: report.pptx's "120" as "125" and its first
/// cell on two lines, merged-grid cells beside and below the merges, and
/// `edit_probe_table`'s three cells.
#[test]
fn table_decks_export_for_the_libreoffice_probe() {
    let edit = |source: &[u8], cells: &[(usize, usize, &str)]| {
        let edits = cells
            .iter()
            .map(|(row, column, text)| SlidesOperation::SetTableCellText {
                anchor: SlidesAnchor {
                    part: SLIDE2.into(),
                    shape_id: "3".into(),
                },
                row: *row,
                column: *column,
                text: (*text).into(),
            })
            .collect();
        let (document, receipt) = super::structure_tests::apply(source, edits).unwrap();
        assert!(receipt.verification.passed);
        document
    };
    let decks = [
        (
            "tables-report.pptx",
            SlidesDocument::open(REPORT.to_vec()).unwrap(),
        ),
        (
            "tables-merged.pptx",
            SlidesDocument::open(with_table(&merged_table())).unwrap(),
        ),
        (
            "tables-edited-report.pptx",
            edit(REPORT, &[(1, 1, "125"), (0, 0, "Metric\nQ3 & Q4 <net>")]),
        ),
        (
            "tables-edited-merged.pptx",
            edit(
                &with_table(&merged_table()),
                &[(0, 0, "Header"), (0, 2, "Right\nside"), (2, 1, "")],
            ),
        ),
        (
            "tables-edited-cells.pptx",
            edit(
                &with_table(&edit_probe_table()),
                &[(0, 0, "Bold\ncentred"), (0, 1, "Eleven"), (0, 2, "Body")],
            ),
        ),
    ];
    for (name, document) in &decks {
        let tables: Vec<_> = document
            .descriptor()
            .slides
            .iter()
            .enumerate()
            .flat_map(|(index, slide)| {
                slide.shapes.iter().filter_map(move |shape| {
                    Some(serde_json::json!({
                        "slide": index + 1, "name": shape.name, "rect": shape.rect,
                        "table": shape.table.as_ref()?,
                    }))
                })
            })
            .collect();
        assert_eq!(tables.len(), 1, "{name}");
        // Two lines outgrow the merged grid's first row, which LibreOffice
        // grows and the preview keeps, saying so.
        let overflows = document
            .render(1)
            .unwrap()
            .warnings
            .iter()
            .any(|warning| warning.contains("overflows the stored row height"));
        assert_eq!(overflows, *name == "tables-edited-merged.pptx", "{name}");
        if let Ok(directory) = std::env::var("GLASSSLIDES_PREVIEW_OUTPUT") {
            let path = std::path::Path::new(&directory).join(name);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(&path, document.source_bytes()).unwrap();
            std::fs::write(
                path.with_extension("tables.json"),
                serde_json::to_string_pretty(&tables).unwrap(),
            )
            .unwrap();
            std::fs::write(path.with_extension("svg"), document.render(1).unwrap().svg).unwrap();
        }
    }
}
