//! The stored `formulas` and `dependencies` tables after every kind of
//! batch. A batch writes only the rows it changes, so each check compares
//! them with rows built again from the stored cells.
use std::path::Path;

use rust_xlsxwriter::Workbook;
use serde_json::{json, Value};

use crate::spreadsheet::operation::SpreadsheetOperationContext;
use crate::spreadsheet::ops::{SpreadsheetCellEdit, SpreadsheetModelOperation};
use crate::spreadsheet::session::install_lazy_session_for_test;
use crate::spreadsheet::{
    apply_operations, evict_session, redo, undo, warm_projection_dependencies, warm_session,
};
use crate::storage::db::init_with_connection;
use crate::storage::spreadsheet_model::{
    create_model, get_model_record, normalize_formula, open_duckdb, query_model,
    restore_model_from_events, SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
    FAIL_PROJECTION_WRITES,
};

const FORMULA_ROWS: &str = "SELECT id, sheet_id, cell_ref, formula, normalized_formula
     FROM formulas ORDER BY id";
const DEPENDENCY_ROWS: &str = "SELECT sheet_id, cell_ref, depends_on_sheet_id,
        depends_on_cell_ref, depends_on_cell_end, depends_on_first_row, depends_on_last_row,
        depends_on_first_col, depends_on_last_col, dependency_kind, id
     FROM dependencies WHERE dependency_kind <> 'assertion'";

fn rows(model_id: &str, sql: &str) -> Vec<Vec<Value>> {
    let mut rows = query_model(model_id, sql, 5_000).unwrap().rows;
    rows.sort_by_key(|row| json!(row).to_string());
    rows
}

/// Both derived tables, without `updated_at`.
fn stored(model_id: &str) -> [Vec<Vec<Value>>; 2] {
    [FORMULA_ROWS, DEPENDENCY_ROWS].map(|sql| rows(model_id, sql))
}

/// What a rebuild from nothing but the stored cells and sheets writes.
fn rebuilt(model_id: &str) -> [Vec<Vec<Value>>; 2] {
    let formulas = rows(
        model_id,
        "SELECT 'formula_' || id, sheet_id, cell_ref, formula FROM cells
         WHERE TRIM(COALESCE(formula, '')) <> ''",
    )
    .into_iter()
    .map(|mut row| {
        row.push(json!(normalize_formula(row[3].as_str().unwrap())));
        row
    });
    let dependencies = super::apply::rebuilt_dependencies(model_id)
        .into_iter()
        .map(|row| {
            let id = format!(
                "dep_{model_id}_{}_{}_{}_{}_{}",
                row.sheet_id,
                row.cell_ref,
                row.depends_on_sheet_id,
                row.depends_on_cell_ref,
                row.depends_on_cell_end
            );
            vec![
                json!(row.sheet_id),
                json!(row.cell_ref),
                json!(row.depends_on_sheet_id),
                json!(row.depends_on_cell_ref),
                json!(row.depends_on_cell_end),
                json!(row.first_row),
                json!(row.last_row),
                json!(row.first_col),
                json!(row.last_col),
                json!(row.dependency_kind),
                json!(id),
            ]
        });
    let mut tables = [formulas.collect::<Vec<_>>(), dependencies.collect()];
    for table in &mut tables {
        table.sort_by_key(|row| json!(row).to_string());
        table.dedup();
    }
    tables
}

fn assert_rebuilt(model_id: &str, step: &str) {
    let [formulas, dependencies] = stored(model_id);
    let [expected_formulas, expected_dependencies] = rebuilt(model_id);
    assert_eq!(formulas, expected_formulas, "formulas after {step}");
    assert_eq!(
        dependencies, expected_dependencies,
        "dependencies after {step}"
    );
}

fn execute(model_id: &str, sql: &str) {
    let record = get_model_record(model_id).unwrap();
    let connection = open_duckdb(&record.duckdb_path).unwrap();
    connection.lock().execute_batch(sql).unwrap();
}

/// Rows of (`formulas`, `dependencies`) that `write` stored or removed.
fn rows_written(model_id: &str, write: impl FnOnce()) -> [i64; 2] {
    execute(
        model_id,
        "UPDATE formulas SET updated_at = 'before';
         UPDATE dependencies SET updated_at = 'before';",
    );
    let counts = |table: &str| {
        let result = query_model(
            model_id,
            &format!(
                "SELECT COUNT(*) FILTER (updated_at = 'before'),
                        COUNT(*) FILTER (updated_at <> 'before') FROM {table}"
            ),
            1,
        )
        .unwrap();
        [0, 1].map(|column: usize| result.rows[0][column].as_i64().unwrap())
    };
    let before = ["formulas", "dependencies"].map(|table| counts(table)[0]);
    write();
    let after = ["formulas", "dependencies"].map(counts);
    [0, 1].map(|table| before[table] - after[table][0] + after[table][1])
}

fn sheet(name: &str, rows: &[&[&str]], formulas: &[(&str, &str)]) -> SpreadsheetModelSheetInput {
    SpreadsheetModelSheetInput {
        name: name.to_string(),
        rows: rows
            .iter()
            .map(|row| row.iter().map(|cell| cell.to_string()).collect())
            .collect(),
        formulas: formulas
            .iter()
            .map(|(cell, formula)| (cell.to_string(), formula.to_string()))
            .collect(),
        number_formats: Default::default(),
        start_row: Some(1),
        start_column: Some(1),
    }
}

fn model(dir: &Path, sheets: Vec<SpreadsheetModelSheetInput>) -> String {
    let _ = init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
    create_model(
        dir,
        SpreadsheetModelCreateInput {
            project_id: None,
            session_id: None,
            title: "Derived tables".to_string(),
            source_path: None,
            format: "xlsx".to_string(),
            sheets,
            sources: Vec::new(),
            imported_metadata: Default::default(),
        },
    )
    .unwrap()
    .model_id
}

/// `Data` holds inputs, a formula column, a total and a division that can
/// fail; `Calc` reads `Data`. `cold` keeps the workbook out of the engine, as
/// a large one is; `INDIRECT` would need the engine, so only a warm one has it.
fn linked_model(dir: &Path, cold: bool) -> String {
    let c3 = if cold {
        "=C1+A2"
    } else {
        "=C1+INDIRECT(\"A2\")"
    };
    let model_id = model(
        dir,
        vec![
            sheet(
                "Data",
                &[&["3", ""], &["1", ""], &["2", ""], &["4", ""]],
                &[
                    ("B1", "=A1*2"),
                    ("B2", "=A2*2"),
                    ("B3", "=A3*2"),
                    ("B4", "=A4*2"),
                    ("C1", "=SUM(B1:B4)"),
                    ("C2", "=C1/A1"),
                    ("C3", c3),
                ],
            ),
            sheet(
                "Calc",
                &[&["10"]],
                &[("B1", "=Data!C1+A1"), ("B2", "=SUM(Data!A1:A4)")],
            ),
        ],
    );
    if cold {
        install_lazy_session_for_test(&model_id).unwrap();
        warm_projection_dependencies(&model_id).unwrap();
    } else {
        warm_session(&model_id).unwrap();
    }
    model_id
}

type Edit<'a> = (&'a str, Option<Value>, Option<&'a str>);

fn set(sheet_name: &str, edits: &[Edit<'_>]) -> SpreadsheetModelOperation {
    SpreadsheetModelOperation::SetCells {
        sheet_name: sheet_name.to_string(),
        cells: edits
            .iter()
            .map(|(cell_ref, value, formula)| SpreadsheetCellEdit {
                cached_value_type: None,
                cell_ref: cell_ref.to_string(),
                value: value.clone(),
                formula: formula.map(str::to_string),
                number_format: None,
            })
            .collect(),
    }
}

fn apply(model_id: &str, operation: SpreadsheetModelOperation) {
    apply_operations(model_id, "user", vec![operation]).unwrap();
}

fn every_kind_of_batch() -> Vec<(&'static str, SpreadsheetModelOperation)> {
    use SpreadsheetModelOperation as Op;
    let data = || "Data".to_string();
    vec![
        ("set a value", set("Data", &[("A1", Some(json!(5)), None)])),
        (
            "cause an error",
            set("Data", &[("A1", Some(json!(0)), None)]),
        ),
        (
            "clear the error",
            set("Data", &[("A1", Some(json!(6)), None)]),
        ),
        (
            "change a formula",
            set("Data", &[("B2", None, Some("=A2*A1"))]),
        ),
        (
            "formula to value",
            set("Data", &[("B3", Some(json!(9)), None)]),
        ),
        (
            "value to formula",
            set("Data", &[("B3", None, Some("=A3+A4"))]),
        ),
        ("clear a formula", set("Data", &[("B4", None, None)])),
        (
            "fill",
            Op::FillDown {
                sheet_name: data(),
                source_ref: "B1".to_string(),
                target_end_row: 6,
            },
        ),
        (
            "paste",
            set(
                "Data",
                &[
                    ("D1", Some(json!(1)), None),
                    ("E1", None, Some("=D1+$A$1")),
                    ("D2", Some(json!("text")), None),
                    ("E2", None, Some("=D1+$A$1")),
                ],
            ),
        ),
        (
            "sort",
            set(
                "Data",
                &[
                    ("A1", Some(json!(1)), None),
                    ("A2", Some(json!(2)), None),
                    ("A3", Some(json!(4)), None),
                    ("A4", Some(json!(6)), None),
                    ("E1", None, Some("=D2+$A$1")),
                    ("E2", None, Some("=D1+$A$1")),
                ],
            ),
        ),
        (
            "insert rows",
            Op::InsertRows {
                sheet_name: data(),
                row: 2,
                count: 2,
            },
        ),
        (
            "delete rows",
            Op::DeleteRows {
                sheet_name: data(),
                row: 5,
                count: 1,
            },
        ),
        (
            "insert columns",
            Op::InsertCols {
                sheet_name: data(),
                col: 2,
                count: 1,
            },
        ),
        (
            "delete columns",
            Op::DeleteCols {
                sheet_name: data(),
                col: 2,
                count: 1,
            },
        ),
        (
            "rename a sheet",
            Op::RenameSheet {
                old: data(),
                new: "Raw data".to_string(),
            },
        ),
        (
            "copy a sheet",
            Op::CopySheet {
                source: "Raw data".to_string(),
                name: "Copy".to_string(),
                index: 1,
            },
        ),
        (
            "move a sheet",
            Op::MoveSheet {
                name: "Copy".to_string(),
                index: 0,
            },
        ),
        (
            "edit the copy",
            set("Copy", &[("A1", Some(json!(8)), None)]),
        ),
        (
            "add a sheet",
            Op::AddSheet {
                name: "New".to_string(),
                index: None,
            },
        ),
        (
            "delete a sheet",
            Op::DeleteSheet {
                name: "Copy".to_string(),
            },
        ),
    ]
}

fn every_batch_leaves_a_full_rebuild(cold: bool) {
    let dir = tempfile::tempdir().unwrap();
    let model_id = linked_model(dir.path(), cold);
    assert_rebuilt(&model_id, "opening");
    let batches = every_kind_of_batch();
    for (step, operation) in &batches {
        apply(&model_id, operation.clone());
        assert_rebuilt(&model_id, step);
    }
    for (step, _) in batches.iter().rev() {
        undo(&model_id).unwrap();
        assert_rebuilt(&model_id, &format!("undo: {step}"));
    }
    for (step, _) in &batches {
        redo(&model_id).unwrap();
        assert_rebuilt(&model_id, &format!("redo: {step}"));
    }
    let before = stored(&model_id);
    restore_model_from_events(&model_id, None).unwrap();
    assert_eq!(stored(&model_id), before, "replay from the ledger");
    evict_session(&model_id);
}

#[test]
fn every_batch_leaves_a_full_rebuild_in_an_open_workbook() {
    every_batch_leaves_a_full_rebuild(false);
}

#[test]
fn every_batch_leaves_a_full_rebuild_in_a_cold_workbook() {
    every_batch_leaves_a_full_rebuild(true);
}

#[test]
fn a_batch_writes_only_the_derived_rows_it_changes() {
    let dir = tempfile::tempdir().unwrap();
    let errors = |model_id: &str| {
        rows(
            model_id,
            "SELECT cell_ref FROM diagnostics WHERE diagnostic_kind = 'formula_error'",
        )
        .len()
    };
    for cold in [false, true] {
        let model_id = linked_model(&dir.path().join(cold.to_string()), cold);
        // A1 feeds six formulas on two sheets, and C2 divides by it.
        for (value, failing) in [(5, 0), (0, 1), (7, 0)] {
            let edit = set("Data", &[("A1", Some(json!(value)), None)]);
            let mut outcome = None;
            let written = rows_written(&model_id, || {
                outcome = apply_operations(&model_id, "user", vec![edit]).ok();
            });
            let outcome = outcome.unwrap();
            assert!(outcome.changed_cell_count >= 6, "the edit recalculates");
            assert_eq!(outcome.metrics.strategy == "cold-value-island", cold);
            assert_eq!(written, [0, 0], "cold {cold}, A1 = {value}");
            assert_eq!(errors(&model_id), failing, "cold {cold}, A1 = {value}");
        }
        assert_eq!(
            rows_written(&model_id, || {
                undo(&model_id).unwrap();
            }),
            [0, 0],
            "undo"
        );
        assert_eq!(errors(&model_id), 1, "undo brings the error back");
        assert_eq!(
            rows_written(&model_id, || {
                redo(&model_id).unwrap();
            }),
            [0, 0],
            "redo"
        );
        assert_eq!(errors(&model_id), 0, "redo clears it");

        // One formula changes and five more recalculate: one row replaced in
        // `formulas`; in `dependencies` the edge to A2 stays, A4's is new.
        let edit = set("Data", &[("B2", None, Some("=A2*A4"))]);
        assert_eq!(
            rows_written(&model_id, || apply(&model_id, edit)),
            [2, 1],
            "cold {cold}, one formula"
        );
        assert_rebuilt(&model_id, "one formula");
        evict_session(&model_id);
    }
}

/// Forty formulas read one cell: past the few that are looked up one by one.
#[test]
fn a_wide_batch_writes_only_the_derived_rows_it_changes() {
    let dir = tempfile::tempdir().unwrap();
    let formulas = (1..=40)
        .map(|row| (format!("B{row}"), format!("=$A$1*{row}")))
        .collect::<Vec<_>>();
    let formulas = formulas
        .iter()
        .map(|(cell, formula)| (cell.as_str(), formula.as_str()))
        .collect::<Vec<_>>();
    let model_id = model(dir.path(), vec![sheet("Data", &[&["3", ""]], &formulas)]);
    warm_session(&model_id).unwrap();
    let edit = set("Data", &[("A1", Some(json!(4)), None)]);
    assert_eq!(rows_written(&model_id, || apply(&model_id, edit)), [0, 0]);
    // The size DuckDB plans the comparison by: this batch, not this batch and
    // the index build before it.
    let connection = open_duckdb(&get_model_record(&model_id).unwrap().duckdb_path).unwrap();
    let planned: i64 = connection
        .lock()
        .query_row(
            "SELECT estimated_size FROM duckdb_tables() WHERE table_name = 'stage_dependencies'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(planned, 40);

    // The same batch recalculates forty and changes the text of two, one of
    // which moves its dependency.
    let edit = set(
        "Data",
        &[
            ("A1", Some(json!(5)), None),
            ("B3", None, Some("=$A$1*99")),
            ("B4", None, Some("=$A$2*4")),
        ],
    );
    assert_eq!(rows_written(&model_id, || apply(&model_id, edit)), [4, 2]);
    assert_rebuilt(&model_id, "a wide batch");
    evict_session(&model_id);
}

/// Files whose derived rows are missing or carry another id. A later value
/// edit must still leave what it always did for the cells it recalculates.
#[test]
fn a_value_edit_restores_derived_rows_the_file_lacks() {
    let dir = tempfile::tempdir().unwrap();
    let model_id = linked_model(dir.path(), false);
    let edit = |value: i64| set("Data", &[("A1", Some(json!(value)), None)]);
    let recalculated = "sheet_id IN (SELECT id FROM sheets WHERE name = 'Data')
         AND cell_ref IN ('B1', 'C1', 'C2')";
    for (step, damage) in [
        (
            "formulas missing",
            format!("DELETE FROM formulas WHERE {recalculated}"),
        ),
        (
            "dependencies missing",
            format!("DELETE FROM dependencies WHERE {recalculated}"),
        ),
        (
            "another formula stored",
            format!("UPDATE formulas SET formula = '=1' WHERE {recalculated}"),
        ),
        (
            "rectangles never filled in",
            format!(
                "UPDATE dependencies SET depends_on_first_row = 0, depends_on_last_row = 0,
                        depends_on_first_col = 0, depends_on_last_col = 0 WHERE {recalculated}"
            ),
        ),
        (
            "old dependency ids",
            format!("UPDATE dependencies SET id = 'old_' || id WHERE {recalculated}"),
        ),
    ] {
        execute(&model_id, &damage);
        assert_ne!(stored(&model_id), rebuilt(&model_id), "{step}");
        for value in [20, 21] {
            apply(&model_id, edit(value + step.len() as i64));
            assert_rebuilt(&model_id, step);
        }
    }

    // A formula row under an old id stays, and the row under the current id
    // is stored beside it.
    execute(
        &model_id,
        &format!("UPDATE formulas SET id = 'old_' || id WHERE {recalculated}"),
    );
    apply(&model_id, edit(2));
    let expected = rebuilt(&model_id)[0].clone();
    let (old, current): (Vec<_>, Vec<_>) = stored(&model_id)[0]
        .iter()
        .cloned()
        .partition(|row| row[0].as_str().unwrap().starts_with("old_"));
    assert_eq!(old.len(), 3);
    assert_eq!(current, expected);
    evict_session(&model_id);
}

/// The same formula text can come to mean another dependency: adding the
/// sheet it names turns an unknown precedent into a real one.
#[test]
fn a_formula_that_gains_its_sheet_gains_its_dependency() {
    let dir = tempfile::tempdir().unwrap();
    let model_id = model(
        dir.path(),
        vec![sheet(
            "Data",
            &[&["3", ""]],
            &[("B1", "=A1+IF(FALSE,Later!A1,0)")],
        )],
    );
    warm_session(&model_id).unwrap();
    assert_eq!(stored(&model_id)[1][0][9], json!("unknown"));
    apply(
        &model_id,
        SpreadsheetModelOperation::AddSheet {
            name: "Later".to_string(),
            index: None,
        },
    );
    apply(&model_id, set("Data", &[("A1", Some(json!(4)), None)]));
    assert_eq!(stored(&model_id)[1].len(), 2, "A1 and Later!A1");
    assert_rebuilt(&model_id, "the sheet exists");
    evict_session(&model_id);
}

/// The ledger holds an edit whose projection write failed. Recovery replays
/// it; when recovery fails too, the next edit replays it as the workbook opens.
#[test]
fn derived_tables_are_right_after_failed_writes() {
    for cold in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let model_id = linked_model(dir.path(), cold);
        let fail = |writes: u32, operation: SpreadsheetModelOperation| {
            FAIL_PROJECTION_WRITES.with(|left| left.set(writes));
            let error = apply_operations(&model_id, "user", vec![operation]).unwrap_err();
            assert!(error.to_string().contains("injected"), "{error}");
            assert_eq!(FAIL_PROJECTION_WRITES.with(|left| left.replace(0)), 0);
        };
        let value = |value: i64| set("Data", &[("A1", Some(json!(value)), None)]);
        let formula = |formula| set("Data", &[("B2", None, Some(formula))]);
        let settled = |step: &str, expected: &str| {
            assert_rebuilt(&model_id, step);
            let stored = rows(
                &model_id,
                "SELECT f.formula FROM formulas f JOIN sheets s ON s.id = f.sheet_id
                 WHERE s.name = 'Data' AND f.cell_ref = 'B2'",
            );
            assert_eq!(
                stored,
                [[json!(expected)]],
                "{step}: the failed edit is kept"
            );
        };

        fail(1, formula("=A2*A3"));
        apply(&model_id, value(10));
        settled("one failed write", "=A2*A3");

        fail(1, value(11));
        fail(1, formula("=A2*A4"));
        apply(&model_id, value(12));
        settled("two failed writes in a row", "=A2*A4");

        // The write and its recovery fail, then the next edit's replay does,
        // so that edit is refused before the ledger records it.
        fail(2, formula("=A3*A4"));
        fail(1, value(13));
        apply(&model_id, value(14));
        settled("a failed recovery", "=A3*A4");
        evict_session(&model_id);
    }
}

/// An imported file with a shared formula and an array formula that fills
/// two cells.
#[test]
fn imported_shared_and_array_formulas_leave_a_full_rebuild() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("shared-and-array.xlsx");
    let mut workbook = Workbook::new();
    workbook.add_worksheet().set_name("Data").unwrap();
    workbook.save(&source).unwrap();
    let xml = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
      <row r="1"><c r="A1"><v>1</v></c><c r="B1"><f t="shared" ref="B1:B2" si="0">A1*2</f><v>2</v></c><c r="C1"><f t="array" ref="C1:C2">A1:A2*3</f><v>3</v></c><c r="D1"><f>SUM(C1:C2)</f><v>9</v></c></row>
      <row r="2"><c r="A2"><v>2</v></c><c r="B2"><f t="shared" si="0"/><v>4</v></c><c r="C2"><v>6</v></c></row>
    </sheetData></worksheet>"#;
    crate::ooxml::rewrite_zip_with_replacements(
        &source,
        &source,
        [(
            "xl/worksheets/sheet1.xml".to_string(),
            xml.as_bytes().to_vec(),
        )]
        .into_iter()
        .collect(),
    )
    .unwrap();
    let _ = init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
    let model_id = crate::spreadsheet::import_spreadsheet_file_streaming(
        crate::spreadsheet::SpreadsheetFileImportRequest {
            model_root: &dir.path().join("models"),
            path: &source,
            project_id: None,
            session_id: None,
            title: "Shared and array".into(),
        },
        &SpreadsheetOperationContext::default(),
    )
    .unwrap()
    .expect("xlsx takes the streaming import")
    .model_id;
    warm_session(&model_id).unwrap();
    assert_rebuilt(&model_id, "opening");

    let edit = set("Data", &[("A2", Some(json!(5)), None)]);
    assert_eq!(
        rows_written(&model_id, || apply(&model_id, edit)),
        [0, 0],
        "a value under both"
    );
    assert_eq!(
        rows(
            &model_id,
            "SELECT cell_ref, display_value FROM cells WHERE cell_ref IN ('B2', 'C2', 'D1')"
        ),
        [
            [json!("B2"), json!("10")],
            [json!("C2"), json!("15")],
            [json!("D1"), json!("18")]
        ]
    );
    for (step, operation) in [
        (
            "longer spill",
            set("Data", &[("C1", None, Some("=A1:A3*3"))]),
        ),
        (
            "break the shared group",
            set("Data", &[("B2", None, Some("=A2*4"))]),
        ),
        (
            "insert a row above",
            SpreadsheetModelOperation::InsertRows {
                sheet_name: "Data".to_string(),
                row: 1,
                count: 1,
            },
        ),
    ] {
        apply(&model_id, operation);
        assert_rebuilt(&model_id, step);
        undo(&model_id).unwrap();
        assert_rebuilt(&model_id, &format!("undo: {step}"));
        redo(&model_id).unwrap();
        assert_rebuilt(&model_id, &format!("redo: {step}"));
    }
    evict_session(&model_id);
}
