//! Canonical A1 reference codec for the spreadsheet domain.
//!
//! Column bases are explicit at call sites. Parsed columns and rows are
//! always 1-based, matching Excel and the calculation engine.

/// Format a zero-based column index (`0 == A`).
pub(crate) fn column_label_zero_based(index: usize) -> String {
    column_label_one_based(index + 1)
}

/// Format a one-based column index (`1 == A`).
///
/// Zero is a programmer error: accepting it as `A` hides off-by-one bugs.
pub(crate) fn column_label_one_based(mut index: usize) -> String {
    assert!(index > 0, "A1 columns are 1-based");
    let mut label = String::new();
    while index > 0 {
        index -= 1;
        label.insert(0, (b'A' + (index % 26) as u8) as char);
        index /= 26;
    }
    label
}

/// Parse a pure-alpha column label into a one-based index (`A == 1`).
pub(crate) fn column_index_one_based(label: &str) -> Option<usize> {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut column = 0usize;
    for byte in trimmed.bytes() {
        if !byte.is_ascii_alphabetic() {
            return None;
        }
        column = column
            .checked_mul(26)?
            .checked_add((byte.to_ascii_uppercase() - b'A' + 1) as usize)?;
    }
    Some(column)
}

/// Parse an absolute or relative A1 cell into `(column, row)`, both 1-based.
pub(crate) fn parse_cell_ref(cell: &str) -> Option<(usize, usize)> {
    let mut col = 0usize;
    let mut row = 0usize;
    let mut saw_digit = false;
    for ch in cell.trim().chars() {
        if ch == '$' {
            continue;
        }
        if ch.is_ascii_alphabetic() && !saw_digit {
            col = col
                .checked_mul(26)?
                .checked_add(ch.to_ascii_uppercase() as usize - 'A' as usize + 1)?;
        } else if ch.is_ascii_digit() {
            saw_digit = true;
            row = row
                .checked_mul(10)?
                .checked_add(ch.to_digit(10)? as usize)?;
        } else {
            return None;
        }
    }
    (col > 0 && row > 0).then_some((col, row))
}

/// Parse `A1` or `A1:C9` into 1-based endpoints in source order.
pub(crate) fn parse_a1_range(range: &str) -> Option<((usize, usize), (usize, usize))> {
    let mut parts = range.trim().split(':');
    let start = parse_cell_ref(parts.next()?)?;
    let end = match parts.next() {
        Some(cell) => parse_cell_ref(cell)?,
        None => start,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((start, end))
}

/// Normalize a cell reference to uppercase A1 without `$` anchors.
pub(crate) fn normalize_cell_ref(cell: &str) -> Option<String> {
    let unanchored = cell.trim().replace('$', "");
    let split = unanchored.find(|ch: char| ch.is_ascii_digit())?;
    let (letters, row_text) = unanchored.split_at(split);
    if letters.len() > 4 || row_text.starts_with('0') {
        return None;
    }
    let (column, row) = parse_cell_ref(cell)?;
    Some(format!("{}{row}", column_label_one_based(column)))
}

/// Excel's grid: columns A..XFD, rows 1..1,048,576.
pub(crate) const EXCEL_MAX_COLUMN: usize = 16_384;
pub(crate) const EXCEL_MAX_ROW: usize = 1_048_576;

/// One cell inside Excel's grid as `(column, row, "G7")`, both 1-based, or
/// `None` for a range, a qualified address, or a cell past XFD or row
/// 1,048,576: what a file may name as a note's or a cell's `ref`.
pub(crate) fn excel_cell_ref(cell: &str) -> Option<(usize, usize, String)> {
    let canonical = normalize_cell_ref(cell)?;
    let (column, row) = parse_cell_ref(&canonical)?;
    (column <= EXCEL_MAX_COLUMN && row <= EXCEL_MAX_ROW).then_some((column, row, canonical))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_excel_cell_is_one_canonical_cell_inside_the_grid() {
        assert_eq!(excel_cell_ref("$g$7"), Some((7, 7, "G7".to_string())));
        assert_eq!(
            excel_cell_ref("XFD1048576"),
            Some((16_384, 1_048_576, "XFD1048576".to_string()))
        );
        for outside in ["XFE1", "A1048577", "D4:E5", "Plain!F6", "A01", "", "7G"] {
            assert_eq!(excel_cell_ref(outside), None, "{outside}");
        }
    }

    #[test]
    fn column_bases_are_explicit_and_equivalent() {
        assert_eq!(column_label_zero_based(0), "A");
        assert_eq!(column_label_zero_based(26), "AA");
        assert_eq!(column_label_one_based(1), "A");
        assert_eq!(column_label_one_based(27), "AA");
        assert_eq!(column_index_one_based("AA"), Some(27));
        assert_eq!(column_index_one_based("A1"), None);
    }

    #[test]
    #[should_panic(expected = "A1 columns are 1-based")]
    fn one_based_column_rejects_zero() {
        column_label_one_based(0);
    }

    #[test]
    fn parsing_and_normalization_share_one_contract() {
        assert_eq!(parse_cell_ref(" $aa$12 "), Some((27, 12)));
        assert_eq!(parse_a1_range("C9:A1"), Some(((3, 9), (1, 1))));
        assert_eq!(normalize_cell_ref("$aa$12"), Some("AA12".to_string()));
        assert_eq!(parse_cell_ref("A0"), None);
        assert_eq!(parse_cell_ref("1A"), None);
    }

    #[test]
    fn the_tuple_is_column_first_not_row_first() {
        // The trap this pin exists for: `(column, row)` and `(row, column)`
        // are both plausible-looking destructurings, and getting it wrong
        // TRANSPOSES a range silently — 'A1:H40' becomes rows 1-8 by
        // columns 1-40, which reads as a plausible region and is the wrong
        // one. It has already been shipped wrong once.
        let (column, row) = parse_cell_ref("H40").expect("H40 parses");
        assert_eq!(column, 8, "H is the 8th column");
        assert_eq!(row, 40);
        let ((c1, r1), (c2, r2)) = parse_a1_range("A1:H40").expect("range parses");
        assert_eq!((c1, r1, c2, r2), (1, 1, 8, 40));
    }
}
