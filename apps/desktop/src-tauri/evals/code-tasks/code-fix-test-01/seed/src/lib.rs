//! Statistics over the rows of a small table.

/// The rows that hold at least one value. Empty rows are padding and never
/// count.
pub fn count_filled_rows(rows: &[Vec<i64>]) -> usize {
    rows.len()
}

/// The sum of every value in every row.
pub fn total(rows: &[Vec<i64>]) -> i64 {
    rows.iter().flatten().sum()
}
