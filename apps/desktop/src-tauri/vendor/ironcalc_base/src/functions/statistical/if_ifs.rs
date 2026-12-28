// This file has been modified by GlassWork Enterprises Inc. relative to
// upstream IronCalc Base 0.8.3. These functions give one result for each value
// in a list of criteria. See ../../../PATCHES.md (patches 21 and 22).
// Redistributed under the MIT license, elected from upstream's
// "MIT OR Apache-2.0" offer.

use crate::arithmetic::bcast_idx;
use crate::constants::{LAST_COLUMN, LAST_ROW};
use crate::expressions::types::CellReferenceIndex;
use crate::functions::util::build_criteria;
use crate::{
    calc_result::{CalcResult, Range},
    expressions::parser::{ArrayNode, Node},
    expressions::token::Error,
    model::Model,
};

/// A compiled criterion predicate, as returned by `build_criteria`.
type Criterion<'c> = Box<dyn Fn(&CalcResult) -> bool + 'c>;

/// The numbers whose cells meet every criterion, summed up. SUMIFS, AVERAGEIFS,
/// MINIFS and MAXIFS each read their result from it.
pub(crate) struct Matches {
    pub(crate) sum: f64,
    count: f64,
    min: f64,
    max: f64,
}

/// Converts a single array element into the equivalent scalar `CalcResult`,
/// used to feed `build_criteria` from an inline-array criteria argument.
fn array_node_to_calc_result(node: &ArrayNode, cell: CellReferenceIndex) -> CalcResult {
    match node {
        ArrayNode::Number(n) => CalcResult::Number(*n),
        ArrayNode::Boolean(b) => CalcResult::Boolean(*b),
        ArrayNode::String(s) => CalcResult::String(s.clone()),
        ArrayNode::Error(e) => CalcResult::Error {
            error: e.clone(),
            origin: cell,
            message: "".to_string(),
        },
        ArrayNode::Empty => CalcResult::EmptyCell,
    }
}

impl<'a> Model<'a> {
    /// COUNTIF(range, criterion): COUNTIFS with one pair.
    pub(crate) fn fn_countif(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 2 {
            return CalcResult::new_args_number_error(cell);
        }
        self.fn_countifs(args, cell)
    }

    /// AVERAGEIF(criteria_range, criteria, [average_range])
    /// if average_rage is missing then criteria_range will be used
    pub(crate) fn fn_averageif(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() == 2 {
            let arguments = vec![args[0].clone(), args[0].clone(), args[1].clone()];
            self.fn_averageifs(&arguments, cell)
        } else if args.len() == 3 {
            let arguments = vec![args[2].clone(), args[0].clone(), args[1].clone()];
            self.fn_averageifs(&arguments, cell)
        } else {
            CalcResult::new_args_number_error(cell)
        }
    }

    pub(crate) fn fn_countifs(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() < 2 || !args.len().is_multiple_of(2) {
            return CalcResult::new_args_number_error(cell);
        }
        let (ranges, criteria) = match self.ifs_pairs(args, cell) {
            Ok(pairs) => pairs,
            Err(error) => return error,
        };
        self.for_each_criteria(criteria, cell, |model, fn_criteria| {
            model.count_ifs(&ranges, fn_criteria, cell)
        })
    }

    /// Evaluates the `range, criterion` pairs of COUNTIFS, SUMIFS and the like.
    fn ifs_pairs(
        &mut self,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> Result<(Vec<Range>, Vec<CalcResult>), CalcResult> {
        let mut ranges = Vec::new();
        let mut criteria = Vec::new();
        for [range, criterion] in args.as_chunks::<2>().0 {
            // NB: criterion might be an error. That's ok
            criteria.push(self.evaluate_node_in_context(criterion, cell));
            // TODO test ranges are of the same size as sum_range
            ranges.push(self.node_to_range(range, cell)?);
        }
        Ok((ranges, criteria))
    }

    /// Runs `evaluate` once for each combination of criteria (GlassWork patch 22).
    ///
    /// A criterion that is a range or an array is a list, and the results take
    /// the lists' shape. Lists combine as arrays do in Excel: those of the same
    /// shape in pairs, a row with a column as a grid, and a place that a shorter
    /// list does not reach is `#N/A`.
    fn for_each_criteria<F>(
        &mut self,
        criteria: Vec<CalcResult>,
        cell: CellReferenceIndex,
        mut evaluate: F,
    ) -> CalcResult
    where
        F: FnMut(&mut Self, &[Criterion<'_>]) -> CalcResult,
    {
        let mut lists = Vec::with_capacity(criteria.len());
        for criterion in criteria {
            match self.criteria_grid(criterion, cell) {
                Ok(list) => lists.push(list),
                Err(error) => return error,
            }
        }
        let columns_of = |list: &Vec<Vec<CalcResult>>| list.first().map_or(0, Vec::len);
        let rows = lists.iter().map(Vec::len).max().unwrap_or(0);
        let columns = lists.iter().map(columns_of).max().unwrap_or(0);
        let longest = lists.iter().map(|list| list.len() * columns_of(list)).max();
        if rows * columns > longest.unwrap_or(0).max(LAST_ROW as usize) {
            // A whole column with a whole row would be 17 billion results.
            return CalcResult::new_error(Error::SPILL, cell, "Too many results".to_string());
        }

        // Whole-column lists are mostly blanks, which all have the same result.
        let mut blank_result = None;
        let mut output = Vec::with_capacity(rows);
        for row in 0..rows {
            let mut output_row = Vec::with_capacity(columns);
            for column in 0..columns {
                let combination: Option<Vec<&CalcResult>> = lists
                    .iter()
                    .map(|list| {
                        let values = &list[bcast_idx(list.len(), row)?];
                        values.get(bcast_idx(values.len(), column)?)
                    })
                    .collect();
                let Some(combination) = combination else {
                    output_row.push(ArrayNode::Error(Error::NA));
                    continue;
                };
                let is_blank = combination.iter().zip(&lists).all(|(criterion, list)| {
                    matches!(criterion, CalcResult::EmptyCell)
                        || (list.len() == 1 && columns_of(list) == 1)
                });
                if let (true, Some(result)) = (is_blank, &blank_result) {
                    output_row.push(ArrayNode::clone(result));
                    continue;
                }
                let fn_criteria: Vec<Criterion<'_>> = combination
                    .into_iter()
                    .map(|criterion| build_criteria(criterion, self.locale))
                    .collect();
                let result = evaluate(self, &fn_criteria);
                if rows == 1 && columns == 1 {
                    // Single criteria, or lists of one value.
                    return result;
                }
                let result = match result {
                    CalcResult::Number(value) => ArrayNode::Number(value),
                    CalcResult::Error { error, .. } => ArrayNode::Error(error),
                    _ => ArrayNode::Error(Error::ERROR),
                };
                if is_blank {
                    blank_result = Some(result.clone());
                }
                output_row.push(result);
            }
            output.push(output_row);
        }
        CalcResult::Array(output)
    }

    /// Counts the positions where every range meets its criterion. `ranges` and
    /// `fn_criteria` are parallel and not empty.
    fn count_ifs(
        &mut self,
        ranges: &[Range],
        fn_criteria: &[Criterion<'_>],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        let mut total = 0.0;
        let first_range = &ranges[0];
        let left_row = first_range.left.row;
        let left_column = first_range.left.column;
        let right_row = first_range.right.row;
        let right_column = first_range.right.column;

        let dimension = match self.workbook.worksheet(first_range.left.sheet) {
            Ok(s) => s.dimension(),
            Err(_) => {
                return CalcResult::new_error(
                    Error::ERROR,
                    cell,
                    format!("Invalid worksheet index: '{}'", first_range.left.sheet),
                )
            }
        };
        let max_row = dimension.max_row;
        let max_column = dimension.max_column;

        let open_row = left_row == 1 && right_row == LAST_ROW;
        let open_column = left_column == 1 && right_column == LAST_COLUMN;

        for row in left_row..right_row + 1 {
            if open_row && row > max_row {
                // If the row is larger than the max row in the sheet then all cells are empty.
                // We compute it only once
                let mut is_true = true;
                for fn_criterion in fn_criteria.iter() {
                    if !fn_criterion(&CalcResult::EmptyCell) {
                        is_true = false;
                        break;
                    }
                }
                if is_true {
                    total += ((LAST_ROW - max_row) * (right_column - left_column + 1)) as f64;
                }
                break;
            }
            for column in left_column..right_column + 1 {
                if open_column && column > max_column {
                    // If the column is larger than the max column in the sheet then all cells are empty.
                    // We compute it only once
                    let mut is_true = true;
                    for fn_criterion in fn_criteria.iter() {
                        if !fn_criterion(&CalcResult::EmptyCell) {
                            is_true = false;
                            break;
                        }
                    }
                    if is_true {
                        total += (LAST_COLUMN - max_column) as f64;
                    }
                    break;
                }
                let mut is_true = true;
                for (range, fn_criterion) in ranges.iter().zip(fn_criteria.iter()) {
                    // We check if value in range n meets criterion n
                    let value = self.evaluate_cell(CellReferenceIndex {
                        sheet: range.left.sheet,
                        row: range.left.row + row - first_range.left.row,
                        column: range.left.column + column - first_range.left.column,
                    });
                    if !fn_criterion(&value) {
                        is_true = false;
                        break;
                    }
                }
                if is_true {
                    total += 1.0;
                }
            }
        }
        CalcResult::Number(total)
    }

    /// SUMIFS and the functions like it: `result` turns the numbers that meet the
    /// criteria into the value to show, once for each combination of criteria.
    pub(crate) fn apply_ifs(
        &mut self,
        args: &[Node],
        cell: CellReferenceIndex,
        result: fn(&Matches) -> Result<f64, Error>,
    ) -> CalcResult {
        if args.len() < 3 || args.len().is_multiple_of(2) {
            return CalcResult::new_args_number_error(cell);
        }
        let sum_range = match self.node_to_range(&args[0], cell) {
            Ok(range) => range,
            Err(error) => return error,
        };
        let (ranges, criteria) = match self.ifs_pairs(&args[1..], cell) {
            Ok(pairs) => pairs,
            Err(error) => return error,
        };
        self.for_each_criteria(criteria, cell, |model, fn_criteria| {
            let mut matches = Matches {
                sum: 0.0,
                count: 0.0,
                min: f64::INFINITY,
                max: f64::NEG_INFINITY,
            };
            let add = |value: f64| {
                matches.sum += value;
                matches.count += 1.0;
                matches.min = value.min(matches.min);
                matches.max = value.max(matches.max);
            };
            if let Err(error) = model.run_ifs(&sum_range, &ranges, fn_criteria, cell, add) {
                return error;
            }
            match result(&matches) {
                Ok(value) => CalcResult::Number(value),
                Err(error) => CalcResult::new_error(error, cell, "division by 0".to_string()),
            }
        })
    }

    /// Walks `sum_range` and applies `apply` to every numeric cell whose parallel
    /// cell in each criteria range satisfies the matching criterion. `ranges` and
    /// `fn_criteria` are parallel (one criteria range and one predicate per case).
    ///
    /// Shared by [`Model::apply_ifs`] and the array-criteria path of SUMIF.
    pub(crate) fn run_ifs<F>(
        &mut self,
        sum_range: &Range,
        ranges: &[Range],
        fn_criteria: &[Criterion<'_>],
        cell: CellReferenceIndex,
        mut apply: F,
    ) -> Result<(), CalcResult>
    where
        F: FnMut(f64),
    {
        let left_row = sum_range.left.row;
        let left_column = sum_range.left.column;
        let mut right_row = sum_range.right.row;
        let mut right_column = sum_range.right.column;

        if left_row == 1 && right_row == LAST_ROW {
            right_row = match self.workbook.worksheet(sum_range.left.sheet) {
                Ok(s) => s.dimension().max_row,
                Err(_) => {
                    return Err(CalcResult::new_error(
                        Error::ERROR,
                        cell,
                        format!("Invalid worksheet index: '{}'", sum_range.left.sheet),
                    ));
                }
            };
        }
        if left_column == 1 && right_column == LAST_COLUMN {
            right_column = match self.workbook.worksheet(sum_range.left.sheet) {
                Ok(s) => s.dimension().max_column,
                Err(_) => {
                    return Err(CalcResult::new_error(
                        Error::ERROR,
                        cell,
                        format!("Invalid worksheet index: '{}'", sum_range.left.sheet),
                    ));
                }
            };
        }

        for row in left_row..right_row + 1 {
            for column in left_column..right_column + 1 {
                let mut is_true = true;
                for (range, fn_criterion) in ranges.iter().zip(fn_criteria.iter()) {
                    // We check if value in range n meets criterion n
                    let value = self.evaluate_cell(CellReferenceIndex {
                        sheet: range.left.sheet,
                        row: range.left.row + row - sum_range.left.row,
                        column: range.left.column + column - sum_range.left.column,
                    });
                    if !fn_criterion(&value) {
                        is_true = false;
                        break;
                    }
                }
                if is_true {
                    let v = self.evaluate_cell(CellReferenceIndex {
                        sheet: sum_range.left.sheet,
                        row,
                        column,
                    });
                    match v {
                        CalcResult::Number(n) => apply(n),
                        CalcResult::Error { .. } => return Err(v),
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    /// Evaluates `node` and requires it to be a single-sheet range.
    fn node_to_range(
        &mut self,
        node: &Node,
        cell: CellReferenceIndex,
    ) -> Result<Range, CalcResult> {
        let value = self.evaluate_node_in_context(node, cell);
        if value.is_error() {
            return Err(value);
        }
        if let CalcResult::Range { left, right } = value {
            if left.sheet != right.sheet {
                return Err(CalcResult::new_error(
                    Error::VALUE,
                    cell,
                    "Ranges are in different sheets".to_string(),
                ));
            }
            Ok(Range { left, right })
        } else {
            Err(CalcResult::new_error(
                Error::VALUE,
                cell,
                "Expected a range".to_string(),
            ))
        }
    }

    /// The elements of a range or array criterion, as a 2-D grid of single values.
    fn criteria_grid(
        &mut self,
        criteria: CalcResult,
        cell: CellReferenceIndex,
    ) -> Result<Vec<Vec<CalcResult>>, CalcResult> {
        match criteria {
            CalcResult::Range { left, right } => {
                if left.sheet != right.sheet {
                    return Err(CalcResult::new_error(
                        Error::VALUE,
                        cell,
                        "Ranges are in different sheets".to_string(),
                    ));
                }
                let mut grid = Vec::new();
                for row in left.row..=right.row {
                    let mut values = Vec::new();
                    for column in left.column..=right.column {
                        values.push(self.evaluate_cell(CellReferenceIndex {
                            sheet: left.sheet,
                            row,
                            column,
                        }));
                    }
                    grid.push(values);
                }
                Ok(grid)
            }
            CalcResult::Array(array) => Ok(array
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|node| array_node_to_calc_result(node, cell))
                        .collect()
                })
                .collect()),
            single => Ok(vec![vec![single]]),
        }
    }

    /// SUMIF where the `criteria` argument may be a single value, a range or an
    /// array. A scalar criterion yields a single sum; a range or array criterion
    /// spills one sum per criterion element, preserving the criteria's shape.
    pub(crate) fn sumif(
        &mut self,
        criteria_range: &Node,
        criteria: &Node,
        sum_range: &Node,
        cell: CellReferenceIndex,
    ) -> CalcResult {
        let criteria = match self.evaluate_node_in_context(criteria, cell) {
            list @ (CalcResult::Range { .. } | CalcResult::Array(_)) => list,
            _ => {
                // Single criterion: delegate to SUMIFS, which returns a scalar.
                let arguments = vec![sum_range.clone(), criteria_range.clone(), criteria.clone()];
                return self.fn_sumifs(&arguments, cell);
            }
        };
        let criteria_grid = match self.criteria_grid(criteria, cell) {
            Ok(grid) => grid,
            Err(error) => return error,
        };

        // Range/array criteria: resolve the ranges once, then compute one sum
        // per criterion and spill the results.
        let sum_range = match self.node_to_range(sum_range, cell) {
            Ok(r) => r,
            Err(e) => return e,
        };
        let criteria_range = match self.node_to_range(criteria_range, cell) {
            Ok(r) => r,
            Err(e) => return e,
        };

        let mut output: Vec<Vec<ArrayNode>> = Vec::with_capacity(criteria_grid.len());
        for criteria_row in &criteria_grid {
            let mut out_row: Vec<ArrayNode> = Vec::with_capacity(criteria_row.len());
            for criterion in criteria_row {
                let fn_criteria = [build_criteria(criterion, self.locale)];
                let mut total = 0.0;
                let node = match self.run_ifs(
                    &sum_range,
                    std::slice::from_ref(&criteria_range),
                    &fn_criteria,
                    cell,
                    |v| total += v,
                ) {
                    Ok(()) => ArrayNode::Number(total),
                    Err(CalcResult::Error { error, .. }) => ArrayNode::Error(error),
                    Err(_) => ArrayNode::Error(Error::ERROR),
                };
                out_row.push(node);
            }
            output.push(out_row);
        }
        CalcResult::Array(output)
    }

    pub(crate) fn fn_averageifs(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        self.apply_ifs(args, cell, |matches| {
            if matches.count == 0.0 {
                return Err(Error::DIV);
            }
            Ok(matches.sum / matches.count)
        })
    }

    pub(crate) fn fn_minifs(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        self.apply_ifs(args, cell, |matches| {
            Ok(if matches.min.is_infinite() {
                0.0
            } else {
                matches.min
            })
        })
    }

    pub(crate) fn fn_maxifs(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        self.apply_ifs(args, cell, |matches| {
            Ok(if matches.max.is_infinite() {
                0.0
            } else {
                matches.max
            })
        })
    }
}
