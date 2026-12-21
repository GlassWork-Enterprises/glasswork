use std::sync::OnceLock;

use ironcalc_base::cell::CellValue;
use ironcalc_base::expressions::parser::stringify::{to_string_displaced, DisplaceData};
use ironcalc_base::expressions::parser::{new_parser_english, Node};
use ironcalc_base::expressions::token::{get_error_by_name, Error as EngineError};
use ironcalc_base::expressions::types::CellReferenceRC;
use ironcalc_base::language::get_language;
use ironcalc_base::locale::get_locale;
use ironcalc_base::types::{Cell, CellType, Color, DefinedName, FormulaValue};
use ironcalc_base::Model;

use super::engine::{CalcCell, CalcDefinedName, CalcEngine, CalcError, CellScalar, SpillCell};
use super::number_format::format_general_with_literals;

const LOCALE: &str = "en";
const FALLBACK_TIMEZONE: &str = "UTC";
const LANGUAGE: &str = "en";

/// The zone TODAY() and NOW() read the clock in: the computer's own, as in
/// Excel. A fixed UTC put every New York evening on tomorrow's date. `None`
/// (the engine stays on UTC) when the system cannot name its zone or the
/// engine does not know the name.
fn system_timezone() -> Option<&'static str> {
    static ZONE: OnceLock<Option<String>> = OnceLock::new();
    ZONE.get_or_init(|| {
        let zone = iana_time_zone::get_timezone().map_err(|error| error.to_string());
        let known = zone.and_then(|zone| {
            Model::new_empty("workbook", LOCALE, &zone, LANGUAGE)?;
            Ok(zone)
        });
        known
            .inspect_err(|error| {
                tracing::warn!(
                    target: "spreadsheet",
                    "TODAY() and NOW() use UTC: no usable system time zone ({error})"
                )
            })
            .ok()
    })
    .as_deref()
}

/// IronCalc errors that are not Excel error literals: a formula it could not
/// parse (`#ERROR!`), a feature or external source it cannot calculate
/// (`#N/IMPL!`), and a circular reference it refused to iterate (`#CIRC!`).
/// None can come from an imported package, so each is a statement about the
/// engine's limits rather than the workbook's. Every other engine error is
/// one Excel itself can hold.
const ENGINE_PRIVATE_ERRORS: [EngineError; 3] =
    [EngineError::ERROR, EngineError::NIMPL, EngineError::CIRC];

/// The displays of [`ENGINE_PRIVATE_ERRORS`], derived from the engine: the
/// localized text cells show (`#N/IMPL!`) and the error type's own `Display`
/// form (`#N/IMPL`, without the `!`), so either spelling classifies alike.
pub fn engine_private_failure_markers() -> &'static [String] {
    static MARKERS: OnceLock<Vec<String>> = OnceLock::new();
    MARKERS.get_or_init(|| {
        let language = get_language(LANGUAGE).ok();
        let mut markers = Vec::new();
        for error in &ENGINE_PRIVATE_ERRORS {
            let localized = language.map(|language| error.to_localized_error_string(language));
            for marker in localized.into_iter().chain([error.to_string()]) {
                if !markers.contains(&marker) {
                    markers.push(marker);
                }
            }
        }
        markers
    })
}

/// Whether a cell display is one of the engine's private failure markers.
/// The single owner of that classification: triage, grid typing, export
/// disclosure and package integrity all ask here.
pub fn is_engine_private_failure(display: &str) -> bool {
    engine_private_failure_markers()
        .iter()
        .any(|marker| marker == display)
}

/// Whether a cell display is an error literal Excel can store in a `t="e"`
/// cell: any engine error that is not engine-private.
pub fn is_excel_error_literal(display: &str) -> bool {
    get_language(LANGUAGE)
        .ok()
        .and_then(|language| get_error_by_name(display, language))
        .is_some_and(|error| !ENGINE_PRIVATE_ERRORS.contains(&error))
}

/// The marker a formula shows when the engine cannot calculate it.
fn unavailable_calculation_marker() -> String {
    get_language(LANGUAGE)
        .map(|language| EngineError::NIMPL.to_localized_error_string(language))
        .unwrap_or_else(|_| EngineError::NIMPL.to_string())
}

pub struct IronCalcEngine {
    model: Model<'static>,
    /// Defined names whose one cell or range is relative (`Data!A1`, no
    /// `$`). Excel resolves those from the cell that uses the name and
    /// IronCalc as fixed cells, so the model never holds them: a formula
    /// naming one is a calculation the engine cannot make, not a missing
    /// name. Scopes are IronCalc sheet ids, which survive sheet moves.
    relative_names: Vec<DefinedName>,
}

impl IronCalcEngine {
    pub fn new_empty() -> Result<Self, CalcError> {
        Self::new_in_zone(system_timezone().unwrap_or(FALLBACK_TIMEZONE))
    }

    /// An engine whose TODAY() and NOW() read the clock in `timezone`, an
    /// IANA name.
    fn new_in_zone(timezone: &'static str) -> Result<Self, CalcError> {
        let model =
            Model::new_empty("workbook", LOCALE, timezone, LANGUAGE).map_err(CalcError::Engine)?;
        Ok(Self {
            model,
            relative_names: Vec::new(),
        })
    }

    /// The error a cell shows instead of IronCalc's, when IronCalc's says
    /// something false about the workbook.
    ///
    /// Unknown add-in functions (and their dependents) are a calculation
    /// capability gap. Expose the same private marker used for unimplemented
    /// built-ins so the host preserves an imported cached result. So is a
    /// defined name the engine cannot evaluate: IronCalc resolves only names
    /// defined as one cell or range (or a LAMBDA), and Excel also computes
    /// constants, formulas, several areas and relative references (kept
    /// out of the model, see `relative_names`). A name whose definition holds
    /// `#REF!` is broken rather than unsupported: Excel's result is `#REF!`
    /// where IronCalc says `#NAME?`. A genuine missing name/variable keeps
    /// Excel's #NAME? and newly authored unknown functions still surface an
    /// error because they have no committed cache.
    fn substituted_error(&self, sheet: u32, row: i32, col: i32) -> Option<String> {
        let worksheet = self.model.workbook.worksheet(sheet).ok()?;
        let (Cell::CellFormula {
            v: FormulaValue::Error { m, .. },
            ..
        }
        | Cell::ArrayFormula {
            v: FormulaValue::Error { m, .. },
            ..
        }) = worksheet.sheet_data.get(&row)?.get(&col)?
        else {
            return None;
        };
        // IronCalc's own messages (vendor/ironcalc_base/src/model.rs,
        // `evaluate_node_in_context`); dependents carry the same message.
        if m.starts_with("Invalid function: ") {
            return Some(unavailable_calculation_marker());
        }
        if let Some(name) = m
            .strip_prefix("Defined name \"")
            .and_then(|rest| rest.strip_suffix("\" is not a reference."))
        {
            let name = name.to_lowercase();
            let broken = self.model.workbook.defined_names.iter().any(|defined| {
                defined.name.to_lowercase() == name
                    && defined.formula.to_ascii_uppercase().contains("#REF!")
            });
            return Some(if broken {
                EngineError::REF.to_string()
            } else {
                unavailable_calculation_marker()
            });
        }
        let name = m
            .strip_prefix("Variable name \"")?
            .strip_suffix("\" not found.")?
            .to_lowercase();
        self.relative_names
            .iter()
            .any(|relative| relative.name.to_lowercase() == name)
            .then(unavailable_calculation_marker)
    }

    /// The anchor defined-name formulas parse against: IronCalc's own
    /// (`Model::defined_name_context`), the first sheet's A1.
    fn defined_name_context(&self) -> CellReferenceRC {
        CellReferenceRC {
            sheet: self
                .model
                .workbook
                .worksheets
                .first()
                .map(|sheet| sheet.get_name())
                .unwrap_or_default(),
            row: 1,
            column: 1,
        }
    }

    /// Rebuild the model around `names` through IronCalc's public workbook
    /// constructor, which parses every formula and defined name once.
    /// `Model::new_defined_name` would re-parse and re-evaluate the whole
    /// workbook per name, and refuses every definition that is not a
    /// reference or a LAMBDA, while IronCalc's own XLSX import keeps them
    /// all.
    fn install_defined_names(&mut self, names: Vec<DefinedName>) -> Result<(), CalcError> {
        let mut workbook = self.model.workbook.clone();
        workbook.defined_names = names;
        self.model = Model::from_workbook(workbook, LANGUAGE).map_err(map_err)?;
        Ok(())
    }

    /// Rewrite defined-name references across a row or column insert or
    /// delete exactly as IronCalc rewrites cell formulas (`actions.rs`
    /// `shift_cell_formula`): parse, print displaced, and keep the original
    /// text unless displacement changed it. IronCalc's structural edits
    /// leave names alone, so `SUM(Rev)` would read the wrong cells after a
    /// row insert above `Rev`.
    fn displace_defined_names(&mut self, displace: DisplaceData) -> Result<(), CalcError> {
        if self.model.workbook.defined_names.is_empty() && self.relative_names.is_empty() {
            return Ok(());
        }
        let language = get_language(LANGUAGE).map_err(map_err)?;
        let locale = get_locale(LOCALE).map_err(map_err)?;
        let context = self.defined_name_context();
        let workbook = &self.model.workbook;
        let mut parser = new_parser_english(
            workbook.get_worksheet_names(),
            workbook.get_defined_names_with_scope(),
            workbook.tables.clone(),
        );
        let mut displace_all = |names: &mut [DefinedName]| {
            let mut changed = false;
            for name in names {
                let node = parser.parse(&name.formula, &context);
                if matches!(node, Node::ParseErrorKind { .. }) {
                    continue;
                }
                let before =
                    to_string_displaced(&node, &context, &DisplaceData::None, locale, language);
                let after = to_string_displaced(&node, &context, &displace, locale, language);
                if before != after {
                    name.formula = after;
                    changed = true;
                }
            }
            changed
        };
        let mut held = workbook.defined_names.clone();
        let held_changed = displace_all(&mut held);
        displace_all(&mut self.relative_names);
        if held_changed {
            self.install_defined_names(held)?;
        }
        Ok(())
    }

    /// Rewrite, as Excel does when `sheet` is deleted, every name defined
    /// as one cell or range on it: `#REF!` and the address
    /// (`#REF!$A$1:$A$2`), which `substituted_error` reads as broken. Other
    /// definitions keep their text: a formula using one is already a
    /// calculation the engine cannot make. Returns which names it broke.
    fn break_references_into(
        &self,
        sheet: u32,
        names: &mut [DefinedName],
    ) -> Result<Vec<bool>, CalcError> {
        let language = get_language(LANGUAGE).map_err(map_err)?;
        let locale = get_locale(LOCALE).map_err(map_err)?;
        let context = self.defined_name_context();
        let workbook = &self.model.workbook;
        let mut parser = new_parser_english(
            workbook.get_worksheet_names(),
            workbook.get_defined_names_with_scope(),
            workbook.tables.clone(),
        );
        let broken = names
            .iter_mut()
            .map(|name| {
                let mut node = parser.parse(&name.formula, &context);
                let (Node::ReferenceKind {
                    sheet_name,
                    sheet_index,
                    ..
                }
                | Node::RangeKind {
                    sheet_name,
                    sheet_index,
                    ..
                }) = &mut node
                else {
                    return false;
                };
                if *sheet_index != sheet || sheet_name.take().is_none() {
                    return false;
                }
                let address =
                    to_string_displaced(&node, &context, &DisplaceData::None, locale, language);
                name.formula = format!("#REF!{address}");
                true
            })
            .collect();
        Ok(broken)
    }

    /// Whether the cell holds a formula or a formula's spilled result.
    fn holds_formula(&self, sheet: u32, row: i32, col: i32) -> bool {
        matches!(
            self.model
                .workbook
                .worksheet(sheet)
                .ok()
                .and_then(|worksheet| worksheet.sheet_data.get(&row))
                .and_then(|row| row.get(&col)),
            Some(Cell::CellFormula { .. } | Cell::ArrayFormula { .. } | Cell::SpillCell { .. })
        )
    }

    /// Erase the scratch cell so the sheet's dimensions are exactly what they
    /// were before.
    ///
    /// `cell_clear_contents` is not enough: it replaces the cell with
    /// `EmptyCell` but leaves the row's entry in `sheet_data`, and
    /// `Worksheet::dimension()` derives `max_row` from those KEYS rather than
    /// from cell contents. One evaluation would therefore convince the sheet
    /// it extends to the last row forever, which makes `insert_rows` /
    /// `insert_cols` fail ("would delete cells at the end of a column") and
    /// makes open ranges such as `SUM(A:A)` scan a million rows. Removing the
    /// column entry — and the row map when it empties — restores the original
    /// dimensions.
    fn clear_scratch_cell(&mut self, sheet: u32, row: i32, col: i32) -> Result<(), CalcError> {
        let worksheet = self.model.workbook.worksheet_mut(sheet).map_err(map_err)?;
        if let Some(row_data) = worksheet.sheet_data.get_mut(&row) {
            row_data.remove(&col);
            if row_data.is_empty() {
                worksheet.sheet_data.remove(&row);
            }
        }
        Ok(())
    }
}

fn map_err(err: String) -> CalcError {
    CalcError::Engine(err)
}

/// IronCalc stores widths as `px / 12` and reads them back as `x * 12`,
/// which can drift by an ULP (100.0 -> 99.99999999999999). Width reads are
/// quantized to 1/1000 px so a written width always reads back exactly and
/// the session's width diff never fabricates deltas.
fn quantize_width(width: f64) -> f64 {
    (width * 1000.0).round() / 1000.0
}

/// Row heights are stored as `px / 2` and read back `x * 2` — exact in
/// IEEE-754 (unlike the width factor of 12), but reads still go through the
/// same 1/1000 px quantizer so both axes share one comparison contract.
fn quantize_height(height: f64) -> f64 {
    (height * 1000.0).round() / 1000.0
}

impl CalcEngine for IronCalcEngine {
    fn add_sheet(&mut self, name: &str) -> Result<(), CalcError> {
        self.model.add_sheet(name).map_err(map_err)
    }

    fn rename_sheet(&mut self, old_name: &str, new_name: &str) -> Result<(), CalcError> {
        if self.relative_names.is_empty() {
            return self.model.rename_sheet(old_name, new_name).map_err(map_err);
        }
        // IronCalc rewrites the sheet in every name it holds. Lend it the
        // relative names for the rename, take them back, and re-install
        // the rest so the model never resolves a relative name.
        let held = self.model.workbook.defined_names.len();
        let lent = std::mem::take(&mut self.relative_names);
        self.model.workbook.defined_names.extend(lent);
        let renamed = self.model.rename_sheet(old_name, new_name);
        self.relative_names = self.model.workbook.defined_names.split_off(held);
        renamed.map_err(map_err)?;
        self.install_defined_names(self.model.workbook.defined_names.clone())
    }

    fn delete_sheet(&mut self, sheet: u32) -> Result<(), CalcError> {
        // Excel deletes a sheet's own names with it. IronCalc keeps them,
        // and its parser then reads them as workbook names, so drop them
        // first and put them back if the delete is refused. Excel also
        // breaks every other name defined as a reference into the sheet;
        // IronCalc would keep the text and read the name as one it cannot
        // evaluate, so formulas kept the results from before the delete.
        let sheet_id = self
            .model
            .workbook
            .worksheet(sheet)
            .map_err(map_err)?
            .sheet_id;
        let names = self.model.workbook.defined_names.clone();
        let survivors = |names: &[DefinedName]| -> Vec<DefinedName> {
            names
                .iter()
                .filter(|name| name.sheet_id != Some(sheet_id))
                .cloned()
                .collect()
        };
        let mut held = survivors(&names);
        self.break_references_into(sheet, &mut held)?;
        let mut candidates = survivors(&self.relative_names);
        let broken = self.break_references_into(sheet, &mut candidates)?;
        let mut relative = Vec::new();
        for (name, broken) in candidates.into_iter().zip(broken) {
            // A broken relative name refers to no cell, so nothing can
            // misread it: the model holds it and the `#REF!` rule applies.
            if broken {
                held.push(name);
            } else {
                relative.push(name);
            }
        }
        self.model.workbook.defined_names = held;
        if let Err(error) = self.model.delete_sheet(sheet) {
            self.model.workbook.defined_names = names;
            return Err(map_err(error));
        }
        self.relative_names = relative;
        Ok(())
    }

    fn move_sheet(&mut self, sheet: u32, index: u32) -> Result<(), CalcError> {
        self.model.move_sheet(sheet, index).map_err(map_err)
    }

    fn copy_sheet(&mut self, sheet: u32, name: &str, index: u32) -> Result<(), CalcError> {
        let sheet_count = self.model.workbook.worksheets.len() as u32;
        if index > sheet_count {
            return Err(CalcError::Engine(format!(
                "Target sheet index {index} is greater than sheet count {sheet_count}"
            )));
        }
        // `duplicate_sheet` also copies the source's names onto the copy,
        // so a failed copy is undone through `delete_sheet`, which drops
        // them again.
        let (_, copied_index) = self.model.duplicate_sheet(sheet).map_err(map_err)?;
        if let Err(error) = self.model.rename_sheet_by_index(copied_index, name) {
            let _ = self.delete_sheet(copied_index);
            return Err(map_err(error));
        }
        if copied_index != index {
            if let Err(error) = self.model.move_sheet(copied_index, index) {
                let _ = self.delete_sheet(copied_index);
                return Err(map_err(error));
            }
        }
        Ok(())
    }

    fn sheet_names(&self) -> Vec<String> {
        self.model
            .get_worksheets_properties()
            .into_iter()
            .map(|p| p.name)
            .collect()
    }

    fn set_defined_names(&mut self, names: &[CalcDefinedName]) -> Result<(), CalcError> {
        let context = self.defined_name_context();
        let workbook = &self.model.workbook;
        let mut parser = new_parser_english(
            workbook.get_worksheet_names(),
            Vec::new(),
            workbook.tables.clone(),
        );
        let mut held = Vec::with_capacity(names.len());
        let mut relative = Vec::new();
        for name in names {
            let sheet_id = match name.scope {
                Some(scope) => match workbook.worksheets.get(scope as usize) {
                    Some(worksheet) => Some(worksheet.sheet_id),
                    None => continue,
                },
                None => None,
            };
            let formula = name.formula.trim();
            let defined = DefinedName {
                name: name.name.clone(),
                formula: formula.strip_prefix('=').unwrap_or(formula).to_string(),
                sheet_id,
            };
            // Only one cell or range resolves in IronCalc, so only that
            // shape can be misread; every other definition already reads
            // as one the engine cannot evaluate.
            let refers_relatively = match parser.parse(&defined.formula, &context) {
                Node::ReferenceKind {
                    absolute_row,
                    absolute_column,
                    ..
                } => !(absolute_row && absolute_column),
                Node::RangeKind {
                    absolute_row1,
                    absolute_column1,
                    absolute_row2,
                    absolute_column2,
                    ..
                } => !(absolute_row1 && absolute_column1 && absolute_row2 && absolute_column2),
                _ => false,
            };
            if refers_relatively {
                relative.push(defined);
            } else {
                held.push(defined);
            }
        }
        self.install_defined_names(held)?;
        self.relative_names = relative;
        Ok(())
    }

    fn defined_names(&self) -> Vec<CalcDefinedName> {
        let workbook = &self.model.workbook;
        let relative = self.relative_names.iter().filter_map(|name| {
            let scope = match name.sheet_id {
                Some(sheet_id) => Some(
                    workbook
                        .worksheets
                        .iter()
                        .position(|worksheet| worksheet.sheet_id == sheet_id)?
                        as u32,
                ),
                None => None,
            };
            Some((name.name.clone(), scope, name.formula.clone()))
        });
        workbook
            .get_defined_names_with_scope()
            .into_iter()
            .chain(relative)
            .map(|(name, scope, formula)| CalcDefinedName {
                name,
                scope,
                formula,
            })
            .collect()
    }

    fn sheet_color(&self, sheet: u32) -> Result<Option<String>, CalcError> {
        let color = &self.model.workbook.worksheet(sheet).map_err(map_err)?.color;
        if color.is_none() {
            Ok(None)
        } else {
            Ok(Some(color.to_rgb(&self.model.workbook.theme)))
        }
    }

    fn set_sheet_color(&mut self, sheet: u32, color: Option<&str>) -> Result<(), CalcError> {
        let color = match color {
            Some(color) => Color::from_rgb(color).map_err(map_err)?,
            None => Color::None,
        };
        self.model.set_sheet_color(sheet, &color).map_err(map_err)
    }

    fn set_input(&mut self, sheet: u32, row: i32, col: i32, input: &str) -> Result<(), CalcError> {
        self.model
            .set_user_input(sheet, row, col, input.to_string())
            .map_err(map_err)
    }

    fn clear_cell(&mut self, sheet: u32, row: i32, col: i32) -> Result<(), CalcError> {
        self.model
            .set_user_input(sheet, row, col, String::new())
            .map_err(map_err)
    }

    fn insert_rows(&mut self, sheet: u32, row: i32, count: i32) -> Result<(), CalcError> {
        self.model.insert_rows(sheet, row, count).map_err(map_err)?;
        self.displace_defined_names(DisplaceData::Row {
            sheet,
            row,
            delta: count,
        })
    }

    fn delete_rows(&mut self, sheet: u32, row: i32, count: i32) -> Result<(), CalcError> {
        self.model.delete_rows(sheet, row, count).map_err(map_err)?;
        self.displace_defined_names(DisplaceData::Row {
            sheet,
            row,
            delta: -count,
        })
    }

    fn insert_cols(&mut self, sheet: u32, col: i32, count: i32) -> Result<(), CalcError> {
        self.model
            .insert_columns(sheet, col, count)
            .map_err(map_err)?;
        self.displace_defined_names(DisplaceData::Column {
            sheet,
            column: col,
            delta: count,
        })
    }

    fn delete_cols(&mut self, sheet: u32, col: i32, count: i32) -> Result<(), CalcError> {
        self.model
            .delete_columns(sheet, col, count)
            .map_err(map_err)?;
        self.displace_defined_names(DisplaceData::Column {
            sheet,
            column: col,
            delta: -count,
        })
    }

    fn evaluate(&mut self) {
        self.model.evaluate();
    }

    fn evaluate_dirty(&mut self, cells: &[CalcCell]) {
        let cells = cells
            .iter()
            .map(|cell| (cell.sheet, cell.row, cell.col))
            .collect::<Vec<_>>();
        self.model.evaluate_dirty_cells(&cells);
    }

    fn evaluate_scratch(&mut self, sheet: u32, formula: &str) -> Result<CellScalar, CalcError> {
        // The last cell of the sheet. Placement is neutral for the formulas we
        // admit: A1 references resolve as written, and callers reject
        // position-dependent builtins (ROW/COLUMN/CELL/SHEET) precisely
        // because they would resolve against this address rather than
        // anywhere meaningful. The single-cell dirty set below is provably
        // complete because callers also reject formulas referencing this
        // address, so nothing can depend on it.
        const SCRATCH_ROW: i32 = 1_048_576;
        const SCRATCH_COL: i32 = 16_384;
        let occupied = self
            .model
            .get_cell_formula(sheet, SCRATCH_ROW, SCRATCH_COL)
            .map_err(map_err)?
            .is_some()
            || !matches!(
                self.cell_value(sheet, SCRATCH_ROW, SCRATCH_COL)?,
                CellScalar::Empty
            );
        if occupied {
            return Err(CalcError::Engine(
                "scratch cell XFD1048576 is occupied; refusing to overwrite it for ad-hoc \
                 evaluation"
                    .to_string(),
            ));
        }
        self.model
            .set_user_input(sheet, SCRATCH_ROW, SCRATCH_COL, formula.to_string())
            .map_err(map_err)?;
        self.model
            .evaluate_dirty_cells(&[(sheet, SCRATCH_ROW, SCRATCH_COL)]);
        // Read and clean up UNCONDITIONALLY. An early `?` here would leave a
        // live formula in the scratch cell, and every later call would then
        // refuse as "occupied" for the life of this engine.
        let value = self.cell_value(sheet, SCRATCH_ROW, SCRATCH_COL);
        let cleared = self.clear_scratch_cell(sheet, SCRATCH_ROW, SCRATCH_COL);
        self.model
            .evaluate_dirty_cells(&[(sheet, SCRATCH_ROW, SCRATCH_COL)]);
        let value = value?;
        cleared?;
        Ok(value)
    }

    fn cell_value(&self, sheet: u32, row: i32, col: i32) -> Result<CellScalar, CalcError> {
        if let Some(error) = self.substituted_error(sheet, row, col) {
            return Ok(CellScalar::Error(error));
        }
        let cell_type = self.model.get_cell_type(sheet, row, col).map_err(map_err)?;
        let value = self
            .model
            .get_cell_value_by_index(sheet, row, col)
            .map_err(map_err)?;
        Ok(match (cell_type, value) {
            (CellType::ErrorValue, CellValue::String(e)) => CellScalar::Error(e),
            (_, CellValue::None) => CellScalar::Empty,
            // Empty text is a value only when a formula produced it. The
            // engine also stores a quote-forced blank, and a placeholder its
            // cell mover re-enters on row/column shifts, as empty text;
            // neither is content.
            (_, CellValue::String(s)) if s.is_empty() && !self.holds_formula(sheet, row, col) => {
                CellScalar::Empty
            }
            (_, CellValue::Number(n)) => CellScalar::Number(n),
            (_, CellValue::Boolean(b)) => CellScalar::Bool(b),
            (_, CellValue::String(s)) => CellScalar::Text(s),
        })
    }

    fn formatted_value(&self, sheet: u32, row: i32, col: i32) -> Result<String, CalcError> {
        if let Some(error) = self.substituted_error(sheet, row, col) {
            return Ok(error);
        }
        // IronCalc's format parser refuses a section with any token before
        // `General` (`"FY"General` renders #VALUE!) and drops the literals
        // after it. The substrate's General-with-literals renderer covers
        // exactly that gap, so a warm cell shows what the cold adapter
        // (spreadsheet/render/display.rs) shows; every other code and
        // value keeps the engine's own rendering.
        if let Some(code) = self.cell_number_format(sheet, row, col)? {
            if let CellScalar::Number(value) = self.cell_value(sheet, row, col)? {
                if let Some(text) = format_general_with_literals(value, &code) {
                    return Ok(text);
                }
            }
        }
        self.model
            .get_formatted_cell_value(sheet, row, col)
            .map_err(map_err)
    }

    fn cell_formula(&self, sheet: u32, row: i32, col: i32) -> Result<Option<String>, CalcError> {
        self.model
            .get_cell_formula(sheet, row, col)
            .map_err(map_err)
    }

    fn extend_formula_to(
        &self,
        sheet: u32,
        row: i32,
        col: i32,
        target_row: i32,
        target_col: i32,
    ) -> Result<Option<String>, CalcError> {
        // Formula cells only: IronCalc's extend_to also returns a value
        // cell's localized text, which would re-enter input parsing at the
        // target and could re-type it. Callers copy values verbatim instead.
        if self
            .model
            .get_cell_formula(sheet, row, col)
            .map_err(map_err)?
            .is_none()
        {
            return Ok(None);
        }
        self.model
            .extend_to(sheet, row, col, target_row, target_col)
            .map(Some)
            .map_err(map_err)
    }

    fn cell_number_format(
        &self,
        sheet: u32,
        row: i32,
        col: i32,
    ) -> Result<Option<String>, CalcError> {
        let style = self
            .model
            .get_style_for_cell(sheet, row, col)
            .map_err(map_err)?;
        // IronCalc's default format is "general"; the contract maps it to
        // None so the projection only persists real formats.
        Ok((!style.num_fmt.eq_ignore_ascii_case("general")).then_some(style.num_fmt))
    }

    fn set_cell_number_format(
        &mut self,
        sheet: u32,
        row: i32,
        col: i32,
        format: &str,
    ) -> Result<(), CalcError> {
        let mut style = self
            .model
            .get_style_for_cell(sheet, row, col)
            .map_err(map_err)?;
        style.num_fmt = format.to_string();
        self.model
            .set_cell_style(sheet, row, col, &style)
            .map_err(map_err)
    }

    fn spill_cells(&self, sheet: u32) -> Result<Vec<SpillCell>, CalcError> {
        let worksheet = self.model.workbook.worksheet(sheet).map_err(map_err)?;
        Ok(worksheet
            .sheet_data
            .iter()
            .flat_map(|(row, cells)| {
                cells.iter().filter_map(move |(col, cell)| match cell {
                    Cell::SpillCell { a, .. } => Some(((*row, *col), *a)),
                    _ => None,
                })
            })
            .collect())
    }

    fn occupied_cells(&self, sheet: u32) -> Result<Vec<(i32, i32)>, CalcError> {
        let worksheet = self.model.workbook.worksheet(sheet).map_err(map_err)?;
        let mut cells = Vec::new();
        for (row, columns) in &worksheet.sheet_data {
            for (col, cell) in columns {
                if !matches!(cell, Cell::EmptyCell { .. }) {
                    cells.push((*row, *col));
                }
            }
        }
        cells.sort_unstable();
        Ok(cells)
    }

    fn column_width(&self, sheet: u32, col: i32) -> Result<f64, CalcError> {
        self.model
            .get_column_width(sheet, col)
            .map(quantize_width)
            .map_err(map_err)
    }

    fn set_column_width(&mut self, sheet: u32, col: i32, width: f64) -> Result<(), CalcError> {
        self.model
            .set_column_width(sheet, col, width)
            .map_err(map_err)
    }

    fn column_widths(&self, sheet: u32) -> Result<Vec<(i32, f64)>, CalcError> {
        // IronCalc stores column properties as [min, max] ranges and its
        // public width getter is per-column, so custom widths are enumerated
        // from the worksheet's cols directly. Ranges only come from our own
        // per-column `set_column_width` calls plus structural shifts, so
        // expansion stays bounded in practice; a defensive cap guards
        // against a pathological package.
        const MAX_ENUMERATED: usize = 16_384;
        let worksheet = self.model.workbook.worksheet(sheet).map_err(map_err)?;
        let mut widths = Vec::new();
        for col in &worksheet.cols {
            if !col.custom_width {
                continue;
            }
            for index in col.min..=col.max {
                // The public getter owns the internal-unit -> pixel
                // conversion; going through it (plus the shared quantizer)
                // keeps this enumeration in lockstep with `column_width`.
                widths.push((
                    index,
                    worksheet
                        .get_column_width(index)
                        .map(quantize_width)
                        .map_err(map_err)?,
                ));
                if widths.len() >= MAX_ENUMERATED {
                    widths.sort_unstable_by_key(|entry| entry.0);
                    return Ok(widths);
                }
            }
        }
        widths.sort_unstable_by_key(|entry| entry.0);
        Ok(widths)
    }

    fn row_height(&self, sheet: u32, row: i32) -> Result<f64, CalcError> {
        self.model
            .get_row_height(sheet, row)
            .map(quantize_height)
            .map_err(map_err)
    }

    fn set_row_height(&mut self, sheet: u32, row: i32, height: f64) -> Result<(), CalcError> {
        // IronCalc's default row height is not a public constant; a row
        // without a stored entry reports it, so probe the first such row
        // before the write.
        let default = {
            let worksheet = self.model.workbook.worksheet(sheet).map_err(map_err)?;
            let mut probe = 1;
            while worksheet.rows.iter().any(|entry| entry.r == probe) {
                probe += 1;
            }
            worksheet
                .row_height(probe)
                .map(quantize_height)
                .map_err(map_err)?
        };
        self.model
            .set_row_height(sheet, row, height)
            .map_err(map_err)?;
        // IronCalc's `set_row_height` always marks the row custom (unlike
        // `set_column_width`, which clears the flag at the default width).
        // Clear it here so setting the default height drops the row out of
        // `row_heights`, matching the column-width contract.
        if quantize_height(height) == default {
            let worksheet = self.model.workbook.worksheet_mut(sheet).map_err(map_err)?;
            for entry in worksheet.rows.iter_mut() {
                if entry.r == row {
                    entry.custom_height = false;
                }
            }
        }
        Ok(())
    }

    fn row_heights(&self, sheet: u32) -> Result<Vec<(i32, f64)>, CalcError> {
        // IronCalc stores per-row properties as individual `Row` entries
        // (no [min, max] ranges like columns), so custom heights are
        // enumerated from the worksheet's rows directly. The public getter
        // owns the internal-unit -> pixel conversion; going through it
        // (plus the shared quantizer) keeps this enumeration in lockstep
        // with `row_height`.
        let worksheet = self.model.workbook.worksheet(sheet).map_err(map_err)?;
        let mut heights = Vec::new();
        for entry in &worksheet.rows {
            if !entry.custom_height {
                continue;
            }
            heights.push((
                entry.r,
                worksheet
                    .row_height(entry.r)
                    .map(quantize_height)
                    .map_err(map_err)?,
            ));
        }
        heights.sort_unstable_by_key(|entry| entry.0);
        Ok(heights)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now_in(zone: &'static str) -> f64 {
        let mut engine = IronCalcEngine::new_in_zone(zone).unwrap();
        engine.set_input(0, 1, 1, "=NOW()").unwrap();
        engine.evaluate();
        let CellScalar::Number(now) = engine.cell_value(0, 1, 1).unwrap() else {
            panic!("NOW() is a number");
        };
        now
    }

    /// TODAY() and NOW() read the clock in the engine's zone. Tokyo and
    /// Phoenix keep one offset all year, so this holds on any machine and
    /// any date, a UTC CI runner included.
    #[test]
    fn now_reads_the_clock_in_the_engine_zone() {
        let hours_from_utc = |zone| (now_in(zone) - now_in("UTC")) * 24.0;
        for (zone, hours) in [("Asia/Tokyo", 9.0), ("America/Phoenix", -7.0)] {
            let offset = hours_from_utc(zone);
            assert!(
                (offset - hours).abs() < 0.05,
                "{zone} is {offset} h from UTC"
            );
        }
    }

    /// New engines take the computer's own zone, as Excel does.
    #[test]
    fn new_engines_use_the_computer_zone() {
        if let Ok(zone) = iana_time_zone::get_timezone() {
            if Model::new_empty("workbook", LOCALE, &zone, LANGUAGE).is_ok() {
                assert_eq!(system_timezone(), Some(zone.as_str()));
            }
        }
    }

    /// End to end through `new_empty`: NOW() is the local clock. (On a UTC
    /// machine both sides agree; the two tests above hold everywhere.)
    #[test]
    fn now_reads_the_computer_clock_zone() {
        let mut engine = IronCalcEngine::new_empty().unwrap();
        engine.set_input(0, 1, 1, "=NOW()").unwrap();
        engine.evaluate();
        let CellScalar::Number(now) = engine.cell_value(0, 1, 1).unwrap() else {
            panic!("NOW() is a number");
        };
        let excel_epoch = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        let local = (chrono::Local::now().naive_local() - excel_epoch).num_seconds() as f64;
        assert!(
            (now * 86_400.0 - local).abs() < 120.0,
            "NOW() is {now}, the local clock reads {}",
            local / 86_400.0
        );
    }

    #[test]
    fn unknown_functions_are_capability_failures_but_missing_names_are_not() {
        let mut engine = IronCalcEngine::new_empty().unwrap();
        engine
            .set_input(0, 1, 1, "=_FV(\"META\",\"Price\")")
            .unwrap();
        engine.set_input(0, 1, 2, "=A1*2").unwrap();
        engine.set_input(0, 1, 3, "=missing_name").unwrap();
        engine.evaluate();
        for col in [1, 2] {
            assert_eq!(engine.formatted_value(0, 1, col).unwrap(), "#N/IMPL!");
            assert_eq!(
                engine.cell_value(0, 1, col).unwrap(),
                CellScalar::Error("#N/IMPL!".into())
            );
        }
        assert_eq!(engine.formatted_value(0, 1, 3).unwrap(), "#NAME?");
    }

    /// An empty-string formula result is a value; an empty-string constant
    /// is no content. The engine stores both as empty text (a quote-forced
    /// blank, or a placeholder its cell mover re-enters), so the adapter
    /// owns the distinction and callers never pair values with formulas.
    #[test]
    fn empty_text_is_a_value_only_when_a_formula_produced_it() {
        let mut engine = IronCalcEngine::new_empty().unwrap();
        engine.set_input(0, 1, 1, "=\"\"").unwrap();
        engine.set_input(0, 1, 2, "=IF(TRUE,\"\",1)").unwrap();
        engine.set_input(0, 1, 3, "'").unwrap();
        engine.evaluate();
        for col in [1, 2] {
            assert_eq!(
                engine.cell_value(0, 1, col).unwrap(),
                CellScalar::Text(String::new())
            );
        }
        assert_eq!(engine.cell_value(0, 1, 3).unwrap(), CellScalar::Empty);
        engine.insert_rows(0, 1, 1).unwrap();
        engine.evaluate();
        assert_eq!(
            engine.cell_value(0, 2, 1).unwrap(),
            CellScalar::Text(String::new())
        );
        assert_eq!(engine.cell_value(0, 2, 3).unwrap(), CellScalar::Empty);
    }

    #[test]
    fn external_workbook_errors_are_unavailable_but_internal_broken_links_still_fail() {
        let mut engine = IronCalcEngine::new_empty().unwrap();
        engine
            .set_input(0, 1, 1, "='[2]GAAP-Financials'!$E$5+1")
            .unwrap();
        engine.set_input(0, 1, 2, "=A1*2").unwrap();
        engine.set_input(0, 1, 3, "=MissingSheet!A1").unwrap();
        engine
            .set_input(0, 1, 4, "=MissingSheet!A1&\"'[2]GAAP-Financials'!A1\"")
            .unwrap();
        engine
            .set_input(0, 1, 5, "=IF(TRUE,MissingSheet!A1,'[2]GAAP-Financials'!A1)")
            .unwrap();
        engine
            .set_input(
                0,
                1,
                6,
                "=IF(FALSE,MissingSheet!A1,'[2]GAAP-Financials'!A1)",
            )
            .unwrap();
        engine
            .set_input(0, 1, 7, "=SUM('[2]GAAP-Financials'!A1:A5)")
            .unwrap();
        engine
            .set_input(0, 1, 8, "=SUM(MissingSheet!A1:A5)")
            .unwrap();
        engine.evaluate();
        for col in [1, 2, 6, 7] {
            assert_eq!(engine.formatted_value(0, 1, col).unwrap(), "#N/IMPL!");
        }
        for col in [3, 4, 5, 8] {
            assert_eq!(engine.formatted_value(0, 1, col).unwrap(), "#REF!");
        }
    }

    fn name(name: &str, scope: Option<u32>, formula: &str) -> CalcDefinedName {
        CalcDefinedName {
            name: name.to_string(),
            scope,
            formula: formula.to_string(),
        }
    }

    /// Sheet 0 `Data` holds 10 and 5 in A1:A2; sheet 1 is `Calc`.
    fn named_workbook(names: &[CalcDefinedName]) -> IronCalcEngine {
        let mut engine = IronCalcEngine::new_empty().unwrap();
        engine.rename_sheet("Sheet1", "Data").unwrap();
        engine.add_sheet("Calc").unwrap();
        engine.set_defined_names(names).unwrap();
        engine.set_input(0, 1, 1, "10").unwrap();
        engine.set_input(0, 2, 1, "5").unwrap();
        engine
    }

    #[test]
    fn defined_names_resolve_by_scope() {
        let mut engine = named_workbook(&[
            name("Rev", None, "Data!$A$1:$A$2"),
            name("Local", Some(1), "Data!$A$1"),
            name("Fn", None, "LAMBDA(x,x*3)"),
        ]);
        engine.set_input(1, 1, 1, "=SUM(Rev)").unwrap();
        engine.set_input(1, 1, 2, "=Local*2").unwrap();
        engine.set_input(1, 1, 3, "=Fn(2)").unwrap();
        // Excel: a name scoped to Calc does not exist on Data.
        engine.set_input(0, 1, 2, "=Local").unwrap();
        engine.evaluate();
        assert_eq!(
            engine.cell_value(1, 1, 1).unwrap(),
            CellScalar::Number(15.0)
        );
        assert_eq!(
            engine.cell_value(1, 1, 2).unwrap(),
            CellScalar::Number(20.0)
        );
        assert_eq!(engine.cell_value(1, 1, 3).unwrap(), CellScalar::Number(6.0));
        assert_eq!(engine.formatted_value(0, 1, 2).unwrap(), "#NAME?");
        assert_eq!(
            engine.defined_names(),
            vec![
                name("Rev", None, "Data!$A$1:$A$2"),
                name("Local", Some(1), "Data!$A$1"),
                name("Fn", None, "LAMBDA(x,x*3)"),
            ]
        );
    }

    /// IronCalc resolves only a name defined as one cell or range (or a
    /// LAMBDA). Every other definition Excel computes, so a formula using
    /// one, and its dependents, is a calculation the engine cannot make
    /// and the host keeps the saved result. A broken name is Excel's
    /// #REF!, and a name nobody defined is still Excel's #NAME?.
    #[test]
    fn names_the_engine_cannot_evaluate_are_unavailable_not_missing() {
        let mut engine = named_workbook(&[
            name("Rate", None, "0.21"),
            name("Linked", None, "[1]Prices!$A$1"),
            name("Areas", None, "Data!$A$1,Data!$A$2"),
            name("Doubled", None, "Data!$A$1*2"),
            name("Rolling", None, "OFFSET(Data!$A$1,0,0,COUNT(Data!$A:$A),1)"),
            // Excel reads these from the cell that uses them.
            name("Beside", None, "Data!A1"),
            name("Column", Some(1), "Data!$A1:$A2"),
            name("Broken", None, "#REF!"),
            // LibreOffice saves the error spelled in lowercase.
            name("BrokenRange", None, "Data!#ref!"),
        ]);
        let formulas = [
            ("=Rate*100", "#N/IMPL!"),
            ("=Linked", "#N/IMPL!"),
            ("=SUM(Areas)", "#N/IMPL!"),
            ("=Doubled", "#N/IMPL!"),
            ("=SUM(Rolling)", "#N/IMPL!"),
            ("=Beside", "#N/IMPL!"),
            ("=SUM(Column)", "#N/IMPL!"),
            ("=SUM(Broken)", "#REF!"),
            ("=BrokenRange", "#REF!"),
            ("=IFERROR(Broken,7)", "7"),
        ];
        for (index, (formula, _)) in formulas.iter().enumerate() {
            let col = index as i32 + 1;
            engine.set_input(1, 1, col, formula).unwrap();
            engine
                .set_input(1, 2, col, &format!("={}1", column(index)))
                .unwrap();
        }
        engine.set_input(1, 3, 1, "=Nobody*2").unwrap();
        engine.evaluate();
        for (index, (formula, expected)) in formulas.iter().enumerate() {
            for row in [1, 2] {
                assert_eq!(
                    engine.formatted_value(1, row, index as i32 + 1).unwrap(),
                    *expected,
                    "{formula} row {row}"
                );
            }
        }
        assert_eq!(engine.formatted_value(1, 3, 1).unwrap(), "#NAME?");
    }

    fn column(index: usize) -> char {
        (b'A' + index as u8) as char
    }

    /// Structural edits rewrite a name the way they rewrite the same text
    /// in a cell, so `SUM(Rev)` keeps reading the same cells.
    #[test]
    fn structural_edits_rewrite_defined_names_like_cell_formulas() {
        let mut engine = named_workbook(&[
            name("Rev", None, "Data!$A$1:$A$2"),
            name("Top", Some(1), "Data!$A$1"),
            name("Other", None, "Calc!$C$3"),
            name("Linked", None, "[1]Prices!$A$1"),
        ]);
        engine.set_input(1, 1, 1, "=SUM(Rev)").unwrap();
        engine.set_input(1, 1, 2, "=SUM(Data!$A$1:$A$2)").unwrap();
        engine.evaluate();
        let rev = |engine: &IronCalcEngine| {
            engine
                .defined_names()
                .into_iter()
                .find(|name| name.name == "Rev")
                .unwrap()
                .formula
        };
        let cell_formula = |engine: &IronCalcEngine| {
            engine
                .cell_formula(1, 1, 2)
                .unwrap()
                .unwrap()
                .trim_start_matches("=SUM(")
                .trim_end_matches(')')
                .to_string()
        };

        engine.insert_rows(0, 1, 2).unwrap();
        engine.evaluate();
        assert_eq!(rev(&engine), "Data!$A$3:$A$4");
        assert_eq!(rev(&engine), cell_formula(&engine));
        assert_eq!(
            engine.cell_value(1, 1, 1).unwrap(),
            CellScalar::Number(15.0)
        );
        engine.insert_cols(0, 1, 1).unwrap();
        engine.evaluate();
        assert_eq!(rev(&engine), "Data!$B$3:$B$4");
        assert_eq!(rev(&engine), cell_formula(&engine));
        assert_eq!(
            engine.cell_value(1, 1, 1).unwrap(),
            CellScalar::Number(15.0)
        );
        engine.delete_rows(0, 1, 2).unwrap();
        engine.delete_cols(0, 1, 1).unwrap();
        engine.evaluate();
        assert_eq!(rev(&engine), "Data!$A$1:$A$2");
        assert_eq!(
            engine.cell_value(1, 1, 1).unwrap(),
            CellScalar::Number(15.0)
        );
        // Deleting the range's first row shrinks the name as it shrinks the
        // cell's range, as Excel and LibreOffice do.
        engine.delete_rows(0, 1, 1).unwrap();
        engine.evaluate();
        assert_eq!(rev(&engine), "Data!$A$1:$A$1");
        assert_eq!(rev(&engine), cell_formula(&engine));
        assert_eq!(engine.cell_value(1, 1, 1).unwrap(), CellScalar::Number(5.0));
        // Deleting the rest breaks the name as it breaks the cell, and a
        // formula using a broken name is Excel's #REF!.
        engine.delete_rows(0, 1, 1).unwrap();
        engine.evaluate();
        assert_eq!(rev(&engine), "#REF!");
        assert_eq!(rev(&engine), cell_formula(&engine));
        assert_eq!(engine.formatted_value(1, 1, 1).unwrap(), "#REF!");
        // Names elsewhere and unparseable names keep their text.
        let names = engine.defined_names();
        assert!(names.contains(&name("Other", None, "Calc!$C$3")));
        assert!(names.contains(&name("Linked", None, "[1]Prices!$A$1")));
        assert!(names.contains(&name("Top", Some(1), "#REF!")));
    }

    /// The model never holds a relative name, so its text rides every edit
    /// beside the held names and still comes back from `defined_names`.
    #[test]
    fn relative_names_follow_edits_without_being_resolved() {
        let mut engine = named_workbook(&[
            name("Rev", None, "Data!$A$1:$A$2"),
            name("Beside", Some(1), "Data!A1"),
        ]);
        engine.set_input(1, 1, 1, "=Beside").unwrap();
        engine.insert_rows(0, 1, 1).unwrap();
        engine.rename_sheet("Data", "Inputs").unwrap();
        engine.evaluate();
        assert_eq!(
            engine.defined_names(),
            vec![
                name("Rev", None, "Inputs!$A$2:$A$3"),
                name("Beside", Some(1), "Inputs!A2"),
            ]
        );
        assert_eq!(engine.formatted_value(1, 1, 1).unwrap(), "#N/IMPL!");
        engine.delete_sheet(1).unwrap();
        assert_eq!(
            engine.defined_names(),
            vec![name("Rev", None, "Inputs!$A$2:$A$3")]
        );
    }

    #[test]
    fn sheet_renames_rewrite_names_and_deletes_drop_the_sheets_own() {
        let mut engine = named_workbook(&[
            name("Rev", None, "Data!$A$1:$A$2"),
            name("Local", Some(1), "Data!$A$1"),
        ]);
        engine.add_sheet("Notes").unwrap();
        engine.set_input(1, 1, 1, "=SUM(Rev)").unwrap();
        engine.copy_sheet(1, "Calc 2", 3).unwrap();
        engine.rename_sheet("Data", "R&D").unwrap();
        engine.evaluate();
        assert_eq!(
            engine.cell_value(1, 1, 1).unwrap(),
            CellScalar::Number(15.0)
        );
        let names = engine.defined_names();
        assert!(names.contains(&name("Rev", None, "'R&D'!$A$1:$A$2")));
        assert!(names.contains(&name("Local", Some(1), "'R&D'!$A$1")));
        assert!(names.contains(&name("Local", Some(3), "'R&D'!$A$1")));

        engine.delete_sheet(3).unwrap();
        engine.delete_sheet(1).unwrap();
        engine.set_input(1, 1, 1, "=Local").unwrap();
        engine.evaluate();
        assert_eq!(
            engine.defined_names(),
            vec![name("Rev", None, "'R&D'!$A$1:$A$2")]
        );
        assert_eq!(engine.formatted_value(1, 1, 1).unwrap(), "#NAME?");
    }

    /// Excel turns a name defined as a reference into a deleted sheet into
    /// `#REF!` and the address, so a formula using it is #REF!, relative
    /// names included. IronCalc kept the text and read the name as one it
    /// cannot evaluate, which kept the results from before the delete.
    #[test]
    fn deleting_the_referenced_sheet_breaks_the_names_into_it() {
        let mut engine = named_workbook(&[
            name("Rev", None, "Data!$A$1:$A$2"),
            name("Top", Some(1), "Data!$A$1"),
            name("Whole", None, "Data!$A:$A"),
            name("Beside", None, "Data!B2"),
            name("Here", None, "Calc!$C$1"),
        ]);
        engine.set_input(1, 1, 3, "7").unwrap();
        for (col, formula) in [(1, "=SUM(Rev)"), (2, "=Top"), (4, "=Beside"), (5, "=Here")] {
            engine.set_input(1, 2, col, formula).unwrap();
        }
        engine.delete_sheet(0).unwrap();
        // Broken names keep their text through later structural edits.
        engine.insert_rows(0, 1, 1).unwrap();
        engine.evaluate();
        let names = engine.defined_names();
        for expected in [
            name("Rev", None, "#REF!$A$1:$A$2"),
            name("Top", Some(0), "#REF!$A$1"),
            name("Whole", None, "#REF!$A:$A"),
            name("Beside", None, "#REF!B2"),
            name("Here", None, "Calc!$C$2"),
        ] {
            assert!(names.contains(&expected), "{expected:?} in {names:?}");
        }
        for col in [1, 2, 4] {
            assert_eq!(engine.formatted_value(0, 3, col).unwrap(), "#REF!");
        }
        assert_eq!(engine.cell_value(0, 3, 5).unwrap(), CellScalar::Number(7.0));
    }

    fn engine_with(inputs: &[(i32, i32, &str)]) -> IronCalcEngine {
        let mut engine = IronCalcEngine::new_empty().expect("new engine");
        for (row, col, input) in inputs {
            engine.set_input(0, *row, *col, input).expect("set input");
        }
        engine.evaluate();
        engine
    }

    /// Engine contract the structural-diff pre-image preservation stands
    /// on (apply.rs `preserve_shifted_committed_cell`): a formula IronCalc
    /// cannot parse (mixed-quote cross-sheet range endpoints, the donated-
    /// corpus class) evaluates to the engine-private `#ERROR!` and its RAW
    /// text rides `insert_rows` untouched — no AST, so no reference
    /// rewriting — while a parseable dependent poisoned by it still gets
    /// its references legitimately rewritten through the shift.
    #[test]
    fn unparseable_formula_keeps_raw_text_through_insert_rows() {
        let mut engine = IronCalcEngine::new_empty().expect("new engine");
        engine.add_sheet("Beta").unwrap();
        engine.set_input(1, 1, 1, "4").unwrap();
        engine.set_input(0, 1, 1, "3").unwrap();
        engine
            .set_input(0, 3, 1, "=SUM('Sheet1'!A1:Beta!A1)")
            .unwrap();
        engine.set_input(0, 3, 2, "=A3*2").unwrap();
        engine.evaluate();
        assert_eq!(engine.formatted_value(0, 3, 1).unwrap(), "#ERROR!");

        engine.insert_rows(0, 2, 2).unwrap();
        engine.evaluate();
        assert_eq!(engine.formatted_value(0, 5, 1).unwrap(), "#ERROR!");
        assert_eq!(
            engine.cell_formula(0, 5, 1).unwrap(),
            Some("=SUM('Sheet1'!A1:Beta!A1)".to_string()),
            "unparseable formula text must survive the shift verbatim"
        );
        // The dependent parsed, so the engine rewrote its reference; the
        // poisoned value propagates as the same engine-private display.
        assert_eq!(
            engine.cell_formula(0, 5, 2).unwrap(),
            Some("=A5*2".to_string())
        );
        assert_eq!(engine.formatted_value(0, 5, 2).unwrap(), "#ERROR!");
    }

    #[test]
    fn evaluates_a_simple_formula() {
        let engine = engine_with(&[(1, 1, "3"), (2, 1, "4"), (3, 1, "=SUM(A1:A2)")]);
        assert_eq!(engine.cell_value(0, 3, 1).unwrap(), CellScalar::Number(7.0));
        assert_eq!(
            engine.cell_formula(0, 3, 1).unwrap(),
            Some("=SUM(A1:A2)".to_string())
        );
    }

    #[test]
    fn surfaces_errors_as_errors_not_text() {
        // Excel semantics: a typed error literal IS an error value; only a
        // leading apostrophe forces text.
        let engine = engine_with(&[(1, 1, "=1/0"), (2, 1, "#DIV/0!"), (3, 1, "'#DIV/0!")]);
        assert_eq!(
            engine.cell_value(0, 1, 1).unwrap(),
            CellScalar::Error("#DIV/0!".to_string())
        );
        assert_eq!(
            engine.cell_value(0, 2, 1).unwrap(),
            CellScalar::Error("#DIV/0!".to_string())
        );
        assert_eq!(
            engine.cell_value(0, 3, 1).unwrap(),
            CellScalar::Text("#DIV/0!".to_string())
        );
    }

    #[test]
    fn recalculates_on_input_change() {
        let mut engine = engine_with(&[(1, 1, "10"), (2, 1, "=A1*2")]);
        assert_eq!(
            engine.cell_value(0, 2, 1).unwrap(),
            CellScalar::Number(20.0)
        );
        engine.set_input(0, 1, 1, "25").unwrap();
        engine.evaluate();
        assert_eq!(
            engine.cell_value(0, 2, 1).unwrap(),
            CellScalar::Number(50.0)
        );
    }

    #[test]
    fn dirty_evaluation_recalculates_only_the_supplied_formula_island() {
        let mut engine = engine_with(&[
            (1, 1, "10"),
            (2, 1, "=A1*2"),
            (3, 1, "=A2+1"),
            (1, 2, "10"),
            (2, 2, "=B1*2"),
        ]);
        engine.set_input(0, 1, 1, "25").unwrap();
        engine.set_input(0, 1, 2, "30").unwrap();

        engine.evaluate_dirty(&[CalcCell::new(0, 2, 1), CalcCell::new(0, 3, 1)]);

        assert_eq!(
            engine.cell_value(0, 2, 1).unwrap(),
            CellScalar::Number(50.0)
        );
        assert_eq!(
            engine.cell_value(0, 3, 1).unwrap(),
            CellScalar::Number(51.0)
        );
        assert_eq!(
            engine.cell_value(0, 2, 2).unwrap(),
            CellScalar::Number(20.0),
            "an unaffected cached formula must not be recomputed"
        );

        engine.evaluate_dirty(&[CalcCell::new(0, 2, 2)]);
        assert_eq!(
            engine.cell_value(0, 2, 2).unwrap(),
            CellScalar::Number(60.0)
        );
    }

    #[test]
    fn text_formats_financial_multiple_suffixes_without_value_errors() {
        let engine = engine_with(&[
            (1, 1, "=TEXT(12.34,\"0.0x\")"),
            (1, 2, "=TEXT(-12.345,\"0.00x\")"),
            (1, 3, "=TEXT(0,\"0.0X\")"),
        ]);
        for (col, expected) in [(1, "12.3x"), (2, "-12.35x"), (3, "0.0X")] {
            assert_eq!(
                engine.cell_value(0, 1, col).unwrap(),
                CellScalar::Text(expected.into())
            );
        }
    }

    #[test]
    fn formats_values_through_number_formats() {
        let engine = engine_with(&[(1, 1, "=1/3")]);
        assert_eq!(engine.formatted_value(0, 1, 1).unwrap(), "0.333333333");
    }

    #[test]
    fn number_formats_round_trip_through_the_engine() {
        // Typing "10%" stores 0.1 plus a percent format...
        let mut engine = engine_with(&[(1, 1, "10%"), (2, 1, "42")]);
        let format = engine.cell_number_format(0, 1, 1).unwrap().expect("format");
        assert!(
            format.contains('%'),
            "expected percent format, got {format}"
        );
        assert_eq!(engine.formatted_value(0, 1, 1).unwrap(), "10%");
        // ...a plain number has no format...
        assert_eq!(engine.cell_number_format(0, 2, 1).unwrap(), None);
        // ...and re-applying the captured format to a raw number restores
        // the display (the hydration contract).
        engine.set_input(0, 3, 1, "0.1").unwrap();
        engine.set_cell_number_format(0, 3, 1, &format).unwrap();
        engine.evaluate();
        assert_eq!(engine.formatted_value(0, 3, 1).unwrap(), "10%");
        assert_eq!(engine.cell_number_format(0, 3, 1).unwrap(), Some(format));
    }

    #[test]
    fn manages_sheets() {
        let mut engine = IronCalcEngine::new_empty().unwrap();
        engine.add_sheet("Model").unwrap();
        assert_eq!(engine.sheet_names(), vec!["Sheet1", "Model"]);
        engine.rename_sheet("Model", "Forecast").unwrap();
        assert_eq!(engine.sheet_names(), vec!["Sheet1", "Forecast"]);
        engine.delete_sheet(1).unwrap();
        assert_eq!(engine.sheet_names(), vec!["Sheet1"]);
    }

    #[test]
    fn insert_rows_rewrites_references_and_recomputes() {
        let mut engine =
            engine_with(&[(1, 2, "1"), (2, 2, "2"), (3, 2, "3"), (5, 2, "=SUM(B1:B3)")]);
        engine.insert_rows(0, 1, 1).unwrap();
        engine.evaluate();
        assert_eq!(
            engine.cell_formula(0, 6, 2).unwrap(),
            Some("=SUM(B2:B4)".to_string())
        );
        assert_eq!(engine.cell_value(0, 6, 2).unwrap(), CellScalar::Number(6.0));
    }

    /// Review probe: `=SUM(A1:A3)` with row 3 deleted read
    /// `=SUM(A1:#REF!)` and evaluated to #VALUE!. Excel and LibreOffice
    /// shrink the range; the same holds for its first row and for columns.
    #[test]
    fn deleting_a_ranges_edge_shrinks_it_as_excel_does() {
        let formula = |engine: &IronCalcEngine, row, col| engine.cell_formula(0, row, col).unwrap();
        let value = |engine: &IronCalcEngine, row, col| engine.cell_value(0, row, col).unwrap();
        let broken = || CellScalar::Error("#REF!".to_string());

        let mut rows = engine_with(&[
            (1, 1, "1"),
            (2, 1, "2"),
            (3, 1, "4"),
            (6, 6, "=SUM(A1:A3)"),
            (7, 6, "=SUM($A$1:$A$3)"),
        ]);
        rows.delete_rows(0, 3, 1).unwrap();
        rows.evaluate();
        assert_eq!(formula(&rows, 5, 6).as_deref(), Some("=SUM(A1:A2)"));
        assert_eq!(value(&rows, 5, 6), CellScalar::Number(3.0));
        assert_eq!(formula(&rows, 6, 6).as_deref(), Some("=SUM($A$1:$A$2)"));
        rows.delete_rows(0, 1, 1).unwrap();
        rows.evaluate();
        assert_eq!(formula(&rows, 4, 6).as_deref(), Some("=SUM(A1:A1)"));
        assert_eq!(value(&rows, 4, 6), CellScalar::Number(2.0));
        // Deleting the whole range is #REF!, not a range with a broken end.
        rows.delete_rows(0, 1, 1).unwrap();
        rows.evaluate();
        for row in [3, 4] {
            assert_eq!(formula(&rows, row, 6).as_deref(), Some("=SUM(#REF!)"));
            assert_eq!(value(&rows, row, 6), broken());
        }

        let mut cols = engine_with(&[
            (1, 2, "10"),
            (1, 3, "20"),
            (1, 4, "40"),
            (6, 1, "=SUM(B1:D1)"),
            (7, 1, "=SUM($B$1:$D$1)"),
        ]);
        cols.delete_cols(0, 4, 1).unwrap();
        cols.evaluate();
        assert_eq!(formula(&cols, 6, 1).as_deref(), Some("=SUM(B1:C1)"));
        assert_eq!(value(&cols, 6, 1), CellScalar::Number(30.0));
        cols.delete_cols(0, 2, 1).unwrap();
        cols.evaluate();
        assert_eq!(formula(&cols, 6, 1).as_deref(), Some("=SUM(B1:B1)"));
        assert_eq!(formula(&cols, 7, 1).as_deref(), Some("=SUM($B$1:$B$1)"));
        assert_eq!(value(&cols, 6, 1), CellScalar::Number(20.0));
        cols.delete_cols(0, 2, 1).unwrap();
        cols.evaluate();
        for row in [6, 7] {
            assert_eq!(formula(&cols, row, 1).as_deref(), Some("=SUM(#REF!)"));
            assert_eq!(value(&cols, row, 1), broken());
        }
    }

    #[test]
    fn delete_rows_produces_ref_errors_for_deleted_references() {
        let mut engine = engine_with(&[(1, 1, "10"), (2, 1, "=A1*2")]);
        engine.delete_rows(0, 1, 1).unwrap();
        engine.evaluate();
        assert_eq!(
            engine.cell_value(0, 1, 1).unwrap(),
            CellScalar::Error("#REF!".to_string())
        );
    }

    #[test]
    fn column_widths_round_trip_and_shift_with_structural_edits() {
        let mut engine = engine_with(&[(1, 1, "a")]);
        // No custom widths yet; reads report the engine default.
        assert_eq!(engine.column_widths(0).unwrap(), Vec::new());
        let default_width = engine.column_width(0, 3).unwrap();
        assert!(default_width > 0.0);

        engine.set_column_width(0, 3, 200.0).unwrap();
        engine.set_column_width(0, 5, 80.0).unwrap();
        assert_eq!(engine.column_width(0, 3).unwrap(), 200.0);
        assert_eq!(
            engine.column_widths(0).unwrap(),
            vec![(3, 200.0), (5, 80.0)]
        );

        // Structural column edits shift custom widths like cells.
        engine.insert_cols(0, 1, 2).unwrap();
        assert_eq!(
            engine.column_widths(0).unwrap(),
            vec![(5, 200.0), (7, 80.0)]
        );
        engine.delete_cols(0, 5, 1).unwrap();
        assert_eq!(engine.column_widths(0).unwrap(), vec![(6, 80.0)]);

        // Setting the engine default width clears the custom flag.
        engine.set_column_width(0, 6, default_width).unwrap();
        assert_eq!(engine.column_widths(0).unwrap(), Vec::new());
    }

    #[test]
    fn deleting_a_custom_width_column_preserves_shifted_widths() {
        let mut engine = engine_with(&[(1, 1, "a"), (1, 2, "b")]);
        engine.set_column_width(0, 2, 200.0).unwrap();
        engine.set_column_width(0, 4, 80.0).unwrap();

        engine.delete_cols(0, 2, 1).unwrap();

        assert_eq!(engine.column_widths(0).unwrap(), vec![(3, 80.0)]);
    }

    #[test]
    fn row_heights_round_trip_and_shift_with_structural_edits() {
        let mut engine = engine_with(&[(1, 1, "a")]);
        // No custom heights yet; reads report the engine default.
        assert_eq!(engine.row_heights(0).unwrap(), Vec::new());
        let default_height = engine.row_height(0, 3).unwrap();
        assert!(default_height > 0.0);

        engine.set_row_height(0, 3, 60.0).unwrap();
        engine.set_row_height(0, 5, 22.0).unwrap();
        assert_eq!(engine.row_height(0, 3).unwrap(), 60.0);
        assert_eq!(engine.row_heights(0).unwrap(), vec![(3, 60.0), (5, 22.0)]);

        // Structural row edits shift custom heights like cells.
        engine.insert_rows(0, 1, 2).unwrap();
        assert_eq!(engine.row_heights(0).unwrap(), vec![(5, 60.0), (7, 22.0)]);
        engine.delete_rows(0, 5, 1).unwrap();
        assert_eq!(engine.row_heights(0).unwrap(), vec![(6, 22.0)]);

        // Setting the engine default height clears the custom flag.
        engine.set_row_height(0, 6, default_height).unwrap();
        assert_eq!(engine.row_heights(0).unwrap(), Vec::new());
    }

    /// The evaluate_scratch contract: must leave every cell, cached value
    /// and style exactly as found.
    #[test]
    fn evaluate_scratch_leaves_no_trace() {
        let mut engine = engine_with(&[
            (1, 1, "3"),
            (2, 1, "4"),
            (3, 1, "=SUM(A1:A2)"),
            (1, 2, "10%"),
        ]);
        let occupied_before = engine.occupied_cells(0).unwrap();
        let snapshot = |engine: &IronCalcEngine| {
            occupied_before
                .iter()
                .map(|&(row, col)| {
                    (
                        engine.cell_value(0, row, col).unwrap(),
                        engine.cell_formula(0, row, col).unwrap(),
                        engine.cell_number_format(0, row, col).unwrap(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let state_before = snapshot(&engine);

        assert_eq!(
            engine.evaluate_scratch(0, "=SUM(A1:A2)=7").unwrap(),
            CellScalar::Bool(true)
        );
        assert_eq!(
            engine.evaluate_scratch(0, "=A1/0").unwrap(),
            CellScalar::Error("#DIV/0!".to_string())
        );
        assert_eq!(
            engine.evaluate_scratch(0, "=ABS(A3-7)").unwrap(),
            CellScalar::Number(0.0)
        );

        assert_eq!(engine.occupied_cells(0).unwrap(), occupied_before);
        assert_eq!(snapshot(&engine), state_before);
        assert_eq!(
            engine.cell_value(0, 1_048_576, 16_384).unwrap(),
            CellScalar::Empty,
            "the scratch cell must read back empty"
        );
        assert_eq!(engine.cell_formula(0, 1_048_576, 16_384).unwrap(), None);
    }

    /// The assertion the previous test could not make.
    ///
    /// `occupied_cells` filters `EmptyCell`, so it stays identical even when
    /// the scratch row's entry survives in `sheet_data` — exactly the residue
    /// that convinces the sheet it extends to the last row. Structural edits
    /// are what actually observe `dimension()`, so they are the honest probe:
    /// before the fix these both failed with "would delete cells at the end
    /// of a column/row" after a single assertion evaluation.
    #[test]
    fn evaluate_scratch_leaves_structural_edits_working() {
        let mut engine = engine_with(&[(1, 1, "3"), (2, 1, "4"), (3, 1, "=SUM(A1:A2)")]);

        assert!(engine.insert_rows(0, 1, 1).is_ok());
        assert!(engine.insert_cols(0, 1, 1).is_ok());

        engine
            .evaluate_scratch(0, "=1+1")
            .expect("scratch evaluation succeeds");

        assert!(
            engine.insert_rows(0, 1, 1).is_ok(),
            "insert_rows must still work after a scratch evaluation"
        );
        assert!(
            engine.insert_cols(0, 1, 1).is_ok(),
            "insert_cols must still work after a scratch evaluation"
        );
    }

    #[test]
    fn evaluate_scratch_refuses_an_occupied_scratch_cell() {
        let mut engine = engine_with(&[(1_048_576, 16_384, "occupied")]);
        let error = engine.evaluate_scratch(0, "=1+1").unwrap_err();
        assert!(
            error.to_string().contains("XFD1048576"),
            "error names the reserved address: {error}"
        );
        assert_eq!(
            engine.cell_value(0, 1_048_576, 16_384).unwrap(),
            CellScalar::Text("occupied".to_string()),
            "the occupying value must never be overwritten"
        );
    }

    #[test]
    fn enumerates_and_clears_occupied_cells() {
        let mut engine = engine_with(&[(1, 1, "a"), (3, 2, "=1+1")]);
        assert_eq!(engine.occupied_cells(0).unwrap(), vec![(1, 1), (3, 2)]);
        engine.clear_cell(0, 1, 1).unwrap();
        engine.evaluate();
        assert_eq!(engine.occupied_cells(0).unwrap(), vec![(3, 2)]);
        assert_eq!(engine.cell_value(0, 1, 1).unwrap(), CellScalar::Empty);
    }
}
