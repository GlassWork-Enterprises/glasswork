//! `insert_table` on the real corpus and a created deck: the table added on
//! top, its id, box, grid, cells and style, what else stays byte-identical,
//! refusals and bounds, editing and finding its cells, and replay.
use super::structure_tests::{apply, assert_refused, REPORT, SLIDE_1, SLIDE_2};
use super::*;

fn rect(x: f64, y: f64, width: f64, height: f64) -> SlideRect {
    SlideRect {
        x,
        y,
        width,
        height,
        rotation: 0.0,
    }
}

fn rows(texts: &[&[&str]]) -> Vec<Vec<String>> {
    texts
        .iter()
        .map(|row| row.iter().map(|text| (*text).to_owned()).collect())
        .collect()
}

fn table(part: &str, rect: SlideRect, texts: &[&[&str]], header: bool) -> SlidesOperation {
    SlidesOperation::InsertTable {
        part: part.into(),
        rect,
        rows: rows(texts),
        header,
    }
}

const RESULTS: &[&[&str]] = &[
    &["Metric", "Q3", "Q4"],
    &["Revenue", "120", "125"],
    &["Margin", "41%", "43%"],
];

fn anchor(part: &str, shape_id: &str) -> SlidesAnchor {
    SlidesAnchor {
        part: part.into(),
        shape_id: shape_id.into(),
    }
}

fn slide<'a>(document: &'a SlidesDocument, part: &str) -> &'a Slide {
    document
        .descriptor
        .slides
        .iter()
        .find(|slide| slide.part == part)
        .unwrap()
}

fn xml_of(document: &SlidesDocument, part: &str) -> String {
    Package::open(document.source_bytes(), LIMITS)
        .unwrap()
        .xml(part)
        .unwrap()
        .to_owned()
}

fn cell_texts(table: &SlideTable) -> Vec<Vec<String>> {
    table
        .rows
        .iter()
        .map(|row| row.cells.iter().map(SlideTableCell::text).collect())
        .collect()
}

/// The acceptance case: a three-by-three table with a header row on report
/// slide 1 reopens as a `table` object on top, "Table 6", at its box, with
/// its cells and equal columns and rows. Only slide1.xml changes, by exactly
/// the frame, and the other objects reopen as they were.
#[test]
fn a_table_on_report_slide_one_reopens_as_a_table_on_top() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let (output, receipt) = apply(
        REPORT,
        vec![table(
            SLIDE_1,
            rect(72.0, 120.0, 432.0, 90.0),
            RESULTS,
            true,
        )],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    assert_eq!(receipt.created_shapes, [anchor(SLIDE_1, "6")]);
    assert_eq!(receipt.preservation.parts_patched, [SLIDE_1]);
    assert!(receipt.preservation.parts_added.is_empty());
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert!(receipt.verification.checks[0].contains(
        "added Table 6 (shape id 6) on top of ppt/slides/slide1.xml, 3 rows by 3 columns with a header row in PowerPoint's default table style, which the preview does not draw"
    ), "{:?}", receipt.verification.checks);
    // The slide is the source slide plus exactly this frame, before the
    // shape tree closes.
    let frame = concat!(
        r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="6" name="Table 6"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr>"#,
        r#"<p:xfrm><a:off x="914400" y="1524000"/><a:ext cx="5486400" cy="1143000"/></p:xfrm>"#,
        r#"<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl>"#,
        r#"<a:tblPr firstRow="1" bandRow="1"><a:tableStyleId>{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}</a:tableStyleId></a:tblPr>"#,
        r#"<a:tblGrid><a:gridCol w="1828800"/><a:gridCol w="1828800"/><a:gridCol w="1828800"/></a:tblGrid>"#,
        r#"<a:tr h="381000"><a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Metric</a:t></a:r></a:p></a:txBody><a:tcPr/></a:tc>"#,
    );
    let (before, after) = (xml_of(&source, SLIDE_1), xml_of(&output, SLIDE_1));
    let at = before.rfind("</p:spTree>").unwrap();
    assert!(after.starts_with(&before[..at]));
    assert!(after.ends_with(&before[at..]));
    let added = &after[at..after.len() - (before.len() - at)];
    assert!(added.starts_with(frame), "{added}");
    assert!(added.ends_with("</a:tbl></a:graphicData></a:graphic></p:graphicFrame>"));
    // Reopened from the saved bytes alone.
    let reopened = SlidesDocument::open(output.source_bytes().to_vec()).unwrap();
    let (was, now) = (slide(&source, SLIDE_1), slide(&reopened, SLIDE_1));
    assert_eq!(&now.shapes[..was.shapes.len()], was.shapes.as_slice());
    assert_eq!(now.title, was.title);
    let shape = now.shapes.last().unwrap();
    assert_eq!(shape.anchor, anchor(SLIDE_1, "6"));
    assert_eq!(
        (shape.name.as_str(), shape.kind.as_str()),
        ("Table 6", "table")
    );
    assert_eq!(shape.rect, Some(rect(72.0, 120.0, 432.0, 90.0)));
    assert_eq!(shape.geometry_source, Some(SlideGeometrySource::Explicit));
    assert!(shape.geometry_editable && shape.placeholder.is_none());
    let grid = shape.table.as_ref().unwrap();
    assert_eq!(grid.columns, [144.0, 144.0, 144.0]);
    assert!(grid.rows.iter().all(|row| row.height == 30.0));
    assert_eq!(cell_texts(grid), rows(RESULTS));
    assert!(grid
        .rows
        .iter()
        .flat_map(|row| &row.cells)
        .all(|cell| cell.editable_text && !cell.merged && cell.fill.is_none()));
    // The style the table names is disclosed as undrawn.
    assert!(shape.warnings.contains(&"'Table 6' uses table style {5C22544A-7EE6-4342-B048-85BDC9FD1C3A}, which the preview does not apply: its fills, borders and text formatting are not drawn".to_owned()), "{:?}", shape.warnings);
    // The preview draws the cells.
    let render = reopened.render(0).unwrap();
    for text in ["Metric", "Revenue", "43%"] {
        assert!(render.svg.contains(&format!(">{text}<")), "{text}");
    }
}

/// Columns and rows share the box to the EMU: the first ones take the
/// remainder, so they add up to the frame exactly. Cells hold several
/// lines, empty lines, markup characters and nothing at all, and without a
/// header the table style names only banded rows.
#[test]
fn an_uneven_box_and_empty_or_multiline_cells_reopen_exactly() {
    let texts: &[&[&str]] = &[&["Q3 & Q4 <net>\nsecond", "", "\n"], &["a", "\nb", "c\n"]];
    let (output, receipt) = apply(
        REPORT,
        vec![table(SLIDE_1, rect(36.0, 36.0, 100.0, 50.0), texts, false)],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    let xml = xml_of(&output, SLIDE_1);
    assert!(xml.contains(r#"<a:tblPr bandRow="1"><a:tableStyleId>"#));
    // 100 pt is 1,270,000 EMU: 423,334 + 423,333 + 423,333.
    assert!(
        xml.contains(r#"<a:gridCol w="423334"/><a:gridCol w="423333"/><a:gridCol w="423333"/>"#)
    );
    assert!(xml.contains(r#"<a:ext cx="1270000" cy="635000"/>"#));
    assert_eq!(xml.matches(r#"<a:tr h="317500">"#).count(), 2);
    assert!(xml.contains("<a:t>Q3 &amp; Q4 &lt;net&gt;</a:t>"));
    assert!(xml.contains(
        "<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p/><a:p/></a:txBody><a:tcPr/></a:tc>"
    ));
    let shape = slide(&output, SLIDE_1).shapes.last().unwrap();
    assert_eq!(cell_texts(shape.table.as_ref().unwrap()), rows(texts));
}

/// The inserted table's cells are found by search and rewritten by
/// `set_table_cell_text`, in the same transaction or a later one, an empty
/// cell included.
#[test]
fn an_inserted_tables_cells_are_found_and_rewritten() {
    let (output, receipt) = apply(
        REPORT,
        vec![
            table(
                SLIDE_1,
                rect(72.0, 120.0, 432.0, 90.0),
                &[&["Metric", ""], &["Revenue", "120"]],
                true,
            ),
            SlidesOperation::SetTableCellText {
                anchor: anchor(SLIDE_1, "6"),
                row: 0,
                column: 1,
                text: "Guidance".into(),
            },
        ],
    )
    .unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    assert_eq!(receipt.created_shapes, [anchor(SLIDE_1, "6")]);
    let hits = output.search("Guidance", 10);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].anchor, anchor(SLIDE_1, "6"));
    assert_eq!(hits[0].cell, Some(SlidesTableCellRef { row: 0, column: 1 }));
    assert!(hits[0].editable);
    let (later, receipt) = output
        .apply(&SlidesTransaction {
            base_revision: output.revision().clone(),
            actor: None,
            edits: vec![SlidesOperation::SetTableCellText {
                anchor: anchor(SLIDE_1, "6"),
                row: 1,
                column: 1,
                text: "125".into(),
            }],
        })
        .unwrap();
    assert!(receipt.verification.passed);
    let grid = later
        .shape(&anchor(SLIDE_1, "6"))
        .unwrap()
        .table
        .clone()
        .unwrap();
    assert_eq!(
        cell_texts(&grid),
        rows(&[&["Metric", "Guidance"], &["Revenue", "125"]])
    );
}

/// A table goes on a created deck too, under the slide's own prefixes, and
/// a second one on the same slide takes the next id.
#[test]
fn tables_on_a_created_deck_take_successive_ids() {
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Results".into(),
        bullets: Vec::new(),
        notes: Vec::new(),
    }])
    .unwrap();
    let part = created.descriptor().slides[0].part.clone();
    let before = created.descriptor().slides[0].shapes.len();
    let (output, receipt) = created
        .apply(&SlidesTransaction {
            base_revision: created.revision().clone(),
            actor: None,
            edits: vec![
                table(&part, rect(36.0, 100.0, 300.0, 60.0), RESULTS, true),
                table(&part, rect(380.0, 100.0, 300.0, 40.0), &[&["x"]], false),
            ],
        })
        .unwrap();
    assert!(receipt.verification.passed, "{receipt:?}");
    let shapes = &slide(&output, &part).shapes;
    assert_eq!(shapes.len(), before + 2);
    let ids: Vec<&str> = receipt
        .created_shapes
        .iter()
        .map(|anchor| anchor.shape_id.as_str())
        .collect();
    let next: u64 = shapes[before - 1].anchor.shape_id.parse().unwrap();
    assert_eq!(ids, [(next + 1).to_string(), (next + 2).to_string()]);
    assert!(shapes[before..].iter().all(|shape| shape.kind == "table"));
}

/// Tables that are empty, ragged, past the cell or text bounds, rotated,
/// off the slide, too small for their grid, or holding control characters
/// refuse before anything is written, as does a slide that is not there.
#[test]
fn malformed_or_oversized_tables_refuse() {
    let on_slide = rect(72.0, 120.0, 432.0, 90.0);
    let refused = |rect: SlideRect, rows: Vec<Vec<String>>, quoted: &str| {
        assert_refused(
            apply(
                REPORT,
                vec![SlidesOperation::InsertTable {
                    part: SLIDE_1.into(),
                    rect,
                    rows,
                    header: true,
                }],
            ),
            quoted,
        );
    };
    let one_row = |cells: usize| vec![vec![String::new(); cells]];
    refused(on_slide, Vec::new(), "at least one row");
    refused(on_slide, one_row(0), "at least one row");
    // A million empty rows refuse on their width, before any is read.
    refused(on_slide, vec![Vec::new(); 1_000_000], "at least one row");
    refused(
        on_slide,
        vec![vec!["a".into(), "b".into()], vec!["c".into()]],
        "the same number of cells",
    );
    refused(
        on_slide,
        vec![vec![String::new(); 101]; 100],
        &format!(
            "at most {} cells (rows times columns); this one has 100 rows by 101 columns",
            RESOURCE_LIMITS.max_table_cells
        ),
    );
    let half = "x".repeat(RESOURCE_LIMITS.max_text_bytes / 2 + 1);
    refused(
        on_slide,
        vec![vec![half.clone(), half]],
        &format!(
            "at most {} bytes of text in all",
            RESOURCE_LIMITS.max_text_bytes
        ),
    );
    refused(
        on_slide,
        vec![vec!["bell\u{7}".into()]],
        "unsupported control characters",
    );
    refused(
        on_slide,
        vec![vec!["not a character \u{FFFF}".into()]],
        "U+FFFE or U+FFFF, which XML cannot hold",
    );
    refused(
        SlideRect {
            rotation: 90.0,
            ..on_slide
        },
        one_row(1),
        "cannot be rotated",
    );
    refused(
        rect(600.0, 120.0, 432.0, 90.0),
        one_row(1),
        "must lie on the slide",
    );
    refused(
        rect(72.0, 120.0, 0.0001, 90.0),
        one_row(3),
        "too small to give every column",
    );
    let error = apply(
        REPORT,
        vec![table("ppt/slides/slide9.xml", on_slide, &[&["a"]], true)],
    )
    .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor, "{error:?}");
}

/// A table of exactly `max_table_cells` cells is written, and reopens read
/// into cells, not retained.
#[test]
fn a_table_at_the_cell_limit_is_written_and_read() {
    let columns = 100;
    let texts = vec![vec!["1".to_owned(); columns]; RESOURCE_LIMITS.max_table_cells / columns];
    let (output, receipt) = apply(
        REPORT,
        vec![SlidesOperation::InsertTable {
            part: SLIDE_2.into(),
            rect: rect(0.0, 0.0, 720.0, 405.0),
            rows: texts.clone(),
            header: false,
        }],
    )
    .unwrap();
    assert!(receipt.verification.passed);
    let shape = slide(&output, SLIDE_2).shapes.last().unwrap();
    assert_eq!(shape.kind, "table");
    assert_eq!(cell_texts(shape.table.as_ref().unwrap()), texts);
}

/// Tables on one slide share its part's XML element budget: the table that
/// passes it refuses at apply, by name, not when the output reopens.
#[test]
fn a_table_past_the_slides_element_budget_refuses_by_name() {
    let texts = vec![vec!["x\ny".to_owned(); 100]; RESOURCE_LIMITS.max_table_cells / 100];
    let insert = || SlidesOperation::InsertTable {
        part: SLIDE_2.into(),
        rect: rect(0.0, 0.0, 720.0, 405.0),
        rows: texts.clone(),
        header: false,
    };
    // Each table is some 110,000 elements: two fit, a third does not.
    let error = apply(REPORT, vec![insert(), insert(), insert()]).unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::LimitExceeded, "{error:?}");
    // The third table takes the third id past the slide's highest.
    let third = slide(&SlidesDocument::open(REPORT.to_vec()).unwrap(), SLIDE_2)
        .shapes
        .iter()
        .filter_map(|shape| shape.anchor.shape_id.parse::<u64>().ok())
        .max()
        .unwrap()
        + 3;
    assert_eq!(
        error.message,
        format!(
            "Table {third} does not fit in {SLIDE_2}: Slide XML exceeds {} elements in one part; put fewer or smaller tables on this slide",
            RESOURCE_LIMITS.max_xml_elements
        )
    );
}

/// An empty cell is as tall as a line at its end mark's size plus its
/// insets, 28.8 pt at the default 18 pt, as LibreOffice grows it: a row
/// shorter than that warns, since the preview keeps the stored height.
/// With `GLASSSLIDES_PREVIEW_OUTPUT` set, each deck is written there as
/// `empty-rows-ROWSxCOLUMNS-HEIGHT.pptx` for the LibreOffice probe.
#[test]
fn empty_cells_too_short_for_a_line_warn() {
    let warnings = |rows: usize, columns: usize, height: f64| {
        let (output, receipt) = apply(
            REPORT,
            vec![SlidesOperation::InsertTable {
                part: SLIDE_1.into(),
                rect: rect(72.0, 0.0, 576.0, height),
                rows: vec![vec![String::new(); columns]; rows],
                header: true,
            }],
        )
        .unwrap();
        assert!(receipt.verification.passed);
        if let Ok(directory) = std::env::var("GLASSSLIDES_PREVIEW_OUTPUT") {
            std::fs::create_dir_all(&directory).unwrap();
            let name = format!("empty-rows-{rows}x{columns}-{height}.pptx");
            std::fs::write(
                std::path::Path::new(&directory).join(name),
                output.source_bytes(),
            )
            .unwrap();
        }
        output
            .render(0)
            .unwrap()
            .warnings
            .into_iter()
            .filter(|warning| warning.contains("too short for a line"))
            .collect::<Vec<_>>()
    };
    let short = |count: usize, cells: &str, their: &str| {
        vec![format!("'Table 6' has {count} empty {cells} too short for a line at {their} text size; PowerPoint and LibreOffice grow those rows, and the preview does not")]
    };
    assert_eq!(warnings(1, 1, 28.8), Vec::<String>::new());
    assert_eq!(warnings(1, 1, 28.7), short(1, "cell", "its"));
    // Twenty rows sharing four fifths of a 16:9 slide get 16.2 pt each.
    assert_eq!(warnings(20, 3, 324.0), short(60, "cells", "their"));
    // Thirteen rows at PowerPoint's new-row height, 29.2 pt, as Insert >
    // Table stages them.
    assert_eq!(warnings(13, 3, 379.6), Vec::<String>::new());
}

/// The wire form a host or agent records replays to the same bytes.
#[test]
fn a_recorded_table_insertion_replays_byte_identically() {
    let operation = table(SLIDE_1, rect(72.0, 120.0, 432.0, 90.0), RESULTS, true);
    let wire = serde_json::to_value(&operation).unwrap();
    assert_eq!(
        wire,
        serde_json::json!({
            "op": "insert_table", "part": SLIDE_1,
            "rect": {"x": 72.0, "y": 120.0, "width": 432.0, "height": 90.0, "rotation": 0.0},
            "rows": [["Metric", "Q3", "Q4"], ["Revenue", "120", "125"], ["Margin", "41%", "43%"]],
            "header": true
        })
    );
    // `header` is required: a table's header row is always stated.
    let mut headless = wire.clone();
    headless.as_object_mut().unwrap().remove("header");
    assert!(serde_json::from_value::<SlidesOperation>(headless).is_err());
    let (first, _) = apply(REPORT, vec![operation]).unwrap();
    let (again, _) = apply(REPORT, vec![serde_json::from_value(wire).unwrap()]).unwrap();
    assert_eq!(first.source_bytes(), again.source_bytes());
}

/// Decks `insert_table` wrote, for the independent LibreOffice probe
/// (`fixtures/slides/libreoffice_table_probe.py`): report.pptx with a
/// three-by-three header table and a table without a header, whose box
/// shares out unevenly, of several-line, empty and markup cells on slide
/// 1, and a created deck with
/// Insert > Table's default two-by-three box whose one cell was then typed
/// into in the same transaction. With `GLASSSLIDES_PREVIEW_OUTPUT` set,
/// each deck is written there with its tables as GlassSlides reads them
/// (plus the header flag each inserted table was given) and slide 1's
/// preview.
#[test]
fn inserted_table_decks_export_for_the_libreoffice_probe() {
    let uneven: &[&[&str]] = &[&["Q3 & Q4 <net>\nsecond", "", "\n"], &["a", "\nb", "c\n"]];
    let (report, receipt) = apply(
        REPORT,
        vec![
            table(SLIDE_1, rect(72.0, 200.0, 432.0, 90.0), RESULTS, true),
            // 301 by 110.01 pt share out unevenly: 1,274,234 + 2 x 1,274,233
            // EMU across, 698,564 + 698,563 down.
            table(SLIDE_1, rect(36.0, 292.0, 301.0, 110.01), uneven, false),
        ],
    )
    .unwrap();
    assert!(receipt.verification.passed);
    let created = SlidesDocument::create(&[SlidesCreateSlide {
        title: "Results".into(),
        bullets: Vec::new(),
        notes: Vec::new(),
    }])
    .unwrap();
    let part = created.descriptor().slides[0].part.clone();
    let next = created.descriptor().slides[0]
        .shapes
        .iter()
        .filter_map(|shape| shape.anchor.shape_id.parse::<u64>().ok())
        .max()
        .unwrap()
        + 1;
    let (created, receipt) = created
        .apply(&SlidesTransaction {
            base_revision: created.revision().clone(),
            actor: None,
            edits: vec![
                table(
                    &part,
                    rect(72.0, 173.3, 576.0, 58.4),
                    &[&["", "", ""], &["", "", ""]],
                    true,
                ),
                SlidesOperation::SetTableCellText {
                    anchor: anchor(&part, &next.to_string()),
                    row: 0,
                    column: 1,
                    text: "FY25".into(),
                },
            ],
        })
        .unwrap();
    assert!(receipt.verification.passed);
    for (name, document) in [
        ("tables-inserted-report.pptx", &report),
        ("tables-inserted-created.pptx", &created),
    ] {
        let tables: Vec<_> = document
            .descriptor()
            .slides
            .iter()
            .enumerate()
            .flat_map(|(index, slide)| {
                slide.shapes.iter().filter_map(move |shape| {
                    let table = shape.table.as_ref()?;
                    // The table's own tblPr, as written.
                    let xml = xml_of(document, &slide.part);
                    let id = format!(r#"<p:cNvPr id="{}" "#, shape.anchor.shape_id);
                    let frame = &xml[xml.find(&id)?..];
                    let properties = &frame[..frame.find("</a:tblPr>")?];
                    Some(serde_json::json!({
                        "slide": index + 1, "name": shape.name, "rect": shape.rect,
                        "table": table,
                        "first_row": properties.contains(r#"firstRow="1""#),
                        "band_row": properties.contains(r#"bandRow="1""#),
                    }))
                })
            })
            .collect();
        assert_eq!(
            tables.len(),
            if name == "tables-inserted-report.pptx" {
                3
            } else {
                1
            },
            "{name}"
        );
        // The uneven table's first row is too short for its three lines, so
        // LibreOffice grows it; the preview keeps it and says so. No other
        // inserted row is too short.
        let overflows: Vec<String> = document
            .render(0)
            .unwrap()
            .warnings
            .into_iter()
            .filter(|warning| warning.contains("overflows the stored row height"))
            .collect();
        assert_eq!(
            overflows,
            if name == "tables-inserted-report.pptx" {
                vec!["'Table 7' has 1 cell whose text overflows the stored row height, measured in Carlito for Calibri; PowerPoint and LibreOffice grow those rows, and the preview does not".to_owned()]
            } else {
                Vec::new()
            },
            "{name}"
        );
        // Every empty cell has room for its empty lines.
        assert!(
            document
                .render(0)
                .unwrap()
                .warnings
                .iter()
                .all(|warning| !warning.contains("too short for a line")),
            "{name}"
        );
        if let Ok(directory) = std::env::var("GLASSSLIDES_PREVIEW_OUTPUT") {
            let path = std::path::Path::new(&directory).join(name);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(&path, document.source_bytes()).unwrap();
            std::fs::write(
                path.with_extension("tables.json"),
                serde_json::to_string_pretty(&tables).unwrap(),
            )
            .unwrap();
            std::fs::write(path.with_extension("svg"), document.render(0).unwrap().svg).unwrap();
        }
    }
}
