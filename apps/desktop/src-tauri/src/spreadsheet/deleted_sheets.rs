//! The one rule both XLSX writers (the rebuild and the in-place export)
//! apply to a model formula that names a deleted sheet. Deleting a sheet
//! leaves the text of every formula into it unchanged, and the engine reads
//! such a reference as broken (`#REF!`). Excel writes it as `#REF!` and the
//! address (`#REF!A1`), so an export writes it that way when no exported
//! sheet holds the name. When a sheet added later holds it, the formula can
//! mean either sheet (the model reads one written before the delete as
//! broken, one written after as the new sheet), so it is written as it is
//! and the export names it.

use std::collections::HashSet;

use crate::storage::spreadsheet_model::{
    deleted_sheet_names, rewrite_sheet_references, SpreadsheetLedgerBatch,
};

/// The deleted sheets a model formula may name, split by whether an
/// exported sheet holds the name again.
#[derive(Debug, Default)]
pub(crate) struct DeletedSheets {
    /// No exported sheet holds the name: a reference reads `#REF!`.
    gone: Vec<String>,
    /// An exported sheet added later holds the name.
    reused: Vec<String>,
}

/// What one model formula becomes in an export.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct DeletedSheetRewrite {
    /// The text to write, when it changed.
    pub(crate) formula: Option<String>,
    /// Deleted sheets it still names because the reference has no `#REF!`
    /// form (an end of a 3D span).
    pub(crate) kept: Vec<String>,
    /// Deleted sheets it names whose name an exported sheet holds again.
    pub(crate) reused: Vec<String>,
}

impl DeletedSheets {
    /// The sheets the ledger's live batches deleted, against the names of
    /// the sheets the export writes.
    pub(crate) fn new<'a>(
        batches: &[SpreadsheetLedgerBatch],
        exported: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let exported: HashSet<String> = exported.into_iter().map(str::to_lowercase).collect();
        let mut sheets = Self::default();
        for name in deleted_sheet_names(batches) {
            let folded = name.to_lowercase();
            let list = if exported.contains(&folded) {
                &mut sheets.reused
            } else {
                &mut sheets.gone
            };
            if list.iter().all(|seen| seen.to_lowercase() != folded) {
                list.push(name);
            }
        }
        sheets
    }

    /// `formula` as the export writes it.
    pub(crate) fn rewrite(&self, formula: &str) -> DeletedSheetRewrite {
        if self.gone.is_empty() && self.reused.is_empty() {
            return DeletedSheetRewrite::default();
        }
        let broken = rewrite_sheet_references(formula, &[], &self.gone);
        let reused = rewrite_sheet_references(formula, &[], &self.reused);
        DeletedSheetRewrite {
            formula: broken.formula,
            kept: broken.kept,
            reused: reused.broken.into_iter().chain(reused.kept).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spreadsheet::ops::SpreadsheetModelOperation;

    fn batch(
        sequence: i64,
        operations: Vec<SpreadsheetModelOperation>,
        post_sheets: &[(&str, &str)],
    ) -> SpreadsheetLedgerBatch {
        SpreadsheetLedgerBatch {
            sequence,
            operations,
            undo_of_sequence: None,
            redo_of_sequence: None,
            post_sheets: post_sheets
                .iter()
                .map(|(id, name)| (id.to_string(), name.to_string()))
                .collect(),
        }
    }

    fn delete(name: &str) -> SpreadsheetModelOperation {
        SpreadsheetModelOperation::DeleteSheet { name: name.into() }
    }

    /// Each deleted sheet by the name it had when it went, an undone delete
    /// excepted; a name an exported sheet holds again is reused, not gone.
    #[test]
    fn deleted_sheets_are_named_as_they_were_at_the_delete() {
        let mut undo = batch(4, Vec::new(), &[("s1", "Plain"), ("s4", "Kept")]);
        undo.undo_of_sequence = Some(3);
        let batches = [
            batch(
                1,
                vec![SpreadsheetModelOperation::RenameSheet {
                    old: "Data".into(),
                    new: "Data 2".into(),
                }],
                &[
                    ("s1", "Plain"),
                    ("s2", "Data 2"),
                    ("s3", "New"),
                    ("s4", "Kept"),
                ],
            ),
            // By id, resolved through the sheets the batch before recorded.
            batch(
                2,
                vec![delete("s2"), delete("New")],
                &[("s1", "Plain"), ("s4", "Kept")],
            ),
            batch(3, vec![delete("Kept")], &[("s1", "Plain")]),
            undo,
        ];
        assert_eq!(deleted_sheet_names(&batches), ["Data 2", "New"]);
        let sheets = DeletedSheets::new(&batches, ["Plain", "Kept", "new"]);
        assert_eq!(sheets.gone, ["Data 2"]);
        assert_eq!(sheets.reused, ["New"]);
        assert_eq!(
            sheets.rewrite("='Data 2'!A1+new!B2+SUM('Jan:Data 2'!C3)+Plain!A1"),
            DeletedSheetRewrite {
                formula: Some("=#REF!A1+new!B2+SUM('Jan:Data 2'!C3)+Plain!A1".into()),
                kept: vec!["Data 2".into()],
                reused: vec!["new".into()],
            }
        );
        assert_eq!(
            sheets.rewrite("=Plain!A1*2"),
            DeletedSheetRewrite::default()
        );
    }
}
