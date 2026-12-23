//! Reproducible GlassSheet M0 performance and scale contract.
//!
//! Large binaries are generated or supplied at run time. Pull requests run
//! compact versions of every generated workload; controlled scheduled jobs
//! run their launch sizes and retain structured lifecycle reports.
//!
//! After its oracles pass, a lifecycle measures what a user feels while
//! editing (`measure_interactive`): a steady-state edit with the time of each
//! apply stage, an edit that changes nothing, a formula edit and the value
//! edits after it, window fetches and the first column-width change. It does
//! so on the generated workbook, which has no retained source package, and
//! again on the one reopened from its `.xlsx`, which has. To print the
//! latency tables of every launch-size workload, in release:
//!
//! ```sh
//! cargo test --release --lib -- --ignored --nocapture --exact \
//!     spreadsheet::performance::print_latency_tables
//! ```

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use rusqlite::Connection;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tempfile::tempdir;

use super::apply::SpreadsheetApplyStages;
use super::file_import::{import_spreadsheet_file_streaming, SpreadsheetFileImportRequest};
use super::model_check::{run_model_check_with_context, ModelCheckOptions};
use super::operation::SpreadsheetOperationContext;
use super::ops::{SheetVisibility, SpreadsheetCellStyle, SpreadsheetModelOperation};
use super::render::{render_model_with_context, RenderRequest};
use super::{
    apply_operations_with_context, export_model_xlsx_with_context, undo, SpreadsheetApplyOutcome,
};
use crate::calc::{CalcEngine, CellScalar, IronCalcEngine};
use crate::storage::db::init_with_connection;
use crate::storage::spreadsheet_grid::fetch_range;
use crate::storage::spreadsheet_model::{
    create_model_streaming, delete_model, stream_model_for_export, SpreadsheetModelExportCell,
    SpreadsheetModelExportEvent, SpreadsheetModelExportSheet, SpreadsheetModelStreamCell,
    SpreadsheetModelStreamInput, SpreadsheetModelStreamSheet,
};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkloadDefinition {
    id: &'static str,
    occupied_cells: u64,
    formula_cells: u64,
    style_cells: u64,
    logical_rows: u64,
    logical_columns: u64,
    seed: u64,
    oracle: String,
    gate: &'static str,
    peak_rss_budget_bytes: u64,
}

fn corpus() -> Vec<WorkloadDefinition> {
    const MIB: u64 = 1_048_576;
    [
        (
            "F-small-finance",
            50_000,
            10_000,
            12_000,
            10_000,
            5,
            11,
            "generated",
            768 * MIB,
        ),
        (
            "F-formula-100k",
            120_000,
            100_000,
            0,
            20_000,
            6,
            12,
            "scheduled",
            1_024 * MIB,
        ),
        (
            "D-dense-1m",
            1_000_000,
            0,
            0,
            50_000,
            20,
            13,
            "scheduled",
            2_048 * MIB,
        ),
        (
            "S-sparse-1m",
            100_000,
            0,
            0,
            1_000_000,
            10,
            14,
            "scheduled",
            1_024 * MIB,
        ),
        (
            "X-style-1m",
            1_000_000,
            0,
            1_000_000,
            50_000,
            20,
            15,
            "scheduled",
            2_048 * MIB,
        ),
        (
            "P-50mb",
            1_000_000,
            1,
            1,
            1,
            1,
            16,
            "permissioned-real-file",
            2_048 * MIB,
        ),
        (
            "M-mixed-large",
            1_100_000,
            100_000,
            10_000,
            50_000,
            22,
            17,
            "scheduled",
            2_048 * MIB,
        ),
        (
            "V-driver-100k",
            100_002,
            83_335,
            0,
            16_667,
            6,
            18,
            "scheduled",
            1_024 * MIB,
        ),
    ]
    .into_iter()
    .map(
        |(
            id,
            occupied_cells,
            formula_cells,
            style_cells,
            logical_rows,
            logical_columns,
            seed,
            gate,
            peak_rss_budget_bytes,
        )| {
            let mut hasher = Sha256::new();
            hasher.update(format!(
                "glasssheet-m0-v2|{id}|{occupied_cells}|{formula_cells}|{style_cells}|{logical_rows}|{logical_columns}|{seed}"
            ));
            WorkloadDefinition {
                id,
                occupied_cells,
                formula_cells,
                style_cells,
                logical_rows,
                logical_columns,
                seed,
                oracle: format!("{:x}", hasher.finalize()),
                gate,
                peak_rss_budget_bytes,
            }
        },
    )
    .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GeneratedWorkload {
    SmallFinance,
    Formula100k,
    Dense,
    Sparse,
    Style,
    Mixed,
    /// One input, `A1`, feeds every formula. The other workloads' formulas
    /// read their own row only, so none shows what a wide edit costs.
    Driver,
}

impl GeneratedWorkload {
    const ALL: [Self; 7] = [
        Self::SmallFinance,
        Self::Formula100k,
        Self::Dense,
        Self::Sparse,
        Self::Style,
        Self::Mixed,
        Self::Driver,
    ];

    fn definition_index(self) -> usize {
        match self {
            Self::SmallFinance => 0,
            Self::Formula100k => 1,
            Self::Dense => 2,
            Self::Sparse => 3,
            Self::Style => 4,
            Self::Mixed => 6,
            Self::Driver => 7,
        }
    }

    fn columns(self) -> usize {
        match self {
            Self::SmallFinance => 5,
            Self::Formula100k | Self::Driver => 6,
            Self::Dense | Self::Style => 20,
            Self::Sparse => 10,
            Self::Mixed => 22,
        }
    }

    fn actual_cells(self, requested: usize) -> usize {
        match self {
            Self::Sparse => requested,
            _ => requested.div_ceil(self.columns()) * self.columns(),
        }
    }

    fn logical_rows(self, occupied_cells: usize) -> usize {
        match self {
            Self::Sparse => occupied_cells.saturating_sub(1) * 10 + 1,
            _ => occupied_cells / self.columns(),
        }
    }

    fn cell(self, index: usize) -> GeneratedCell {
        match self {
            Self::SmallFinance => {
                let row = index / 5 + 1;
                let column = index % 5 + 1;
                let first_value = (row as u64 - 1) * 4 + 1;
                let (value, formula) = if column == 5 {
                    (first_value * 4 + 6, Some(format!("=SUM(A{row}:D{row})")))
                } else {
                    (first_value + column as u64 - 1, None)
                };
                GeneratedCell::number(row, column, value, formula).styled(index < 12_000, index)
            }
            Self::Formula100k => {
                let row = index / 6 + 1;
                let column = index % 6 + 1;
                if column == 1 {
                    GeneratedCell::number(row, column, row as u64, None)
                } else {
                    GeneratedCell::number(
                        row,
                        column,
                        row as u64 * column as u64,
                        Some(format!("=$A{row}*{column}")),
                    )
                }
            }
            Self::Dense => {
                let row = index / 20 + 1;
                let column = index % 20 + 1;
                if index > 0 && index.is_multiple_of(1_000) {
                    GeneratedCell::text(row, column, format!("label-{index}"))
                } else if index > 0 && index.is_multiple_of(997) {
                    GeneratedCell::boolean(row, column, index.is_multiple_of(1_994))
                } else {
                    let mut cell = GeneratedCell::number(row, column, index as u64 + 1, None);
                    if index > 0 && index.is_multiple_of(991) {
                        cell.number_format = Some("yyyy-mm-dd".to_string());
                    }
                    cell
                }
            }
            Self::Sparse => {
                let row = index * 10 + 1;
                let column = index % 10 + 1;
                GeneratedCell::number(row, column, index as u64 + 1, None)
            }
            Self::Style => {
                let row = index / 20 + 1;
                let column = index % 20 + 1;
                GeneratedCell::number(row, column, index as u64 + 1, None).styled(true, index)
            }
            Self::Mixed => {
                let row = index / 22 + 1;
                let column = index % 22 + 1;
                let first_value = (row as u64 - 1) * 20 + 1;
                let (value, formula) = match column {
                    1..=20 => (first_value + column as u64 - 1, None),
                    21 => (
                        first_value + first_value + 1,
                        Some(format!("=A{row}+B{row}")),
                    ),
                    22 => ((first_value + 2) * 2, Some(format!("=C{row}*2"))),
                    _ => unreachable!(),
                };
                GeneratedCell::number(row, column, value, formula).styled(index < 10_000, index)
            }
            Self::Driver => {
                let row = index / 6 + 1;
                let column = index % 6 + 1;
                let input = row as u64;
                // B:D read the driver; E and F read other formulas, so an
                // edit of A1 also crosses levels thousands of cells wide.
                let (value, formula) = match column {
                    1 => (input, None),
                    2..=4 => (
                        input + column as u64,
                        Some(format!("=$A$1*A{row}+{column}")),
                    ),
                    5 => (2 * input + 5, Some(format!("=B{row}+C{row}"))),
                    6 => (3 * input + 9, Some(format!("=D{row}+E{row}"))),
                    _ => unreachable!(),
                };
                GeneratedCell::number(row, column, value, formula)
            }
        }
    }
}

#[derive(Debug, Clone)]
struct GeneratedCell {
    row: usize,
    column: usize,
    display_value: String,
    value_json: Value,
    formula: Option<String>,
    number_format: Option<String>,
    style: Option<SpreadsheetCellStyle>,
}

impl GeneratedCell {
    fn number(row: usize, column: usize, value: u64, formula: Option<String>) -> Self {
        Self {
            row,
            column,
            display_value: value.to_string(),
            value_json: json!(value),
            formula,
            number_format: None,
            style: None,
        }
    }

    fn text(row: usize, column: usize, value: String) -> Self {
        Self {
            row,
            column,
            display_value: value.clone(),
            value_json: Value::String(value),
            formula: None,
            number_format: None,
            style: None,
        }
    }

    fn boolean(row: usize, column: usize, value: bool) -> Self {
        Self {
            row,
            column,
            display_value: if value { "TRUE" } else { "FALSE" }.to_string(),
            value_json: Value::Bool(value),
            formula: None,
            number_format: None,
            style: None,
        }
    }

    fn styled(mut self, enabled: bool, index: usize) -> Self {
        if enabled {
            self.style = Some(SpreadsheetCellStyle {
                font_color: Some(
                    if index.is_multiple_of(2) {
                        "#D9E3F7"
                    } else {
                        "#A3B3D4"
                    }
                    .to_string(),
                ),
                bold: index.is_multiple_of(20).then_some(true),
                fill_color: Some(
                    if (index / 100).is_multiple_of(2) {
                        "#0D1428"
                    } else {
                        "#121C34"
                    }
                    .to_string(),
                ),
                align_h: Some("right".to_string()),
                ..SpreadsheetCellStyle::default()
            });
            self.number_format = Some("#,##0".to_string());
        }
        self
    }

    fn into_stream_cell(self) -> SpreadsheetModelStreamCell {
        let value_type = Some(
            crate::storage::spreadsheet_grid::value_type_of_json(&self.value_json).to_string(),
        );
        SpreadsheetModelStreamCell {
            sheet_index: 0,
            row: self.row,
            column: self.column,
            display_value: Some(self.display_value),
            value_json: Some(self.value_json),
            value_type,
            formula: self.formula,
            number_format: self.number_format,
            style: self.style,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelFacts {
    occupied_cells: usize,
    formula_cells: usize,
    style_cells: usize,
    numeric_cells: usize,
    text_cells: usize,
    boolean_cells: usize,
    numeric_sum: u64,
    max_row: usize,
    max_column: usize,
}

impl ModelFacts {
    fn observe(
        &mut self,
        row: usize,
        column: usize,
        value: Option<&Value>,
        formula: Option<&str>,
        style: Option<&SpreadsheetCellStyle>,
    ) {
        self.occupied_cells += 1;
        self.formula_cells += usize::from(formula.is_some());
        self.style_cells += usize::from(style.is_some());
        self.max_row = self.max_row.max(row);
        self.max_column = self.max_column.max(column);
        match value {
            Some(Value::Number(number)) => {
                self.numeric_cells += 1;
                self.numeric_sum = self
                    .numeric_sum
                    .checked_add(
                        number
                            .as_u64()
                            .expect("generated values are positive integers"),
                    )
                    .expect("generated numeric oracle overflowed");
            }
            Some(Value::String(_)) => self.text_cells += 1,
            Some(Value::Bool(_)) => self.boolean_cells += 1,
            Some(Value::Null | Value::Array(_) | Value::Object(_)) | None => {}
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PerformanceReport {
    schema: &'static str,
    workload: String,
    expected: ModelFacts,
    observed: ModelFacts,
    reopened: ModelFacts,
    expected_content_hash: String,
    observed_content_hash: String,
    reopened_content_hash: String,
    phases_ms: BTreeMap<&'static str, f64>,
    phase_peak_rss_bytes: BTreeMap<&'static str, u64>,
    largest_phases: Vec<&'static str>,
    peak_rss_bytes: Option<u64>,
    peak_rss_budget_bytes: u64,
    peak_rss_within_budget: Option<bool>,
    export_strategy: &'static str,
    export_peak_rss_before_bytes: Option<u64>,
    export_peak_rss_after_bytes: Option<u64>,
    export_peak_rss_high_water_growth_bytes: Option<u64>,
    export_bytes: u64,
    os: &'static str,
    arch: &'static str,
    parallelism: usize,
    package_version: &'static str,
    apply_strategy: String,
    engine_cells_read: usize,
    affected_formula_cells: usize,
    full_workbook_scan: bool,
    /// The generated workbook, then the reopened one when the lifecycle
    /// reopens.
    interactive: Vec<InteractiveReport>,
    column_width: ColumnWidthReport,
    corpus: Vec<WorkloadDefinition>,
}

/// How often the interactive phase repeats each measurement.
struct InteractiveRuns {
    edits: usize,
    formula_edits: usize,
    fetches: usize,
    source_checks: usize,
}

const LAUNCH_SIZE_RUNS: InteractiveRuns = InteractiveRuns {
    edits: 60,
    formula_edits: 5,
    fetches: 40,
    source_checks: 20,
};
/// Enough to run every path of the phase on each pull request, and to time
/// the driver workload, whose every edit takes seconds.
const COMPACT_RUNS: InteractiveRuns = InteractiveRuns {
    edits: 4,
    formula_edits: 2,
    fetches: 2,
    source_checks: 2,
};

/// Row of the first steady-state edit; one row per edit follows.
const EDIT_FIRST_ROW: usize = 2;
/// No generated workload holds a value this large in the cells the phase
/// edits, so each edit changes its cell. `measured_edit` asserts it did: an
/// edit that writes the value a cell already holds skips most of the
/// projection write and reads several times too fast.
const EDIT_BASE_VALUE: u64 = 900_000;
/// Rows of the formula edits and of the two value edits after each; the
/// launch-size runs keep them clear of the steady-state rows above.
const FORMULA_FIRST_ROW: usize = 70;
const AFTER_FORMULA_FIRST_ROW: usize = 80;
const SECOND_AFTER_FORMULA_FIRST_ROW: usize = 90;
/// The block the grid fetches as the user scrolls.
const FETCH_BLOCK_ROWS: u32 = 256;
const FETCH_BLOCK_COLUMNS: u32 = 64;

#[derive(Debug, Clone, Copy, Serialize)]
struct Spread {
    p50: f64,
    p95: f64,
}

fn spread(samples: &[f64]) -> Spread {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let at =
        |quantile: f64| sorted[((sorted.len() as f64 * quantile) as usize).min(sorted.len() - 1)];
    Spread {
        p50: at(0.5),
        p95: at(0.95),
    }
}

/// Each stage's name and milliseconds, in the order a batch runs them.
fn stage_ms(stages: &SpreadsheetApplyStages) -> [(&'static str, f64); 12] {
    let ms = |duration: std::time::Duration| duration.as_secs_f64() * 1_000.0;
    [
        ("session", ms(stages.session)),
        ("hydrate", ms(stages.hydrate)),
        ("dependencyIndex", ms(stages.dependency_index)),
        ("evaluate", ms(stages.evaluate)),
        ("coldFormulaIsland", ms(stages.cold_formula_island)),
        ("ledgerAppend", ms(stages.ledger_append)),
        ("projectionWrite", ms(stages.projection.total)),
        ("projectionStatements", ms(stages.projection.statements)),
        ("projectionCellUpsert", ms(stages.projection.cell_upsert)),
        ("projectionDerived", ms(stages.projection.derived)),
        ("projectionCommit", ms(stages.projection.commit)),
        ("stylesRead", ms(stages.styles_read)),
    ]
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct InteractiveReport {
    /// The size of the `.xlsx` the workbook was imported from and retains;
    /// `None` for a generated workbook, which retains none.
    retained_package_bytes: Option<u64>,
    strategy: String,
    /// Value edits, each changing its cell: to distinct input cells, or to
    /// the one driver of the driver workload.
    steady_edit_ms: Spread,
    /// The median of each apply stage across those edits.
    steady_edit_stages_ms: BTreeMap<&'static str, f64>,
    /// The same edits again, each now writing the value its cell holds.
    unchanged_edit_ms: Spread,
    formula_edit_ms: f64,
    /// The first value edit after a formula edit, and how much of it
    /// rebuilt the dependency index.
    value_edit_after_formula_ms: f64,
    dependency_index_after_formula_ms: f64,
    /// The value edit after that one.
    second_value_edit_after_formula_ms: f64,
    block_fetch_ms: Spread,
    block_fetch_cells: usize,
    /// The date-system check alone, which every edit runs first.
    require_model_ms: f64,
}

/// The first three column-width changes of the generated workbook, measured
/// last. A resize changes no cell, so a workbook too large to load eagerly
/// takes it cold (`cold-dimension`); one that loaded every cell first would
/// read `full-engine` here, and seconds.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ColumnWidthReport {
    strategy: String,
    ms: Vec<f64>,
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1_000.0
}

/// What Workbench runs right after an import, off the edit's critical path.
fn warm(model_id: &str) {
    if super::session::supports_eager_calculation(model_id).unwrap() {
        super::session::warm_session(model_id).unwrap();
    } else {
        super::apply::warm_projection_dependencies(model_id).unwrap();
    }
}

/// The value edit number `index` of a run writes. Rows differ so that each
/// edit changes its cell; the driver workload edits its one driver instead.
fn steady_edit(workload: GeneratedWorkload, index: usize) -> SpreadsheetModelOperation {
    let row = match workload {
        GeneratedWorkload::Driver => 1,
        _ => EDIT_FIRST_ROW + index,
    };
    set_value(row, EDIT_BASE_VALUE + index as u64)
}

fn set_value(row: usize, value: u64) -> SpreadsheetModelOperation {
    SpreadsheetModelOperation::SetCell {
        sheet: "Data".to_string(),
        cell: format!("A{row}"),
        value: Some(Value::from(value)),
        formula: None,
    }
}

/// One edit and its wall time. `changes` says whether the edit must change
/// the workbook; the opposite outcome fails, because the two cost nothing
/// alike and a mislabelled sample would corrupt the report.
fn measured_edit(
    model_id: &str,
    operation: SpreadsheetModelOperation,
    changes: bool,
    context: &SpreadsheetOperationContext,
) -> (f64, SpreadsheetApplyOutcome) {
    let started = Instant::now();
    let outcome =
        apply_operations_with_context(model_id, "performance-gate", vec![operation], context)
            .unwrap();
    let elapsed = elapsed_ms(started);
    assert_eq!(
        outcome.changed_cell_count > 0,
        changes,
        "a measured edit changed {} cells",
        outcome.changed_cell_count
    );
    (elapsed, outcome)
}

fn median(samples: &[f64]) -> f64 {
    spread(samples).p50
}

fn measure_interactive(
    model_id: &str,
    retained_package_bytes: Option<u64>,
    workload: GeneratedWorkload,
    logical_rows: usize,
    runs: &InteractiveRuns,
    context: &SpreadsheetOperationContext,
) -> InteractiveReport {
    let mut strategy = "";
    let mut steady = Vec::new();
    let mut stages: BTreeMap<&'static str, Vec<f64>> = BTreeMap::new();
    for index in 0..runs.edits {
        let edit = steady_edit(workload, index);
        let (elapsed, outcome) = measured_edit(model_id, edit, true, context);
        steady.push(elapsed);
        strategy = outcome.metrics.strategy;
        for (stage, ms) in stage_ms(&outcome.metrics.stages) {
            stages.entry(stage).or_default().push(ms);
        }
    }
    let unchanged: Vec<f64> = (0..runs.edits)
        .map(|index| {
            // The driver holds the last value written to it.
            let held = match workload {
                GeneratedWorkload::Driver => runs.edits - 1,
                _ => index,
            };
            let edit = steady_edit(workload, held);
            measured_edit(model_id, edit, false, context).0
        })
        .collect();

    // A formula in a column past the data, then two value edits elsewhere.
    let formula_column = crate::spreadsheet::a1::column_label_one_based(workload.columns() + 2);
    let (mut formula, mut after, mut rebuild, mut second) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for index in 0..runs.formula_edits {
        let row = FORMULA_FIRST_ROW + index;
        let edit = SpreadsheetModelOperation::SetCell {
            sheet: "Data".to_string(),
            cell: format!("{formula_column}{row}"),
            value: None,
            formula: Some(format!("=A{row}*3+{index}")),
        };
        formula.push(measured_edit(model_id, edit, true, context).0);
        let value = EDIT_BASE_VALUE + index as u64;
        let edit = set_value(AFTER_FORMULA_FIRST_ROW + index, value);
        let (elapsed, outcome) = measured_edit(model_id, edit, true, context);
        after.push(elapsed);
        rebuild.push(outcome.metrics.stages.dependency_index.as_secs_f64() * 1_000.0);
        let edit = set_value(SECOND_AFTER_FORMULA_FIRST_ROW + index, value);
        second.push(measured_edit(model_id, edit, true, context).0);
    }

    let mut fetches = Vec::new();
    let mut block_fetch_cells = 0;
    let first_rows = logical_rows
        .saturating_sub(FETCH_BLOCK_ROWS as usize)
        .max(1);
    for index in 0..runs.fetches {
        // Scattered through the sheet, as scrolling lands.
        let row = 1 + ((index * 7_919) % first_rows) as u32;
        let started = Instant::now();
        let window = fetch_range(
            model_id,
            0,
            row,
            row + FETCH_BLOCK_ROWS - 1,
            1,
            FETCH_BLOCK_COLUMNS,
        )
        .unwrap();
        fetches.push(elapsed_ms(started));
        block_fetch_cells = window.cells.len();
    }
    let source_checks: Vec<f64> = (0..runs.source_checks)
        .map(|_| {
            let started = Instant::now();
            super::date_system::require_model(model_id).unwrap();
            elapsed_ms(started)
        })
        .collect();

    InteractiveReport {
        retained_package_bytes,
        strategy: strategy.to_string(),
        steady_edit_ms: spread(&steady),
        steady_edit_stages_ms: stages
            .into_iter()
            .map(|(stage, samples)| (stage, median(&samples)))
            .collect(),
        unchanged_edit_ms: spread(&unchanged),
        formula_edit_ms: median(&formula),
        value_edit_after_formula_ms: median(&after),
        dependency_index_after_formula_ms: median(&rebuild),
        second_value_edit_after_formula_ms: median(&second),
        block_fetch_ms: spread(&fetches),
        block_fetch_cells,
        require_model_ms: median(&source_checks),
    }
}

fn measure_column_widths(
    model_id: &str,
    context: &SpreadsheetOperationContext,
) -> ColumnWidthReport {
    let mut report = ColumnWidthReport {
        strategy: String::new(),
        ms: Vec::new(),
    };
    for index in 0..3 {
        let started = Instant::now();
        let outcome = apply_operations_with_context(
            model_id,
            "performance-gate",
            vec![SpreadsheetModelOperation::SetColumnWidth {
                sheet_name: "Data".to_string(),
                col: 2,
                width: 120.0 + f64::from(index),
            }],
            context,
        )
        .unwrap();
        report.ms.push(elapsed_ms(started));
        report.strategy = outcome.metrics.strategy.to_string();
    }
    report
}

#[cfg(target_os = "macos")]
fn peak_rss_bytes() -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes `usage` on a zero return code.
    (unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } == 0)
        .then(|| unsafe { usage.assume_init().ru_maxrss as u64 })
}

#[cfg(all(unix, not(target_os = "macos")))]
fn peak_rss_bytes() -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes `usage` on a zero return code. Linux and
    // the supported Unix runners report ru_maxrss in KiB.
    (unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } == 0)
        .then(|| unsafe { usage.assume_init().ru_maxrss as u64 * 1_024 })
}

#[cfg(windows)]
fn peak_rss_bytes() -> Option<u64> {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut counters = unsafe { std::mem::zeroed::<PROCESS_MEMORY_COUNTERS>() };
    counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: GetCurrentProcess returns a valid pseudo-handle for this
    // process and `counters` is initialized with the API-required size.
    (unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    } != 0)
        .then_some(counters.PeakWorkingSetSize as u64)
}

#[cfg(not(any(unix, windows)))]
fn peak_rss_bytes() -> Option<u64> {
    None
}

fn record_phase(
    name: &'static str,
    started: Instant,
    phases: &mut BTreeMap<&'static str, f64>,
    phase_peaks: &mut BTreeMap<&'static str, u64>,
) {
    phases.insert(name, elapsed_ms(started));
    if let Some(peak) = peak_rss_bytes() {
        phase_peaks.insert(name, peak);
    }
}

fn hash_sheet(hasher: &mut Sha256, sheet: &SpreadsheetModelExportSheet) {
    hasher.update(
        serde_json::to_vec(&json!({
            "sheet": sheet.name,
            "frozenRows": sheet.frozen_rows,
            "frozenColumns": sheet.frozen_columns,
            "tabColor": sheet.tab_color,
            "columnWidths": sheet.column_widths,
            "rowHeights": sheet.row_heights,
        }))
        .expect("sheet oracle serializes"),
    );
    hasher.update(b"\n");
}

fn hash_cell(hasher: &mut Sha256, cell: &SpreadsheetModelExportCell) {
    hasher.update(serde_json::to_vec(&cell_signature(cell)).expect("cell oracle serializes"));
    hasher.update(b"\n");
}

fn cell_signature(cell: &SpreadsheetModelExportCell) -> Value {
    json!({
        "row": cell.row,
        "column": cell.column,
        // Display text is a derived cache and may be refreshed from the
        // number format during calculation. The oracle hashes authored
        // scalar/formula/format/style semantics instead.
        "value": cell.value_json,
        "formula": cell.formula,
        "numberFormat": cell.number_format,
        "style": cell.style,
    })
}

fn generated_export_cell(cell: GeneratedCell) -> SpreadsheetModelExportCell {
    let value_type =
        Some(crate::storage::spreadsheet_grid::value_type_of_json(&cell.value_json).to_string());
    SpreadsheetModelExportCell {
        row: u32::try_from(cell.row - 1).expect("generated row fits XLSX"),
        column: u16::try_from(cell.column - 1).expect("generated column fits XLSX"),
        display_value: cell.display_value,
        value_json: Some(cell.value_json),
        value_type,
        formula: cell.formula,
        number_format: cell.number_format,
        style: cell.style,
        array_range: None,
    }
}

fn expected_snapshot(workload: GeneratedWorkload, cell_count: usize) -> (ModelFacts, String) {
    let mut facts = ModelFacts::default();
    let mut hasher = Sha256::new();
    hash_sheet(
        &mut hasher,
        &SpreadsheetModelExportSheet {
            name: "Data".to_string(),
            frozen_rows: 0,
            frozen_columns: 0,
            tab_color: None,
            column_widths: Vec::new(),
            row_heights: Vec::new(),
            visibility: SheetVisibility::Visible,
        },
    );
    for index in 0..cell_count {
        let cell = workload.cell(index);
        facts.observe(
            cell.row,
            cell.column,
            Some(&cell.value_json),
            cell.formula.as_deref(),
            cell.style.as_ref(),
        );
        hash_cell(&mut hasher, &generated_export_cell(cell));
    }
    (facts, format!("{:x}", hasher.finalize()))
}

fn model_snapshot(model_id: &str) -> (ModelFacts, String) {
    let mut facts = ModelFacts::default();
    let mut hasher = Sha256::new();
    stream_model_for_export(model_id, |event| {
        match event {
            SpreadsheetModelExportEvent::Sheet(sheet) => hash_sheet(&mut hasher, &sheet),
            SpreadsheetModelExportEvent::Cell(cell) => {
                facts.observe(
                    cell.row as usize + 1,
                    cell.column as usize + 1,
                    cell.value_json.as_ref(),
                    cell.formula.as_deref(),
                    cell.style.as_ref(),
                );
                hash_cell(&mut hasher, &cell);
            }
            SpreadsheetModelExportEvent::Note { cell_ref, comments } => {
                hasher.update(serde_json::to_vec(&(cell_ref, comments)).unwrap());
            }
        }
        Ok(())
    })
    .unwrap();
    (facts, format!("{:x}", hasher.finalize()))
}

pub(crate) fn model_content_hash(model_id: &str) -> String {
    model_snapshot(model_id).1
}

fn first_content_mismatch(
    model_id: &str,
    workload: GeneratedWorkload,
) -> Option<(usize, Value, Value)> {
    let mut index = 0usize;
    let mut mismatch = None;
    stream_model_for_export(model_id, |event| {
        if let SpreadsheetModelExportEvent::Cell(observed) = event {
            if mismatch.is_none() {
                let expected = generated_export_cell(workload.cell(index));
                let expected = cell_signature(&expected);
                let observed = cell_signature(&observed);
                if expected != observed {
                    mismatch = Some((index, expected, observed));
                }
            }
            index += 1;
        }
        Ok(())
    })
    .unwrap();
    mismatch
}

fn report_path(raw: std::path::PathBuf, workload: &str) -> std::path::PathBuf {
    let rendered = raw.to_string_lossy().replace("{workload}", workload);
    std::path::PathBuf::from(rendered)
}

fn write_report(report: &PerformanceReport) {
    let Some(raw_path) = std::env::var_os("GLASSSHEET_PERFORMANCE_REPORT") else {
        return;
    };
    let path = report_path(std::path::PathBuf::from(raw_path), &report.workload);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, serde_json::to_vec_pretty(report).unwrap()).unwrap();
    let markdown_path = path.with_extension("md");
    let phases = report
        .phases_ms
        .iter()
        .map(|(phase, value)| format!("| {phase} | {value:.1} |"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(
        markdown_path,
        format!(
            "# GlassSheet M0 performance\n\n- Workload: `{}`\n- Occupied cells: {}\n- Formula cells: {}\n- Style cells: {}\n- Peak RSS: {}\n- Peak RSS budget: {}\n- Within memory budget: {}\n- Export strategy: `{}`\n- Export high-water growth: {}\n- Apply strategy: `{}`\n- Full workbook scan: `{}`\n- Exact reopen hash: `{}`\n- Largest phases: {}\n\n| Phase | ms |\n|---|---:|\n{}\n",
            report.workload,
            report.observed.occupied_cells,
            report.observed.formula_cells,
            report.observed.style_cells,
            report
                .peak_rss_bytes
                .map(|bytes| bytes.to_string())
                .unwrap_or_else(|| "unavailable".to_string()),
            report.peak_rss_budget_bytes,
            report
                .peak_rss_within_budget
                .map(|within| within.to_string())
                .unwrap_or_else(|| "unavailable".to_string()),
            report.export_strategy,
            report
                .export_peak_rss_high_water_growth_bytes
                .map(|bytes| bytes.to_string())
                .unwrap_or_else(|| "unavailable".to_string()),
            report.apply_strategy,
            report.full_workbook_scan,
            report.reopened_content_hash,
            report.largest_phases.join(", "),
            phases,
        ) + &latency_tables(std::slice::from_ref(report)),
    )
    .unwrap();
}

/// `1234567` as `1,234,567`.
fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// The lifecycle and interactive numbers of each report, one row a
/// workbook, as the tables of `docs/latency.md`.
fn latency_tables(reports: &[PerformanceReport]) -> String {
    let phase = |report: &PerformanceReport, name: &str| match report.phases_ms.get(name) {
        Some(ms) if *ms >= 100.0 => format!("{ms:.0} ms"),
        Some(ms) => format!("{ms:.1} ms"),
        None => "n/a".to_string(),
    };
    // A stage a strategy never runs reads zero.
    let stage = |interactive: &InteractiveReport, name: &str| match interactive
        .steady_edit_stages_ms[name]
    {
        ms if ms < 0.005 => "n/a".to_string(),
        ms => format!("{ms:.2} ms"),
    };
    let mut lifecycle = String::from(
        "\n## Lifecycle\n\n| Workload | Import | Warm | First fetch (one row) | Single-cell edit | Undo | Export | Reopen |\n|---|---:|---:|---:|---:|---:|---:|---:|\n",
    );
    let mut stages = String::from(
        "\n## Steady-state edit, by stage (p50)\n\n| Workbook | Retained file | Edit p50 / p95 | Projection statements | of which cell upsert / dependency rewrite | Commit | Session (`require_model`) | Cold formula island | Cell styles read | Ledger append |\n|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n",
    );
    let mut cases = String::from(
        "\n## Other edits and reads (p50)\n\n| Workbook | Retained file | Edit after a formula edit | Edit after that | Dependency-index rebuild | Warm 256 x 64 fetch p50 / p95 (cells returned) | `require_model` alone | Edit that changes nothing |\n|---|---:|---:|---:|---:|---:|---:|---:|\n",
    );
    let mut widths = String::from(
        "\n## Column-width changes\n\n| Workbook | First, then the next two |\n|---|---:|\n",
    );
    for report in reports {
        lifecycle.push_str(&format!(
            "| {}: {} cells, {} formulas | {} | {} | {} | {} | {} | {} | {} |\n",
            report.workload,
            grouped(report.observed.occupied_cells as u64),
            grouped(report.observed.formula_cells as u64),
            phase(report, "import"),
            phase(report, "warm"),
            phase(report, "visible-range"),
            phase(report, "single-cell-edit"),
            phase(report, "undo"),
            phase(report, "export"),
            phase(report, "reopen"),
        ));
        for interactive in &report.interactive {
            let workbook = format!(
                "{}: {} cells ({})",
                report.workload,
                grouped(report.observed.occupied_cells as u64),
                interactive.strategy
            );
            let retained = interactive
                .retained_package_bytes
                .map_or("none".to_string(), |bytes| {
                    format!("{} bytes", grouped(bytes))
                });
            stages.push_str(&format!(
                "| {workbook} | {retained} | {:.1} / {:.1} ms | {} | {} / {} | {} | {} | {} | {} | {} |\n",
                interactive.steady_edit_ms.p50,
                interactive.steady_edit_ms.p95,
                stage(interactive, "projectionStatements"),
                stage(interactive, "projectionCellUpsert"),
                stage(interactive, "projectionDerived"),
                stage(interactive, "projectionCommit"),
                stage(interactive, "session"),
                stage(interactive, "coldFormulaIsland"),
                stage(interactive, "stylesRead"),
                stage(interactive, "ledgerAppend"),
            ));
            let rebuild = match interactive.dependency_index_after_formula_ms {
                ms if ms < 0.005 => "n/a".to_string(),
                ms => format!("{ms:.1} ms"),
            };
            cases.push_str(&format!(
                "| {workbook} | {retained} | {:.1} ms | {:.1} ms | {rebuild} | {:.1} / {:.1} ms ({}) | {:.2} ms | {:.1} ms |\n",
                interactive.value_edit_after_formula_ms,
                interactive.second_value_edit_after_formula_ms,
                interactive.block_fetch_ms.p50,
                interactive.block_fetch_ms.p95,
                grouped(interactive.block_fetch_cells as u64),
                interactive.require_model_ms,
                interactive.unchanged_edit_ms.p50,
            ));
        }
        widths.push_str(&format!(
            "| {}: {} cells ({}) | {} |\n",
            report.workload,
            grouped(report.observed.occupied_cells as u64),
            report.column_width.strategy,
            report
                .column_width
                .ms
                .iter()
                .map(|ms| format!("{ms:.1} ms"))
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    lifecycle + &stages + &cases + &widths
}

fn run_lifecycle(
    workload: GeneratedWorkload,
    requested_cells: Option<usize>,
    include_full_lifecycle: bool,
) -> PerformanceReport {
    let definitions = corpus();
    let definition = &definitions[workload.definition_index()];
    let requested_cells = requested_cells.unwrap_or(definition.occupied_cells as usize);
    let actual_cells = workload.actual_cells(requested_cells);
    let logical_rows = workload.logical_rows(actual_cells);
    let workload_name = if actual_cells == definition.occupied_cells as usize {
        definition.id.to_string()
    } else {
        format!("{}-smoke", definition.id)
    };
    let _ = init_with_connection(Connection::open_in_memory().unwrap());
    let directory = tempdir().unwrap();
    let context = SpreadsheetOperationContext::default();
    let (expected, expected_hash) = expected_snapshot(workload, actual_cells);
    let mut phases_ms = BTreeMap::new();
    let mut phase_peaks = BTreeMap::new();

    let started = Instant::now();
    let created = create_model_streaming(
        directory.path(),
        SpreadsheetModelStreamInput {
            project_id: None,
            session_id: None,
            title: workload_name.clone(),
            source_path: None,
            format: "xlsx".to_string(),
            sheets: vec![SpreadsheetModelStreamSheet {
                name: "Data".to_string(),
                start_row: 1,
                start_column: 1,
            }],
            sources: Vec::new(),
            imported_metadata: BTreeMap::new(),
        },
        &context,
        |sink| {
            for index in 0..actual_cells {
                sink(workload.cell(index).into_stream_cell())?;
            }
            Ok(())
        },
    )
    .unwrap();
    record_phase("import", started, &mut phases_ms, &mut phase_peaks);
    assert_eq!(created.cell_count, actual_cells);

    let started = Instant::now();
    let viewport_row = logical_rows.max(1) as u32;
    let window = fetch_range(
        &created.model_id,
        0,
        viewport_row,
        viewport_row,
        1,
        workload.columns() as u32,
    )
    .unwrap();
    record_phase("visible-range", started, &mut phases_ms, &mut phase_peaks);
    assert!(!window.cells.is_empty());

    // Workbench starts this preparation immediately after import. Measure
    // it as an explicit open phase so first-edit latency is not polluted by
    // hidden one-time hydration/dependency indexing work.
    let started = Instant::now();
    warm(&created.model_id);
    record_phase("warm", started, &mut phases_ms, &mut phase_peaks);

    let started = Instant::now();
    let apply = apply_operations_with_context(
        &created.model_id,
        "performance-gate",
        vec![SpreadsheetModelOperation::SetCell {
            sheet: "Data".to_string(),
            cell: "A1".to_string(),
            value: Some(Value::from(0)),
            formula: None,
        }],
        &context,
    )
    .unwrap();
    record_phase(
        "single-cell-edit",
        started,
        &mut phases_ms,
        &mut phase_peaks,
    );
    assert!(!apply.metrics.full_workbook_scan);
    let cells_read_limit = match workload {
        GeneratedWorkload::Driver => expected.formula_cells + 1,
        _ => 8,
    };
    assert!(apply.metrics.engine_cells_read <= cells_read_limit);

    // Undo could hide a missed recalculation: verify the committed edited
    // row before restoring it, outside the measured edit/undo intervals.
    if matches!(
        workload,
        GeneratedWorkload::Formula100k | GeneratedWorkload::Mixed | GeneratedWorkload::Driver
    ) {
        let edited = fetch_range(&created.model_id, 0, 1, 1, 1, workload.columns() as u32).unwrap();
        for cell in &edited.cells {
            let original = workload.cell(cell.c as usize - 1);
            let expected_value = match workload {
                GeneratedWorkload::Formula100k => 0,
                GeneratedWorkload::Driver => [0, 2, 3, 4, 5, 9][cell.c as usize - 1],
                GeneratedWorkload::Mixed if cell.c == 1 => 0,
                GeneratedWorkload::Mixed if cell.c == 21 => 2,
                GeneratedWorkload::Mixed => original.value_json.as_u64().unwrap(),
                _ => unreachable!(),
            };
            assert_eq!(
                cell.raw.as_deref(),
                Some(expected_value.to_string().as_str())
            );
            assert_eq!(cell.f, original.formula);
        }
        assert_eq!(edited.cells.len(), workload.columns());
    }

    let started = Instant::now();
    undo(&created.model_id).unwrap();
    record_phase("undo", started, &mut phases_ms, &mut phase_peaks);

    let started = Instant::now();
    let (observed, observed_hash) = model_snapshot(&created.model_id);
    record_phase("oracle", started, &mut phases_ms, &mut phase_peaks);
    assert_eq!(observed, expected, "facts diverged for {workload:?}");
    assert_eq!(
        observed_hash,
        expected_hash,
        "content hash diverged for {workload:?}; first mismatch: {:?}",
        first_content_mismatch(&created.model_id, workload)
    );

    let mut reopened = observed.clone();
    let mut reopened_hash = observed_hash.clone();
    let mut export_bytes = 0;
    let mut export_peak_rss_before_bytes = None;
    let mut export_peak_rss_after_bytes = None;
    let mut reopened_model = None;
    if include_full_lifecycle {
        let started = Instant::now();
        let check = run_model_check_with_context(
            &created.model_id,
            ModelCheckOptions {
                rules: Some(vec!["semantic_number_format".to_string()]),
                sheet_scan_budget: 0,
                ..ModelCheckOptions::default()
            },
            &context,
        )
        .unwrap();
        record_phase("check", started, &mut phases_ms, &mut phase_peaks);
        assert!(!check.complete, "a capped audit must say it is incomplete");

        let started = Instant::now();
        let mut render_request = RenderRequest::new(&created.model_id);
        render_request.sheet = Some("Data".to_string());
        // The large logical extent is proven by range reads; the evidence
        // image stays inside the renderer's 0.75 readability floor.
        render_request.range = Some("A1:K20".to_string());
        render_request.output_dir = Some(directory.path().to_path_buf());
        let render = render_model_with_context(&render_request, &context).unwrap();
        record_phase("render", started, &mut phases_ms, &mut phase_peaks);
        assert!(Path::new(&render.png_path).is_file());

        let export_path = directory.path().join("generated-export.xlsx");
        export_peak_rss_before_bytes = peak_rss_bytes();
        let started = Instant::now();
        export_model_xlsx_with_context(&created.model_id, None, &export_path, false, &context)
            .unwrap();
        record_phase("export", started, &mut phases_ms, &mut phase_peaks);
        export_peak_rss_after_bytes = peak_rss_bytes();
        export_bytes = std::fs::metadata(&export_path).unwrap().len();

        let started = Instant::now();
        let imported = import_spreadsheet_file_streaming(
            SpreadsheetFileImportRequest {
                model_root: directory.path(),
                path: &export_path,
                project_id: None,
                session_id: None,
                title: format!("Reopened {workload_name}"),
            },
            &context,
        )
        .unwrap()
        .expect("GlassWork export manifest enables bounded reopen");
        record_phase("reopen", started, &mut phases_ms, &mut phase_peaks);
        let started = Instant::now();
        (reopened, reopened_hash) = model_snapshot(&imported.model_id);
        record_phase("reopen-oracle", started, &mut phases_ms, &mut phase_peaks);
        assert_eq!(reopened, expected);
        assert_eq!(
            reopened_hash,
            expected_hash,
            "reopened content hash diverged for {workload:?}; first mismatch: {:?}",
            first_content_mismatch(&imported.model_id, workload)
        );
        let started = Instant::now();
        warm(&imported.model_id);
        record_phase("reopen-warm", started, &mut phases_ms, &mut phase_peaks);
        reopened_model = Some((imported.model_id, export_bytes));
    }

    let mut largest_phases = phases_ms.iter().collect::<Vec<_>>();
    largest_phases.sort_by(|left, right| right.1.total_cmp(left.1));
    let largest_phases = largest_phases
        .into_iter()
        .take(3)
        .map(|(name, _)| *name)
        .collect();
    let peak_rss = peak_rss_bytes();

    // The oracles above have passed and the lifecycle's peak RSS is taken:
    // from here the workbooks are edited freely.
    // One driver edit rewrites 83,335 formula cells, so a few are enough.
    let runs = if actual_cells == definition.occupied_cells as usize
        && workload != GeneratedWorkload::Driver
    {
        &LAUNCH_SIZE_RUNS
    } else {
        &COMPACT_RUNS
    };
    let mut interactive = vec![measure_interactive(
        &created.model_id,
        None,
        workload,
        logical_rows,
        runs,
        &context,
    )];
    if let Some((model_id, package_bytes)) = &reopened_model {
        interactive.push(measure_interactive(
            model_id,
            Some(*package_bytes),
            workload,
            logical_rows,
            runs,
            &context,
        ));
    }
    let column_width = measure_column_widths(&created.model_id, &context);

    let report = PerformanceReport {
        schema: "glasssheet.performance.v4",
        workload: workload_name,
        expected,
        observed,
        reopened,
        expected_content_hash: expected_hash,
        observed_content_hash: observed_hash,
        reopened_content_hash: reopened_hash,
        phases_ms,
        phase_peak_rss_bytes: phase_peaks,
        largest_phases,
        peak_rss_bytes: peak_rss,
        peak_rss_budget_bytes: definition.peak_rss_budget_bytes,
        peak_rss_within_budget: peak_rss.map(|peak| peak <= definition.peak_rss_budget_bytes),
        export_strategy: "incremental-model-read-buffered-rust-xlsxwriter",
        export_peak_rss_before_bytes,
        export_peak_rss_after_bytes,
        export_peak_rss_high_water_growth_bytes: export_peak_rss_before_bytes
            .zip(export_peak_rss_after_bytes)
            .map(|(before, after)| after.saturating_sub(before)),
        export_bytes,
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        parallelism: std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1),
        package_version: env!("CARGO_PKG_VERSION"),
        apply_strategy: apply.metrics.strategy.to_string(),
        engine_cells_read: apply.metrics.engine_cells_read,
        affected_formula_cells: apply.metrics.affected_formula_cells,
        full_workbook_scan: apply.metrics.full_workbook_scan,
        interactive,
        column_width,
        corpus: definitions,
    };
    if let Some((model_id, _)) = reopened_model {
        delete_model(&model_id).unwrap();
    }
    delete_model(&created.model_id).unwrap();
    report
}

fn certify(workload: GeneratedWorkload) {
    let requested_cells = (workload == GeneratedWorkload::Dense).then(|| {
        std::env::var("GLASSSHEET_PERFORMANCE_CELLS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(1_000_000)
    });
    if let Some(cell_count) = requested_cells {
        assert!(cell_count >= 1_000_000, "certification requires 1M cells");
    }
    let report = run_lifecycle(workload, requested_cells, true);
    let peak_rss = report
        .peak_rss_bytes
        .expect("certification requires peak-RSS evidence on supported runners");
    assert!(
        peak_rss <= report.peak_rss_budget_bytes,
        "{} used {} bytes RSS; budget is {} bytes",
        report.workload,
        peak_rss,
        report.peak_rss_budget_bytes
    );
    write_report(&report);
    eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
}

#[test]
fn corpus_definitions_and_oracles_are_stable() {
    let definitions = corpus();
    assert_eq!(definitions.len(), 8);
    assert_eq!(definitions[2].id, "D-dense-1m");
    assert_eq!(definitions[2].occupied_cells, 1_000_000);
    assert_eq!(definitions[3].logical_rows, 1_000_000);
    assert_eq!(definitions[2].oracle.len(), 64);
    assert_eq!(definitions[5].gate, "permissioned-real-file");
}

#[test]
fn compact_corpus_proves_delta_complexity_types_styles_formulas_and_extents() {
    for workload in GeneratedWorkload::ALL {
        let report = run_lifecycle(workload, Some(5_000), false);
        assert_eq!(report.observed, report.expected);
        assert_eq!(report.observed_content_hash, report.expected_content_hash);
        assert!(!report.full_workbook_scan);
    }
}

#[test]
fn compact_roundtrip_preserves_formula_style_and_scalar_semantics() {
    let report = run_lifecycle(GeneratedWorkload::SmallFinance, Some(5_000), true);
    assert_eq!(report.reopened, report.expected);
    assert_eq!(report.reopened_content_hash, report.expected_content_hash);
}

/// The interactive phase must see the three costs a first-edit, no-package
/// lifecycle cannot: the source check on a retained package, the dependency
/// index a formula edit drops, and the apply stages of a steady-state edit.
#[test]
fn compact_interactive_phase_reports_the_costs_a_first_edit_hides() {
    let report = run_lifecycle(GeneratedWorkload::SmallFinance, Some(5_000), true);
    let [generated, reopened] = report.interactive.as_slice() else {
        panic!("a full lifecycle measures the generated and the reopened workbook");
    };
    assert_eq!(generated.retained_package_bytes, None);
    assert_eq!(reopened.retained_package_bytes, Some(report.export_bytes));
    for interactive in [generated, reopened] {
        assert_eq!(interactive.strategy, "full-engine");
        let stages = &interactive.steady_edit_stages_ms;
        assert!(stages["projectionStatements"] > 0.0);
        assert!(stages["projectionCellUpsert"] > 0.0);
        assert!(stages["projectionStatements"] >= stages["projectionCellUpsert"]);
        assert!(stages["projectionWrite"] >= stages["projectionStatements"]);
        assert!(stages["projectionCommit"] > 0.0);
        assert!(stages["ledgerAppend"] > 0.0);
        assert!(stages["session"] > 0.0);
        // A formula edit drops the index; the next value edit rebuilds it,
        // and a steady-state edit does not.
        assert!(interactive.dependency_index_after_formula_ms > 0.0);
        assert_eq!(stages["dependencyIndex"], 0.0);
    }
    assert_eq!(report.column_width.ms.len(), 3);
    let tables = latency_tables(std::slice::from_ref(&report));
    assert!(tables.contains(&format!("{} bytes", grouped(report.export_bytes))));
    assert_eq!(grouped(1_234_567), "1,234,567");
}

/// Prints the latency tables of the launch-size workloads
/// (`docs/latency.md`). One process, so peak RSS is not this report's to
/// give: the certifications below own it, one process each.
#[test]
#[ignore = "launch-size latency tables; run alone, in release, on a quiet machine"]
fn print_latency_tables() {
    let reports: Vec<PerformanceReport> = [
        GeneratedWorkload::SmallFinance,
        GeneratedWorkload::Formula100k,
        GeneratedWorkload::Dense,
        GeneratedWorkload::Sparse,
        GeneratedWorkload::Mixed,
        GeneratedWorkload::Driver,
    ]
    .into_iter()
    .map(|workload| {
        let report = run_lifecycle(workload, None, true);
        write_report(&report);
        report
    })
    .collect();
    println!("{}", latency_tables(&reports));
}

/// Controlled-runner certifications. Generated workbooks never substitute
/// for the separate permissioned `P-50mb` real-file gate.
#[test]
#[ignore = "scheduled finance lifecycle gate"]
fn certify_generated_m0_small_finance_lifecycle() {
    certify(GeneratedWorkload::SmallFinance);
}

#[test]
#[ignore = "scheduled 100k-formula lifecycle gate"]
fn certify_generated_m0_formula_lifecycle() {
    certify(GeneratedWorkload::Formula100k);
}

#[test]
#[ignore = "scheduled million-cell open/query/edit/undo/check/render/export/reopen gate"]
fn certify_generated_m0_dense_lifecycle() {
    certify(GeneratedWorkload::Dense);
}

#[test]
#[ignore = "scheduled million-row sparse lifecycle gate"]
fn certify_generated_m0_sparse_lifecycle() {
    certify(GeneratedWorkload::Sparse);
}

#[test]
#[ignore = "scheduled million-style-cell lifecycle gate"]
fn certify_generated_m0_style_lifecycle() {
    certify(GeneratedWorkload::Style);
}

#[test]
#[ignore = "scheduled mixed million-value/100k-formula lifecycle gate"]
fn certify_generated_m0_mixed_lifecycle() {
    certify(GeneratedWorkload::Mixed);
}

#[test]
#[ignore = "scheduled one-driver 83k-formula lifecycle gate"]
fn certify_generated_m0_driver_lifecycle() {
    certify(GeneratedWorkload::Driver);
}

/// A cold driver workbook of `rows` rows, its dependency index built.
fn cold_driver_model(directory: &Path, rows: usize) -> String {
    let workload = GeneratedWorkload::Driver;
    let created = create_model_streaming(
        directory,
        SpreadsheetModelStreamInput {
            project_id: None,
            session_id: None,
            title: format!("Driver {rows}"),
            source_path: None,
            format: "xlsx".to_string(),
            sheets: vec![SpreadsheetModelStreamSheet {
                name: "Data".to_string(),
                start_row: 1,
                start_column: 1,
            }],
            sources: Vec::new(),
            imported_metadata: BTreeMap::new(),
        },
        &SpreadsheetOperationContext::default(),
        |sink| {
            for index in 0..rows * workload.columns() {
                sink(workload.cell(index).into_stream_cell())?;
            }
            Ok(())
        },
    )
    .unwrap();
    super::session::install_lazy_session_for_test(&created.model_id).unwrap();
    super::apply::warm_projection_dependencies(&created.model_id).unwrap();
    created.model_id
}

/// Every stored cell against a complete recalculation of the same formulas
/// by an engine that holds the whole workbook.
fn assert_matches_full_engine(
    model_id: &str,
    engine: &IronCalcEngine,
    expected_cells: usize,
    step: &str,
) {
    let mut cells = 0usize;
    stream_model_for_export(model_id, |event| {
        if let SpreadsheetModelExportEvent::Cell(cell) = event {
            let (row, column) = (cell.row as i32 + 1, i32::from(cell.column) + 1);
            let CellScalar::Number(calculated) = engine.cell_value(0, row, column).unwrap() else {
                panic!("{step}: the engine holds no number at row {row}, column {column}");
            };
            assert_eq!(
                cell.value_json.as_ref().and_then(Value::as_f64),
                Some(calculated),
                "{step}: row {row}, column {column}"
            );
            assert_eq!(
                cell.formula,
                engine.cell_formula(0, row, column).unwrap(),
                "{step}: row {row}, column {column}"
            );
            cells += 1;
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(cells, expected_cells, "{step}");
}

fn driver_edit_undo_and_redo_match_the_full_engine(rows: usize) {
    let _ = init_with_connection(Connection::open_in_memory().unwrap());
    let directory = tempdir().unwrap();
    let model_id = cold_driver_model(directory.path(), rows);

    let mut engine = IronCalcEngine::new_empty().unwrap();
    engine.rename_sheet("Sheet1", "Data").unwrap();
    for index in 0..rows * GeneratedWorkload::Driver.columns() {
        let cell = GeneratedWorkload::Driver.cell(index);
        let input = cell.formula.unwrap_or(cell.display_value);
        engine
            .set_input(0, cell.row as i32, cell.column as i32, &input)
            .unwrap();
    }

    let context = SpreadsheetOperationContext::default();
    for (step, driver) in [("edit", "7"), ("undo", "1"), ("redo", "7")] {
        let started = Instant::now();
        let outcome = match step {
            "edit" => measured_edit(&model_id, set_value(1, 7), true, &context).1,
            "undo" => undo(&model_id).unwrap(),
            _ => super::redo(&model_id).unwrap(),
        };
        println!(
            "[bench driver {step}, {rows} rows] {:.0} ms {:?}",
            elapsed_ms(started),
            outcome.metrics.stages
        );
        assert_eq!(outcome.metrics.strategy, "cold-value-island");
        assert_eq!(outcome.metrics.affected_formula_cells, rows * 5);
        engine.set_input(0, 1, 1, driver).unwrap();
        engine.evaluate();
        let cells = rows * GeneratedWorkload::Driver.columns();
        assert_matches_full_engine(&model_id, &engine, cells, step);
    }
    delete_model(&model_id).unwrap();
}

#[test]
fn compact_driver_edit_undo_and_redo_match_the_full_engine() {
    driver_edit_undo_and_redo_match_the_full_engine(1_000);
}

/// 100,002 cells, just past the size a workbook loads into the engine whole.
#[test]
#[ignore = "launch-size driver oracle; minutes with an unoptimized DuckDB, so run it in release"]
fn certify_generated_m0_driver_matches_the_full_engine() {
    driver_edit_undo_and_redo_match_the_full_engine(16_667);
}

/// Growth, not a wall-clock budget: 4x the rows is 4x the work when an edit
/// costs what it changes and 16x when it multiplies the two. The bound is
/// their midpoint, and each size keeps its fastest round. The part before the
/// write is held to it alone too, and to twice the write: a scan for each cell
/// is slow at both sizes, so growth alone passed one that cost 24 writes.
#[test]
fn driver_edit_cost_grows_with_the_cells_it_changes() {
    let _ = init_with_connection(Connection::open_in_memory().unwrap());
    let directory = tempdir().unwrap();
    let context = SpreadsheetOperationContext::default();
    let models = [500, 2_000].map(|rows| cold_driver_model(directory.path(), rows));
    let mut whole = [f64::INFINITY; 2];
    let mut before_write = [f64::INFINITY; 2];
    let mut writes = [f64::INFINITY; 2];
    for round in 0..3 {
        for (size, model_id) in models.iter().enumerate() {
            let edit = set_value(1, EDIT_BASE_VALUE + round);
            let (elapsed, outcome) = measured_edit(model_id, edit, true, &context);
            assert_eq!(outcome.metrics.strategy, "cold-value-island");
            let stages = outcome.metrics.stages;
            let write = (stages.ledger_append + stages.projection.total).as_secs_f64() * 1_000.0;
            whole[size] = whole[size].min(elapsed);
            writes[size] = writes[size].min(write);
            before_write[size] = before_write[size].min(elapsed - write);
        }
    }
    for (part, [small, large]) in [("edit", whole), ("before the write", before_write)] {
        println!("[bench driver growth, {part}] 500 rows {small:.1} ms, 2,000 rows {large:.1} ms");
        assert!(
            large < small * 8.0,
            "{part}: 4x the rows cost {:.1}x: {small:.1} ms, then {large:.1} ms",
            large / small
        );
    }
    assert!(
        before_write[1] < writes[1] * 2.0,
        "finding and recalculating the cells took {:.1} ms, writing them {:.1} ms",
        before_write[1],
        writes[1]
    );
    for model_id in models {
        delete_model(&model_id).unwrap();
    }
}

/// Opt-in phase attribution for a supplied local workbook. Only aggregate
/// timing/counts and its hash leave the temporary model; no private fixture,
/// cell contents, engine policy, or product configuration is introduced.
#[test]
#[ignore = "requires GLASSSHEET_PROFILE_INPUT and an isolated timing window"]
fn profile_supplied_workbook_open() {
    use crate::storage::spreadsheet_model::{
        model_ledger_identity, source_file_hash, workbook_map,
    };
    use std::sync::{Arc, Mutex};

    let input = std::env::var_os("GLASSSHEET_PROFILE_INPUT")
        .map(std::path::PathBuf::from)
        .expect("provide a local workbook through GLASSSHEET_PROFILE_INPUT");
    let source_hash = source_file_hash(&input).expect("hash supplied workbook");
    let _ = init_with_connection(Connection::open_in_memory().unwrap());
    let directory = tempdir().unwrap();
    let mut phases_ms = BTreeMap::new();
    let mut phase_peaks = BTreeMap::new();
    let progress = Arc::new(Mutex::new(Vec::<Value>::new()));
    let capture = progress.clone();
    let import_started = Instant::now();
    let context = SpreadsheetOperationContext::default().with_progress(move |event| {
        let mut observations = capture.lock().unwrap();
        // Retain phase transitions only, not every progress tick or any
        // message that could contain private paths or workbook content.
        if observations.last().and_then(|item| item["phase"].as_str()) != Some(event.phase.as_str())
        {
            observations.push(json!({
                "phase": event.phase.as_str(),
                "elapsedMs": elapsed_ms(import_started),
                "completed": event.completed,
                "total": event.total,
            }));
        }
    });
    let created = import_spreadsheet_file_streaming(
        SpreadsheetFileImportRequest {
            model_root: directory.path(),
            path: &input,
            project_id: None,
            session_id: None,
            title: "Supplied workbook timing probe".into(),
        },
        &context,
    )
    .unwrap()
    .expect("supplied format supports streaming import");
    record_phase("import", import_started, &mut phases_ms, &mut phase_peaks);
    let imported_identity = model_ledger_identity(&created.model_id).unwrap();

    let started = Instant::now();
    let eager = super::session::supports_eager_calculation(&created.model_id).unwrap();
    let reconcile = if eager {
        super::session::warm_session(&created.model_id).unwrap()
    } else {
        super::apply::warm_projection_dependencies(&created.model_id).unwrap();
        None
    };
    record_phase("warm", started, &mut phases_ms, &mut phase_peaks);
    let warmed_identity = model_ledger_identity(&created.model_id).unwrap();

    let started = Instant::now();
    let map = workbook_map(&created.model_id).unwrap();
    record_phase("map", started, &mut phases_ms, &mut phase_peaks);
    let started = Instant::now();
    let map_bytes = serde_json::to_vec(&map).unwrap().len();
    record_phase("map-serialize", started, &mut phases_ms, &mut phase_peaks);

    let started = Instant::now();
    if eager {
        assert!(super::session::warm_session(&created.model_id)
            .unwrap()
            .is_none());
    } else {
        super::apply::warm_projection_dependencies(&created.model_id).unwrap();
    }
    record_phase("warm-repeat", started, &mut phases_ms, &mut phase_peaks);
    assert_eq!(
        model_ledger_identity(&created.model_id).unwrap(),
        warmed_identity
    );
    let started = Instant::now();
    let cached_map = workbook_map(&created.model_id).unwrap();
    record_phase("map-repeat", started, &mut phases_ms, &mut phase_peaks);
    assert_eq!(cached_map["cached"], true);
    assert_eq!(cached_map["sheets"], map["sheets"]);
    assert_eq!(source_file_hash(&input).as_ref(), Some(&source_hash));

    let report = json!({
        "workload": "supplied-workbook-open", "sourceSha256": source_hash,
        "sourceBytes": std::fs::metadata(&input).unwrap().len(),
        "sourceUnchanged": true, "cellCount": created.cell_count,
        "sheetCount": map["sheets"].as_array().unwrap().len(),
        "namedRangeCount": map["namedRangeCount"], "mapBytes": map_bytes,
        "eagerCalculation": eager,
        "reconciledCells": reconcile.as_ref().map_or(0, |outcome| outcome.changed_cell_count),
        "importedLedgerSeq": imported_identity.1, "warmedLedgerSeq": warmed_identity.1,
        "phasesMs": phases_ms, "phasePeakRssBytes": phase_peaks,
        "importProgressTransitions": *progress.lock().unwrap(),
        "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
        "debugAssertions": cfg!(debug_assertions),
    });
    if let Some(raw_path) = std::env::var_os("GLASSSHEET_PERFORMANCE_REPORT") {
        let path = report_path(raw_path.into(), "supplied-workbook-open");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }
    eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
    super::session::evict_session(&created.model_id);
    delete_model(&created.model_id).unwrap();
}
