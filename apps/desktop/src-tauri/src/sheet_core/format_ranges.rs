//! A workbook's authored number formats as ranges: the record an export
//! embeds in its manifest and the check that reads it back.
//!
//! One entry per cell cost a 90 MB workbook 30 MiB of manifest for 1.6
//! million cells; a table column is one format over thousands of rows, so
//! ranges say the same in a few kilobytes.

use std::collections::BTreeMap;

use super::a1::{column_label_one_based, parse_a1_range};

/// The manifest key holding a [`NumberFormatRanges`].
pub(crate) const NUMBER_FORMAT_RANGES_KEY: &str = "numberFormatRanges";

/// Sheet name -> format code -> the ranges (`"B2:D900"`, `"F4"`) holding it.
/// Every cell of a range carries the format; ranges never overlap.
pub(crate) type NumberFormatRanges = BTreeMap<String, BTreeMap<String, Vec<String>>>;

/// Sheet name -> cell -> format code, as read from a package.
pub(crate) type NumberFormatCells = BTreeMap<String, BTreeMap<String, String>>;

/// Mismatches one check lists. A workbook that lost every format would
/// otherwise list every cell.
pub(crate) const MAX_LISTED_MISMATCHES: usize = 1_000;

/// One format over consecutive rows of one column.
struct ColumnRun {
    format: String,
    column: usize,
    first_row: usize,
    last_row: usize,
}

/// Builds one sheet's ranges from its formatted cells.
#[derive(Default)]
pub(crate) struct SheetRangeBuilder {
    runs: Vec<ColumnRun>,
}

impl SheetRangeBuilder {
    /// Add a cell (1-based). Cells must arrive column by column, rows
    /// ascending: a cell out of order still lands in a range of its own.
    pub(crate) fn push(&mut self, column: usize, row: usize, format: &str) {
        if let Some(last) = self.runs.last_mut() {
            if last.column == column && last.last_row + 1 == row && last.format == format {
                last.last_row = row;
                return;
            }
        }
        self.runs.push(ColumnRun {
            format: format.to_string(),
            column,
            first_row: row,
            last_row: row,
        });
    }

    /// Join neighbouring columns that hold the same format over the same
    /// rows, and name each block.
    pub(crate) fn finish(mut self) -> BTreeMap<String, Vec<String>> {
        self.runs.sort_by(|a, b| {
            (&a.format, a.first_row, a.last_row, a.column).cmp(&(
                &b.format,
                b.first_row,
                b.last_row,
                b.column,
            ))
        });
        let mut ranges = BTreeMap::<String, Vec<String>>::new();
        let mut runs = self.runs.into_iter().peekable();
        while let Some(run) = runs.next() {
            let mut last_column = run.column;
            while runs
                .next_if(|next| {
                    next.format == run.format
                        && next.first_row == run.first_row
                        && next.last_row == run.last_row
                        && next.column == last_column + 1
                })
                .is_some()
            {
                last_column += 1;
            }
            let first = format!("{}{}", column_label_one_based(run.column), run.first_row);
            let range = if run.column == last_column && run.first_row == run.last_row {
                first
            } else {
                format!(
                    "{first}:{}{}",
                    column_label_one_based(last_column),
                    run.last_row
                )
            };
            ranges.entry(run.format).or_default().push(range);
        }
        ranges
    }
}

/// A cell whose format in the package is not the recorded one, or a record
/// the check cannot follow (`reason`; `cell_ref` then names the range).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NumberFormatMismatch {
    pub sheet: String,
    pub cell_ref: String,
    pub expected: String,
    pub actual: Option<String>,
    pub reason: Option<&'static str>,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct NumberFormatCheck {
    /// Cells the record names.
    pub expected_count: u64,
    pub mismatches: Vec<NumberFormatMismatch>,
    /// The check stopped at [`MAX_LISTED_MISMATCHES`]; there may be more.
    pub truncated: bool,
}

/// Compare a record with the formats a package holds. The record may come
/// from a file, so the work is bounded by the package's own formatted
/// cells: a sheet's ranges that match more cells than the sheet has must
/// overlap, and the check leaves that sheet.
pub(crate) fn check_number_format_ranges(
    expected: &NumberFormatRanges,
    actual: &NumberFormatCells,
) -> NumberFormatCheck {
    let mut check = NumberFormatCheck::default();
    let empty = BTreeMap::new();
    'sheets: for (sheet, formats) in expected {
        let cells = actual.get(sheet).unwrap_or(&empty);
        let mut matched = 0usize;
        for (format, ranges) in formats {
            for range in ranges {
                let problem = |reason| NumberFormatMismatch {
                    sheet: sheet.clone(),
                    cell_ref: range.clone(),
                    expected: format.clone(),
                    actual: None,
                    reason: Some(reason),
                };
                let Some(((first_column, first_row), (last_column, last_row))) =
                    parse_a1_range(range)
                        .filter(|(first, last)| first.0 <= last.0 && first.1 <= last.1)
                else {
                    check.mismatches.push(problem("invalid manifest range"));
                    continue;
                };
                let area = ((last_column - first_column + 1) as u64)
                    .saturating_mul((last_row - first_row + 1) as u64);
                check.expected_count = check.expected_count.saturating_add(area);
                for column in first_column..=last_column {
                    let label = column_label_one_based(column);
                    for row in first_row..=last_row {
                        if check.mismatches.len() >= MAX_LISTED_MISMATCHES {
                            check.truncated = true;
                            break 'sheets;
                        }
                        let cell_ref = format!("{label}{row}");
                        let found = cells.get(&cell_ref);
                        if found == Some(format) {
                            matched += 1;
                            if matched > cells.len() {
                                check
                                    .mismatches
                                    .push(problem("overlapping manifest ranges"));
                                continue 'sheets;
                            }
                        } else {
                            check.mismatches.push(NumberFormatMismatch {
                                sheet: sheet.clone(),
                                cell_ref,
                                expected: format.clone(),
                                actual: found.cloned(),
                                reason: None,
                            });
                        }
                    }
                }
            }
        }
    }
    check
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(cells: &[(usize, usize, &str)]) -> BTreeMap<String, Vec<String>> {
        let mut builder = SheetRangeBuilder::default();
        for (column, row, format) in cells {
            builder.push(*column, *row, format);
        }
        builder.finish()
    }

    fn cell_map(cells: &[(&str, &str)]) -> NumberFormatCells {
        BTreeMap::from([(
            "Data".to_string(),
            cells
                .iter()
                .map(|(cell, format)| (cell.to_string(), format.to_string()))
                .collect(),
        )])
    }

    #[test]
    fn a_table_becomes_one_range_and_a_gap_splits_it() {
        // Columns B and C hold 0.00 on rows 2-4; C5 is another format; B7
        // sits past a gap; D2 stands alone.
        let built = ranges(&[
            (2, 2, "0.00"),
            (2, 3, "0.00"),
            (2, 4, "0.00"),
            (2, 7, "0.00"),
            (3, 2, "0.00"),
            (3, 3, "0.00"),
            (3, 4, "0.00"),
            (3, 5, "0%"),
            (4, 2, "0%"),
        ]);
        assert_eq!(
            built,
            BTreeMap::from([
                ("0%".to_string(), vec!["D2".to_string(), "C5".to_string()]),
                (
                    "0.00".to_string(),
                    vec!["B2:C4".to_string(), "B7".to_string()]
                ),
            ])
        );
    }

    #[test]
    fn the_check_reads_back_exactly_the_cells_the_builder_was_given() {
        let cells = [
            ("B2", "0.00"),
            ("B3", "0.00"),
            ("C2", "0.00"),
            ("C3", "0.00"),
            ("E9", "0%"),
        ];
        let mut builder = SheetRangeBuilder::default();
        for (column, row, format) in [
            (2, 2, "0.00"),
            (2, 3, "0.00"),
            (3, 2, "0.00"),
            (3, 3, "0.00"),
            (5, 9, "0%"),
        ] {
            builder.push(column, row, format);
        }
        let expected = BTreeMap::from([("Data".to_string(), builder.finish())]);

        let check = check_number_format_ranges(&expected, &cell_map(&cells));
        assert_eq!(check.expected_count, 5);
        assert!(check.mismatches.is_empty() && !check.truncated);

        // One cell lost its format and one changed it: each is named.
        let mut damaged = cell_map(&cells);
        let sheet = damaged.get_mut("Data").unwrap();
        sheet.remove("C3");
        sheet.insert("E9".to_string(), "0.0%".to_string());
        let check = check_number_format_ranges(&expected, &damaged);
        let named: Vec<_> = check
            .mismatches
            .iter()
            .map(|mismatch| (mismatch.cell_ref.as_str(), mismatch.actual.as_deref()))
            .collect();
        assert_eq!(named, vec![("E9", Some("0.0%")), ("C3", None)]);
    }

    #[test]
    fn a_record_from_a_file_cannot_make_the_check_walk_the_whole_grid() {
        let record = |ranges: &[&str]| -> NumberFormatRanges {
            BTreeMap::from([(
                "Data".to_string(),
                BTreeMap::from([(
                    "0.00".to_string(),
                    ranges.iter().map(|range| range.to_string()).collect(),
                )]),
            )])
        };
        // A range over the whole grid stops at the listing cap.
        let check =
            check_number_format_ranges(&record(&["A1:XFD1048576"]), &cell_map(&[("A1", "0.00")]));
        assert!(check.truncated);
        assert_eq!(check.mismatches.len(), MAX_LISTED_MISMATCHES);
        assert_eq!(check.expected_count, 16_384 * 1_048_576);

        // Ranges that repeat the same matching cells are refused once they
        // match more cells than the sheet holds.
        let check =
            check_number_format_ranges(&record(&["A1", "A1"]), &cell_map(&[("A1", "0.00")]));
        assert_eq!(
            check.mismatches[0].reason,
            Some("overlapping manifest ranges")
        );

        for bad in ["", "A0", "B2:A1", "A1:B2:C3", "Sheet1!A1"] {
            let check = check_number_format_ranges(&record(&[bad]), &cell_map(&[]));
            assert_eq!(
                check.mismatches[0].reason,
                Some("invalid manifest range"),
                "{bad:?}"
            );
        }
    }
}
