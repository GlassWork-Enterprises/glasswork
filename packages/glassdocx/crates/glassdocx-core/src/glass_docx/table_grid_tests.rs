//! `edit_table`'s column and merge actions against the core's own tables,
//! the corpus and Word for Mac's saves of the same edits
//! (`fixtures/docx/native-word/table-column-*`, `table-merge-*`,
//! `table-split.docx`).

use super::*;

/// `normalized_rows`, with an empty paragraph written either way and each
/// tag's attributes in one order. Word rewrites every part it saves: it
/// orders attributes its own way, self-closes an empty paragraph and drops
/// an empty run (`insert_table` writes one for an empty cell).
fn word_rows(document: &DocxDocument) -> Vec<String> {
    normalized_rows(&document_xml(document))
        .into_iter()
        .map(|row| {
            sorted_attributes(
                &row.replace("<w:r></w:r>", "")
                    .replace("<w:p></w:p>", "<w:p/>"),
            )
        })
        .collect()
}

fn sorted_attributes(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let close = open + rest[open..].find('>').unwrap();
        let tag = &rest[open + 1..close];
        let (body, empty) = match tag.strip_suffix('/') {
            Some(body) => (body, "/"),
            None => (tag, ""),
        };
        let mut parts: Vec<&str> = body.split(' ').filter(|part| !part.is_empty()).collect();
        let name = parts.remove(0);
        parts.sort_unstable();
        out.push('<');
        out.push_str(
            &std::iter::once(name)
                .chain(parts)
                .collect::<Vec<_>>()
                .join(" "),
        );
        out.push_str(empty);
        out.push('>');
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Each row's cells as `span`, `span restart` or `span continue`.
fn shape(document: &DocxDocument, table: usize) -> Vec<Vec<String>> {
    document.descriptor().tables[table]
        .rows
        .iter()
        .map(|row| {
            row.cells
                .iter()
                .map(|cell| match cell.vertical_merge {
                    None => cell.column_span.to_string(),
                    Some(DocxVerticalMerge::Restart) => format!("{} restart", cell.column_span),
                    Some(DocxVerticalMerge::Continue) => format!("{} continue", cell.column_span),
                })
                .collect()
        })
        .collect()
}

/// Every `continue` cell sits under a `restart` or `continue` cell of the
/// same grid columns: a continue without a restart makes Word repair.
fn assert_merges_pair(document: &DocxDocument) {
    for table in &document.descriptor().tables {
        let placed: Vec<Vec<(usize, usize, Option<DocxVerticalMerge>)>> = table
            .rows
            .iter()
            .map(|row| {
                let mut column = 0;
                row.cells
                    .iter()
                    .map(|cell| {
                        let at = column;
                        column += cell.column_span;
                        (at, cell.column_span, cell.vertical_merge)
                    })
                    .collect()
            })
            .collect();
        for (index, row) in placed.iter().enumerate() {
            for (start, span, merge) in row {
                if *merge != Some(DocxVerticalMerge::Continue) {
                    continue;
                }
                let above = index
                    .checked_sub(1)
                    .and_then(|above| placed[above].iter().find(|cell| cell.0 == *start));
                assert!(
                    matches!(above, Some((_, above_span, Some(_))) if above_span == span),
                    "row {} continues nothing at grid column {start}",
                    index + 1
                );
            }
        }
    }
}

/// A three-row, three-column table with empty cells, as the Word oracle's
/// source (`merge-empty.docx`) holds it.
fn with_empty_cells() -> DocxDocument {
    table_document(
        vec![
            vec!["Alpha".into(), "".into(), "Gamma".into()],
            vec!["".into(), "Echo".into(), "".into()],
            vec!["Golf".into(), "Hotel".into(), "India".into()],
        ],
        vec![2400, 2400, 2400],
    )
}

fn table_document(rows: Vec<Vec<String>>, widths: Vec<u32>) -> DocxDocument {
    let source = DocxDocument::create(&DocxCreateSpec {
        title: Some("Merge with empty cells".into()),
        paragraphs: vec![DocxNewParagraph {
            text: "The table below has empty cells.".into(),
            style: None,
        }],
        ..Default::default()
    })
    .unwrap();
    passed(
        &source,
        false,
        vec![DocxOperation::InsertTable {
            after: None,
            table: DocxTableSpec {
                rows,
                header_rows: 0,
                column_widths_twips: Some(widths),
            },
        }],
    )
    .0
}

/// The anchor of the first paragraph of row `row`, cell `cell`.
fn cell_at(document: &DocxDocument, table: usize, row: usize, cell: usize) -> DocxAnchor {
    let ordinal = document.descriptor().tables[table].rows[row].cells[cell].paragraph_ordinals[0];
    document.descriptor().paragraphs[ordinal].anchor.clone()
}

fn texts(document: &DocxDocument, table: usize, row: usize, cell: usize) -> Vec<String> {
    document.descriptor().tables[table].rows[row].cells[cell]
        .paragraph_ordinals
        .iter()
        .map(|ordinal| document.descriptor().paragraphs[*ordinal].text.clone())
        .collect()
}

fn merge(rows: usize, columns: usize) -> DocxTableAction {
    DocxTableAction::MergeCells { rows, columns }
}

fn insert(position: DocxColumnPosition) -> DocxTableAction {
    DocxTableAction::InsertColumn { position }
}

#[test]
fn an_inserted_column_is_the_column_word_writes() {
    let source = analyst();
    let (document, receipt) = passed(
        &source,
        false,
        vec![edit(at(&source, "100"), insert(DocxColumnPosition::Right))],
    );
    assert!(!receipt.steps[0].tracked);
    let word = fixture("native-word/table-column-insert.docx");
    assert_eq!(word_rows(&document), word_rows(&word));
    let table = &document.descriptor().tables[0];
    assert_eq!(table.column_widths_twips, vec![3600, 1800, 1800, 1800]);
    assert_eq!(
        table.column_widths_twips,
        word.descriptor().tables[0].column_widths_twips
    );
    assert_eq!(
        cells(&document, 0),
        vec![
            vec!["Metric", "2025", "", "2026"],
            vec!["Revenue", "100", "", "112"],
            vec!["Gross margin", "45%", "", "47%"],
        ]
    );
    // A fixed table width follows the grid, as in Word's save.
    assert!(document_xml(&document).contains(r#"w:w="9000" w:type="dxa""#));
    assert!(document_xml(&word).contains(r#"<w:tblW w:w="9000" w:type="dxa"/>"#));

    // Word's new column copies the column it pushes right: right of a
    // 1000-twip column, before a 2000-twip one, it is 2000 twips wide.
    let widths = table_document(
        vec![
            vec!["A1".into(), "B1".into(), "C1".into()],
            vec!["A2".into(), "B2".into(), "C2".into()],
        ],
        vec![1000, 2000, 3000],
    );
    let (wider, _) = passed(
        &widths,
        false,
        vec![edit(at(&widths, "A2"), insert(DocxColumnPosition::Right))],
    );
    let word = fixture("native-word/table-column-insert-widths.docx");
    assert_eq!(word_rows(&wider), word_rows(&word));
    assert_eq!(
        wider.descriptor().tables[0].column_widths_twips,
        vec![1000, 2000, 2000, 3000]
    );
    // Left of a column is the same place as right of the one before it; at
    // the table's end the new column copies the last.
    let (left, _) = passed(
        &widths,
        false,
        vec![edit(at(&widths, "B1"), insert(DocxColumnPosition::Left))],
    );
    assert_eq!(word_rows(&left), word_rows(&word));
    let (end, _) = passed(
        &widths,
        false,
        vec![edit(at(&widths, "C1"), insert(DocxColumnPosition::Right))],
    );
    assert_eq!(
        end.descriptor().tables[0].column_widths_twips,
        vec![1000, 2000, 3000, 3000]
    );
    assert_eq!(
        cells(&end, 0),
        vec![vec!["A1", "B1", "C1", ""], vec!["A2", "B2", "C2", ""]]
    );
}

#[test]
fn a_deleted_column_is_the_column_word_removes() {
    let source = analyst_with_closing();
    let closing = at(&source, "Closing");
    let (document, receipt) = passed(
        &source,
        false,
        vec![
            // Pinned after the table: the removed cells' paragraphs shift it.
            DocxOperation::SetParagraphText {
                anchor: closing,
                text: "Closing, updated".into(),
            },
            edit(at(&source, "100"), DocxTableAction::DeleteColumn {}),
        ],
    );
    assert!(receipt.verification.passed);
    let word = fixture("native-word/table-column-delete.docx");
    assert_eq!(word_rows(&document), word_rows(&word));
    assert_eq!(
        document.descriptor().tables[0].column_widths_twips,
        vec![3600, 1800]
    );
    assert!(document_xml(&document).contains(r#"w:w="5400" w:type="dxa""#));
    assert_eq!(
        document.descriptor().paragraphs.last().unwrap().text,
        "Closing, updated"
    );
}

#[test]
fn merged_cells_are_the_cells_word_writes_and_keep_every_paragraph_in_order() {
    let source = analyst_with_closing();
    let closing = at(&source, "Closing");
    let (document, _) = passed(
        &source,
        false,
        vec![
            DocxOperation::SetParagraphText {
                anchor: closing,
                text: "Closing, updated".into(),
            },
            edit(at(&source, "100"), merge(2, 2)),
        ],
    );
    let word = fixture("native-word/table-merge-rectangle.docx");
    assert_eq!(word_rows(&document), word_rows(&word));
    assert_eq!(shape(&document, 0), shape(&word, 0));
    assert_eq!(
        shape(&document, 0),
        vec![
            vec!["1", "1", "1"],
            vec!["1", "2 restart"],
            vec!["1", "2 continue"],
        ]
    );
    assert_eq!(texts(&document, 0, 1, 1), ["100", "112", "45%", "47%"]);
    // The continue cell holds one empty paragraph, as Word writes it.
    assert_eq!(texts(&document, 0, 2, 1), [""]);
    assert_merges_pair(&document);
    assert_eq!(
        document.descriptor().paragraphs.last().unwrap().text,
        "Closing, updated"
    );

    // Across one row, and down one column.
    let (across, _) = passed(&source, false, vec![edit(at(&source, "2025"), merge(1, 2))]);
    assert_eq!(shape(&across, 0)[0], vec!["1", "2"]);
    assert_eq!(texts(&across, 0, 0, 1), ["2025", "2026"]);
    let (down, _) = passed(
        &source,
        false,
        vec![edit(at(&source, "Revenue"), merge(2, 1))],
    );
    assert_eq!(
        shape(&down, 0),
        vec![
            vec!["1", "1", "1"],
            vec!["1 restart", "1", "1"],
            vec!["1 continue", "1", "1"],
        ]
    );
    assert_eq!(texts(&down, 0, 1, 0), ["Revenue", "Gross margin"]);
    assert_merges_pair(&down);
    // The whole table into one cell: its first paragraph is still the
    // table's, and the header row keeps its properties.
    let (whole, _) = passed(
        &source,
        false,
        vec![edit(at(&source, "Metric"), merge(3, 3))],
    );
    assert_eq!(
        shape(&whole, 0),
        vec![vec!["3 restart"], vec!["3 continue"], vec!["3 continue"]]
    );
    assert_eq!(texts(&whole, 0, 0, 0).len(), 9);
    assert_eq!(whole.descriptor().tables[0].header_rows, 1);
}

#[test]
fn an_empty_cell_adds_no_paragraph_to_a_merge_as_in_word() {
    let source = with_empty_cells();
    // Two rows of two cells: Alpha, (empty), (empty), Echo.
    let (square, _) = passed(
        &source,
        false,
        vec![edit(at(&source, "Alpha"), merge(2, 2))],
    );
    let word = fixture("native-word/table-merge-empty.docx");
    assert_eq!(word_rows(&square), word_rows(&word));
    assert_eq!(texts(&square, 0, 0, 0), ["Alpha", "Echo"]);
    assert_merges_pair(&square);
    // The first cell empty: its paragraph goes too.
    let (first_empty, _) = passed(
        &source,
        false,
        vec![edit(cell_at(&source, 0, 1, 0), merge(1, 2))],
    );
    let word = fixture("native-word/table-merge-empty-first.docx");
    assert_eq!(word_rows(&first_empty), word_rows(&word));
    assert_eq!(texts(&first_empty, 0, 1, 0), ["Echo"]);
    // Every cell empty: the first keeps its own paragraph.
    let blank = table_document(
        vec![vec!["".into(), "".into()], vec!["x".into(), "y".into()]],
        vec![2400, 2400],
    );
    let (all_empty, _) = passed(
        &blank,
        false,
        vec![edit(cell_at(&blank, 0, 0, 0), merge(1, 2))],
    );
    assert_eq!(texts(&all_empty, 0, 0, 0), [""]);
    assert_eq!(shape(&all_empty, 0), vec![vec!["2"], vec!["1", "1"]]);
}

#[test]
fn a_split_cell_is_the_row_word_writes_and_undoes_a_merge() {
    let report = fixture("report.docx");
    let (split, _) = passed(
        &report,
        false,
        vec![edit(
            at(&report, "2,660 (merged)"),
            DocxTableAction::SplitCell {},
        )],
    );
    let word = fixture("native-word/table-split.docx");
    assert_eq!(word_rows(&split), word_rows(&word));
    assert_eq!(shape(&split, 0)[3], vec!["1", "1", "1"]);
    assert_eq!(texts(&split, 0, 3, 1), ["2,660 (merged)"]);
    assert_eq!(texts(&split, 0, 3, 2), [""]);
    // A merge across columns, then its split, is the table again.
    let source = analyst();
    let (merged, _) = passed(&source, false, vec![edit(at(&source, "100"), merge(1, 2))]);
    let (again, _) = passed(
        &merged,
        false,
        vec![edit(at(&merged, "100"), DocxTableAction::SplitCell {})],
    );
    assert_eq!(shape(&again, 0), shape(&source, 0));
    assert_eq!(cells(&again, 0)[1], vec!["Revenue", "100\n112", ""]);
}

/// A document whose body is `body`, written with the `w` prefix.
fn patched(body: &str) -> DocxDocument {
    let xml = format!(
        r#"<w:document xmlns:w="{WML_NAMESPACE}"><w:body>{body}<w:p><w:r><w:t>After</w:t></w:r></w:p><w:sectPr/></w:body></w:document>"#
    );
    apply(
        &DocxDocument::create(&DocxCreateSpec::default()).unwrap(),
        false,
        vec![DocxOperation::PatchPart {
            part: "word/document.xml".into(),
            xml,
        }],
    )
    .unwrap()
    .0
}

fn refused(document: &DocxDocument, text: &str, action: DocxTableAction, tracked: bool) -> String {
    apply(document, tracked, vec![edit(at(document, text), action)]).unwrap_err()
}

#[test]
fn track_changes_refuses_each_column_and_merge_edit_by_name() {
    let source = analyst();
    for action in [
        insert(DocxColumnPosition::Left),
        DocxTableAction::DeleteColumn {},
        merge(1, 2),
        DocxTableAction::SplitCell {},
    ] {
        let name = match &action {
            DocxTableAction::InsertColumn { .. } => "insert_column",
            DocxTableAction::DeleteColumn {} => "delete_column",
            DocxTableAction::MergeCells { .. } => "merge_cells",
            _ => "split_cell",
        };
        let error = refused(&source, "100", action, true);
        assert!(
            error.contains(&format!("{name} cannot be tracked"))
                && error.contains("turn Track Changes off"),
            "{error}"
        );
    }
}

#[test]
fn a_column_edit_across_a_merged_cell_is_refused_by_name() {
    // report.docx's last row: "Total", then "2,660 (merged)" across grid
    // columns 2 and 3.
    let report = fixture("report.docx");
    let error = refused(&report, "Revenue", insert(DocxColumnPosition::Right), false);
    assert!(
        error.contains("row 4 cell 2 is merged across grid columns 2–3")
            && error.contains("insert_column would add grid column 3"),
        "{error}"
    );
    let error = refused(&report, "Revenue", DocxTableAction::DeleteColumn {}, false);
    assert!(
        error.contains("row 4 cell 2 is merged across grid columns 2–3"),
        "{error}"
    );
    // Beside the merge the column goes in, and the merged cell's own
    // columns go out together.
    let (inserted, _) = passed(
        &report,
        false,
        vec![edit(
            at(&report, "Revenue"),
            insert(DocxColumnPosition::Left),
        )],
    );
    assert_eq!(shape(&inserted, 0)[3], vec!["1", "1", "2"]);
    let (deleted, _) = passed(
        &report,
        false,
        vec![edit(
            at(&report, "2,660 (merged)"),
            DocxTableAction::DeleteColumn {},
        )],
    );
    assert_eq!(
        deleted.descriptor().tables[0].column_widths_twips,
        vec![2880]
    );
    assert_eq!(
        cells(&deleted, 0),
        vec![
            vec!["Quarter"],
            vec!["Q1 2026"],
            vec!["Q2 2026"],
            vec!["Total"]
        ]
    );
    // A vertical merge inside the deleted column goes with it.
    let merged = merged();
    let (without, _) = passed(
        &merged,
        false,
        vec![edit(
            at(&merged, "Merged"),
            DocxTableAction::DeleteColumn {},
        )],
    );
    assert_eq!(cells(&without, 0), vec![vec!["A"], vec!["B"], vec!["C"]]);
    assert_eq!(shape(&without, 0), vec![vec!["1"]; 3]);
    let (without, _) = passed(
        &merged,
        false,
        vec![edit(at(&merged, "A"), DocxTableAction::DeleteColumn {})],
    );
    assert_eq!(
        shape(&without, 0),
        vec![vec!["1 restart"], vec!["1 continue"], vec!["1"]]
    );
}

#[test]
fn merges_that_would_break_a_merge_or_leave_the_table_are_refused() {
    let source = analyst();
    for (action, text, bound) in [
        (merge(1, 1), "100", "two cells at least"),
        (merge(0, 2), "100", "1–50 rows and 1–63 columns"),
        (merge(51, 1), "100", "1–50 rows"),
        (merge(1, 64), "100", "1–63 columns"),
        (
            merge(1, 3),
            "100",
            "2 cells from the anchored one rightwards",
        ),
        (merge(3, 1), "100", "2 rows from the anchored one down"),
        (DocxTableAction::SplitCell {}, "100", "spans one column"),
        (
            DocxTableAction::DeleteColumn {},
            "Metric",
            "remove every column",
        ),
    ] {
        let single = table_document(vec![vec!["Metric".into()], vec!["x".into()]], vec![2000]);
        let document = match action {
            DocxTableAction::DeleteColumn {} => &single,
            _ => &source,
        };
        let error = refused(document, text, action, false);
        assert!(error.contains(bound), "{bound}: {error}");
    }
    // The merged table: rows 1–2 of the first column are one cell.
    let merged = merged();
    let error = refused(&merged, "", merge(1, 2), false);
    assert!(
        error.contains("row 2 cell 1 continues a cell merged down"),
        "{error}"
    );
    let error = refused(&merged, "Merged", merge(1, 2), false);
    assert!(
        error.contains("row 2 cell 1 continues a merged cell from inside the merge"),
        "{error}"
    );
    let error = refused(&merged, "Merged", DocxTableAction::SplitCell {}, false);
    assert!(error.contains("spans one column"), "{error}");
    // Rows 1 and 2 merged down, then across: the whole merge is inside.
    let (wider, _) = passed(
        &merged,
        false,
        vec![edit(at(&merged, "Merged"), merge(2, 2))],
    );
    assert_eq!(
        shape(&wider, 0),
        vec![vec!["2 restart"], vec!["2 continue"], vec!["1", "1"]]
    );
    assert_eq!(texts(&wider, 0, 0, 0), ["Merged", "A", "B"]);
    assert_merges_pair(&wider);

    // A cell merged across and down refuses a split; a merge crossing a
    // merged cell's edge refuses by name.
    let report = fixture("report.docx");
    let error = refused(&report, "1,410", merge(2, 1), false);
    assert!(
        error.contains("row 4 cell 2 is merged across grid columns 2–3")
            && error.contains("edge of the merge"),
        "{error}"
    );
    let (down, _) = passed(
        &report,
        false,
        vec![edit(at(&report, "1,410"), merge(2, 2))],
    );
    assert_eq!(shape(&down, 0)[2], vec!["1", "2 restart"]);
    let error = refused(&down, "1,410", DocxTableAction::SplitCell {}, false);
    assert!(error.contains("also merged down"), "{error}");
}

#[test]
fn tables_a_column_or_merge_edit_cannot_place_are_refused_by_name() {
    // Word's tracked header-row and width change: property history.
    let word = fixture("native-word/table-header-width-tracked.docx");
    let anchor = word
        .descriptor()
        .paragraphs
        .iter()
        .find(|p| p.table_ordinal.is_some())
        .unwrap()
        .anchor
        .clone();
    let error = apply(&word, false, vec![edit(anchor, merge(1, 2))]).unwrap_err();
    assert!(
        error.contains("tracked changes to its cells or grid (w:"),
        "{error}"
    );
    // A row starting one grid column in.
    let cell = |text: &str| format!("<w:tc><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>");
    let grid = r#"<w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid>"#;
    let offset = patched(&format!(
        r#"<w:tbl>{grid}<w:tr>{}{}</w:tr><w:tr><w:trPr><w:gridBefore w:val="1"/></w:trPr>{}</w:tr></w:tbl>"#,
        cell("A"),
        cell("B"),
        cell("Late")
    ));
    for action in [
        insert(DocxColumnPosition::Right),
        DocxTableAction::DeleteColumn {},
    ] {
        let error = refused(&offset, "B", action, false);
        assert!(
            error.contains("row 2 leaves grid columns without cells"),
            "{error}"
        );
    }
    let error = refused(&offset, "A", merge(2, 1), false);
    assert!(
        error.contains("row 2 has no cell under some of grid columns 1–1"),
        "{error}"
    );
    // A bookmark end between the cells to merge would be lost with them.
    let marked = patched(&format!(
        r#"<w:tbl>{grid}<w:tr>{}<w:bookmarkEnd w:id="7"/>{}</w:tr></w:tbl>"#,
        cell("A"),
        cell("B")
    ));
    let error = refused(&marked, "A", merge(1, 2), false);
    assert!(
        error.contains("row 1 holds a w:bookmarkEnd between the cells to merge"),
        "{error}"
    );
    // Over the cells it has, such a row merges.
    let (down, _) = passed(&offset, false, vec![edit(at(&offset, "B"), merge(2, 1))]);
    assert_eq!(
        shape(&down, 0),
        vec![vec!["1", "1 restart"], vec!["1 continue"]]
    );
    assert_eq!(texts(&down, 0, 0, 1), ["B", "Late"]);
    // A row whose cells cover only part of the rectangle (one cell, then
    // w:gridAfter): merging over it would write a row wider than the grid.
    let short = patched(&format!(
        r#"<w:tbl>{grid}<w:tr>{}{}</w:tr><w:tr><w:trPr><w:gridAfter w:val="1"/></w:trPr>{}</w:tr></w:tbl>"#,
        cell("A"),
        cell("B"),
        cell("Early")
    ));
    let error = refused(&short, "A", merge(2, 2), false);
    assert!(
        error.contains("row 2 has no cell under some of grid columns 1–2"),
        "{error}"
    );
}

#[test]
fn rows_and_tables_the_receipt_cannot_judge_are_refused_by_name() {
    let cell = |text: &str| format!("<w:tc><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>");
    let grid = r#"<w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid>"#;
    // A tracked row in the rectangle: merging would bury its mark.
    for (mark, row, text, action, kind) in [
        ("ins", 2, "A", merge(2, 1), "insertion"),
        ("del", 1, "A", merge(1, 2), "deletion"),
    ] {
        let tracked = format!(
            r#"<w:trPr><w:{mark} w:id="9" w:author="Ann" w:date="2026-09-29T00:00:00Z"/></w:trPr>"#
        );
        let rows = if row == 1 {
            format!(
                "<w:tr>{tracked}{}{}</w:tr><w:tr>{}{}</w:tr>",
                cell("A"),
                cell("B"),
                cell("C"),
                cell("D")
            )
        } else {
            format!(
                "<w:tr>{}{}</w:tr><w:tr>{tracked}{}{}</w:tr>",
                cell("A"),
                cell("B"),
                cell("C"),
                cell("D")
            )
        };
        let document = patched(&format!("<w:tbl>{grid}{rows}</w:tbl>"));
        let error = refused(&document, text, action, false);
        assert!(
            error.contains(&format!(
                "row {row} is a tracked {kind}; accept or reject it"
            )),
            "{error}"
        );
    }
    // Word 97's horizontal merge.
    let hmerge = patched(&format!(
        r#"<w:tbl>{grid}<w:tr><w:tc><w:tcPr><w:hMerge w:val="restart"/></w:tcPr><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc><w:tc><w:tcPr><w:hMerge/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>"#
    ));
    let error = refused(&hmerge, "A", insert(DocxColumnPosition::Right), false);
    assert!(error.contains("the Word 97 way (w:hMerge)"), "{error}");
    // No grid to place a column or merge on.
    let gridless = patched(&format!(
        "<w:tbl><w:tblPr/><w:tr>{}{}</w:tr></w:tbl>",
        cell("A"),
        cell("B")
    ));
    let error = refused(&gridless, "A", merge(1, 2), false);
    assert!(error.contains("the table has no grid columns"), "{error}");
    // A cell in a content control: the row's cells cannot be matched.
    let controlled = patched(&format!(
        "<w:tbl>{grid}<w:tr>{}<w:sdt><w:sdtContent>{}</w:sdtContent></w:sdt></w:tr></w:tbl>",
        cell("A"),
        cell("B")
    ));
    let error = refused(&controlled, "A", insert(DocxColumnPosition::Right), false);
    assert!(
        error.contains("row 1's cells could not be matched to its markup"),
        "{error}"
    );
    // Word's widest grid takes no further column.
    let widest = table_document(
        vec![(1..=63).map(|column| format!("C{column}")).collect()],
        vec![500; 63],
    );
    let error = refused(&widest, "C1", insert(DocxColumnPosition::Left), false);
    assert!(
        error.contains("the table has 63 grid columns, Word's most"),
        "{error}"
    );
}

/// Grid and cell widths arrive from the file, up to `u32::MAX` each; a sum
/// of them is refused by name, never an overflow (a panic in a debug build,
/// a wrapped width in a release one).
#[test]
fn huge_widths_from_the_file_are_refused_by_name() {
    let huge = u32::MAX;
    let cell = |text: &str| {
        format!(
            r#"<w:tc><w:tcPr><w:tcW w:w="{huge}" w:type="dxa"/></w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>"#
        )
    };
    let crafted = patched(&format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="{huge}" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="{huge}"/><w:gridCol w:w="{huge}"/><w:gridCol w:w="{huge}"/></w:tblGrid><w:tr>{}{}{}</w:tr></w:tbl>"#,
        cell("A"),
        cell("B"),
        cell("C")
    ));
    assert_eq!(
        crafted.descriptor().tables[0].column_widths_twips,
        vec![huge; 3]
    );
    let two = 2 * u64::from(huge);
    let error = refused(&crafted, "A", DocxTableAction::DeleteColumn {}, false);
    assert!(
        error.contains(&format!(
            "the table would be {two} twips wide, beyond Word's 31680"
        )),
        "{error}"
    );
    let error = refused(&crafted, "A", merge(1, 3), false);
    assert!(
        error.contains(&format!(
            "the merged cell would be {} twips wide, beyond Word's 31680",
            3 * u64::from(huge)
        )),
        "{error}"
    );
    let error = refused(&crafted, "A", insert(DocxColumnPosition::Right), false);
    assert!(
        error.contains(&format!(
            "the table would be {} twips wide",
            4 * u64::from(huge)
        )),
        "{error}"
    );
}

/// Word's merge adds nothing from an empty cell, but a cell whose one
/// paragraph holds only a bookmark or a comment range is not empty: the
/// anchor moves with it.
#[test]
fn a_cell_holding_only_an_anchor_joins_a_merge() {
    let grid = r#"<w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid>"#;
    for (anchor, kept) in [
        (
            r#"<w:bookmarkStart w:id="0" w:name="Mark"/><w:bookmarkEnd w:id="0"/>"#,
            r#"w:name="Mark""#,
        ),
        (
            r#"<w:commentRangeStart w:id="0"/><w:commentRangeEnd w:id="0"/>"#,
            "commentRangeStart",
        ),
    ] {
        let document = patched(&format!(
            "<w:tbl>{grid}<w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc><w:tc><w:p>{anchor}</w:p></w:tc></w:tr></w:tbl>"
        ));
        let (merged, _) = passed(
            &document,
            false,
            vec![edit(at(&document, "A"), merge(1, 2))],
        );
        assert_eq!(shape(&merged, 0), vec![vec!["2"]]);
        assert_eq!(texts(&merged, 0, 0, 0), ["A", ""]);
        assert!(document_xml(&merged).contains(kept), "{anchor}");
    }
}

#[test]
fn the_receipt_check_fails_a_table_without_the_cells_the_step_promised() {
    let source = analyst();
    let xml = document_xml(&source);
    let main: Vec<_> = source
        .descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == "word/document.xml")
        .collect();
    for (text, action) in [
        ("100", insert(DocxColumnPosition::Right)),
        ("100", DocxTableAction::DeleteColumn {}),
        ("100", merge(2, 2)),
        ("2025", merge(1, 2)),
    ] {
        let part_ordinal = main.iter().position(|p| p.text == text).unwrap();
        let edit = super::super::apply(
            &xml,
            source.descriptor(),
            main[part_ordinal],
            part_ordinal,
            &action,
            None,
        )
        .unwrap();
        // Checked against the unedited source, the promise is missing.
        let (verified, _, detail) = check(
            &edit.expect,
            source.descriptor(),
            &source.package(),
            "word/document.xml",
        );
        assert!(!verified, "{action:?}: {detail}");
        assert!(detail.contains("subsequent transaction"), "{detail}");
    }
    // A split checked against the table before it: the row still spans 2.
    let report = fixture("report.docx");
    let xml = document_xml(&report);
    let main: Vec<_> = report
        .descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == "word/document.xml")
        .collect();
    let part_ordinal = main
        .iter()
        .position(|p| p.text == "2,660 (merged)")
        .unwrap();
    let step = super::super::apply(
        &xml,
        report.descriptor(),
        main[part_ordinal],
        part_ordinal,
        &DocxTableAction::SplitCell {},
        None,
    )
    .unwrap();
    let (verified, _, detail) = check(
        &step.expect,
        report.descriptor(),
        &report.package(),
        "word/document.xml",
    );
    assert!(
        !verified && detail.contains("row 4 spans [1, 2], expected [1, 1, 1]"),
        "{detail}"
    );

    // A merge whose cell lost a paragraph: the texts, not only the shape.
    let (merged, _) = passed(&source, false, vec![edit(at(&source, "100"), merge(1, 2))]);
    let part_ordinal = main_ordinal(&source, "100");
    let step = super::super::apply(
        &xml_of(&source),
        source.descriptor(),
        &source.descriptor().paragraphs[part_ordinal],
        part_ordinal,
        &merge(1, 2),
        None,
    )
    .unwrap();
    let (verified, _, _) = check(
        &step.expect,
        merged.descriptor(),
        &merged.package(),
        "word/document.xml",
    );
    assert!(verified);
    let (lost, _) = passed(
        &merged,
        false,
        vec![DocxOperation::DeleteParagraph {
            anchor: at(&merged, "112"),
        }],
    );
    let (verified, _, detail) = check(
        &step.expect,
        lost.descriptor(),
        &lost.package(),
        "word/document.xml",
    );
    assert!(
        !verified && detail.contains(r#"row 2 cell 2 reads ["100"], expected ["100", "112"]"#),
        "{detail}"
    );
}

fn xml_of(document: &DocxDocument) -> String {
    document_xml(document)
}

/// The main-part ordinal of the paragraph reading `text` (the analyst
/// document has paragraphs in no other part).
fn main_ordinal(document: &DocxDocument, text: &str) -> usize {
    document
        .descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == "word/document.xml")
        .position(|paragraph| paragraph.text == text)
        .unwrap()
}

#[test]
fn moved_and_added_paragraphs_keep_other_steps_addressed() {
    let source = analyst_with_closing();
    // A step pinned to a paragraph a later merge moves fails by name
    // rather than reading whatever sits there now.
    let (_, receipt) = apply(
        &source,
        false,
        vec![
            DocxOperation::SetParagraphText {
                anchor: at(&source, "112"),
                text: "112.5".into(),
            },
            edit(at(&source, "100"), merge(1, 2)),
        ],
    )
    .unwrap();
    assert!(!receipt.verification.passed);
    assert!(
        receipt.verification.checks_failed[0].contains("was removed by step 2"),
        "{:?}",
        receipt.verification.checks_failed
    );
    // Steps after the table, and cells the edit did not touch, follow an
    // inserted column, a split and a merge down.
    for action in [insert(DocxColumnPosition::Left), merge(2, 1)] {
        let (document, _) = passed(
            &source,
            false,
            vec![
                DocxOperation::SetParagraphText {
                    anchor: at(&source, "47%"),
                    text: "48%".into(),
                },
                DocxOperation::SetParagraphText {
                    anchor: at(&source, "Closing"),
                    text: "Closing, updated".into(),
                },
                edit(at(&source, "2025"), action),
            ],
        );
        assert!(document
            .descriptor()
            .paragraphs
            .iter()
            .any(|paragraph| paragraph.text == "48%"));
    }
    let report = fixture("report.docx");
    let last = report
        .descriptor()
        .paragraphs
        .iter()
        .rfind(|paragraph| {
            paragraph.anchor.part == "word/document.xml" && paragraph.table_ordinal.is_none()
        })
        .unwrap()
        .text
        .clone();
    passed(
        &report,
        false,
        vec![
            DocxOperation::SetParagraphText {
                anchor: at(&report, &last),
                text: format!("{last} (checked)"),
            },
            edit(at(&report, "2,660 (merged)"), DocxTableAction::SplitCell {}),
        ],
    );
}

#[test]
fn a_column_holding_a_comment_is_refused_and_a_merge_carries_it() {
    let source = analyst();
    let (commented, _) = passed(
        &source,
        false,
        vec![DocxOperation::AddComment {
            anchor: at(&source, "112"),
            text: "Check".into(),
        }],
    );
    let error = refused(&commented, "2026", DocxTableAction::DeleteColumn {}, false);
    assert!(
        error.contains("the column to remove holds a comment in row 2"),
        "{error}"
    );
    let (merged, _) = passed(
        &commented,
        false,
        vec![edit(at(&commented, "100"), merge(1, 2))],
    );
    assert_eq!(texts(&merged, 0, 1, 1), ["100", "112"]);
    assert_eq!(merged.descriptor().comments.len(), 1);
    assert!(document_xml(&merged).contains("commentRangeStart"));
}

/// A document that binds WordprocessingML to another prefix, or to the
/// default namespace, still reads its new cells, grid and widths.
#[test]
fn edits_bind_their_namespace_without_a_source_w_prefix() {
    for (prefix, declarations) in [
        (
            "",
            format!(r#"xmlns="{WML_NAMESPACE}" xmlns:a="{WML_NAMESPACE}""#),
        ),
        ("a:", format!(r#"xmlns:a="{WML_NAMESPACE}""#)),
    ] {
        let cell = |text: &str, span: &str| {
            format!(
                r#"<{prefix}tc><{prefix}tcPr><{prefix}tcW a:w="2000" a:type="dxa"/>{span}</{prefix}tcPr><{prefix}p><{prefix}r><{prefix}t>{text}</{prefix}t></{prefix}r></{prefix}p></{prefix}tc>"#
            )
        };
        let wide = format!(r#"<{prefix}gridSpan a:val="2"/>"#);
        let xml = format!(
            r#"<{prefix}document {declarations}><{prefix}body><{prefix}tbl><{prefix}tblPr><{prefix}tblW a:w="4000" a:type="dxa"/></{prefix}tblPr><{prefix}tblGrid><{prefix}gridCol a:w="2000"/><{prefix}gridCol a:w="2000"/></{prefix}tblGrid><{prefix}tr>{}{}</{prefix}tr><{prefix}tr>{}</{prefix}tr></{prefix}tbl><{prefix}p><{prefix}r><{prefix}t>After</{prefix}t></{prefix}r></{prefix}p><{prefix}sectPr/></{prefix}body></{prefix}document>"#,
            cell("A", ""),
            cell("B", ""),
            cell("Wide", &wide),
        );
        let (source, _) = apply(
            &DocxDocument::create(&DocxCreateSpec::default()).unwrap(),
            false,
            vec![DocxOperation::PatchPart {
                part: "word/document.xml".into(),
                xml,
            }],
        )
        .unwrap();
        let (document, _) = passed(
            &source,
            false,
            vec![edit(at(&source, "B"), insert(DocxColumnPosition::Right))],
        );
        let table = &document.descriptor().tables[0];
        assert_eq!(
            table.column_widths_twips,
            vec![2000, 2000, 2000],
            "{prefix}"
        );
        let written = document_xml(&document);
        assert!(written.contains(r#"a:w="6000" a:type="dxa""#), "{written}");
        assert!(!written.contains(
            r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" w:w"#
        ));
        let (split, _) = passed(
            &source,
            false,
            vec![edit(at(&source, "Wide"), DocxTableAction::SplitCell {})],
        );
        assert_eq!(shape(&split, 0), vec![vec!["1", "1"], vec!["1", "1"]]);
        let (merged, _) = passed(&source, false, vec![edit(at(&source, "A"), merge(2, 2))]);
        assert_eq!(texts(&merged, 0, 0, 0), ["A", "B", "Wide"], "{prefix}");
        let (narrower, _) = passed(
            &split,
            false,
            vec![edit(at(&split, "A"), DocxTableAction::DeleteColumn {})],
        );
        assert!(document_xml(&narrower).contains(r#"a:w="2000" a:type="dxa""#));
    }
}

#[test]
fn column_and_merge_edits_are_wire_actions_tagged_by_kind() {
    let anchor = serde_json::json!({ "kind": "docx", "part": "word/document.xml", "paragraph_id": "AAAA0001" });
    for (value, action) in [
        (
            serde_json::json!({ "kind": "insert_column", "position": "left" }),
            insert(DocxColumnPosition::Left),
        ),
        (
            serde_json::json!({ "kind": "delete_column" }),
            DocxTableAction::DeleteColumn {},
        ),
        (
            serde_json::json!({ "kind": "merge_cells", "rows": 2, "columns": 3 }),
            merge(2, 3),
        ),
        (
            serde_json::json!({ "kind": "split_cell" }),
            DocxTableAction::SplitCell {},
        ),
    ] {
        let operation: DocxOperation = serde_json::from_value(
            serde_json::json!({ "op": "edit_table", "anchor": anchor, "action": value }),
        )
        .unwrap();
        assert_eq!(
            operation,
            edit(serde_json::from_value(anchor.clone()).unwrap(), action)
        );
    }
    for wrong in [
        serde_json::json!({ "kind": "merge_cells", "rows": 2 }),
        serde_json::json!({ "kind": "split_cell", "columns": 2 }),
        serde_json::json!({ "kind": "insert_column", "position": "above" }),
    ] {
        assert!(serde_json::from_value::<DocxOperation>(
            serde_json::json!({ "op": "edit_table", "anchor": anchor, "action": wrong })
        )
        .is_err());
    }
    // Counts from the wire are bounded before any arithmetic.
    let source = analyst();
    let operation: DocxOperation = serde_json::from_value(serde_json::json!({
        "op": "edit_table",
        "anchor": at(&source, "100"),
        "action": { "kind": "merge_cells", "rows": u64::MAX, "columns": u64::MAX },
    }))
    .unwrap();
    let error = apply(&source, false, vec![operation]).unwrap_err();
    assert!(error.contains("1–50 rows and 1–63 columns"), "{error}");
}

#[test]
fn a_merged_table_still_captures_for_a_spreadsheet() {
    let source = analyst();
    let (merged, _) = passed(&source, false, vec![edit(at(&source, "100"), merge(2, 2))]);
    let candidate = &merged.table_candidates()[0];
    assert_eq!(candidate.column_count, 3);
    let snapshot = merged.capture_table(&candidate.id).unwrap();
    let merged_cell = snapshot
        .cells
        .iter()
        .find(|cell| cell.row_index == 1 && cell.column_index == 1)
        .unwrap();
    assert_eq!(merged_cell.column_span, 2);
    assert_eq!(merged_cell.text, "100\n112\n45%\n47%");
}
