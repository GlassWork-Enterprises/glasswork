//! Calculation engine boundary for Workbench spreadsheet artifacts.
//!
//! The engine behind this module is IronCalc, but nothing outside `calc`
//! may depend on IronCalc types: an engine swap stays a priced risk, so
//! callers see only engine-neutral calculation and formula-analysis
//! contracts. IronCalc types stay private to this module.

mod analyze;
#[cfg(test)]
mod conformance;
mod engine;
mod ironcalc_engine;
mod number_format;

pub use analyze::{
    analyze_formula_references, formula_may_depend_globally, normalized_formula_shape,
    FormulaReferenceAnalysis, FormulaReferenceAnalyzer, FormulaReferenceRange,
};
pub(crate) use analyze::{engine_printed_formula, r1c1_formulas_to_a1, ExcelFormulaSpelling};
pub use engine::{CalcCell, CalcDefinedName, CalcEngine, CalcError, CellScalar};
pub use ironcalc_engine::{
    engine_private_failure_markers, is_engine_private_failure, is_excel_error_literal,
    IronCalcEngine,
};
pub use number_format::{format_general_with_literals, format_number_with_code};
