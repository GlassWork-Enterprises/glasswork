use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum CalcError {
    #[error("unknown sheet index {0}")]
    UnknownSheet(u32),
    #[error("{0}")]
    Engine(String),
}

/// A computed cell result. `Error` carries the Excel error literal
/// (e.g. `#DIV/0!`), kept distinct from `Text` so the conformance corpus
/// can assert error semantics, not just display strings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum CellScalar {
    Empty,
    Number(f64),
    Text(String),
    Bool(bool),
    Error(String),
}

/// A calculation-engine cell coordinate. Sheets are zero-based; rows and
/// columns are one-based, matching the rest of the calculation boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CalcCell {
    pub sheet: u32,
    pub row: i32,
    pub col: i32,
}

impl CalcCell {
    pub const fn new(sheet: u32, row: i32, col: i32) -> Self {
        Self { sheet, row, col }
    }
}

/// A workbook defined name as the engine holds it: `scope` is the 0-based
/// engine sheet a sheet-scoped name belongs to (`None` for the workbook),
/// and `formula` is the definition as an XLSX `<definedName>` writes it,
/// without a leading `=` (`Data!$A$1:$A$2`, `0.21`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalcDefinedName {
    pub name: String,
    pub scope: Option<u32>,
    pub formula: String,
}

/// A cell an array formula fills, with the cell holding that formula:
/// ((row, col), (formula row, formula col)), 1-based.
pub type SpillCell = ((i32, i32), (i32, i32));

/// Contract for the spreadsheet calculation engine.
///
/// Rows and columns are 1-based, sheets are 0-based indices, matching
/// Excel's user-facing model. `set_input` takes user-typed content:
/// `"=SUM(A1:A3)"` is a formula, `"42"` a number, `"abc"` text.
pub trait CalcEngine: Send {
    fn add_sheet(&mut self, name: &str) -> Result<(), CalcError>;
    fn rename_sheet(&mut self, old_name: &str, new_name: &str) -> Result<(), CalcError>;
    fn delete_sheet(&mut self, sheet: u32) -> Result<(), CalcError>;
    /// Reorder a sheet to a 0-based workbook position.
    fn move_sheet(&mut self, sheet: u32, index: u32) -> Result<(), CalcError>;
    /// Duplicate a sheet, including its cells and engine-owned formatting.
    fn copy_sheet(&mut self, sheet: u32, name: &str, index: u32) -> Result<(), CalcError>;
    fn sheet_names(&self) -> Vec<String>;
    /// Replace every defined name the engine holds; a name scoped past the
    /// last sheet is left out. Formulas resolve the names from the next
    /// evaluation on. A name whose definition is not one absolute cell or
    /// range (a constant, a formula, several areas, a relative reference,
    /// another workbook) makes a formula using it a calculation the engine
    /// cannot make, so the host keeps the cell's saved result; a broken
    /// one (`#REF!`) makes it `#REF!`, as in Excel.
    fn set_defined_names(&mut self, names: &[CalcDefinedName]) -> Result<(), CalcError>;
    /// The defined names the engine holds now. Sheet renames and row or
    /// column inserts and deletes rewrite their definitions the way they
    /// rewrite cell formulas. Deleting a sheet drops the names scoped to
    /// it and, as Excel does, turns a name defined as one cell or range on
    /// it into `#REF!` and the address (`#REF!$A$1:$A$2`).
    fn defined_names(&self) -> Vec<CalcDefinedName>;
    fn sheet_color(&self, sheet: u32) -> Result<Option<String>, CalcError>;
    fn set_sheet_color(&mut self, sheet: u32, color: Option<&str>) -> Result<(), CalcError>;
    fn set_input(&mut self, sheet: u32, row: i32, col: i32, input: &str) -> Result<(), CalcError>;
    /// Remove the cell's content (value or formula), keeping any style.
    fn clear_cell(&mut self, sheet: u32, row: i32, col: i32) -> Result<(), CalcError>;
    /// Structural edits. The engine is the authority for reference rewriting:
    /// after an insert/delete, read formulas back via `cell_formula` to see
    /// the rewritten references (shifted ranges, `#REF!` for deleted ones).
    fn insert_rows(&mut self, sheet: u32, row: i32, count: i32) -> Result<(), CalcError>;
    fn delete_rows(&mut self, sheet: u32, row: i32, count: i32) -> Result<(), CalcError>;
    fn insert_cols(&mut self, sheet: u32, col: i32, count: i32) -> Result<(), CalcError>;
    fn delete_cols(&mut self, sheet: u32, col: i32, count: i32) -> Result<(), CalcError>;
    /// Recompute all dirty cells. Batching contract: callers apply a batch of
    /// inputs, then evaluate once.
    fn evaluate(&mut self);
    /// Recompute a caller-proven complete dirty formula set while retaining
    /// every unaffected cached result. Dynamic or unresolved dependency
    /// edits must use `evaluate` instead.
    fn evaluate_dirty(&mut self, cells: &[CalcCell]);
    /// Evaluate an ad-hoc formula against the current computed workbook
    /// without any lasting mutation. Contract: must leave every cell,
    /// cached value and style exactly as found. The implementation reserves
    /// one scratch address; if that address is occupied the call errors
    /// loudly instead of overwriting. Callers must reject formulas that
    /// reference the scratch address before evaluating.
    fn evaluate_scratch(&mut self, sheet: u32, formula: &str) -> Result<CellScalar, CalcError>;
    fn cell_value(&self, sheet: u32, row: i32, col: i32) -> Result<CellScalar, CalcError>;
    /// Value rendered through the cell's number format (what the grid shows).
    fn formatted_value(&self, sheet: u32, row: i32, col: i32) -> Result<String, CalcError>;
    /// The stored formula including leading `=`, or `None` for non-formula cells.
    fn cell_formula(&self, sheet: u32, row: i32, col: i32) -> Result<Option<String>, CalcError>;
    /// The formula text autofill would produce when copying the source cell
    /// to the target cell: relative references shift by the row/column
    /// delta, absolute (`$`) references stay put. `None` when the source
    /// holds no formula — value cells are the caller's job to copy, since
    /// re-entering their text through input parsing could re-type them.
    fn extend_formula_to(
        &self,
        sheet: u32,
        row: i32,
        col: i32,
        target_row: i32,
        target_col: i32,
    ) -> Result<Option<String>, CalcError>;
    /// The cell's number-format code (e.g. `"0%"`, `"#,##0.00"`), or `None`
    /// for the engine's default General format. This is what the projection
    /// persists so formats survive session eviction and app restart.
    fn cell_number_format(
        &self,
        sheet: u32,
        row: i32,
        col: i32,
    ) -> Result<Option<String>, CalcError>;
    /// Apply a number-format code to the cell, keeping every other style
    /// attribute (used by hydration to restore persisted formats).
    fn set_cell_number_format(
        &mut self,
        sheet: u32,
        row: i32,
        col: i32,
        format: &str,
    ) -> Result<(), CalcError>;
    /// Every cell an array formula elsewhere on the sheet fills, as
    /// ((row, col), (formula row, formula col)). Such a cell has a value and
    /// no input of its own.
    fn spill_cells(&self, sheet: u32) -> Result<Vec<SpillCell>, CalcError>;
    /// (row, col) of every cell holding content on the sheet. Used by the
    /// engine session to diff computed state after a batch.
    fn occupied_cells(&self, sheet: u32) -> Result<Vec<(i32, i32)>, CalcError>;
    /// Width of a column in CSS pixels (the engine's unit). Columns without
    /// a custom width report the engine default.
    fn column_width(&self, sheet: u32, col: i32) -> Result<f64, CalcError>;
    /// Set a column's width in pixels. Setting the engine default width
    /// clears the custom flag, so the column drops out of `column_widths`.
    fn set_column_width(&mut self, sheet: u32, col: i32, width: f64) -> Result<(), CalcError>;
    /// (col, width px) of every column with a CUSTOM width, ascending by
    /// column. Used by the session to diff width state after a batch —
    /// structural column edits shift custom widths inside the engine.
    fn column_widths(&self, sheet: u32) -> Result<Vec<(i32, f64)>, CalcError>;
    /// Height of a row in CSS pixels (the engine's unit). Rows without a
    /// custom height report the engine default.
    fn row_height(&self, sheet: u32, row: i32) -> Result<f64, CalcError>;
    /// Set a row's height in pixels. Setting the engine default height
    /// clears the custom flag, so the row drops out of `row_heights`.
    fn set_row_height(&mut self, sheet: u32, row: i32, height: f64) -> Result<(), CalcError>;
    /// (row, height px) of every row with a CUSTOM height, ascending by
    /// row. Used by the session to diff height state after a batch —
    /// structural row edits shift custom heights inside the engine.
    fn row_heights(&self, sheet: u32) -> Result<Vec<(i32, f64)>, CalcError>;
}
