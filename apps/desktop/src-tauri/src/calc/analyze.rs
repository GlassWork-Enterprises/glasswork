//! Engine-specific formula parsing behind an engine-neutral reference map.
//!
//! Spreadsheet apply needs precedent ranges for bounded recalculation and
//! dependency projection, but it must not know IronCalc's AST. This module
//! absorbs that parser vocabulary and exposes only sheet/row/column bounds.

use std::collections::HashMap;

use ironcalc_base::expressions::parser::static_analysis::{
    run_static_analysis_on_node, StaticResult,
};
use ironcalc_base::expressions::parser::{new_parser_english, Node, Parser};
use ironcalc_base::expressions::types::CellReferenceRC;

use crate::spreadsheet::a1::column_index_one_based;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormulaReferenceRange {
    pub sheet_index: usize,
    pub first_row: i32,
    pub last_row: i32,
    pub first_col: i32,
    pub last_col: i32,
}

/// Why a formula cannot be pinned to a fixed precedent set. The two cases
/// were one flag until they were separated: only the first destroys the
/// dependency graph, and conflating them cost every workbook containing a
/// single `TODAY()` its incremental recalculation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalFunctionClass {
    /// `INDIRECT`/`OFFSET` — the precedent set is computed at evaluation
    /// time, so it is unknowable from the source text. Nothing downstream
    /// can be proven independent of this cell.
    DynamicReference,
    /// `RAND`/`RANDBETWEEN`/`NOW`/`TODAY` — precedents are fully known; the
    /// *value* changes without an edit. The graph is intact, the cell just
    /// has to be re-evaluated on every pass.
    Volatile,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FormulaReferenceAnalysis {
    pub ranges: Vec<FormulaReferenceRange>,
    /// The formula reaches cells this analysis cannot name (`INDIRECT`,
    /// `OFFSET`, defined names, tables, parse errors, out-of-range refs).
    /// `ranges` is then incomplete and must never be read as complete.
    pub unknown_precedents: bool,
    /// The formula's value changes without an edit. `ranges` is complete;
    /// the cell simply belongs in every dirty set.
    pub volatile: bool,
    /// The engine will hold this as an array formula, whose result may
    /// occupy cells beside its own. The engine's own rule decides, so the
    /// two cannot disagree. Those cells carry no formula, so no precedent
    /// range names the dependence of their readers on this one.
    pub spills: bool,
    /// Dynamic/volatile references or unsupported syntax prevent a bounded
    /// dependency proof, so callers must use their conservative full path.
    /// Derived: `unknown_precedents || volatile`. Retained because the
    /// projection-only edit path needs both cases to fall back.
    pub blocks_bounded_evaluation: bool,
}

pub struct FormulaReferenceAnalyzer {
    parser: Parser<'static>,
    parsed_shapes: HashMap<String, Node>,
    sheet_count: usize,
}

impl FormulaReferenceAnalyzer {
    pub fn new(sheet_names: Vec<String>) -> Self {
        let sheet_count = sheet_names.len();
        Self {
            parser: new_parser_english(sheet_names, Vec::new(), HashMap::new()),
            parsed_shapes: HashMap::new(),
            sheet_count,
        }
    }

    pub fn analyze(
        &mut self,
        formula: &str,
        sheet_name: &str,
        row: i32,
        col: i32,
    ) -> FormulaReferenceAnalysis {
        let mut analysis = FormulaReferenceAnalysis::default();
        let context = CellReferenceRC {
            sheet: sheet_name.to_string(),
            row,
            column: col,
        };
        let shape = formula_shape_key(formula, &context);
        let node = self
            .parsed_shapes
            .entry(shape)
            .or_insert_with(|| self.parser.parse(formula.trim_start_matches('='), &context));
        analysis.spills = !matches!(run_static_analysis_on_node(node), StaticResult::Scalar);
        match global_function_class(formula) {
            Some(GlobalFunctionClass::DynamicReference) => {
                // Parsing cannot recover what INDIRECT resolves to, so stop
                // here and report the precedents as unknown rather than
                // reporting an empty set that reads as "depends on nothing".
                analysis.unknown_precedents = true;
                analysis.blocks_bounded_evaluation = true;
                return analysis;
            }
            // Volatile functions still parse, and their static references are
            // exactly right. Keep collecting them.
            Some(GlobalFunctionClass::Volatile) => analysis.volatile = true,
            None => {}
        }
        collect_formula_references(node, &context, self.sheet_count, &mut analysis);
        analysis.blocks_bounded_evaluation = analysis.unknown_precedents || analysis.volatile;
        if analysis.unknown_precedents {
            // An incomplete range list is worse than none: callers that read
            // it would treat unlisted cells as proven-independent.
            analysis.ranges.clear();
            return analysis;
        }
        analysis.ranges.sort_by_key(|range| {
            (
                range.sheet_index,
                range.first_row,
                range.first_col,
                range.last_row,
                range.last_col,
            )
        });
        analysis.ranges.dedup();
        analysis
    }
}

pub fn analyze_formula_references(
    formula: &str,
    sheet_name: &str,
    row: i32,
    col: i32,
    sheet_names: &[String],
) -> FormulaReferenceAnalysis {
    FormulaReferenceAnalyzer::new(sheet_names.to_vec()).analyze(formula, sheet_name, row, col)
}

fn collect_formula_references(
    node: &Node,
    context: &CellReferenceRC,
    sheet_count: usize,
    analysis: &mut FormulaReferenceAnalysis,
) {
    if analysis.unknown_precedents {
        return;
    }
    match node {
        Node::ReferenceKind {
            sheet_index,
            absolute_row,
            absolute_column,
            row,
            column,
            ..
        } => push_formula_reference(
            *sheet_index,
            resolved_formula_axis(*row, *absolute_row, context.row),
            resolved_formula_axis(*column, *absolute_column, context.column),
            resolved_formula_axis(*row, *absolute_row, context.row),
            resolved_formula_axis(*column, *absolute_column, context.column),
            sheet_count,
            analysis,
        ),
        Node::RangeKind {
            sheet_index,
            absolute_row1,
            absolute_column1,
            row1,
            column1,
            absolute_row2,
            absolute_column2,
            row2,
            column2,
            ..
        } => push_formula_reference(
            *sheet_index,
            resolved_formula_axis(*row1, *absolute_row1, context.row),
            resolved_formula_axis(*column1, *absolute_column1, context.column),
            resolved_formula_axis(*row2, *absolute_row2, context.row),
            resolved_formula_axis(*column2, *absolute_column2, context.column),
            sheet_count,
            analysis,
        ),
        Node::FunctionKind { args, .. } => {
            for arg in args {
                collect_formula_references(arg, context, sheet_count, analysis);
            }
        }
        Node::LambdaDefKind { body, .. } => {
            collect_formula_references(body, context, sheet_count, analysis)
        }
        Node::LambdaCallKind { lambda, args } => {
            collect_formula_references(lambda, context, sheet_count, analysis);
            for arg in args {
                collect_formula_references(arg, context, sheet_count, analysis);
            }
        }
        // A named function may resolve through workbook state that the local
        // AST walk cannot inspect. Traverse the visible arguments for
        // diagnostics, but conservatively block bounded evaluation.
        Node::NamedFunctionKind { args, .. } => {
            for arg in args {
                collect_formula_references(arg, context, sheet_count, analysis);
            }
            analysis.unknown_precedents = true;
        }
        Node::NamedVariableKind { id: None, .. }
        | Node::DefinedNameKind(_)
        | Node::TableNameKind(_)
        | Node::WrongReferenceKind { .. }
        | Node::WrongRangeKind { .. }
        | Node::ParseErrorKind { .. } => analysis.unknown_precedents = true,
        Node::OpRangeKind { left, right }
        | Node::OpConcatenateKind { left, right }
        | Node::OpSumKind { left, right, .. }
        | Node::OpProductKind { left, right, .. }
        | Node::OpPowerKind { left, right }
        | Node::CompareKind { left, right, .. } => {
            collect_formula_references(left, context, sheet_count, analysis);
            collect_formula_references(right, context, sheet_count, analysis);
        }
        Node::ImplicitIntersection { child, .. } => {
            collect_formula_references(child, context, sheet_count, analysis)
        }
        // A spill reference has a data-dependent extent. Retain the anchor
        // walk for diagnostics, but do not claim its precedent set is bounded.
        Node::SpillRangeOperator { child } => {
            collect_formula_references(child, context, sheet_count, analysis);
            analysis.unknown_precedents = true;
        }
        Node::UnaryKind { right, .. } => {
            collect_formula_references(right, context, sheet_count, analysis)
        }
        Node::BooleanKind(_)
        | Node::NumberKind(_)
        | Node::StringKind(_)
        | Node::ArrayKind(_)
        | Node::ErrorKind(_)
        | Node::NamedVariableKind { id: Some(_), .. }
        | Node::EmptyArgKind => {}
    }
}

/// Whether the formula calls a dynamic-reference or volatile function
/// (INDIRECT, OFFSET, RAND, RANDBETWEEN, NOW, TODAY). Public so the agent
/// tool boundary can reject non-deterministic assertion formulas with a
/// teaching error before the domain gate runs.
pub fn formula_may_depend_globally(formula: &str) -> bool {
    global_function_class(formula).is_some()
}

/// Classify the formula's strongest global-function call, if any.
/// `DynamicReference` wins over `Volatile` because `OFFSET` is both, and the
/// unknowable-precedent case is the one that constrains callers.
pub fn global_function_class(formula: &str) -> Option<GlobalFunctionClass> {
    // Scan identifiers outside Excel string literals; a quoted "INDIRECT("
    // is just text.
    const DYNAMIC_REFERENCE_FUNCTIONS: [&str; 2] = ["INDIRECT", "OFFSET"];
    const VOLATILE_FUNCTIONS: [&str; 4] = ["RAND", "RANDBETWEEN", "NOW", "TODAY"];
    let chars = formula.chars().collect::<Vec<_>>();
    let mut index = 0usize;
    let mut in_string = false;
    let mut volatile = false;
    while index < chars.len() {
        if chars[index] == '"' {
            if in_string && chars.get(index + 1) == Some(&'"') {
                index += 2;
                continue;
            }
            in_string = !in_string;
            index += 1;
            continue;
        }
        if in_string || !(chars[index].is_ascii_alphabetic() || chars[index] == '_') {
            index += 1;
            continue;
        }
        let start = index;
        while index < chars.len()
            && (chars[index].is_ascii_alphanumeric() || matches!(chars[index], '_' | '.'))
        {
            index += 1;
        }
        let name = chars[start..index]
            .iter()
            .collect::<String>()
            .to_ascii_uppercase();
        while chars
            .get(index)
            .is_some_and(|character| character.is_whitespace())
        {
            index += 1;
        }
        if chars.get(index) == Some(&'(') {
            if DYNAMIC_REFERENCE_FUNCTIONS.contains(&name.as_str()) {
                return Some(GlobalFunctionClass::DynamicReference);
            }
            volatile |= VOLATILE_FUNCTIONS.contains(&name.as_str());
        }
    }
    volatile.then_some(GlobalFunctionClass::Volatile)
}

/// Context-normalized formula shape for band-consistency comparison:
/// copied members (`=B2*C2` at D2 and `=B3*C3` at D3) yield the same key,
/// while a deviating member (`=$B$2*C3`) yields a different one. References
/// to other sheets compare the same way, sheet name included. Returning a
/// string keeps IronCalc types private to `calc`.
pub fn normalized_formula_shape(formula: &str, sheet_name: &str, row: i32, col: i32) -> String {
    let context = CellReferenceRC {
        sheet: sheet_name.to_string(),
        row,
        column: col,
    };
    comparable_shape(formula, &context)
}

/// Cache key for formulas copied across rows/columns. Unqualified A1
/// references become relative/absolute R1C1-like tokens. Sheet-qualified
/// formulas keep their exact context because IronCalc nodes embed a
/// resolved sheet index.
fn formula_shape_key(formula: &str, context: &CellReferenceRC) -> String {
    if formula.contains('!') {
        return format!(
            "{}|{}|{}|{}",
            context.sheet, context.row, context.column, formula
        );
    }
    comparable_shape(formula, context)
}

/// Replaces every A1 reference with its offset from the formula's own cell.
/// Text and sheet names stay as written, so `=Q1!B4` is not read as a
/// reference to cell Q1.
fn comparable_shape(formula: &str, context: &CellReferenceRC) -> String {
    let bytes = formula.as_bytes();
    let mut output = String::with_capacity(formula.len() + context.sheet.len() + 1);
    output.push_str(&context.sheet);
    output.push('|');
    let mut index = 0usize;
    let mut in_string = false;
    while index < bytes.len() {
        if bytes[index] == b'"' {
            output.push('"');
            if in_string && bytes.get(index + 1) == Some(&b'"') {
                output.push('"');
                index += 2;
                continue;
            }
            in_string = !in_string;
            index += 1;
            continue;
        }
        if !in_string && bytes[index] == b'\'' {
            // A doubled quote inside the name closes and reopens it here,
            // which copies the same text.
            let end = formula[index + 1..]
                .find('\'')
                .map_or(formula.len(), |offset| index + offset + 2);
            output.push_str(&formula[index..end]);
            index = end;
            continue;
        }
        if !in_string {
            if let Some((end, token)) = normalized_a1_shape(formula, index, context) {
                output.push_str(&token);
                index = end;
                continue;
            }
        }
        let character = formula[index..]
            .chars()
            .next()
            .expect("index remains on a character boundary");
        output.push(character);
        index += character.len_utf8();
    }
    output
}

fn normalized_a1_shape(
    formula: &str,
    start: usize,
    context: &CellReferenceRC,
) -> Option<(usize, String)> {
    let bytes = formula.as_bytes();
    let previous = start
        .checked_sub(1)
        .and_then(|index| bytes.get(index))
        .copied();
    if previous.is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.')) {
        return None;
    }
    let mut index = start;
    let absolute_col = bytes.get(index) == Some(&b'$');
    index += usize::from(absolute_col);
    let col_start = index;
    while bytes.get(index).is_some_and(u8::is_ascii_alphabetic) && index - col_start < 3 {
        index += 1;
    }
    if index == col_start || bytes.get(index).is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    let absolute_row = bytes.get(index) == Some(&b'$');
    index += usize::from(absolute_row);
    let row_start = index;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
    }
    if index == row_start {
        return None;
    }
    if bytes.get(index).is_some_and(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'(' | b'!')
    }) {
        return None;
    }
    let column =
        column_index_one_based(&formula[col_start..row_start - usize::from(absolute_row)])?;
    let row = formula[row_start..index].parse::<i32>().ok()?;
    if column > 16_384 || !(1..=1_048_576).contains(&row) {
        return None;
    }
    let column = column as i32;
    let col_token = if absolute_col {
        format!("C${column}")
    } else {
        format!("C{:+}", column - context.column)
    };
    let row_token = if absolute_row {
        format!("R${row}")
    } else {
        format!("R{:+}", row - context.row)
    };
    Some((index, format!("[{col_token}{row_token}]")))
}

fn resolved_formula_axis(value: i32, absolute: bool, context: i32) -> i32 {
    if absolute {
        value
    } else {
        value + context
    }
}

#[allow(clippy::too_many_arguments)]
fn push_formula_reference(
    sheet_index: u32,
    row1: i32,
    col1: i32,
    row2: i32,
    col2: i32,
    sheet_count: usize,
    analysis: &mut FormulaReferenceAnalysis,
) {
    if sheet_index as usize >= sheet_count || row1 < 1 || row2 < 1 || col1 < 1 || col2 < 1 {
        analysis.unknown_precedents = true;
        return;
    }
    analysis.ranges.push(FormulaReferenceRange {
        sheet_index: sheet_index as usize,
        first_row: row1.min(row2),
        last_row: row1.max(row2),
        first_col: col1.min(col2),
        last_col: col1.max(col2),
    });
}

/// Translate legacy SpreadsheetML formula notation at the calculation boundary.
/// Callers retain string formulas and never depend on the engine's AST.
pub(crate) fn r1c1_formulas_to_a1(
    sheet_names: &[String],
    sheet_name: &str,
    formulas: std::collections::BTreeMap<String, String>,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    use ironcalc_base::expressions::{lexer::LexerMode, parser::stringify::to_english_string};
    let mut parser = new_parser_english(sheet_names.to_vec(), Vec::new(), HashMap::new());
    parser.set_lexer_mode(LexerMode::R1C1);
    formulas.into_iter().map(|(cell, formula)| {
        let (column, row) = crate::spreadsheet::a1::parse_cell_ref(&cell).ok_or("Invalid cell reference")?;
        let context = CellReferenceRC { sheet: sheet_name.into(), row: row as i32, column: column as i32 };
        let expression = formula.strip_prefix('=').ok_or("Formula must start with =")?;
        let parsed = parser.parse(expression, &context);
        if let Node::ParseErrorKind { message, .. } = parsed {
            return Err(format!("Unsupported XML formula at {sheet_name}!{cell}: {message}. Save as XLSX in Excel or LibreOffice first."));
        }
        Ok((cell, format!("={}", to_english_string(&parsed, &context))))
    }).collect()
}

/// The spelling the engine stores for `formula` at `sheet_name!cell_ref`.
/// Structural batches re-project every cell, so a cell they did not write
/// takes this spelling (no unary plus, no redundant parentheses). `None`
/// when the formula does not parse. The parser has no defined names or
/// tables, so such formulas may print differently from the engine's own.
pub(crate) fn engine_printed_formula(
    sheet_names: &[String],
    sheet_name: &str,
    cell_ref: &str,
    formula: &str,
) -> Option<String> {
    use ironcalc_base::expressions::parser::stringify::to_english_string;
    let (column, row) = crate::spreadsheet::a1::parse_cell_ref(cell_ref)?;
    let mut parser = new_parser_english(sheet_names.to_vec(), Vec::new(), HashMap::new());
    let context = CellReferenceRC {
        sheet: sheet_name.into(),
        row: row as i32,
        column: column as i32,
    };
    let parsed = parser.parse(formula.strip_prefix('=')?, &context);
    if let Node::ParseErrorKind { .. } = parsed {
        return None;
    }
    Some(format!("={}", to_english_string(&parsed, &context)))
}

/// Spells a workbook's formulas the way an XLSX file must.
///
/// The model keeps a formula as people read it, `=SEQUENCE(B1)`. A file
/// names functions newer than the original format with a prefix,
/// `_xlfn.SEQUENCE(B1)`, and Excel shows `#NAME?` for one written without
/// it. The engine knows every such spelling; this asks it.
pub(crate) struct ExcelFormulaSpelling {
    parser: Parser<'static>,
}

pub(crate) struct ExcelFormula<'a> {
    pub text: std::borrow::Cow<'a, str>,
    pub needs_array_evaluation: bool,
}

// SUM reduces the inner list to one cell, so the spill extent cannot tell
// the XLSX writer that the criteria must still be evaluated as an array.
fn sum_over_criteria_range(node: &Node, context: &CellReferenceRC) -> bool {
    let Node::FunctionKind { kind: outer, args } = node else {
        return false;
    };
    let [Node::FunctionKind { kind: inner, args }] = args.as_slice() else {
        return false;
    };
    if outer.to_xlsx_string() != "SUM" {
        return false;
    }
    let is_list = |arg: &Node| {
        let Node::RangeKind {
            absolute_row1,
            row1,
            absolute_column1,
            column1,
            absolute_row2,
            row2,
            absolute_column2,
            column2,
            ..
        } = arg
        else {
            return false;
        };
        resolved_formula_axis(*row1, *absolute_row1, context.row)
            != resolved_formula_axis(*row2, *absolute_row2, context.row)
            || resolved_formula_axis(*column1, *absolute_column1, context.column)
                != resolved_formula_axis(*column2, *absolute_column2, context.column)
    };
    match inner.to_xlsx_string().as_str() {
        "COUNTIF" | "SUMIF" => args.get(1).is_some_and(is_list),
        "SUMIFS" => args.iter().skip(2).step_by(2).any(is_list),
        _ => false,
    }
}

impl ExcelFormulaSpelling {
    pub(crate) fn new(sheet_names: Vec<String>) -> Self {
        Self {
            parser: new_parser_english(sheet_names, Vec::new(), HashMap::new()),
        }
    }

    /// `formula` at (row, col) of `sheet_name` as a file spells it, with no
    /// leading `=`.
    ///
    /// The file spelling is used only for a formula the engine prints back
    /// exactly as given, which is every formula it has calculated. Any
    /// other text is returned as it is: one the parser does not read the
    /// same way (it has no defined names or tables), or one that already
    /// carries the file's spelling.
    pub(crate) fn file_formula<'a>(
        &mut self,
        sheet_name: &str,
        row: i32,
        col: i32,
        formula: &'a str,
    ) -> ExcelFormula<'a> {
        use ironcalc_base::expressions::parser::stringify::{to_english_string, to_excel_string};
        use std::borrow::Cow;
        let text = formula.trim().trim_start_matches('=');
        let context = CellReferenceRC {
            sheet: sheet_name.to_string(),
            row,
            column: col,
        };
        let parsed = self.parser.parse(text, &context);
        let needs_array_evaluation = sum_over_criteria_range(&parsed, &context);
        let text = if matches!(parsed, Node::ParseErrorKind { .. })
            || to_english_string(&parsed, &context) != text
        {
            Cow::Borrowed(text)
        } else {
            let file_text = to_excel_string(&parsed, &context);
            if file_text == text {
                Cow::Borrowed(text)
            } else {
                Cow::Owned(file_text)
            }
        };
        ExcelFormula {
            text,
            needs_array_evaluation,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_spells_newer_functions_with_their_prefix() {
        let mut spelling = ExcelFormulaSpelling::new(vec!["Data".into(), "Other Sheet".into()]);
        let mut file = |formula: &str| {
            spelling
                .file_formula("Data", 1, 3, formula)
                .text
                .into_owned()
        };
        // Functions the original format has are spelled as they are read.
        assert_eq!(file("=SUM(A1:A3)*2"), "SUM(A1:A3)*2");
        assert_eq!(file("=OFFSET(A1,0,0,B1,1)*1"), "OFFSET(A1,0,0,B1,1)*1");
        // Newer ones take the prefix a file needs.
        assert_eq!(file("=SEQUENCE(B1)"), "_xlfn.SEQUENCE(B1)");
        assert_eq!(
            file("=IFS(A1>1,\"big\",TRUE,\"small\")"),
            "_xlfn.IFS(A1>1,\"big\",TRUE,\"small\")"
        );
        assert_eq!(
            file("=SUM('Other Sheet'!A1:A3)+XLOOKUP(A1,B1:B3,C1:C3)"),
            "SUM('Other Sheet'!A1:A3)+_xlfn.XLOOKUP(A1,B1:B3,C1:C3)"
        );
        // Text the engine does not print back the same is left alone:
        // already a file's spelling, not the engine's layout, or no formula.
        assert_eq!(file("=_xlfn.SEQUENCE(B1)"), "_xlfn.SEQUENCE(B1)");
        assert_eq!(file("= SEQUENCE( B1 )"), " SEQUENCE( B1 )");
        assert_eq!(file("=SEQUENCE(B1"), "SEQUENCE(B1");
        // A function's name inside text is text.
        assert_eq!(file("=\"SEQUENCE(B1)\""), "\"SEQUENCE(B1)\"");
    }

    #[test]
    fn engine_printed_formula_matches_the_structural_reprint() {
        let sheets = ["Model".to_string()];
        let printed = |formula| engine_printed_formula(&sheets, "Model", "B2", formula);
        assert_eq!(printed("=(1)/0"), Some("=1/0".to_string()));
        assert_eq!(printed("=+A1"), Some("=A1".to_string()));
        assert_eq!(printed("=SUM("), None);
    }

    #[test]
    fn static_ranges_return_engine_neutral_bounds() {
        let analysis =
            analyze_formula_references("=SUM(A1:B2)+C3", "Sheet1", 5, 4, &["Sheet1".into()]);
        assert!(!analysis.blocks_bounded_evaluation);
        assert_eq!(
            analysis.ranges,
            vec![
                FormulaReferenceRange {
                    sheet_index: 0,
                    first_row: 1,
                    last_row: 2,
                    first_col: 1,
                    last_col: 2,
                },
                FormulaReferenceRange {
                    sheet_index: 0,
                    first_row: 3,
                    last_row: 3,
                    first_col: 3,
                    last_col: 3,
                },
            ]
        );
    }

    #[test]
    fn dynamic_references_keep_the_conservative_path() {
        let analysis =
            analyze_formula_references(r#"=INDIRECT("A"&B1)"#, "Sheet1", 1, 3, &["Sheet1".into()]);
        assert!(analysis.blocks_bounded_evaluation);
        assert!(analysis.unknown_precedents);
        assert!(!analysis.volatile);
        assert!(analysis.ranges.is_empty());
    }

    #[test]
    fn volatile_functions_keep_their_precedents() {
        // The whole point of the split: `=A1+TODAY()` has exactly one
        // precedent and a value that moves on its own. Reporting it as
        // unknowable is what emptied the dependency projection.
        let analysis =
            analyze_formula_references("=A1+TODAY()", "Sheet1", 5, 2, &["Sheet1".into()]);
        assert!(analysis.volatile);
        assert!(!analysis.unknown_precedents);
        assert!(analysis.blocks_bounded_evaluation);
        assert_eq!(
            analysis.ranges,
            vec![FormulaReferenceRange {
                sheet_index: 0,
                first_row: 1,
                last_row: 1,
                first_col: 1,
                last_col: 1,
            }]
        );
    }

    #[test]
    fn offset_outranks_volatile_and_quoted_names_are_text() {
        assert_eq!(
            global_function_class("=OFFSET(A1,TODAY(),0)"),
            Some(GlobalFunctionClass::DynamicReference)
        );
        assert_eq!(
            global_function_class("=NOW()"),
            Some(GlobalFunctionClass::Volatile)
        );
        assert_eq!(global_function_class(r#"=CONCAT("INDIRECT(",A1)"#), None);
        // A bare name that merely starts with a volatile function's letters
        // is an ordinary reference.
        assert_eq!(global_function_class("=NOWHERE+1"), None);
    }

    #[test]
    fn copied_formula_shapes_preserve_relative_and_absolute_semantics() {
        let first = CellReferenceRC {
            sheet: "tlog".to_string(),
            row: 4,
            column: 8,
        };
        let next = CellReferenceRC {
            sheet: "tlog".to_string(),
            row: 5,
            column: 8,
        };

        assert_eq!(
            formula_shape_key(
                "=YEAR(B4)&\" Q\"&ROUNDUP(MONTH(B4)/3,0)+$B4+B$2+$C$3",
                &first,
            ),
            formula_shape_key(
                "=YEAR(B5)&\" Q\"&ROUNDUP(MONTH(B5)/3,0)+$B5+B$2+$C$3",
                &next,
            )
        );
        assert_ne!(
            formula_shape_key("=B4+1", &first),
            formula_shape_key("=B4+1", &next)
        );
        assert_ne!(
            formula_shape_key("=Data!B4", &first),
            formula_shape_key("=Data!B4", &next)
        );
        // The parse cache keeps the exact key: its nodes hold a sheet index.
        assert_ne!(
            formula_shape_key("=Data!B4", &first),
            formula_shape_key("=Data!B5", &next)
        );
    }

    #[test]
    fn formulas_that_use_another_sheet_have_a_comparable_shape() {
        let shape = |formula: &str, row, col| normalized_formula_shape(formula, "P&L", row, col);
        for (first, copied) in [
            ("=C3*Inputs!$B$2", "=D3*Inputs!$B$2"),
            ("=C3*(1+Inputs!C2)", "=D3*(1+Inputs!D2)"),
            ("=SUM('FY 26'!C2:C9)", "=SUM('FY 26'!D2:D9)"),
            ("='It''s A1'!C2", "='It''s A1'!D2"),
            ("=Q1!C2", "=Q1!D2"),
        ] {
            assert_eq!(shape(first, 4, 3), shape(copied, 4, 4), "{first}");
        }
        for (first, different) in [
            ("=C3*Inputs!$B$2", "=D3*Inputs!$B$3"),
            ("=Inputs!C2", "=Inputs!C2"),
            ("=Inputs!C2", "=Other!D2"),
            ("=Q1!C2", "=Q2!D2"),
        ] {
            assert_ne!(shape(first, 4, 3), shape(different, 4, 4), "{first}");
        }
    }
}
