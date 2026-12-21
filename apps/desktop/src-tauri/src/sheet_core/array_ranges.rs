//! The ranges a workbook file says its array formulas fill.
//!
//! A file declares one with `<f t="array" ref="C1:C4">` in the formula's
//! cell. The declaration is a claim, cheap to write and arbitrarily large,
//! so it is checked once, here, and everything downstream handles only
//! ranges that are inside the grid, anchored at their formula and disjoint
//! from one another. Excel writes no other kind: an array formula sits in
//! the top-left cell of its range, and two array ranges never share a cell.
//!
//! Nothing here expands a range into its cells. A sheet's ranges are
//! matched against the cells the file actually stored in one ordered pass
//! ([`ArrayRangeSweep`]), whose work is `(cells + ranges) * log(ranges)`
//! whatever area the ranges cover.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::fmt;

use super::a1::{column_label_one_based, EXCEL_MAX_COLUMN, EXCEL_MAX_ROW};

/// The longest piece of a file's own text quoted back in an error.
const QUOTED_TEXT_LIMIT: usize = 48;

/// One array formula's range: 1-based, inside Excel's grid, with the
/// formula in its top-left cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ArrayRange {
    first_row: u32,
    first_col: u32,
    last_row: u32,
    last_col: u32,
}

/// Why a file's array declaration is not a range an array formula can fill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ArrayRangeFault {
    /// Not `A1` or `A1:B2`.
    NotARange,
    /// Names a cell past column XFD or row 1,048,576.
    OutsideGrid,
    /// Written bottom-right first, such as `C4:C1`.
    Reversed,
    /// Does not start at the cell holding the formula.
    NotAnchoredAtFormula,
    /// Shares a cell with the array range anchored at `other_anchor`.
    Overlaps { other_anchor: String },
}

/// A rejected declaration: the formula's cell, what it declared, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArrayRangeError {
    pub(crate) anchor: String,
    pub(crate) declared: String,
    pub(crate) fault: ArrayRangeFault,
}

impl fmt::Display for ArrayRangeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the array formula in {} declares the range '{}', which ",
            self.anchor, self.declared
        )?;
        match &self.fault {
            ArrayRangeFault::NotARange => formatter.write_str("is not a cell range"),
            ArrayRangeFault::OutsideGrid => {
                formatter.write_str("reaches past the last cell of a sheet, XFD1048576")
            }
            ArrayRangeFault::Reversed => {
                formatter.write_str("is written from its last cell to its first")
            }
            ArrayRangeFault::NotAnchoredAtFormula => {
                formatter.write_str("does not start at the formula's own cell")
            }
            ArrayRangeFault::Overlaps { other_anchor } => write!(
                formatter,
                "shares cells with the array formula in {other_anchor}"
            ),
        }
    }
}

impl std::error::Error for ArrayRangeError {}

impl ArrayRange {
    /// The range the array formula in `anchor` (1-based column, row)
    /// declares with `declared`, its `ref` attribute. A formula that
    /// declares nothing fills only its own cell.
    ///
    /// Nothing is repaired: a range that is malformed, outside the grid,
    /// reversed or anchored elsewhere is an error naming the formula.
    pub(crate) fn declared(
        anchor: (usize, usize),
        declared: Option<&str>,
    ) -> Result<Self, ArrayRangeError> {
        let anchor_ref = format!("{}{}", column_label_one_based(anchor.0), anchor.1);
        let fail = |fault| ArrayRangeError {
            anchor: anchor_ref.clone(),
            declared: quoted(declared.unwrap_or_default()),
            fault,
        };
        let anchor = grid_cell(anchor).ok_or_else(|| fail(ArrayRangeFault::OutsideGrid))?;
        let Some(text) = declared else {
            return Ok(Self::from_corners(anchor, anchor));
        };
        let (first, last) = match text.split_once(':') {
            Some((first, last)) => (first, last),
            None => (text, text),
        };
        let first = plain_cell(first).ok_or_else(|| fail(ArrayRangeFault::NotARange))?;
        let last = plain_cell(last).ok_or_else(|| fail(ArrayRangeFault::NotARange))?;
        let first = grid_cell(first).ok_or_else(|| fail(ArrayRangeFault::OutsideGrid))?;
        let last = grid_cell(last).ok_or_else(|| fail(ArrayRangeFault::OutsideGrid))?;
        if last.0 < first.0 || last.1 < first.1 {
            return Err(fail(ArrayRangeFault::Reversed));
        }
        if first != anchor {
            return Err(fail(ArrayRangeFault::NotAnchoredAtFormula));
        }
        Ok(Self::from_corners(first, last))
    }

    /// Read back a range this module wrote with [`ArrayRange::to_a1`].
    pub(crate) fn from_a1(range: &str) -> Result<Self, ArrayRangeError> {
        let first = range.split_once(':').map_or(range, |(first, _)| first);
        let anchor = plain_cell(first).ok_or_else(|| ArrayRangeError {
            anchor: quoted(first),
            declared: quoted(range),
            fault: ArrayRangeFault::NotARange,
        })?;
        Self::declared(anchor, Some(range))
    }

    fn from_corners((first_col, first_row): (u32, u32), (last_col, last_row): (u32, u32)) -> Self {
        Self {
            first_row,
            first_col,
            last_row,
            last_col,
        }
    }

    /// The formula's cell, `C1`.
    pub(crate) fn anchor(&self) -> String {
        format!(
            "{}{}",
            column_label_one_based(self.first_col as usize),
            self.first_row
        )
    }

    /// `C1:C4`, or `C1` for a formula confined to its own cell.
    pub(crate) fn to_a1(self) -> String {
        if self.is_single_cell() {
            return self.anchor();
        }
        format!(
            "{}:{}{}",
            self.anchor(),
            column_label_one_based(self.last_col as usize),
            self.last_row
        )
    }

    pub(crate) fn is_single_cell(&self) -> bool {
        self.first_row == self.last_row && self.first_col == self.last_col
    }

    /// Whether (row, column) is the formula's own cell.
    pub(crate) fn is_anchor(&self, row: u32, col: u32) -> bool {
        (self.first_row, self.first_col) == (row, col)
    }
}

/// `A1` as (column, row): letters then digits, nothing else. Stricter than
/// the lenient A1 reader on purpose: a declaration is not repaired.
fn plain_cell(cell: &str) -> Option<(usize, usize)> {
    let digits_at = cell.find(|ch: char| !ch.is_ascii_alphabetic())?;
    let (letters, digits) = cell.split_at(digits_at);
    if letters.is_empty()
        || digits.is_empty()
        || digits.starts_with('0')
        || !digits.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    // Checked: a file may write any number of letters and digits.
    let column = letters.bytes().try_fold(0usize, |column, letter| {
        column
            .checked_mul(26)?
            .checked_add(usize::from(letter.to_ascii_uppercase() - b'A') + 1)
    });
    let row = digits.bytes().try_fold(0usize, |row, digit| {
        row.checked_mul(10)?.checked_add(usize::from(digit - b'0'))
    });
    // A number too large to hold is a cell, just one far outside the grid.
    Some((column.unwrap_or(usize::MAX), row.unwrap_or(usize::MAX)))
}

fn grid_cell((column, row): (usize, usize)) -> Option<(u32, u32)> {
    let in_grid = (1..=EXCEL_MAX_COLUMN).contains(&column) && (1..=EXCEL_MAX_ROW).contains(&row);
    in_grid.then_some((column as u32, row as u32))
}

fn quoted(text: &str) -> String {
    if text.chars().count() <= QUOTED_TEXT_LIMIT {
        return text.to_string();
    }
    let kept: String = text.chars().take(QUOTED_TEXT_LIMIT).collect();
    format!("{kept}…")
}

/// One sheet's array ranges, proven to share no cell.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DisjointArrayRanges {
    /// Ordered by first row, then first column.
    ranges: Vec<ArrayRange>,
}

impl DisjointArrayRanges {
    /// Accept a sheet's ranges, or name the first two that share a cell.
    pub(crate) fn new(mut ranges: Vec<ArrayRange>) -> Result<Self, ArrayRangeError> {
        ranges.sort_unstable();
        let mut open = OpenRanges::default();
        for range in &ranges {
            open.close_above(range.first_row);
            if let Some(other) = open.overlapping(range) {
                return Err(ArrayRangeError {
                    anchor: range.anchor(),
                    declared: range.to_a1(),
                    fault: ArrayRangeFault::Overlaps {
                        other_anchor: other.anchor(),
                    },
                });
            }
            open.open(*range);
        }
        Ok(Self { ranges })
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &ArrayRange> {
        self.ranges.iter()
    }

    /// The smallest (first row, last row) holding every range.
    pub(crate) fn row_span(&self) -> Option<(u32, u32)> {
        let first = self.ranges.first()?.first_row;
        let last = self.ranges.iter().map(|range| range.last_row).max()?;
        Some((first, last))
    }

    /// Start matching this sheet's cells against its ranges.
    pub(crate) fn sweep(&self) -> ArrayRangeSweep<'_> {
        ArrayRangeSweep {
            pending: &self.ranges,
            open: OpenRanges::default(),
        }
    }
}

/// Finds the range holding each cell of a sheet, for cells given in row
/// order. Every range is opened once and closed once, and a lookup is one
/// ordered-map probe, so a pass over `n` cells and `m` ranges costs
/// `(n + m) * log(m)`.
pub(crate) struct ArrayRangeSweep<'a> {
    pending: &'a [ArrayRange],
    open: OpenRanges,
}

impl ArrayRangeSweep<'_> {
    /// The range holding (row, column). Rows must never decrease between
    /// calls; columns within a row may come in any order.
    pub(crate) fn range_at(&mut self, row: u32, col: u32) -> Option<ArrayRange> {
        self.open.close_above(row);
        while let Some((range, rest)) = self.pending.split_first() {
            if range.first_row > row {
                break;
            }
            if range.last_row >= row {
                self.open.open(*range);
            }
            self.pending = rest;
        }
        self.open.holding(col)
    }
}

/// The ranges crossing the current row. They are disjoint and all cross
/// one row, so their column intervals are disjoint too: keyed by first
/// column, the only candidate for a column is the nearest key at or
/// before it.
#[derive(Default)]
struct OpenRanges {
    by_first_col: BTreeMap<u32, ArrayRange>,
    closing: BinaryHeap<Reverse<(u32, u32)>>,
}

impl OpenRanges {
    fn open(&mut self, range: ArrayRange) {
        self.closing
            .push(Reverse((range.last_row, range.first_col)));
        self.by_first_col.insert(range.first_col, range);
    }

    /// Close every range that ends above `row`.
    fn close_above(&mut self, row: u32) {
        while let Some(Reverse((last_row, first_col))) = self.closing.peek().copied() {
            if last_row >= row {
                break;
            }
            self.closing.pop();
            // A later range may have reopened this column.
            if self
                .by_first_col
                .get(&first_col)
                .is_some_and(|range| range.last_row == last_row)
            {
                self.by_first_col.remove(&first_col);
            }
        }
    }

    fn holding(&self, col: u32) -> Option<ArrayRange> {
        let (_, range) = self.by_first_col.range(..=col).next_back()?;
        (col <= range.last_col).then_some(*range)
    }

    /// An open range sharing a column with `range`, which starts on the
    /// current row.
    fn overlapping(&self, range: &ArrayRange) -> Option<ArrayRange> {
        self.holding(range.first_col).or_else(|| {
            let (_, after) = self.by_first_col.range(range.first_col..).next()?;
            (after.first_col <= range.last_col).then_some(*after)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(text: &str) -> ArrayRange {
        ArrayRange::from_a1(text).unwrap()
    }

    fn fault(anchor: (usize, usize), declared: &str) -> ArrayRangeFault {
        ArrayRange::declared(anchor, Some(declared))
            .unwrap_err()
            .fault
    }

    #[test]
    fn a_declaration_is_a_range_in_the_grid_anchored_at_its_formula() {
        let declared = ArrayRange::declared((3, 1), Some("C1:D4")).unwrap();
        assert_eq!(declared.to_a1(), "C1:D4");
        assert_eq!(declared.anchor(), "C1");
        assert!(declared.is_anchor(1, 3) && !declared.is_anchor(4, 3));
        // The whole grid is a legitimate range: nothing expands it.
        assert_eq!(range("A1:XFD1048576").to_a1(), "A1:XFD1048576");
        // No declaration, or the formula's own cell, is one cell.
        assert!(ArrayRange::declared((3, 1), None).unwrap().is_single_cell());
        assert_eq!(range("C1").to_a1(), "C1");
        assert_eq!(ArrayRange::declared((3, 1), Some("C1:C1")), Ok(range("C1")));
    }

    #[test]
    fn a_declaration_that_is_not_such_a_range_is_refused_not_repaired() {
        use ArrayRangeFault::*;
        for text in [
            "",
            ":",
            "C1:",
            "C:C",
            "1:4",
            "$C$1:$C$4",
            "Data!C1:C4",
            "C1:C4:C9",
            "C01:C4",
            " C1:C4",
            "C1,C4",
        ] {
            assert_eq!(fault((3, 1), text), NotARange, "{text}");
        }
        for text in [
            "C1:XFE1",
            "C1:C1048577",
            "C1:ZZZZZZZZZZZZZZZZZZZZZZZZ9",
            "C1:C99999999999999999999999999",
        ] {
            assert_eq!(fault((3, 1), text), OutsideGrid, "{text}");
        }
        for text in ["C4:C1", "D1:C1", "D4:C1"] {
            assert_eq!(fault((3, 4), text), Reversed, "{text}");
        }
        // A range the formula is inside, but not at the start of.
        for text in ["A1:C4", "C2:C4", "B1:D1", "D1"] {
            assert_eq!(fault((3, 1), text), NotAnchoredAtFormula, "{text}");
        }
        // A formula outside the grid cannot anchor anything.
        assert_eq!(
            ArrayRange::declared((16_385, 1), None).unwrap_err().fault,
            OutsideGrid
        );
    }

    #[test]
    fn an_error_names_the_formula_and_quotes_a_bounded_piece_of_the_file() {
        let error = ArrayRange::declared((3, 1), Some("C4:C1")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the array formula in C1 declares the range 'C4:C1', which is written from its last cell to its first"
        );
        let long = "Z".repeat(10_000);
        let message = ArrayRange::declared((3, 1), Some(&long))
            .unwrap_err()
            .to_string();
        assert!(message.chars().count() < 200, "{}", message.chars().count());
    }

    #[test]
    fn ranges_that_share_a_cell_are_refused_and_named() {
        let overlap = |a: &str, b: &str| {
            let error = DisjointArrayRanges::new(vec![range(a), range(b)]).unwrap_err();
            let ArrayRangeFault::Overlaps { other_anchor } = error.fault else {
                panic!("{error}");
            };
            (error.anchor, other_anchor)
        };
        // Nested, crossing, sharing one corner, identical, either order.
        assert_eq!(overlap("A1:D4", "B2:C3"), ("B2".into(), "A1".into()));
        assert_eq!(overlap("B2:C3", "A1:D4"), ("B2".into(), "A1".into()));
        assert_eq!(overlap("A2:D2", "B1:B4"), ("A2".into(), "B1".into()));
        assert_eq!(overlap("A1:B2", "B2:C3"), ("B2".into(), "A1".into()));
        assert_eq!(overlap("C1:C4", "C1:C4"), ("C1".into(), "C1".into()));
        assert_eq!(overlap("C3", "C1:C4"), ("C3".into(), "C1".into()));
        // A later range to the left reaching into an open one.
        assert_eq!(overlap("C1:C9", "A5:D5"), ("A5".into(), "C1".into()));

        // Touching is not sharing.
        for disjoint in [
            vec!["A1:B2", "C1:D2", "A3:D3", "E1:E9"],
            vec!["A1:A1048576", "B1:XFD1"],
            vec!["C1:C4", "C5:C8"],
        ] {
            let ranges = disjoint.iter().map(|text| range(text)).collect();
            assert!(DisjointArrayRanges::new(ranges).is_ok(), "{disjoint:?}");
        }
    }

    #[test]
    fn the_sweep_finds_each_cells_range_without_expanding_any() {
        let ranges = DisjointArrayRanges::new(vec![
            range("B2:C3"),
            range("E1:E1048576"),
            range("A5:D5"),
            range("B7:B8"),
            // Reuses column B after B2:C3 has closed.
            range("B4"),
        ])
        .unwrap();
        assert_eq!(ranges.row_span(), Some((1, 1_048_576)));
        let mut sweep = ranges.sweep();
        let mut at = |row, col| sweep.range_at(row, col).map(ArrayRange::to_a1);
        assert_eq!(at(1, 1), None);
        assert_eq!(at(1, 5).as_deref(), Some("E1:E1048576"));
        assert_eq!(at(2, 3).as_deref(), Some("B2:C3"));
        assert_eq!(at(2, 2).as_deref(), Some("B2:C3"));
        assert_eq!(at(2, 4), None);
        assert_eq!(at(3, 1), None);
        assert_eq!(at(4, 2).as_deref(), Some("B4"));
        assert_eq!(at(4, 3), None);
        assert_eq!(at(5, 4).as_deref(), Some("A5:D5"));
        assert_eq!(at(6, 2), None);
        assert_eq!(at(8, 2).as_deref(), Some("B7:B8"));
        assert_eq!(at(9, 2), None);
        assert_eq!(at(1_048_576, 5).as_deref(), Some("E1:E1048576"));
    }

    #[test]
    fn the_sweep_agrees_with_checking_every_range() {
        // A dense patchwork: 3x2 blocks with gaps, checked cell by cell.
        let mut all = Vec::new();
        for block_row in 0..40u32 {
            for block_col in 0..40u32 {
                if (block_row + block_col) % 3 == 0 {
                    continue;
                }
                let (row, col) = (1 + block_row * 3, 1 + block_col * 4);
                all.push(
                    ArrayRange::declared(
                        (col as usize, row as usize),
                        Some(&format!(
                            "{}{row}:{}{}",
                            column_label_one_based(col as usize),
                            column_label_one_based(col as usize + 2),
                            row + 1
                        )),
                    )
                    .unwrap(),
                );
            }
        }
        let ranges = DisjointArrayRanges::new(all.clone()).unwrap();
        let mut sweep = ranges.sweep();
        for row in 1..=125u32 {
            for col in (1..=165u32).rev() {
                let expected = all.iter().copied().find(|range| {
                    (range.first_row..=range.last_row).contains(&row)
                        && (range.first_col..=range.last_col).contains(&col)
                });
                assert_eq!(sweep.range_at(row, col), expected, "row {row} col {col}");
            }
        }
    }
}
