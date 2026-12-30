//! `set_table_cell_text` on report.pptx's table and on grids built for it:
//! one cell rewritten and nothing else, formatting carried over, cells
//! without text or a text body, refusals, the no-op rule, and search.
use super::structure_tests::{apply, assert_refused, REPORT, SLIDE_2};
use super::tables_tests::{
    cell, grid, merged_table, row, table_shape, texts, with_table, NO_PROPERTIES,
};
use super::*;

/// Slide 2's table ("Table 2", shape 3).
fn table() -> SlidesAnchor {
    SlidesAnchor {
        part: SLIDE_2.into(),
        shape_id: "3".into(),
    }
}

fn set(row: usize, column: usize, text: &str) -> SlidesOperation {
    SlidesOperation::SetTableCellText {
        anchor: table(),
        row,
        column,
        text: text.into(),
    }
}

fn slide_xml(document: &SlidesDocument) -> String {
    Package::open(document.source_bytes(), LIMITS)
        .unwrap()
        .xml(SLIDE_2)
        .unwrap()
        .to_owned()
}

/// The acceptance case: row 1, column 1 of report.pptx's table ("120")
/// becomes "125". Only slide2.xml is rewritten, and in it only that cell's
/// paragraph; the other cells, the grid and every other object reopen as
/// they were, and the check names the cell.
#[test]
fn a_cell_edit_rewrites_only_that_cell_of_the_slide() {
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    let (written, receipt) = apply(REPORT, vec![set(1, 1, "125")]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    assert_eq!(receipt.preservation.parts_patched, [SLIDE_2]);
    assert!(receipt.preservation.parts_added.is_empty());
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert!(
        receipt.verification.checks[0].contains("row 1, column 1 of 'Table 2' rewritten"),
        "{:?}",
        receipt.verification.checks
    );
    let before = table_shape(&source);
    let after = table_shape(&written);
    assert_eq!(
        texts(after.table.as_ref().unwrap()),
        [["Metric", "Value"], ["Revenue", "125"]]
    );
    // Only the one paragraph's text differs in the XML.
    assert_eq!(
        slide_xml(&written),
        slide_xml(&source).replace(
            "<a:r><a:t>120</a:t></a:r>",
            "<a:r><a:t xml:space=\"preserve\">125</a:t></a:r>"
        )
    );
    let mut expected = before.clone();
    expected.table.as_mut().unwrap().rows[1].cells[1] =
        after.table.as_ref().unwrap().rows[1].cells[1].clone();
    expected.retained_text = "Metric\nValue\nRevenue\n125".into();
    assert_eq!(after, &expected);
    for (old, new) in source.descriptor().slides[1]
        .shapes
        .iter()
        .zip(&written.descriptor().slides[1].shapes)
        .filter(|(old, _)| old.name != "Table 2")
    {
        assert_eq!(old, new);
    }
    assert_eq!(
        source.descriptor().slides[0],
        written.descriptor().slides[0]
    );
}

/// Several cells in one transaction, each verified on the deck the one
/// before left; lines become paragraphs, and markup characters are text.
#[test]
fn cells_take_several_lines_and_markup_characters_in_one_batch() {
    let (written, receipt) = apply(
        REPORT,
        vec![
            set(0, 0, "Metric <net>"),
            set(1, 0, "Revenue\nQ3 & Q4"),
            set(1, 1, ""),
        ],
    )
    .unwrap();
    assert!(receipt.verification.passed);
    assert_eq!(
        receipt.verification.checks.len(),
        4,
        "three edits and preservation"
    );
    let table = table_shape(&written).table.as_ref().unwrap();
    assert_eq!(
        texts(table),
        [["Metric <net>", "Value"], ["Revenue\nQ3 & Q4", ""]]
    );
    assert_eq!(table.rows[1].cells[0].paragraphs.len(), 2);
    assert!(slide_xml(&written).contains("Metric &lt;net&gt;"));
}

/// Every new paragraph keeps the cell's first paragraph's properties and
/// its first run's; an empty cell's new run takes its end mark's, as typing
/// into it would. The cell's own properties stay byte for byte.
#[test]
fn a_cell_keeps_its_paragraph_and_run_formatting_and_an_empty_cell_its_end_mark() {
    let formatted = r#"<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:pPr algn="ctr"/><a:r><a:rPr lang="en-US" sz="1400" b="1"><a:solidFill><a:srgbClr val="C00000"/></a:solidFill></a:rPr><a:t>Old</a:t></a:r><a:r><a:rPr lang="en-US" sz="900"/><a:t> tail</a:t></a:r></a:p></a:txBody><a:tcPr anchor="ctr"><a:solidFill><a:srgbClr val="EEECE1"/></a:solidFill></a:tcPr></a:tc>"#;
    let empty = r#"<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:endParaRPr lang="en-US" sz="1100" i="1"/></a:p></a:txBody><a:tcPr/></a:tc>"#;
    let deck = with_table(&grid(
        &["1828800", "1828800"],
        &[row("457200", &[formatted.into(), empty.into()])],
    ));
    let (written, receipt) =
        apply(&deck, vec![set(0, 0, "New\nLines"), set(0, 1, "Filled")]).unwrap();
    assert!(receipt.verification.passed);
    let xml = slide_xml(&written);
    assert_eq!(
        xml.matches(r#"<a:pPr algn="ctr"/><a:r><a:rPr lang="en-US" sz="1400" b="1"><a:solidFill><a:srgbClr val="C00000"/></a:solidFill></a:rPr>"#).count(),
        2,
        "{xml}"
    );
    assert!(!xml.contains(" tail"));
    assert!(xml.contains(
        r#"<a:tcPr anchor="ctr"><a:solidFill><a:srgbClr val="EEECE1"/></a:solidFill></a:tcPr>"#
    ));
    assert!(xml.contains(r#"<a:r><a:rPr lang="en-US" sz="1100" i="1"/><a:t xml:space="preserve">Filled</a:t></a:r>"#), "{xml}");
    let cells = &table_shape(&written).table.as_ref().unwrap().rows[0].cells;
    for paragraph in &cells[0].paragraphs {
        assert_eq!(paragraph.alignment, "ctr");
        let run = &paragraph.runs[0];
        assert_eq!(
            (run.size, run.weight, run.color.as_str()),
            (14.0, 700, "#C00000")
        );
    }
    let run = &cells[1].paragraphs[0].runs[0];
    assert_eq!(
        (run.text.as_str(), run.size, run.italic),
        ("Filled", 11.0, true)
    );
    assert_eq!(run.size_source, SlideTextSizeSource::Run);
    assert_eq!(cells[0].fill.as_deref(), Some("#EEECE1"));
}

/// A cell with no text body (the schema allows one) gets one before its
/// properties, in the cell's own namespace prefix.
#[test]
fn a_cell_without_a_text_body_gets_one_before_its_properties() {
    let bare = r#"<a:tc><a:tcPr marL="0"/></a:tc>"#;
    let deck = with_table(&grid(
        &["1828800", "1828800"],
        &[row(
            "457200",
            &[bare.into(), cell("", "Kept", NO_PROPERTIES)],
        )],
    ));
    let source = SlidesDocument::open(deck.clone()).unwrap();
    let before = &table_shape(&source).table.as_ref().unwrap().rows[0].cells[0];
    assert!(before.paragraphs.is_empty() && before.editable_text);
    let (written, receipt) = apply(&deck, vec![set(0, 0, "Now\ntext")]).unwrap();
    assert!(receipt.verification.passed);
    assert!(slide_xml(&written).contains(r#"<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t xml:space="preserve">Now</a:t></a:r></a:p><a:p><a:r><a:t xml:space="preserve">text</a:t></a:r></a:p></a:txBody><a:tcPr marL="0"/></a:tc>"#));
    let table = table_shape(&written).table.as_ref().unwrap();
    assert_eq!(texts(table), [["Now\ntext", "Kept"]]);
    assert_eq!(table.rows[0].cells[0].text_body.left_inset, 0.0);
}

/// Writing the text a cell already holds changes nothing: the batch writes
/// nothing and its verification fails closed.
#[test]
fn a_cell_set_to_its_own_text_is_a_no_op() {
    let (written, receipt) = apply(REPORT, vec![set(1, 1, "120")]).unwrap();
    assert!(!receipt.verification.passed);
    assert!(receipt.preservation.parts_patched.is_empty());
    let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
    assert_eq!(slide_xml(&written), slide_xml(&source));
}

/// A readable table's overview text is cut at the retained-text cap, but
/// search and edits read its cells in full, so crossing the cap warns of no
/// search limit and does not fail the edit's verification; the cell's text
/// past the cap is found.
#[test]
fn a_cell_edit_past_the_retained_text_cap_verifies_and_stays_searchable() {
    let cap = RESOURCE_LIMITS.max_retained_text_chars;
    let text = format!("{}needle", "x".repeat(cap));
    let (written, receipt) = apply(REPORT, vec![set(1, 1, &text)]).unwrap();
    assert!(receipt.verification.passed, "{:?}", receipt.verification);
    let shape = table_shape(&written);
    assert_eq!(shape.retained_text.chars().count(), cap);
    assert!(
        !shape
            .warnings
            .iter()
            .any(|warning| warning.contains("are searchable")),
        "{:?}",
        shape.warnings
    );
    let hits = written.search("needle", usize::MAX);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].source, SlidesSearchSource::TableCell);
    assert_eq!(hits[0].cell, Some(SlidesTableCellRef { row: 1, column: 1 }));
}

/// The descriptor says which cells can be rewritten, and every other cell
/// refuses, saying why, before anything is written: a merged continuation
/// (naming the cell that holds its text), a linked or field cell, a cell
/// outside the grid, and an object that is not a table.
#[test]
fn merged_linked_field_outside_and_non_table_cells_refuse() {
    let merged = with_table(&merged_table());
    let document = SlidesDocument::open(merged.clone()).unwrap();
    let editable: Vec<Vec<bool>> = table_shape(&document)
        .table
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .map(|row| row.cells.iter().map(|cell| cell.editable_text).collect())
        .collect();
    assert_eq!(
        editable,
        [[true, false, true], [true, true, true], [true, true, false]]
    );
    assert_refused(
        apply(&merged, vec![set(0, 1, "x")]),
        "Row 0, column 1 of 'Table 2' is covered by a merged cell; its text is in row 0, column 0",
    );
    assert_refused(
        apply(&merged, vec![set(2, 2, "x")]),
        "Row 2, column 2 of 'Table 2' is covered by a merged cell; its text is in row 1, column 2",
    );
    assert_refused(
        apply(&merged, vec![set(3, 0, "x")]),
        "'Table 2' has 3 rows and 3 columns; row 3 and column 0 are zero-based",
    );
    assert_refused(
        apply(&merged, vec![set(0, 3, "x")]),
        "row 0 and column 3 are zero-based",
    );

    let linked = r#"<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US"><a:hlinkClick r:id="rId2"/></a:rPr><a:t>Linked</a:t></a:r></a:p></a:txBody><a:tcPr/></a:tc>"#;
    let field = r#"<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:fld id="{B6F15528-21DE-4FAA-801E-634DDDAF4B2B}" type="slidenum"><a:t>2</a:t></a:fld></a:p></a:txBody><a:tcPr/></a:tc>"#;
    let deck = with_table(&grid(
        &["1828800", "1828800"],
        &[row("457200", &[linked.into(), field.into()])],
    ));
    let document = SlidesDocument::open(deck.clone()).unwrap();
    let cells = &table_shape(&document).table.as_ref().unwrap().rows[0].cells;
    assert!(cells[0].paragraphs[0].runs[0].hyperlink.is_some());
    assert!(!cells[0].editable_text && !cells[1].editable_text);
    for column in [0, 1] {
        assert_refused(
            apply(&deck, vec![set(0, column, "x")]),
            &format!("Row 0, column {column} of 'Table 2' holds a field or hyperlink"),
        );
    }

    let title = SlidesOperation::SetTableCellText {
        anchor: SlidesAnchor {
            part: SLIDE_2.into(),
            shape_id: "2".into(),
        },
        row: 0,
        column: 0,
        text: "x".into(),
    };
    assert_refused(
        apply(REPORT, vec![title]),
        "'Title 1' is not a table the engine reads into cells",
    );
    // A table the reader cannot map stays retained, and refuses too.
    let unmapped = with_table(&grid(
        &["1828800", "1828800"],
        &[row("457200", &[cell("", "A", NO_PROPERTIES)])],
    ));
    assert_refused(
        apply(&unmapped, vec![set(0, 0, "x")]),
        "'Table 2' is not a table the engine reads into cells",
    );
    let error = apply(
        REPORT,
        vec![SlidesOperation::SetTableCellText {
            anchor: SlidesAnchor {
                part: SLIDE_2.into(),
                shape_id: "99".into(),
            },
            row: 0,
            column: 0,
            text: "x".into(),
        }],
    )
    .unwrap_err();
    assert_eq!(error.kind, SlidesErrorKind::StaleAnchor);
    assert_refused(
        apply(REPORT, vec![set(0, 0, "bad\u{7}")]),
        "unsupported control characters",
    );
}

/// Search reads a table cell by cell: each unmerged cell that holds the
/// query is a hit on the frame naming its row and column, editable when the
/// cell is; merged continuations' hidden text is not found.
#[test]
fn search_finds_table_cells_by_row_and_column_and_skips_hidden_merged_text() {
    let document = SlidesDocument::open(with_table(&merged_table())).unwrap();
    let anchor = table_shape(&document).anchor.clone();
    let cells = |query: &str| -> Vec<(Option<SlidesTableCellRef>, bool, String)> {
        document
            .search(query, 20)
            .into_iter()
            .filter(|hit| hit.anchor == anchor)
            .inspect(|hit| assert_eq!(hit.source, SlidesSearchSource::TableCell))
            .map(|hit| (hit.cell, hit.editable, hit.text))
            .collect()
    };
    let at = |row, column| Some(SlidesTableCellRef { row, column });
    assert_eq!(cells("north"), [(at(1, 0), true, "North".to_owned())]);
    assert_eq!(
        cells("h"),
        [
            (at(0, 0), true, "Merged header".to_owned()),
            (at(0, 2), true, "Right".to_owned()),
            (at(1, 0), true, "North".to_owned()),
            (at(2, 0), true, "South".to_owned()),
        ]
    );
    assert!(cells("hidden").is_empty());
}

#[test]
fn insert_row_and_column_preserve_existing_cells_and_frame() {
    let (written, receipt) = apply(
        REPORT,
        vec![
            SlidesOperation::InsertTableRow {
                anchor: table(),
                row: 0,
            },
            SlidesOperation::InsertTableColumn {
                anchor: table(),
                column: 0,
            },
        ],
    )
    .unwrap();
    assert!(receipt.verification.passed);
    assert!(receipt.preservation.untouched_parts_byte_identical);
    assert_eq!(
        texts(table_shape(&written).table.as_ref().unwrap()),
        [
            ["Metric", "", "Value"],
            ["", "", ""],
            ["Revenue", "", "120"]
        ]
    );
}
