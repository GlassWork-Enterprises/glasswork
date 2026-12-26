// This file has been modified by GlassWork Enterprises Inc. relative to
// upstream IronCalc Base 0.8.3. XLOOKUP reads arrays as well as ranges.
// See ../../PATCHES.md (patch 18). Redistributed under the MIT license,
// elected from upstream's "MIT OR Apache-2.0" offer.

use crate::constants::{LAST_COLUMN, LAST_ROW};
use crate::expressions::types::CellReferenceIndex;
use crate::{
    calc_result::CalcResult,
    expressions::parser::{ArrayNode, Node},
    expressions::token::Error,
    model::Model,
};

use super::{
    binary_search::{
        binary_search_descending_or_greater, binary_search_descending_or_smaller,
        binary_search_or_greater, binary_search_or_smaller,
    },
    spill_functions::array_node_to_calc_result,
    util::{compare_values, from_wildcard_to_regex, result_matches_regex},
};

#[derive(PartialEq)]
enum SearchMode {
    StartAtFirstItem = 1,
    StartAtLastItem = -1,
    BinarySearchDescending = -2,
    BinarySearchAscending = 2,
}

#[derive(PartialEq)]
enum MatchMode {
    ExactMatchSmaller = -1,
    ExactMatch = 0,
    ExactMatchLarger = 1,
    WildcardMatch = 2,
}

/// GlassWork patch 18: XLOOKUP's lookup or return array, from cells or not.
struct Vector {
    rows: usize,
    columns: usize,
    source: VectorSource,
}

enum VectorSource {
    Range {
        left: CellReferenceIndex,
        right: CellReferenceIndex,
    },
    Array(Vec<Vec<ArrayNode>>),
}

// lookup_value in array, match_mode search_mode
fn linear_search(
    lookup_value: &CalcResult,
    array: &[CalcResult],
    search_mode: SearchMode,
    match_mode: MatchMode,
) -> Option<usize> {
    let length = array.len();

    match match_mode {
        MatchMode::ExactMatch => {
            // exact match
            for l in 0..length {
                let index = if search_mode == SearchMode::StartAtFirstItem {
                    l
                } else {
                    length - l - 1
                };

                let value = &array[index];
                if compare_values(value, lookup_value) == 0 {
                    return Some(index);
                }
            }
            return None;
        }
        MatchMode::ExactMatchSmaller | MatchMode::ExactMatchLarger => {
            // exact match, if none found return the next smaller/larger item
            let mut found_index = 0;
            let mut approx = None;
            let m_mode = match_mode as i32;
            for l in 0..length {
                let index = if search_mode == SearchMode::StartAtFirstItem {
                    l
                } else {
                    length - l - 1
                };

                let value = &array[index];
                let c = compare_values(value, lookup_value);
                if c == 0 {
                    return Some(index);
                } else if c == m_mode {
                    match approx {
                        None => {
                            approx = Some(value.clone());
                            found_index = index;
                        }
                        Some(ref p) => {
                            if compare_values(p, value) == m_mode {
                                approx = Some(value.clone());
                                found_index = index;
                            }
                        }
                    }
                }
            }
            if approx.is_none() {
                return None;
            } else {
                return Some(found_index);
            }
        }
        MatchMode::WildcardMatch => {
            let result_matches: Box<dyn Fn(&CalcResult) -> bool> =
                if let CalcResult::String(s) = &lookup_value {
                    if let Ok(reg) = from_wildcard_to_regex(&s.to_lowercase(), true) {
                        Box::new(move |x| result_matches_regex(x, &reg))
                    } else {
                        Box::new(move |_| false)
                    }
                } else {
                    Box::new(move |x| compare_values(x, lookup_value) == 0)
                };
            for l in 0..length {
                let index = if search_mode == SearchMode::StartAtFirstItem {
                    l
                } else {
                    length - l - 1
                };
                let value = &array[index];
                if result_matches(value) {
                    return Some(index);
                }
            }
        }
    }
    None
}

impl<'a> Model<'a> {
    /// The XLOOKUP function searches a range or an array, and then returns the item corresponding
    /// to the first match it finds. If no match exists, then XLOOKUP can return the closest (approximate) match.
    /// =XLOOKUP(lookup_value, lookup_array, return_array, [if_not_found], [match_mode], [search_mode])
    ///
    /// lookup_array and return_array must be column or row arrays and of the same dimension.
    /// Otherwise #VALUE! is returned
    /// [if_not_found]
    /// Where a valid match is not found, return the [if_not_found] text you supply.
    /// If a valid match is not found, and [if_not_found] is missing, #N/A is returned.
    ///
    /// [match_mode]
    /// Specify the match type:
    ///   *  0 - Exact match. If none found, return #N/A. This is the default.
    ///   * -1 - Exact match. If none found, return the next smaller item.
    ///   *  1 - Exact match. If none found, return the next larger item.
    ///   *  2 - A wildcard match where *, ?, and ~ have special meaning.
    ///
    /// [search_mode]
    /// Specify the search mode to use:
    ///   *  1 - Perform a search starting at the first item. This is the default.
    ///   * -1 - Perform a reverse search starting at the last item.
    ///   *  2 - Perform a binary search that relies on lookup_array being sorted
    ///      in ascending order. If not sorted, invalid results will be returned.
    ///   * -2 - Perform a binary search that relies on lookup_array being sorted
    ///     in descending order. If not sorted, invalid results will be returned.
    pub(crate) fn fn_xlookup(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() < 3 || args.len() > 6 {
            return CalcResult::new_args_number_error(cell);
        }
        let lookup_value = self.evaluate_node_in_context(&args[0], cell);
        if lookup_value.is_error() {
            return lookup_value;
        }
        // Get optional arguments
        let if_not_found = if args.len() >= 4 {
            let v = self.evaluate_node_in_context(&args[3], cell);
            match v {
                CalcResult::EmptyArg => CalcResult::Error {
                    error: Error::NA,
                    origin: cell,
                    message: "Not found".to_string(),
                },
                _ => v,
            }
        } else {
            // default
            CalcResult::Error {
                error: Error::NA,
                origin: cell,
                message: "Not found".to_string(),
            }
        };
        let match_mode = if args.len() >= 5 {
            match self.get_number(&args[4], cell) {
                Ok(c) => match c.floor() as i32 {
                    -1 => MatchMode::ExactMatchSmaller,
                    1 => MatchMode::ExactMatchLarger,
                    0 => MatchMode::ExactMatch,
                    2 => MatchMode::WildcardMatch,
                    _ => {
                        return CalcResult::Error {
                            error: Error::VALUE,
                            origin: cell,
                            message: "Unexpected number".to_string(),
                        };
                    }
                },
                Err(s) => return s,
            }
        } else {
            // default
            MatchMode::ExactMatch
        };
        let search_mode = if args.len() == 6 {
            match self.get_number(&args[5], cell) {
                Ok(c) => match c.floor() as i32 {
                    1 => SearchMode::StartAtFirstItem,
                    -1 => SearchMode::StartAtLastItem,
                    -2 => SearchMode::BinarySearchDescending,
                    2 => SearchMode::BinarySearchAscending,
                    _ => {
                        return CalcResult::Error {
                            error: Error::ERROR,
                            origin: cell,
                            message: "Unexpected number".to_string(),
                        };
                    }
                },
                Err(s) => return s,
            }
        } else {
            // default
            SearchMode::StartAtFirstItem
        };
        let lookup = match self.evaluate_vector(&args[1], cell, Error::NA) {
            Ok(vector) => vector,
            Err(error) => return error,
        };
        let is_row_vector = lookup.rows != 1;
        if is_row_vector && lookup.columns != 1 {
            // second argument must be a vector
            return CalcResult::Error {
                error: Error::ERROR,
                origin: cell,
                message: "Second argument must be a vector".to_string(),
            };
        }
        let result = match self.evaluate_vector(&args[2], cell, Error::VALUE) {
            Ok(vector) => vector,
            Err(error) => return error,
        };
        if result.rows != lookup.rows || result.columns != lookup.columns {
            return CalcResult::Error {
                error: Error::VALUE,
                origin: cell,
                message: "Arrays must be of the same size".to_string(),
            };
        }

        let values = match lookup.source {
            VectorSource::Array(array) => array
                .iter()
                .flatten()
                .map(|node| array_node_to_calc_result(node, cell))
                .collect(),
            VectorSource::Range { left, right } => {
                let mut right = right;
                if left.row == 1 && right.row == LAST_ROW {
                    right.row = match self.workbook.worksheet(left.sheet) {
                        Ok(s) => s.dimension().max_row,
                        Err(_) => {
                            return CalcResult::new_error(
                                Error::ERROR,
                                cell,
                                format!("Invalid worksheet index: '{}'", left.sheet),
                            );
                        }
                    };
                }
                if left.column == 1 && right.column == LAST_COLUMN {
                    right.column = match self.workbook.worksheet(left.sheet) {
                        Ok(s) => s.dimension().max_column,
                        Err(_) => {
                            return CalcResult::new_error(
                                Error::ERROR,
                                cell,
                                format!("Invalid worksheet index: '{}'", left.sheet),
                            );
                        }
                    };
                }
                self.prepare_array(&left, &right, is_row_vector)
            }
        };

        let index = match search_mode {
            SearchMode::StartAtFirstItem | SearchMode::StartAtLastItem => {
                linear_search(&lookup_value, &values, search_mode, match_mode)
            }
            SearchMode::BinarySearchAscending | SearchMode::BinarySearchDescending => {
                let ascending = search_mode == SearchMode::BinarySearchAscending;
                let index = match (match_mode == MatchMode::ExactMatchLarger, ascending) {
                    (true, true) => binary_search_or_greater(&lookup_value, &values),
                    (true, false) => binary_search_descending_or_greater(&lookup_value, &values),
                    (false, true) => binary_search_or_smaller(&lookup_value, &values),
                    (false, false) => binary_search_descending_or_smaller(&lookup_value, &values),
                };
                let index = index.map(|index| index as usize);
                match match_mode {
                    MatchMode::WildcardMatch if index.is_some() => {
                        return CalcResult::Error {
                            error: Error::VALUE,
                            origin: cell,
                            message: "Cannot use wildcard in binary search".to_string(),
                        }
                    }
                    MatchMode::ExactMatch => {
                        index.filter(|index| compare_values(&values[*index], &lookup_value) == 0)
                    }
                    _ => index,
                }
            }
        };
        let Some(index) = index else {
            return if_not_found;
        };
        let (row, column) = if is_row_vector {
            (index, 0)
        } else {
            (0, index)
        };
        match result.source {
            VectorSource::Array(array) => array_node_to_calc_result(&array[row][column], cell),
            VectorSource::Range { left, .. } => self.evaluate_cell(CellReferenceIndex {
                sheet: left.sheet,
                row: left.row + row as i32,
                column: left.column + column as i32,
            }),
        }
    }

    /// Evaluates XLOOKUP's lookup or return array. The cells of a range are
    /// left alone, so that only the one XLOOKUP returns is calculated.
    fn evaluate_vector(
        &mut self,
        node: &Node,
        cell: CellReferenceIndex,
        not_a_range: Error,
    ) -> Result<Vector, CalcResult> {
        match self.evaluate_node_in_context(node, cell) {
            CalcResult::Range { left, right } => Ok(Vector {
                rows: (right.row - left.row + 1) as usize,
                columns: (right.column - left.column + 1) as usize,
                source: VectorSource::Range { left, right },
            }),
            CalcResult::Array(array) => Ok(Vector {
                rows: array.len(),
                columns: array.first().map_or(0, |row| row.len()),
                source: VectorSource::Array(array),
            }),
            error @ CalcResult::Error { .. } => Err(error),
            _ => Err(CalcResult::Error {
                error: not_a_range,
                origin: cell,
                message: "Range expected".to_string(),
            }),
        }
    }
}
