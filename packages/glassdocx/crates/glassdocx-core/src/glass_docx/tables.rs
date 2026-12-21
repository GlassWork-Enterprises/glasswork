//! Native table authoring. The public value describes a rectangular table;
//! this module owns its bounds and WordprocessingML, while transactions own
//! placement, revision binding, preservation, and verification.

use serde::{Deserialize, Serialize};

use super::wml;

pub(crate) const WML_NAMESPACE: &str =
    "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

const MAX_ROWS: usize = 2_000;
const MAX_COLUMNS: usize = 63;
const MAX_CELLS: usize = 20_000;
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxTableSpec {
    pub rows: Vec<Vec<String>>,
    /// Contiguous leading rows repeated at the top of each printed page.
    #[serde(default)]
    pub header_rows: usize,
    /// Optional explicit column widths in twentieths of a point. Without
    /// widths the table fits the available text width and uses equal columns.
    #[serde(default)]
    pub column_widths_twips: Option<Vec<u32>>,
}

impl DocxTableSpec {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let columns = self.rows.first().map_or(0, Vec::len);
        if self.rows.is_empty() || self.rows.len() > MAX_ROWS {
            return Err(format!("a table needs 1–{MAX_ROWS} rows"));
        }
        if columns == 0 || columns > MAX_COLUMNS {
            return Err(format!("a table needs 1–{MAX_COLUMNS} columns"));
        }
        if self.rows.len() * columns > MAX_CELLS {
            return Err(format!(
                "a table exceeds the {MAX_CELLS}-cell authoring limit"
            ));
        }
        if self.rows.iter().any(|row| row.len() != columns) {
            return Err(
                "table rows must have the same number of cells; use empty strings for blank cells"
                    .into(),
            );
        }
        if self.header_rows > self.rows.len() {
            return Err("header_rows cannot exceed the number of table rows".into());
        }
        let mut text_bytes = 0;
        for cell in self.rows.iter().flatten() {
            text_bytes += cell.len();
            if text_bytes > MAX_TEXT_BYTES {
                return Err(format!(
                    "table text exceeds the {MAX_TEXT_BYTES}-byte authoring limit"
                ));
            }
            // Literal CR is normalized by XML consumers, so accepting it
            // would verify text that changes when Word opens the package.
            if cell.contains('\r') {
                return Err("table text must use LF (\\n) line breaks; replace CR or CRLF before inserting a table".into());
            }
            if wml::forbidden_xml_char(cell).is_some() {
                return Err("table text contains a character XML cannot represent".into());
            }
        }
        if let Some(widths) = &self.column_widths_twips {
            if widths.len() != columns || widths.contains(&0) {
                return Err(
                    "column_widths_twips must give one positive width for each column".into(),
                );
            }
            if widths.iter().map(|width| u64::from(*width)).sum::<u64>() > 31_680 {
                return Err("table column widths exceed Word's 22-inch page limit".into());
            }
        }
        Ok(())
    }

    /// The table, or with `tracked` the table recorded as inserted by that
    /// actor, as Word for Mac records a table it inserts
    /// (`native-word/table-tracked-insert.docx`): every row's `w:trPr` holds
    /// `w:ins`, every cell paragraph's mark is an insertion, and its text
    /// run sits in `w:ins`.
    pub(crate) fn to_xml_with(
        &self,
        mut tracked: Option<(&wml::Actor<'_>, &mut usize)>,
    ) -> Result<String, String> {
        self.validate()?;
        let columns = self.rows[0].len();
        let (width, width_type) = self
            .column_widths_twips
            .as_ref()
            .map_or((5000, "pct"), |widths| (widths.iter().sum::<u32>(), "dxa"));
        let mut xml = format!(
            r#"<w:tbl xmlns:w="{WML_NAMESPACE}"><w:tblPr><w:tblW w:w="{width}" w:type="{width_type}"/><w:tblBorders>"#
        );
        for edge in ["top", "left", "bottom", "right", "insideH", "insideV"] {
            xml.push_str(&format!(
                r#"<w:{edge} w:val="single" w:sz="4" w:color="B8C4D4"/>"#
            ));
        }
        xml.push_str("</w:tblBorders><w:tblLayout w:type=\"autofit\"/></w:tblPr><w:tblGrid>");
        for column in 0..columns {
            let width = self
                .column_widths_twips
                .as_ref()
                .map_or(1440, |widths| widths[column]);
            xml.push_str(&format!(r#"<w:gridCol w:w="{width}"/>"#));
        }
        xml.push_str("</w:tblGrid>");
        for (index, row) in self.rows.iter().enumerate() {
            let header = index < self.header_rows;
            xml.push_str("<w:tr><w:trPr><w:cantSplit/>");
            if header {
                xml.push_str("<w:tblHeader/>");
            }
            if let Some(mark) = insertion(&mut tracked) {
                xml.push_str(&mark.replace('>', "/>"));
            }
            xml.push_str("</w:trPr>");
            for (column, cell) in row.iter().enumerate() {
                xml.push_str("<w:tc><w:tcPr>");
                if let Some(widths) = &self.column_widths_twips {
                    xml.push_str(&format!(
                        r#"<w:tcW w:w="{}" w:type="dxa"/>"#,
                        widths[column]
                    ));
                }
                if header {
                    xml.push_str("<w:shd w:val=\"clear\" w:fill=\"E8EDF4\"/>");
                }
                xml.push_str("</w:tcPr><w:p>");
                let run = wml::run_xml(cell, header.then_some("<w:rPr><w:b/></w:rPr>"), "t");
                if let Some(mark) = insertion(&mut tracked) {
                    xml.push_str(&format!(
                        "<w:pPr><w:rPr>{}</w:rPr></w:pPr>",
                        mark.replace('>', "/>")
                    ));
                }
                // An empty cell has no text to record, only its mark.
                let text = if cell.is_empty() {
                    None
                } else {
                    insertion(&mut tracked)
                };
                match text {
                    Some(open) => xml.push_str(&format!("{open}{run}</w:ins>")),
                    None => xml.push_str(&run),
                }
                xml.push_str("</w:p></w:tc>");
            }
            xml.push_str("</w:tr>");
        }
        xml.push_str("</w:tbl>");
        Ok(xml)
    }
}

/// The next `w:ins` start tag by the tracked actor, taking an id; `None`
/// when the table is not tracked.
fn insertion(tracked: &mut Option<(&wml::Actor<'_>, &mut usize)>) -> Option<String> {
    tracked.as_mut().map(|(actor, next_id)| {
        let open = wml::change_open("ins", actor, **next_id);
        **next_id += 1;
        open
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass_docx::{
        DocxCreateSpec, DocxDocument, DocxNewParagraph, DocxOperation, DocxTransaction,
    };

    fn spec() -> DocxTableSpec {
        DocxTableSpec {
            rows: vec![
                vec!["Metric".into(), "Value".into()],
                vec!["Revenue <net> & tax".into(), "€1,234\nFY27".into()],
                vec!["".into(), "0".into()],
            ],
            header_rows: 1,
            column_widths_twips: Some(vec![3600, 2400]),
        }
    }

    fn source() -> DocxDocument {
        DocxDocument::create(&DocxCreateSpec {
            paragraphs: vec![
                DocxNewParagraph {
                    text: "Summary".into(),
                    style: Some("Heading1".into()),
                },
                DocxNewParagraph {
                    text: "Conclusion".into(),
                    style: None,
                },
            ],
            ..Default::default()
        })
        .unwrap()
    }

    fn apply(
        document: &DocxDocument,
        edits: Vec<DocxOperation>,
    ) -> Result<(DocxDocument, super::super::DocxEditReceipt), String> {
        document.apply(&DocxTransaction {
            base_revision: Some(document.revision().clone()),
            track_changes: false,
            author: Some("Analyst".into()),
            date: None,
            edits,
        })
    }

    #[test]
    fn native_table_reopens_with_exact_cells_headers_and_column_widths() {
        let source = source();
        let source_bytes = source.source_bytes().to_vec();
        let table = spec();
        let (document, receipt) = apply(
            &source,
            vec![DocxOperation::InsertTable {
                after: Some(source.descriptor().paragraphs[0].anchor.clone()),
                table: table.clone(),
            }],
        )
        .unwrap();
        assert!(
            receipt.verification.passed,
            "{:?}",
            receipt.verification.checks_failed
        );
        assert!(receipt.preservation.untouched_parts_byte_identical);
        assert_eq!(
            receipt.preservation.parts_patched,
            vec!["word/document.xml"]
        );
        assert_eq!(source.source_bytes(), source_bytes);
        assert_eq!(
            document.descriptor().tables[0]
                .rows
                .iter()
                .map(|row| row
                    .cells
                    .iter()
                    .map(|cell| cell.text.clone())
                    .collect::<Vec<_>>())
                .collect::<Vec<_>>(),
            table.rows
        );
        assert_eq!(
            document.descriptor().paragraphs.last().unwrap().text,
            "Conclusion"
        );
        let output = DocxDocument::open(document.source_bytes().to_vec()).unwrap();
        assert_eq!(output.revision(), document.revision());
        let package = output.package().unwrap();
        let xml = package.xml("word/document.xml").unwrap();
        assert_eq!(xml.matches("<w:tblHeader/>").count(), 1);
        assert!(xml.contains("<w:gridCol w:w=\"3600\"/>"));
    }

    #[test]
    fn table_preserves_complex_docm_parts_and_source() {
        let source =
            DocxDocument::open(include_bytes!("../../fixtures/docx/report.docm").to_vec()).unwrap();
        let (document, receipt) = apply(
            &source,
            vec![DocxOperation::InsertTable {
                after: None,
                table: spec(),
            }],
        )
        .unwrap();
        assert!(
            receipt.verification.passed,
            "{:?}",
            receipt.verification.checks_failed
        );
        assert!(receipt.preservation.untouched_parts_byte_identical);
        assert_eq!(source.descriptor().images, document.descriptor().images);
        assert_eq!(source.descriptor().comments, document.descriptor().comments);
        assert_eq!(
            source.package().unwrap().part("word/vbaProject.bin"),
            document.package().unwrap().part("word/vbaProject.bin")
        );
        assert_eq!(
            document.descriptor().tables.len(),
            source.descriptor().tables.len() + 1
        );
    }

    #[test]
    fn human_and_agent_table_wire_contract_reopens_as_a_native_table() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../fixtures/docx/facade_transactions.json"))
                .unwrap();
        let mut transaction: DocxTransaction =
            serde_json::from_value(fixture["table"].clone()).unwrap();
        let source = source();
        transaction.base_revision = Some(source.revision().clone());
        let (document, receipt) = source.apply(&transaction).unwrap();
        assert!(
            receipt.verification.passed,
            "{:?}",
            receipt.verification.checks_failed
        );
        assert_eq!(document.descriptor().tables[0].rows[1].cells[1].text, "125");
    }

    #[test]
    fn multi_paragraph_table_shifts_prior_step_verification() {
        let source = source();
        let (document, receipt) = apply(
            &source,
            vec![
                DocxOperation::SetParagraphText {
                    anchor: source.descriptor().paragraphs[1].anchor.clone(),
                    text: "Revised conclusion".into(),
                },
                DocxOperation::InsertTable {
                    after: Some(source.descriptor().paragraphs[0].anchor.clone()),
                    table: spec(),
                },
                DocxOperation::InsertParagraph {
                    after: Some(source.descriptor().paragraphs[0].anchor.clone()),
                    text: "Table follows".into(),
                    style: None,
                },
            ],
        )
        .unwrap();
        assert!(
            receipt.verification.passed,
            "{:?}",
            receipt.verification.checks_failed
        );
        assert_eq!(
            document.descriptor().paragraphs.last().unwrap().text,
            "Revised conclusion"
        );
    }

    fn body_children(document: &DocxDocument) -> Vec<String> {
        let package = document.package().unwrap();
        let xml = package.xml("word/document.xml").unwrap();
        let body = wml::child_spans(xml)
            .unwrap()
            .into_iter()
            .find(|child| child.name == "body")
            .unwrap();
        wml::child_spans(&xml[body.span.start..body.span.end])
            .unwrap()
            .into_iter()
            .map(|child| child.name)
            .collect()
    }

    fn assert_word_namespaces(xml: &str) {
        use quick_xml::{events::Event, name::ResolveResult, NsReader};
        let mut reader = NsReader::from_str(xml);
        loop {
            let (namespace, event) = reader.read_resolved_event().unwrap();
            match event {
                Event::Start(tag) | Event::Empty(tag) => assert!(
                    matches!(namespace, ResolveResult::Bound(namespace) if namespace.as_ref() == b"http://schemas.openxmlformats.org/wordprocessingml/2006/main"),
                    "{} must resolve to WordprocessingML",
                    String::from_utf8_lossy(tag.name().as_ref())
                ),
                Event::Eof => break,
                _ => (),
            }
        }
    }

    #[test]
    fn inserted_tables_and_both_boundaries_bind_their_namespace_without_a_source_w_prefix() {
        for (prefix, declarations) in [
            (
                "",
                format!(r#"xmlns="{WML_NAMESPACE}" xmlns:a="{WML_NAMESPACE}""#),
            ),
            ("a:", format!(r#"xmlns:a="{WML_NAMESPACE}""#)),
        ] {
            let xml = format!(
                r#"<{prefix}document {declarations}><{prefix}body><{prefix}p><{prefix}r><{prefix}t>Before</{prefix}t></{prefix}r></{prefix}p><{prefix}tbl><{prefix}tblPr/><{prefix}tblGrid><{prefix}gridCol a:w="1440"/></{prefix}tblGrid><{prefix}tr><{prefix}tc><{prefix}tcPr/><{prefix}p><{prefix}r><{prefix}t>Existing</{prefix}t></{prefix}r></{prefix}p></{prefix}tc></{prefix}tr></{prefix}tbl><{prefix}sectPr/></{prefix}body></{prefix}document>"#
            );
            assert_word_namespaces(&xml);
            let (source, _) = apply(
                &source(),
                vec![DocxOperation::PatchPart {
                    part: "word/document.xml".into(),
                    xml,
                }],
            )
            .unwrap();
            let (document, receipt) = apply(
                &source,
                vec![
                    DocxOperation::InsertTable {
                        after: None,
                        table: spec(),
                    },
                    DocxOperation::InsertTable {
                        after: Some(source.descriptor().paragraphs[0].anchor.clone()),
                        table: spec(),
                    },
                ],
            )
            .unwrap();
            assert!(
                receipt.verification.passed,
                "{:?}",
                receipt.verification.checks_failed
            );
            assert_eq!(
                body_children(&document),
                ["p", "tbl", "p", "tbl", "p", "tbl", "sectPr"]
            );
            assert_eq!(document.descriptor().tables.len(), 3);
            assert_eq!(
                document.descriptor().tables[1].rows[0].cells[0].text,
                "Existing"
            );
            assert_word_namespaces(
                document
                    .package()
                    .unwrap()
                    .xml("word/document.xml")
                    .unwrap(),
            );
            assert!(receipt.preservation.untouched_parts_byte_identical);
        }
    }

    #[test]
    fn appended_tables_have_body_paragraph_boundaries_and_correct_receipt_anchors() {
        let (source, _) = apply(
            &source(),
            vec![DocxOperation::InsertTable {
                after: None,
                table: spec(),
            }],
        )
        .unwrap();
        let original = source.source_bytes().to_vec();
        let (document, receipt) = apply(
            &source,
            (0..2)
                .map(|_| DocxOperation::InsertTable {
                    after: None,
                    table: spec(),
                })
                .collect(),
        )
        .unwrap();
        assert!(
            receipt.verification.passed,
            "{:?}",
            receipt.verification.checks_failed
        );
        assert_eq!(
            body_children(&document),
            ["p", "p", "tbl", "p", "tbl", "p", "tbl", "sectPr"]
        );
        assert_eq!(document.descriptor().tables.len(), 3);
        assert_eq!(document.descriptor().paragraphs.len(), 2 + 3 * 6 + 2);
        for (index, outcome) in receipt.steps.iter().enumerate() {
            let anchor = outcome.anchor.as_ref().unwrap();
            let resolved = document.resolve_anchor(anchor).unwrap();
            assert_eq!(resolved.paragraph.table_ordinal, Some(index + 1));
            assert_eq!(resolved.paragraph.ordinal, 2 + (index + 1) * 7);
            assert_eq!(resolved.paragraph.text, "Metric");
        }
        assert!(receipt.preservation.untouched_parts_byte_identical);
        assert_eq!(source.source_bytes(), original);
    }

    #[test]
    fn inserting_before_an_existing_table_shifts_prior_expectations_and_later_edits() {
        let original = source();
        let heading = original.descriptor().paragraphs[0].anchor.clone();
        let (source, _) = apply(
            &original,
            vec![DocxOperation::InsertTable {
                after: Some(heading.clone()),
                table: spec(),
            }],
        )
        .unwrap();
        let heading = source.descriptor().paragraphs[0].anchor.clone();
        let original = source.source_bytes().to_vec();
        let edits = vec![
            DocxOperation::SetParagraphText {
                anchor: source
                    .descriptor()
                    .paragraphs
                    .last()
                    .unwrap()
                    .anchor
                    .clone(),
                text: "Revised conclusion".into(),
            },
            DocxOperation::InsertTable {
                after: Some(heading.clone()),
                table: spec(),
            },
            // This moves the first insertion's table expectation as well
            // as the earlier conclusion's paragraph expectation.
            DocxOperation::InsertTable {
                after: Some(heading),
                table: spec(),
            },
        ];
        let (preview, preview_receipt) = apply(&source, edits.clone()).unwrap();
        assert!(preview_receipt.verification.passed);
        let boundary = preview.descriptor().paragraphs[7].clone();
        assert!(!boundary.in_table);
        assert_eq!(boundary.text, "");
        // The boundary has no Word id, so its id is the first empty
        // paragraph's: the second insertion's boundary held it until the
        // third landed. A step after both cannot say which it means.
        let mut ambiguous = edits.clone();
        ambiguous.push(DocxOperation::SetParagraphText {
            anchor: boundary.anchor.clone(),
            text: "Separate tables".into(),
        });
        let error = apply(&source, ambiguous).unwrap_err();
        assert!(
            error.contains("changed which paragraph that id names"),
            "{error}"
        );
        // On the document the three steps left, the id is the boundary's.
        let (document, receipt) = apply(
            &preview,
            vec![
                DocxOperation::SetParagraphText {
                    anchor: boundary.anchor,
                    text: "Separate tables".into(),
                },
                DocxOperation::InsertParagraph {
                    after: None,
                    text: "After the tables".into(),
                    style: None,
                },
            ],
        )
        .unwrap();
        assert!(
            receipt.verification.passed,
            "{:?}",
            receipt.verification.checks_failed
        );
        assert_eq!(
            body_children(&document),
            ["p", "tbl", "p", "tbl", "p", "tbl", "p", "p", "sectPr"]
        );
        assert_eq!(document.descriptor().paragraphs[7].text, "Separate tables");
        let conclusion = document
            .resolve_anchor(preview_receipt.steps[0].anchor.as_ref().unwrap())
            .unwrap();
        assert_eq!(conclusion.paragraph.ordinal, 21);
        assert_eq!(conclusion.paragraph.text, "Revised conclusion");
        for (step, table) in [(1, 1), (2, 0)] {
            let resolved = document
                .resolve_anchor(preview_receipt.steps[step].anchor.as_ref().unwrap())
                .unwrap();
            assert_eq!(resolved.paragraph.table_ordinal, Some(table));
        }
        assert_eq!(
            document.descriptor().paragraphs.last().unwrap().text,
            "After the tables"
        );
        assert!(receipt.preservation.untouched_parts_byte_identical);
        assert_eq!(source.source_bytes(), original);
    }

    #[test]
    fn table_insertion_updates_whole_document_review_expectations() {
        let source =
            DocxDocument::open(include_bytes!("../../fixtures/docx/report.docx").to_vec()).unwrap();
        let (_, receipt) = apply(
            &source,
            vec![
                DocxOperation::AcceptChanges {
                    scope: None,
                    by_author: None,
                },
                DocxOperation::InsertTable {
                    after: None,
                    table: spec(),
                },
            ],
        )
        .unwrap();
        assert!(
            receipt.verification.passed,
            "{:?}",
            receipt.verification.checks_failed
        );
    }

    #[test]
    fn inserted_table_postconditions_require_cell_edits_in_a_subsequent_transaction() {
        let source = source();
        let source_bytes = source.source_bytes().to_vec();
        let insert = DocxOperation::InsertTable {
            after: None,
            table: spec(),
        };
        let (with_table, _) = apply(&source, vec![insert.clone()]).unwrap();
        let cell = with_table
            .descriptor()
            .paragraphs
            .iter()
            .find(|p| p.in_table)
            .unwrap();
        for edit in [
            DocxOperation::SetParagraphText {
                anchor: cell.anchor.clone(),
                text: "Revised metric".into(),
            },
            DocxOperation::AddComment {
                anchor: cell.anchor.clone(),
                text: "Check this metric".into(),
            },
        ] {
            let (_, receipt) = apply(&source, vec![insert.clone(), edit.clone()]).unwrap();
            assert!(!receipt.verification.passed);
            assert!(
                receipt
                    .verification
                    .checks_failed
                    .iter()
                    .any(|failure| failure.contains("subsequent transaction")),
                "{:?}",
                receipt.verification.checks_failed
            );
            let (_, separate_receipt) = apply(&with_table, vec![edit]).unwrap();
            assert!(
                separate_receipt.verification.passed,
                "{:?}",
                separate_receipt.verification.checks_failed
            );
        }
        assert_eq!(source.source_bytes(), source_bytes);
    }

    #[test]
    fn refuses_ragged_oversized_and_invalid_tables_without_mutating_source() {
        let source = source();
        let mut ragged = spec();
        ragged.rows[1].pop();
        assert!(apply(
            &source,
            vec![DocxOperation::InsertTable {
                after: None,
                table: ragged
            }]
        )
        .is_err());
        let mut invalid = spec();
        invalid.rows[0][0] = "bad\u{0}".into();
        assert!(invalid.validate().is_err());
        let mut oversized = spec();
        oversized.rows = vec![vec!["x".into(); MAX_COLUMNS]; MAX_ROWS];
        assert!(oversized.validate().is_err());
        let mut width = spec();
        width.column_widths_twips = Some(vec![0, 100]);
        assert!(width.validate().is_err());
        let mut header = spec();
        header.header_rows = 4;
        assert!(header.validate().is_err());
        let revision = source.revision().clone();
        let mut ragged = spec();
        ragged.rows[2].push("extra".into());
        assert!(source
            .apply(&DocxTransaction {
                base_revision: Some(revision.clone()),
                track_changes: true,
                author: None,
                date: None,
                edits: vec![DocxOperation::InsertTable {
                    after: None,
                    table: ragged
                }]
            })
            .is_err());
        assert_eq!(source.revision(), &revision);
    }

    #[test]
    fn refuses_nested_table_placement_and_stale_revision() {
        let source = source();
        let (with_table, _) = apply(
            &source,
            vec![DocxOperation::InsertTable {
                after: None,
                table: spec(),
            }],
        )
        .unwrap();
        let cell = with_table
            .descriptor()
            .paragraphs
            .iter()
            .find(|p| p.in_table)
            .unwrap();
        assert!(apply(
            &with_table,
            vec![DocxOperation::InsertTable {
                after: Some(cell.anchor.clone()),
                table: spec()
            }]
        )
        .unwrap_err()
        .contains("top-level body"));
        assert!(with_table
            .apply(&DocxTransaction {
                base_revision: Some(source.revision().clone()),
                track_changes: false,
                author: None,
                date: None,
                edits: vec![DocxOperation::InsertTable {
                    after: None,
                    table: spec()
                }]
            })
            .unwrap_err()
            .contains("composed against revision"));
    }
}
