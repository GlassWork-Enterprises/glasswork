//! `edit_table` against the core's own tables, the conformance corpus and
//! Word for Mac's saves of the same edits (`fixtures/docx/native-word/`).

use super::*;
use crate::glass_docx::{
    DocxCreateSpec, DocxDocument, DocxEditReceipt, DocxNewParagraph, DocxOperation, DocxReviewVerb,
    DocxTableSpec, DocxTransaction,
};

fn fixture(name: &str) -> DocxDocument {
    let path = format!("{}/fixtures/docx/{name}", env!("CARGO_MANIFEST_DIR"));
    DocxDocument::open(std::fs::read(path).unwrap()).unwrap()
}

/// `analyst-native-table.docx` exactly as `native_cases` makes it: the
/// document Word was scripted against.
fn analyst() -> DocxDocument {
    let source = DocxDocument::create(&DocxCreateSpec {
        title: Some("Analyst report".into()),
        paragraphs: vec![
            DocxNewParagraph {
                text: "Operating forecast".into(),
                style: Some("Heading1".into()),
            },
            DocxNewParagraph {
                text: "Revenue grows while the retained source remains unchanged.".into(),
                style: None,
            },
        ],
        ..Default::default()
    })
    .unwrap();
    let (document, _) = apply(
        &source,
        false,
        vec![DocxOperation::InsertTable {
            after: None,
            table: DocxTableSpec {
                rows: vec![
                    vec!["Metric".into(), "2025".into(), "2026".into()],
                    vec!["Revenue".into(), "100".into(), "112".into()],
                    vec!["Gross margin".into(), "45%".into(), "47%".into()],
                ],
                header_rows: 1,
                column_widths_twips: Some(vec![3600, 1800, 1800]),
            },
        }],
    )
    .unwrap();
    document
}

/// The analyst table with a closing paragraph after it, so later
/// paragraphs exist to shift.
fn analyst_with_closing() -> DocxDocument {
    let (document, _) = apply(
        &analyst(),
        false,
        vec![DocxOperation::InsertParagraph {
            after: None,
            text: "Closing".into(),
            style: None,
        }],
    )
    .unwrap();
    document
}

fn apply(
    document: &DocxDocument,
    tracked: bool,
    edits: Vec<DocxOperation>,
) -> Result<(DocxDocument, DocxEditReceipt), String> {
    document.apply(&DocxTransaction {
        base_revision: Some(document.revision().clone()),
        track_changes: tracked,
        author: Some("Analyst".into()),
        date: Some("2026-09-29T12:00:00Z".into()),
        edits,
    })
}

fn passed(
    document: &DocxDocument,
    tracked: bool,
    edits: Vec<DocxOperation>,
) -> (DocxDocument, DocxEditReceipt) {
    let (output, receipt) = apply(document, tracked, edits).unwrap();
    assert!(
        receipt.verification.passed,
        "{:?}",
        receipt.verification.checks_failed
    );
    assert!(receipt.preservation.untouched_parts_byte_identical);
    (output, receipt)
}

/// The anchor of the paragraph reading `text`.
fn at(document: &DocxDocument, text: &str) -> DocxAnchor {
    document
        .descriptor()
        .paragraphs
        .iter()
        .find(|paragraph| paragraph.text == text)
        .unwrap_or_else(|| panic!("no paragraph reads {text:?}"))
        .anchor
        .clone()
}

fn edit(anchor: DocxAnchor, action: DocxTableAction) -> DocxOperation {
    DocxOperation::EditTable { anchor, action }
}

fn cells(document: &DocxDocument, table: usize) -> Vec<Vec<String>> {
    document.descriptor().tables[table]
        .rows
        .iter()
        .map(|row| row.cells.iter().map(|cell| cell.text.clone()).collect())
        .collect()
}

fn document_xml(document: &DocxDocument) -> String {
    document
        .package()
        .unwrap()
        .xml("word/document.xml")
        .unwrap()
        .to_string()
}

/// Every `w:tr` of the first table, with what differs between two
/// writers of the same markup removed: ids, dates, authors, rsids, Word's
/// paragraph ids, namespace declarations, and the automatic shading colour
/// Word writes out on save (`w:color="auto"`, the default).
fn normalized_rows(xml: &str) -> Vec<String> {
    let start = xml
        .match_indices("<w:tbl")
        .find(|(at, _)| matches!(xml.as_bytes()[at + 6], b' ' | b'>'))
        .unwrap()
        .0;
    let table = &xml[start..xml.find("</w:tbl>").unwrap()];
    let noise = |name: &str, value: &str| {
        (name == "w:color" && value == "auto")
            || name.starts_with("xmlns")
            || name.starts_with("w:rsid")
            || matches!(
                name,
                "w:id" | "w:date" | "w:author" | "w14:paraId" | "w14:textId" | "w16du:dateUtc"
            )
    };
    let mut rows = Vec::new();
    let mut rest = table;
    while let Some(start) = rest.find("<w:tr") {
        let end = rest[start..].find("</w:tr>").unwrap() + start + "</w:tr>".len();
        rows.push(without_attributes(&rest[start..end], noise));
        rest = &rest[end..];
    }
    rows
}

/// `xml` without every ` name="value"` attribute whose name `drop` names.
fn without_attributes(xml: &str, drop: impl Fn(&str, &str) -> bool) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(equals) = rest.find("=\"") {
        let name_start = rest[..equals].rfind(' ').map_or(0, |space| space + 1);
        let value_end = equals + 2 + rest[equals + 2..].find('"').unwrap() + 1;
        if name_start > 0 && drop(&rest[name_start..equals], &rest[equals + 2..value_end - 1]) {
            out.push_str(&rest[..name_start - 1]);
        } else {
            out.push_str(&rest[..value_end]);
        }
        rest = &rest[value_end..];
    }
    out.push_str(rest);
    out
}

#[test]
fn tables_report_header_rows_widths_and_vertical_merges_from_their_markup() {
    let analyst = analyst();
    let table = &analyst.descriptor().tables[0];
    assert_eq!(table.header_rows, 1);
    assert_eq!(table.column_widths_twips, vec![3600, 1800, 1800]);
    let report = fixture("report.docx");
    let table = &report.descriptor().tables[0];
    assert_eq!(table.header_rows, 0);
    assert_eq!(table.column_widths_twips, vec![2880, 2880, 2880]);
    assert_eq!(table.rows[3].cells[1].column_span, 2);
    // Word's save of a tracked header-row and width change: row 2 became a
    // header, and the old properties (a 6-column history grid, cells that
    // spanned 2) sit in change records that must not count.
    let word = fixture("native-word/table-header-width-tracked.docx");
    let table = &word.descriptor().tables[0];
    assert_eq!(table.header_rows, 2);
    assert_eq!(table.column_widths_twips, vec![2880, 1800, 1800]);
    assert!(table
        .rows
        .iter()
        .flat_map(|row| &row.cells)
        .all(|cell| cell.column_span == 1 && cell.vertical_merge.is_none()));
    // A header flag on a row after a plain row does not repeat in Word.
    let xml = document_xml(&report).replacen(
        "<w:tc><w:tcPr><w:tcW w:type=\"dxa\" w:w=\"2880\"/></w:tcPr><w:p><w:r><w:t>Q1 2026",
        "<w:trPr><w:tblHeader/></w:trPr><w:tc><w:tcPr><w:tcW w:type=\"dxa\" w:w=\"2880\"/></w:tcPr><w:p><w:r><w:t>Q1 2026",
        1,
    );
    assert!(xml.contains("<w:tblHeader/>"));
    let (late, _) = apply(
        &report,
        false,
        vec![DocxOperation::PatchPart {
            part: "word/document.xml".into(),
            xml,
        }],
    )
    .unwrap();
    assert_eq!(late.descriptor().tables[0].header_rows, 0);
    let json = serde_json::to_value(table).unwrap();
    assert_eq!(json["header_rows"], 2);
    assert!(json["rows"][0]["cells"][0].get("vertical_merge").is_none());
}

/// A three-row, two-column table whose first column merges rows 1 and 2.
fn merged() -> DocxDocument {
    let cell = |merge: &str, text: &str| {
        format!(
            r#"<w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/>{merge}</w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>"#
        )
    };
    let xml = format!(
        r#"<w:document xmlns:w="{WML_NAMESPACE}"><w:body><w:p><w:r><w:t>Before</w:t></w:r></w:p><w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid><w:tr>{}{}</w:tr><w:tr>{}{}</w:tr><w:tr>{}{}</w:tr></w:tbl><w:p><w:r><w:t>After</w:t></w:r></w:p><w:sectPr/></w:body></w:document>"#,
        cell(r#"<w:vMerge w:val="restart"/>"#, "Merged"),
        cell("", "A"),
        cell("<w:vMerge/>", ""),
        cell("", "B"),
        cell("", "Own"),
        cell("", "C"),
    );
    let (document, _) = apply(
        &DocxDocument::create(&DocxCreateSpec::default()).unwrap(),
        false,
        vec![DocxOperation::PatchPart {
            part: "word/document.xml".into(),
            xml,
        }],
    )
    .unwrap();
    let table = &document.descriptor().tables[0];
    assert_eq!(
        table.rows[0].cells[0].vertical_merge,
        Some(DocxVerticalMerge::Restart)
    );
    assert_eq!(
        table.rows[1].cells[0].vertical_merge,
        Some(DocxVerticalMerge::Continue)
    );
    document
}

#[test]
fn inserted_rows_copy_the_anchored_row_and_shift_later_paragraphs() {
    let source = analyst_with_closing();
    let before = source.descriptor().paragraphs.len();
    let (below, receipt) = passed(
        &source,
        false,
        vec![
            // Pinned to the paragraph after the table, before the rows land.
            DocxOperation::SetParagraphText {
                anchor: at(&source, "Closing"),
                text: "Revised".into(),
            },
            edit(
                at(&source, "Revenue"),
                DocxTableAction::InsertRows {
                    position: DocxRowPosition::Below,
                    count: 2,
                },
            ),
            DocxOperation::InsertParagraph {
                after: None,
                text: "After".into(),
                style: None,
            },
        ],
    );
    assert_eq!(
        receipt.steps[1].detail,
        "insert_rows: 5 rows (2 inserted, 0 marked deleted)"
    );
    let (document, _) = passed(
        &below,
        false,
        vec![edit(
            at(&below, "Metric"),
            DocxTableAction::InsertRows {
                position: DocxRowPosition::Above,
                count: 1,
            },
        )],
    );
    assert_eq!(
        cells(&document, 0),
        vec![
            vec!["", "", ""],
            vec!["Metric", "2025", "2026"],
            vec!["Revenue", "100", "112"],
            vec!["", "", ""],
            vec!["", "", ""],
            vec!["Gross margin", "45%", "47%"],
        ]
    );
    let table = &document.descriptor().tables[0];
    // A row inserted above the header row is a header row too, as in Word.
    assert_eq!(table.header_rows, 2);
    assert_eq!(table.column_widths_twips, vec![3600, 1800, 1800]);
    assert_eq!(document.descriptor().paragraphs.len(), before + 1 + 9);
    let texts: Vec<_> = document
        .descriptor()
        .paragraphs
        .iter()
        .rev()
        .take(2)
        .map(|p| p.text.as_str())
        .collect();
    assert_eq!(texts, ["After", "Revised"]);
    let rows = normalized_rows(&document_xml(&document));
    assert_eq!(rows.len(), 6);
    // The clone of the bold, shaded header row: header flag, widths and
    // shading kept, and the mark bold like the header's text.
    assert!(rows[0].contains("<w:tblHeader/>"), "{}", rows[0]);
    assert!(rows[0].contains(r#"<w:shd w:val="clear" w:fill="E8EDF4"/>"#));
    assert!(rows[0].contains("<w:p><w:pPr><w:rPr><w:b/></w:rPr></w:pPr></w:p>"));
    assert!(!rows[3].contains("tblHeader") && !rows[3].contains("w:b/"));
    assert!(rows[3].contains(r#"<w:tcW w:w="3600" w:type="dxa"/>"#));
    assert_eq!(rows[3], rows[4]);
    // Row promises compose: the first insertion still exists after another
    // row is inserted above the table, and both steps verify on the final file.
    for tracked in [false, true] {
        let (batched, receipt) = apply(
            &source,
            tracked,
            vec![
                edit(
                    at(&source, "Revenue"),
                    DocxTableAction::InsertRows {
                        position: DocxRowPosition::Below,
                        count: 1,
                    },
                ),
                edit(
                    at(&source, "Metric"),
                    DocxTableAction::InsertRows {
                        position: DocxRowPosition::Above,
                        count: 1,
                    },
                ),
            ],
        )
        .unwrap();
        assert!(
            receipt.verification.passed,
            "{:?}",
            receipt.verification.checks_failed
        );
        assert!(receipt.steps.iter().all(|step| step.verified));
        assert_eq!(batched.descriptor().tables[0].rows.len(), 5);
    }
}

#[test]
fn a_row_inserted_below_the_header_row_is_the_row_word_writes() {
    let (document, _) = passed(
        &analyst(),
        false,
        vec![edit(
            at(&analyst(), "Metric"),
            DocxTableAction::InsertRows {
                position: DocxRowPosition::Below,
                count: 1,
            },
        )],
    );
    let word = fixture("native-word/table-row-below-header.docx");
    assert_eq!(
        normalized_rows(&document_xml(&document)),
        normalized_rows(&document_xml(&word))
    );
    assert_eq!(document.descriptor().tables[0].header_rows, 2);
    assert_eq!(word.descriptor().tables[0].header_rows, 2);
}

#[test]
fn tracked_row_insertion_is_the_shape_word_writes_and_resolves() {
    let source = analyst();
    let (document, receipt) = passed(
        &source,
        true,
        vec![edit(
            at(&source, "Revenue"),
            DocxTableAction::InsertRows {
                position: DocxRowPosition::Below,
                count: 1,
            },
        )],
    );
    assert!(receipt.steps[0].tracked);
    let word = fixture("native-word/table-rows-tracked-insert.docx");
    assert_eq!(
        normalized_rows(&document_xml(&document)),
        normalized_rows(&document_xml(&word))
    );
    // Four revisions: the row and three paragraph marks, as Word's own save.
    assert_eq!(
        document.descriptor().structure.tracked_change_count,
        word.descriptor().structure.tracked_change_count
    );
    let (rejected, receipt) = passed(
        &document,
        false,
        vec![DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        }],
    );
    assert_eq!(cells(&rejected, 0), cells(&source, 0));
    assert_eq!(rejected.descriptor().structure.tracked_change_count, 0);
    // The row's cell paragraphs went with it; none was kept.
    assert!(
        receipt.steps[0].warnings.is_empty(),
        "{:#?}",
        receipt.steps[0].warnings
    );
    let (accepted, _) = passed(
        &document,
        false,
        vec![DocxOperation::AcceptChanges {
            scope: None,
            by_author: Some("Analyst".into()),
        }],
    );
    assert_eq!(cells(&accepted, 0).len(), 4);
    assert_eq!(accepted.descriptor().structure.tracked_change_count, 0);
}

#[test]
fn tracked_row_and_table_deletion_are_the_shapes_word_writes_and_resolve() {
    let source = analyst();
    let (rows, receipt) = passed(
        &source,
        true,
        vec![edit(
            at(&source, "Revenue"),
            DocxTableAction::DeleteRows { count: 1 },
        )],
    );
    assert!(receipt.steps[0].tracked);
    let word = fixture("native-word/table-rows-tracked-delete.docx");
    assert_eq!(
        normalized_rows(&document_xml(&rows)),
        normalized_rows(&document_xml(&word))
    );
    assert_eq!(
        rows.descriptor().structure.tracked_change_count,
        word.descriptor().structure.tracked_change_count
    );
    // Tracked, the rows stay until reviewed.
    assert_eq!(cells(&rows, 0), cells(&source, 0));
    let (accepted, receipt) = passed(
        &rows,
        false,
        vec![DocxOperation::AcceptChanges {
            scope: None,
            by_author: None,
        }],
    );
    assert_eq!(
        cells(&accepted, 0),
        vec![
            vec!["Metric", "2025", "2026"],
            vec!["Gross margin", "45%", "47%"]
        ]
    );
    assert!(
        receipt.steps[0].warnings.is_empty(),
        "{:#?}",
        receipt.steps[0].warnings
    );
    let (rejected, _) = passed(
        &rows,
        false,
        vec![DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        }],
    );
    assert_eq!(cells(&rejected, 0), cells(&source, 0));
    assert_eq!(rejected.descriptor().structure.tracked_change_count, 0);

    let (table, _) = passed(
        &source,
        true,
        vec![edit(at(&source, "47%"), DocxTableAction::DeleteTable {})],
    );
    let word = fixture("native-word/table-tracked-delete.docx");
    assert_eq!(
        normalized_rows(&document_xml(&table)),
        normalized_rows(&document_xml(&word))
    );
    let (accepted, receipt) = passed(
        &table,
        false,
        vec![DocxOperation::AcceptChanges {
            scope: None,
            by_author: None,
        }],
    );
    assert!(accepted.descriptor().tables.is_empty());
    let warnings = &receipt.steps[0].warnings;
    assert_eq!(warnings.len(), 1, "{warnings:#?}");
    assert!(warnings[0].contains("a table lost every row and was dropped"));
}

#[test]
fn untracked_deletion_removes_rows_or_the_table_and_keeps_later_steps_addressed() {
    let source = analyst_with_closing();
    let (document, _) = passed(
        &source,
        false,
        vec![
            DocxOperation::SetParagraphText {
                anchor: at(&source, "Closing"),
                text: "Revised".into(),
            },
            edit(
                at(&source, "Metric"),
                DocxTableAction::DeleteRows { count: 2 },
            ),
            DocxOperation::InsertParagraph {
                after: None,
                text: "After".into(),
                style: None,
            },
        ],
    );
    assert_eq!(
        cells(&document, 0),
        vec![vec!["Gross margin", "45%", "47%"]]
    );
    assert_eq!(document.descriptor().tables[0].header_rows, 0);
    let texts: Vec<_> = document
        .descriptor()
        .paragraphs
        .iter()
        .rev()
        .take(2)
        .map(|p| p.text.as_str())
        .collect();
    assert_eq!(texts, ["After", "Revised"]);
    // A step pinned inside the removed rows fails by name.
    let (_, receipt) = apply(
        &source,
        false,
        vec![
            DocxOperation::SetParagraphText {
                anchor: at(&source, "100"),
                text: "101".into(),
            },
            edit(
                at(&source, "Revenue"),
                DocxTableAction::DeleteRows { count: 1 },
            ),
        ],
    )
    .unwrap();
    assert!(!receipt.verification.passed);
    assert!(
        receipt.steps[0].detail.contains("removed by step 2"),
        "{}",
        receipt.steps[0].detail
    );

    let before = source.descriptor().paragraphs.len();
    let (gone, receipt) = passed(
        &source,
        false,
        vec![
            DocxOperation::SetParagraphText {
                anchor: at(&source, "Closing"),
                text: "Revised".into(),
            },
            edit(at(&source, "Revenue"), DocxTableAction::DeleteTable {}),
            DocxOperation::InsertParagraph {
                after: None,
                text: "After".into(),
                style: None,
            },
        ],
    );
    assert!(gone.descriptor().tables.is_empty());
    assert_eq!(gone.descriptor().paragraphs.len(), before - 9 + 1);
    assert!(
        receipt.steps[1].detail.starts_with("table removed"),
        "{}",
        receipt.steps[1].detail
    );
    assert_eq!(gone.descriptor().paragraphs.last().unwrap().text, "After");
}

#[test]
fn deleting_a_table_between_tables_keeps_them_apart() {
    let table = |text: &str| {
        format!(
            r#"<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#
        )
    };
    let xml = format!(
        r#"<w:document xmlns:w="{WML_NAMESPACE}"><w:body><w:p><w:r><w:t>Before</w:t></w:r></w:p>{}{}{}<w:p><w:r><w:t>After</w:t></w:r></w:p><w:sectPr/></w:body></w:document>"#,
        table("One"),
        table("Two"),
        table("Three")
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
    // The separator takes the table's place, so an earlier step pinned
    // after the table still reads its own paragraph.
    let (document, _) = passed(
        &source,
        false,
        vec![
            DocxOperation::SetParagraphText {
                anchor: at(&source, "After"),
                text: "Later".into(),
            },
            edit(at(&source, "Two"), DocxTableAction::DeleteTable {}),
        ],
    );
    let xml = document_xml(&document);
    assert!(xml.contains(r#"</w:tbl><w:p xmlns:w="#), "{xml}");
    assert_eq!(document.descriptor().tables.len(), 2);
    assert_eq!(
        document.descriptor().paragraphs.last().unwrap().text,
        "Later"
    );
    // The removal is checked by table count too, which a later step that
    // adds or removes a table in the same transaction moves.
    for (later, tables) in [
        (
            DocxOperation::InsertTable {
                after: None,
                table: DocxTableSpec {
                    rows: vec![vec!["New".into()]],
                    header_rows: 0,
                    column_widths_twips: None,
                },
            },
            3,
        ),
        (
            edit(at(&source, "Three"), DocxTableAction::DeleteTable {}),
            1,
        ),
    ] {
        let (document, _) = passed(
            &source,
            false,
            vec![
                edit(at(&source, "One"), DocxTableAction::DeleteTable {}),
                later,
            ],
        );
        assert_eq!(document.descriptor().tables.len(), tables);
    }
    // A body holding only the table keeps a paragraph.
    let alone = format!(
        r#"<w:document xmlns:w="{WML_NAMESPACE}"><w:body>{}<w:sectPr/></w:body></w:document>"#,
        table("Only")
    );
    let (source, _) = apply(
        &DocxDocument::create(&DocxCreateSpec::default()).unwrap(),
        false,
        vec![DocxOperation::PatchPart {
            part: "word/document.xml".into(),
            xml: alone,
        }],
    )
    .unwrap();
    let (document, _) = passed(
        &source,
        false,
        vec![edit(at(&source, "Only"), DocxTableAction::DeleteTable {})],
    );
    assert!(document.descriptor().tables.is_empty());
    assert_eq!(document.descriptor().paragraphs.len(), 1);
}

#[test]
fn header_rows_and_widths_are_set_and_tracked_mode_says_they_were_direct() {
    let source = analyst();
    let (document, receipt) = passed(
        &source,
        true,
        vec![
            edit(
                at(&source, "Revenue"),
                DocxTableAction::SetHeaderRows { count: 2 },
            ),
            edit(
                at(&source, "Metric"),
                DocxTableAction::SetColumnWidths {
                    widths_twips: vec![2880, 1440, 2160],
                },
            ),
        ],
    );
    let table = &document.descriptor().tables[0];
    assert_eq!(table.header_rows, 2);
    assert_eq!(table.column_widths_twips, vec![2880, 1440, 2160]);
    assert!(receipt.steps.iter().all(|step| !step.tracked
        && step
            .warnings
            .iter()
            .any(|w| w.contains("not recorded as a tracked change"))));
    let xml = document_xml(&document);
    assert!(xml.contains(r#"<w:tblW w:w="6480" w:type="dxa"/>"#));
    assert_eq!(
        xml.matches(r#"<w:tcW w:w="1440" w:type="dxa"/>"#).count(),
        3
    );
    let (off, _) = passed(
        &document,
        false,
        vec![edit(
            at(&document, "Gross margin"),
            DocxTableAction::SetHeaderRows { count: 0 },
        )],
    );
    assert_eq!(off.descriptor().tables[0].header_rows, 0);
    assert!(!document_xml(&off).contains("tblHeader"));
}

#[test]
fn widths_follow_merged_cells_and_refuse_a_grid_they_do_not_match() {
    let report = fixture("report.docx");
    let total = at(&report, "Total");
    let refused = apply(
        &report,
        false,
        vec![edit(
            total.clone(),
            DocxTableAction::SetColumnWidths {
                widths_twips: vec![2880, 5760],
            },
        )],
    )
    .unwrap_err();
    assert!(refused.contains("3 grid columns; 2 given"), "{refused}");
    let (document, _) = passed(
        &report,
        false,
        vec![edit(
            total,
            DocxTableAction::SetColumnWidths {
                widths_twips: vec![2000, 3000, 1500],
            },
        )],
    );
    let xml = document_xml(&document);
    // The merged cell spans columns 2 and 3.
    assert!(
        xml.contains(r#"<w:tcW w:w="4500" w:type="dxa"/><w:gridSpan w:val="2"/>"#),
        "{xml}"
    );
    // A row that covers two columns of a three-column grid is refused.
    let short = document_xml(&report).replacen(r#"<w:gridSpan w:val="2"/>"#, "", 1);
    let (short, _) = apply(
        &report,
        false,
        vec![DocxOperation::PatchPart {
            part: "word/document.xml".into(),
            xml: short,
        }],
    )
    .unwrap();
    let refused = apply(
        &short,
        false,
        vec![edit(
            at(&short, "Total"),
            DocxTableAction::SetColumnWidths {
                widths_twips: vec![2000, 3000, 1500],
            },
        )],
    )
    .unwrap_err();
    assert!(refused.contains("row 4 covers 2 grid columns"), "{refused}");
}

#[test]
fn refusals_name_merges_comments_notes_non_cell_anchors_and_bounds() {
    let merged = merged();
    for action in [
        DocxTableAction::DeleteRows { count: 1 },
        DocxTableAction::InsertRows {
            position: DocxRowPosition::Below,
            count: 1,
        },
    ] {
        let refused = apply(&merged, false, vec![edit(at(&merged, "A"), action)]).unwrap_err();
        assert!(
            refused.contains("row 2 continues a cell merged down"),
            "{refused}"
        );
    }
    // Rows 2 and 3 of the merged table: the merge ends inside the range.
    let refused = apply(
        &merged,
        false,
        vec![edit(
            at(&merged, "B"),
            DocxTableAction::DeleteRows { count: 2 },
        )],
    )
    .unwrap_err();
    assert!(refused.contains("row 2 continues"), "{refused}");
    passed(
        &merged,
        false,
        vec![edit(
            at(&merged, "A"),
            DocxTableAction::DeleteRows { count: 2 },
        )],
    );
    // Above the merge's first row: the copy starts no merge of its own.
    passed(
        &merged,
        false,
        vec![edit(
            at(&merged, "A"),
            DocxTableAction::InsertRows {
                position: DocxRowPosition::Above,
                count: 1,
            },
        )],
    );
    passed(
        &merged,
        false,
        vec![edit(
            at(&merged, "C"),
            DocxTableAction::InsertRows {
                position: DocxRowPosition::Above,
                count: 1,
            },
        )],
    );

    let source = analyst();
    let (commented, _) = passed(
        &source,
        false,
        vec![DocxOperation::AddComment {
            anchor: at(&source, "100"),
            text: "Check".into(),
        }],
    );
    for tracked in [false, true] {
        let refused = apply(
            &commented,
            tracked,
            vec![edit(
                at(&commented, "Revenue"),
                DocxTableAction::DeleteRows { count: 1 },
            )],
        )
        .unwrap_err();
        assert!(refused.contains("anchor a comment"), "{refused}");
    }
    let (noted, _) = passed(
        &source,
        false,
        vec![DocxOperation::InsertNote {
            kind: super::super::DocxNoteKind::Footnote,
            anchor: at(&source, "45%"),
            offset: 3,
            text: "Adjusted".into(),
        }],
    );
    let refused = apply(
        &noted,
        false,
        vec![edit(
            at(&noted, "Gross margin"),
            DocxTableAction::DeleteTable {},
        )],
    )
    .unwrap_err();
    assert!(refused.contains("a footnote reference"), "{refused}");

    let refused = apply(
        &source,
        false,
        vec![edit(
            at(&source, "Operating forecast"),
            DocxTableAction::DeleteTable {},
        )],
    )
    .unwrap_err();
    assert!(refused.contains("not in a table"), "{refused}");
    let refused = apply(
        &source,
        false,
        vec![edit(
            DocxAnchor {
                run_start: Some(0),
                run_end: Some(1),
                ..at(&source, "Metric")
            },
            DocxTableAction::DeleteTable {},
        )],
    )
    .unwrap_err();
    assert!(refused.contains("whole paragraph"), "{refused}");
    for (action, bound) in [
        (
            DocxTableAction::InsertRows {
                position: DocxRowPosition::Above,
                count: 51,
            },
            "1–50 rows",
        ),
        (DocxTableAction::DeleteRows { count: 3 }, "use delete_table"),
        (DocxTableAction::DeleteRows { count: 0 }, "removes 1–3 rows"),
        (DocxTableAction::SetHeaderRows { count: 4 }, "0–3 rows"),
        (
            DocxTableAction::SetColumnWidths {
                widths_twips: vec![20000, 10000, 2000],
            },
            "at most 31680",
        ),
    ] {
        let refused = apply(&source, false, vec![edit(at(&source, "Metric"), action)]).unwrap_err();
        assert!(refused.contains(bound), "{refused}");
    }
}

/// Counts arrive from agent JSON and grid values from the file; a huge one
/// is refused by name, never an arithmetic overflow (the desktop release
/// build aborts on a panic).
#[test]
fn huge_counts_from_the_wire_or_the_file_are_refused_by_name() {
    let source = analyst();
    let operation: DocxOperation = serde_json::from_value(serde_json::json!({
        "op": "edit_table",
        "anchor": at(&source, "Revenue"),
        "action": { "kind": "delete_rows", "count": u64::MAX },
    }))
    .unwrap();
    let refused = apply(&source, false, vec![operation]).unwrap_err();
    assert!(refused.contains("removes 1–2 rows"), "{refused}");

    // A row that starts one column in and claims the widest span there is.
    let xml = format!(
        r#"<w:document xmlns:w="{WML_NAMESPACE}"><w:body><w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:trPr><w:gridBefore w:val="1"/></w:trPr><w:tc><w:tcPr><w:gridSpan w:val="{}"/></w:tcPr><w:p><w:r><w:t>Wide</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p/><w:sectPr/></w:body></w:document>"#,
        usize::MAX
    );
    let (crafted, _) = apply(
        &DocxDocument::create(&DocxCreateSpec::default()).unwrap(),
        false,
        vec![DocxOperation::PatchPart {
            part: "word/document.xml".into(),
            xml,
        }],
    )
    .unwrap();
    let refused = apply(
        &crafted,
        false,
        vec![edit(
            at(&crafted, "A"),
            DocxTableAction::SetColumnWidths {
                widths_twips: vec![1440, 1440],
            },
        )],
    )
    .unwrap_err();
    assert!(
        refused.contains(&format!("row 1 covers {} grid columns", usize::MAX)),
        "{refused}"
    );
}

#[test]
fn edit_table_is_a_wire_operation_tagged_by_kind() {
    let anchor = serde_json::json!({ "kind": "docx", "part": "word/document.xml", "paragraph_id": "AAAA0001" });
    for (value, action) in [
        (
            serde_json::json!({ "kind": "insert_rows", "position": "below", "count": 1 }),
            DocxTableAction::InsertRows {
                position: DocxRowPosition::Below,
                count: 1,
            },
        ),
        (
            serde_json::json!({ "kind": "delete_table" }),
            DocxTableAction::DeleteTable {},
        ),
        (
            serde_json::json!({ "kind": "set_column_widths", "widths_twips": [1440] }),
            DocxTableAction::SetColumnWidths {
                widths_twips: vec![1440],
            },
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
    assert!(serde_json::from_value::<DocxOperation>(serde_json::json!({
        "op": "edit_table", "anchor": anchor, "action": { "kind": "delete_table", "count": 1 }
    }))
    .is_err());
}

#[test]
fn each_change_of_a_tracked_row_resolves_once_the_changes_inside_it_are() {
    let source = analyst();
    let expected = |verb, insert| -> Vec<Vec<&str>> {
        match (verb, insert) {
            (DocxReviewVerb::Accept, true) => vec![
                vec!["Metric", "2025", "2026"],
                vec!["Revenue", "100", "112"],
                vec!["", "", ""],
                vec!["Gross margin", "45%", "47%"],
            ],
            (DocxReviewVerb::Accept, false) => {
                vec![
                    vec!["Metric", "2025", "2026"],
                    vec!["Gross margin", "45%", "47%"],
                ]
            }
            _ => vec![
                vec!["Metric", "2025", "2026"],
                vec!["Revenue", "100", "112"],
                vec!["Gross margin", "45%", "47%"],
            ],
        }
    };
    for insert in [true, false] {
        for verb in [DocxReviewVerb::Accept, DocxReviewVerb::Reject] {
            let action = if insert {
                DocxTableAction::InsertRows {
                    position: DocxRowPosition::Below,
                    count: 1,
                }
            } else {
                DocxTableAction::DeleteRows { count: 1 }
            };
            let (mut document, _) =
                passed(&source, true, vec![edit(at(&source, "Revenue"), action)]);
            let row = |document: &DocxDocument| {
                document
                    .descriptor()
                    .tracked_changes
                    .iter()
                    .find(|change| change.description.starts_with("row "))
                    .cloned()
                    .unwrap()
            };
            // Resolving the row first where that removes it would take the
            // cell changes with it unnamed, so it is refused.
            let removes_row = (verb == DocxReviewVerb::Reject) == insert;
            let first = apply(
                &document,
                false,
                vec![DocxOperation::ResolveChange {
                    identity: row(&document).identity,
                    action: verb,
                }],
            );
            match first {
                Err(refused) => {
                    assert!(removes_row, "{verb:?} insert={insert}: {refused}");
                    assert!(refused.contains("resolve that change first"), "{refused}");
                }
                Ok(_) => assert!(!removes_row, "{verb:?} insert={insert} removed the row"),
            }
            while let Some(change) = document
                .descriptor()
                .tracked_changes
                .iter()
                .find(|change| !change.description.starts_with("row "))
                .cloned()
            {
                document = passed(
                    &document,
                    false,
                    vec![DocxOperation::ResolveChange {
                        identity: change.identity,
                        action: verb,
                    }],
                )
                .0;
            }
            let (document, _) = passed(
                &document,
                false,
                vec![DocxOperation::ResolveChange {
                    identity: row(&document).identity,
                    action: verb,
                }],
            );
            assert_eq!(
                cells(&document, 0),
                expected(verb, insert),
                "{verb:?} insert={insert}"
            );
            assert_eq!(document.descriptor().structure.tracked_change_count, 0);
        }
    }
}

#[test]
fn the_receipt_check_fails_a_table_without_what_the_step_promised() {
    let source = analyst();
    let xml = document_xml(&source);
    let main: Vec<_> = source
        .descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == "word/document.xml")
        .collect();
    let part_ordinal = main.iter().position(|p| p.text == "Revenue").unwrap();
    let located = main[part_ordinal].clone();
    let actor = Actor {
        author: "Analyst",
        date: None,
    };
    for (action, tracked) in [
        (DocxTableAction::DeleteRows { count: 1 }, true),
        (DocxTableAction::DeleteTable {}, true),
        (
            DocxTableAction::InsertRows {
                position: DocxRowPosition::Below,
                count: 1,
            },
            false,
        ),
        (DocxTableAction::SetHeaderRows { count: 2 }, false),
        (
            DocxTableAction::SetColumnWidths {
                widths_twips: vec![1, 2, 3],
            },
            false,
        ),
    ] {
        let edit = super::apply(
            &xml,
            source.descriptor(),
            &located,
            part_ordinal,
            &action,
            tracked.then_some(&actor),
        )
        .unwrap();
        // Checked against the unedited source, every promise is missing.
        let (verified, _, detail) = check(
            &edit.expect,
            source.descriptor(),
            &source.package(),
            "word/document.xml",
        );
        assert!(!verified, "{action:?}: {detail}");
        assert!(detail.contains("subsequent transaction"), "{detail}");
    }

    // A tracked insertion checked against the right rows without its
    // marks: the row inserted untracked, then with the row's own mark but
    // none on its paragraph marks.
    let below = DocxTableAction::InsertRows {
        position: DocxRowPosition::Below,
        count: 1,
    };
    let promised = super::apply(
        &xml,
        source.descriptor(),
        &located,
        part_ordinal,
        &below,
        Some(&actor),
    )
    .unwrap();
    let (untracked, _) = passed(
        &source,
        false,
        vec![edit(at(&source, "Revenue"), below.clone())],
    );
    let (tracked, _) = passed(&source, true, vec![edit(at(&source, "Revenue"), below)]);
    let tracked_xml = document_xml(&tracked);
    let mut row_mark_only = String::new();
    let mut rest = tracked_xml.as_str();
    while let Some(at) = rest.find("<w:rPr><w:ins ") {
        let mark_end = at + rest[at..].find("/>").unwrap() + 2;
        row_mark_only.push_str(&rest[..at]);
        row_mark_only.push_str("<w:rPr>");
        rest = &rest[mark_end..];
    }
    row_mark_only.push_str(rest);
    assert_ne!(row_mark_only, tracked_xml);
    let (row_mark_only, _) = apply(
        &tracked,
        false,
        vec![DocxOperation::PatchPart {
            part: "word/document.xml".into(),
            xml: row_mark_only,
        }],
    )
    .unwrap();
    for (name, document) in [("untracked", &untracked), ("row mark only", &row_mark_only)] {
        let (verified, _, detail) = check(
            &promised.expect,
            document.descriptor(),
            &document.package(),
            "word/document.xml",
        );
        assert!(!verified, "{name}: {detail}");
        assert!(
            detail.contains("row 3 is not an empty row inserted by Analyst"),
            "{name}: {detail}"
        );
    }

    // An untracked table deletion checked against a document that lost as
    // many paragraphs elsewhere but kept the table.
    let with_table = |before: &str| {
        format!(
            r#"<w:document xmlns:w="{WML_NAMESPACE}"><w:body>{before}<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:p><w:r><w:t>Cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p><w:r><w:t>After</w:t></w:r></w:p><w:sectPr/></w:body></w:document>"#
        )
    };
    let patched = |xml: String| {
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
    };
    let full = patched(with_table(
        "<w:p><w:r><w:t>One</w:t></w:r></w:p><w:p><w:r><w:t>Two</w:t></w:r></w:p>",
    ));
    let short = patched(with_table("<w:p><w:r><w:t>One</w:t></w:r></w:p>"));
    let main: Vec<_> = full
        .descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == "word/document.xml")
        .collect();
    let cell = main.iter().position(|p| p.text == "Cell").unwrap();
    let gone = super::apply(
        &document_xml(&full),
        full.descriptor(),
        main[cell],
        cell,
        &DocxTableAction::DeleteTable {},
        None,
    )
    .unwrap();
    let (verified, _, detail) = check(
        &gone.expect,
        short.descriptor(),
        &short.package(),
        "word/document.xml",
    );
    assert!(!verified, "{detail}");
    assert!(detail.contains("3 paragraphs and 1 tables"), "{detail}");
}

/// The reader facade's `edit_table` transactions, bound to a real cell of
/// the corpus, apply as the agent's would.
#[test]
fn facade_table_edits_apply_to_the_corpus() {
    let transactions: serde_json::Value =
        serde_json::from_str(include_str!("../../fixtures/docx/facade_transactions.json")).unwrap();
    let report = fixture("report.docx");
    for name in [
        "edit_table_insert_rows",
        "edit_table_column_widths",
        "edit_table_insert_column",
        "edit_table_merge_cells",
    ] {
        let mut transaction: DocxTransaction =
            serde_json::from_value(transactions[name].clone()).unwrap();
        transaction.base_revision = Some(report.revision().clone());
        let DocxOperation::EditTable { anchor, .. } = &mut transaction.edits[0] else {
            panic!("{name} is not edit_table");
        };
        *anchor = at(&report, "Q1 2026");
        let (document, receipt) = report.apply(&transaction).unwrap();
        assert!(
            receipt.verification.passed,
            "{name}: {:?}",
            receipt.verification.checks_failed
        );
        let table = &document.descriptor().tables[0];
        match name {
            "edit_table_insert_rows" => {
                assert!(receipt.steps[0].tracked);
                assert_eq!(table.rows.len(), 5);
            }
            "edit_table_column_widths" => {
                assert_eq!(table.column_widths_twips, vec![2880, 2160, 2160])
            }
            "edit_table_insert_column" => {
                assert_eq!(table.column_widths_twips, vec![2880, 2880, 2880, 2880])
            }
            _ => assert_eq!(table.rows[1].cells[0].column_span, 2),
        }
    }
}

/// A body whose second table row has an empty cell Word would save as
/// `<w:p/>`: a paragraph without properties, opened and closed by one tag.
fn with_self_closed_cell_paragraph() -> DocxDocument {
    let xml = format!(
        r#"<w:document xmlns:w="{WML_NAMESPACE}"><w:body><w:p><w:r><w:t>Before</w:t></w:r></w:p><w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:p/></w:tc><w:tc><w:p><w:r><w:t>C</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p><w:r><w:t>After</w:t></w:r></w:p><w:sectPr/></w:body></w:document>"#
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
    source
}

/// Word saves an empty cell's property-less paragraph as `<w:p/>`. Every
/// walk counts it as the paragraph it is, so a tracked row deletion marks
/// it like any other cell paragraph, and the mark resolves both ways.
#[test]
fn a_tracked_row_deletion_marks_a_self_closed_cell_paragraph_like_any_other() {
    let source = with_self_closed_cell_paragraph();
    assert_eq!(cells(&source, 0), vec![vec!["A", "B"], vec!["", "C"]]);
    let (document, _) = passed(
        &source,
        true,
        vec![edit(
            at(&source, "C"),
            DocxTableAction::DeleteRows { count: 1 },
        )],
    );
    let xml = document_xml(&document);
    assert!(
        xml.contains("<w:tc><w:p><w:pPr><w:rPr><w:del "),
        "the empty cell's paragraph mark is not deleted: {xml}"
    );
    let review = |verb: DocxReviewVerb| {
        let (reviewed, _) = passed(
            &document,
            false,
            vec![match verb {
                DocxReviewVerb::Accept => DocxOperation::AcceptChanges {
                    scope: None,
                    by_author: None,
                },
                DocxReviewVerb::Reject => DocxOperation::RejectChanges {
                    scope: None,
                    by_author: None,
                },
            }],
        );
        reviewed
    };
    assert_eq!(
        cells(&review(DocxReviewVerb::Accept), 0),
        vec![vec!["A", "B"]]
    );
    let rejected = review(DocxReviewVerb::Reject);
    assert_eq!(cells(&rejected, 0), vec![vec!["A", "B"], vec!["", "C"]]);
    // Rejecting leaves the paragraph with an anchor the agent can use.
    let empty = rejected.descriptor().tables[0].rows[1].cells[0].paragraph_ordinals[0];
    assert_eq!(rejected.descriptor().paragraphs[empty].text, "");
}

/// The launch case: after a Word save every empty cell is a `<w:p/>`, and
/// the agent must still be able to fill it. Word for Mac's own save
/// (`table-merge-empty.docx`) holds two such cells and the empty paragraph
/// Word adds after a table; each has an anchor, keeps Word's own paragraph
/// id, and takes text, a paragraph break and a whole-paragraph rewrite.
#[test]
fn a_word_saved_empty_cell_keeps_its_anchor_and_takes_text() {
    let word = fixture("native-word/table-merge-empty.docx");
    let descriptor = word.descriptor();
    let by_word_id = |id: &str| {
        descriptor
            .paragraphs
            .iter()
            .find(|paragraph| paragraph.anchor.paragraph_id.as_deref() == Some(id))
            .unwrap_or_else(|| panic!("Word's paragraph {id} has no anchor"))
    };
    // The plain empty cell, the merge's continue cell, the paragraph after
    // the table: each read from its own self-closed tag.
    let cell = by_word_id("14A8BF5F");
    let continued = by_word_id("39B5F5F0");
    let after = by_word_id("55695478");
    for paragraph in [cell, continued, after] {
        assert_eq!(paragraph.text, "");
        assert!(paragraph.runs.is_empty());
    }
    assert!(cell.in_table && continued.in_table && !after.in_table);
    let table = &descriptor.tables[cell.table_ordinal.unwrap()];
    let cell_at = table
        .rows
        .iter()
        .flat_map(|row| &row.cells)
        .find(|candidate| candidate.paragraph_ordinals == [cell.ordinal])
        .expect("the empty cell lists its paragraph");
    assert_eq!(cell_at.text, "");

    let (typed, _) = passed(
        &word,
        false,
        vec![
            DocxOperation::InsertText {
                anchor: cell.anchor.clone(),
                offset: 0,
                text: "filled".into(),
                after_objects: None,
            },
            DocxOperation::SetParagraphText {
                anchor: after.anchor.clone(),
                text: "Closing line.".into(),
            },
        ],
    );
    let reopened = typed.descriptor();
    let find = |id: &str| {
        reopened
            .paragraphs
            .iter()
            .find(|paragraph| paragraph.anchor.paragraph_id.as_deref() == Some(id))
            .unwrap()
    };
    assert_eq!(find("14A8BF5F").text, "filled");
    assert_eq!(find("55695478").text, "Closing line.");
    assert_eq!(reopened.paragraphs.len(), descriptor.paragraphs.len());
    let filled = reopened.tables[cell.table_ordinal.unwrap()]
        .rows
        .iter()
        .flat_map(|row| &row.cells)
        .find(|candidate| candidate.text == "filled")
        .expect("the filled cell reads its text");
    assert_eq!(filled.paragraph_ordinals, [cell.ordinal]);
    // The opened paragraph keeps Word's attributes and is no longer one tag.
    let xml = document_xml(&typed);
    assert!(xml.contains(r#"<w:p w14:paraId="14A8BF5F" w14:textId="77777777" w:rsidR="00C338A4" w:rsidRDefault="00C338A4"><w:r><w:t>filled</w:t></w:r></w:p>"#), "{xml}");

    // Enter in the other empty cell: two paragraphs, both empty.
    let (split, _) = passed(
        &word,
        false,
        vec![DocxOperation::SplitParagraph {
            anchor: continued.anchor.clone(),
            offset: 0,
        }],
    );
    assert_eq!(
        split.descriptor().paragraphs.len(),
        descriptor.paragraphs.len() + 1
    );
    let continued_cell = split.descriptor().tables[continued.table_ordinal.unwrap()]
        .rows
        .iter()
        .flat_map(|row| &row.cells)
        .find(|candidate| candidate.paragraph_ordinals.first() == Some(&continued.ordinal))
        .unwrap();
    assert_eq!(continued_cell.paragraph_ordinals.len(), 2);

    // Tracked: the typed text is an insertion the reviewer can reject,
    // which gives the self-closed paragraph back, bytes and all.
    let (tracked, _) = passed(
        &word,
        true,
        vec![DocxOperation::InsertText {
            anchor: cell.anchor.clone(),
            offset: 0,
            text: "filled".into(),
            after_objects: None,
        }],
    );
    let (rejected, _) = passed(
        &tracked,
        false,
        vec![DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        }],
    );
    let find = |document: &DocxDocument, id: &str| {
        document
            .descriptor()
            .paragraphs
            .iter()
            .find(|paragraph| paragraph.anchor.paragraph_id.as_deref() == Some(id))
            .map(|paragraph| paragraph.text.clone())
    };
    assert_eq!(find(&tracked, "14A8BF5F").as_deref(), Some("filled"));
    assert_eq!(find(&rejected, "14A8BF5F").as_deref(), Some(""));
}

/// A paragraph whose mark is deleted joins the paragraph after it when
/// the deletion is accepted. When that next paragraph is a `<w:p/>`, it is
/// opened to take the content: before, the join skipped past it.
#[test]
fn accepting_a_deleted_paragraph_mark_joins_into_a_self_closed_paragraph() {
    let xml = format!(
        r#"<w:document xmlns:w="{WML_NAMESPACE}"><w:body><w:p><w:pPr><w:rPr><w:del w:id="1" w:author="Editor" w:date="2026-11-13T00:00:00Z"/></w:rPr></w:pPr><w:r><w:t>Joined</w:t></w:r></w:p><w:p/><w:p><w:r><w:t>Kept apart</w:t></w:r></w:p><w:sectPr/></w:body></w:document>"#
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
    let texts = |document: &DocxDocument| {
        document
            .descriptor()
            .paragraphs
            .iter()
            .map(|paragraph| paragraph.text.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(texts(&source), ["Joined", "", "Kept apart"]);
    let (accepted, _) = passed(
        &source,
        false,
        vec![DocxOperation::AcceptChanges {
            scope: None,
            by_author: None,
        }],
    );
    assert_eq!(texts(&accepted), ["Joined", "Kept apart"]);
    assert!(
        document_xml(&accepted)
            .contains("<w:p><w:r><w:t>Joined</w:t></w:r></w:p><w:p><w:r><w:t>Kept apart"),
        "{}",
        document_xml(&accepted)
    );
    let (rejected, _) = passed(
        &source,
        false,
        vec![DocxOperation::RejectChanges {
            scope: None,
            by_author: None,
        }],
    );
    assert_eq!(texts(&rejected), ["Joined", "", "Kept apart"]);
    assert!(document_xml(&rejected).contains("</w:p><w:p/><w:p>"));
}

#[path = "table_grid_tests.rs"]
mod grid;
