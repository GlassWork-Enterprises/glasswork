//! Workbook defined names on the app's own path: the streaming import,
//! session hydration, op-ledger batches and undo, the in-place and rebuilt
//! exports, and the streaming import again.
use std::path::{Path, PathBuf};

use calamine::{Data, Reader};
use rust_xlsxwriter::{Formula, Workbook};
use serde_json::{json, Value};

use crate::spreadsheet::operation::SpreadsheetOperationContext;
use crate::spreadsheet::ops::SpreadsheetModelOperation;
use crate::spreadsheet::{
    apply_operations, evict_session, export_model_xlsx, revert_batch, undo, warm_session,
};
use crate::storage::db::init_with_connection;
use crate::storage::spreadsheet_model::{query_model, restore_model_from_events, workbook_map};

fn import(dir: &Path, source: &Path) -> String {
    let _ = init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
    let model_id = crate::spreadsheet::import_spreadsheet_file_streaming(
        crate::spreadsheet::SpreadsheetFileImportRequest {
            model_root: &dir.join("models"),
            path: source,
            project_id: None,
            session_id: None,
            title: "Names".into(),
        },
        &SpreadsheetOperationContext::default(),
    )
    .unwrap()
    .expect("xlsx takes the streaming import")
    .model_id;
    warm_session(&model_id).unwrap();
    model_id
}

/// `Data` holds 10 and 5 in A1:A2 and an unrelated 3 in B1. `Calc` uses a
/// workbook name, a name scoped to `Calc`, a named constant the engine
/// cannot evaluate, and a broken name, each with the result Excel saved.
fn named_workbook(dir: &Path) -> PathBuf {
    let source = dir.join("names.xlsx");
    let mut workbook = Workbook::new();
    let data = workbook.add_worksheet().set_name("Data").unwrap();
    data.write_number(0, 0, 10).unwrap();
    data.write_number(1, 0, 5).unwrap();
    data.write_number(0, 1, 3).unwrap();
    let calc = workbook.add_worksheet().set_name("Calc").unwrap();
    for (row, formula, saved) in [
        (0, "=SUM(Rev)", "15"),
        (1, "=Local*2", "20"),
        (2, "=Rate*100", "21"),
        (3, "=SUM(Broken)", "#REF!"),
        (4, "=A1*2", "30"),
    ] {
        calc.write_formula(row, 0, Formula::new(formula).set_result(saved))
            .unwrap();
    }
    workbook.define_name("Rev", "=Data!$A$1:$A$2").unwrap();
    workbook.define_name("Calc!Local", "=Data!$A$1").unwrap();
    workbook.define_name("Rate", "=0.21").unwrap();
    workbook.define_name("Broken", "=#REF!").unwrap();
    workbook.save(&source).unwrap();
    source
}

/// `Calc!A1:A5` as (display, value type).
fn calc(model_id: &str) -> Vec<(String, String)> {
    query_model(
        model_id,
        "SELECT display_value, COALESCE(value_type, '') FROM cells \
         WHERE sheet_name = 'Calc' AND column_index = 1 ORDER BY row_index",
        10,
    )
    .unwrap()
    .rows
    .into_iter()
    .map(|row| {
        (
            row[0].as_str().unwrap_or_default().to_string(),
            row[1].as_str().unwrap_or_default().to_string(),
        )
    })
    .collect()
}

fn displays(model_id: &str) -> Vec<String> {
    calc(model_id)
        .into_iter()
        .map(|(display, _)| display)
        .collect()
}

/// (name, range_ref, scope sheet) of every projected name.
fn names(model_id: &str) -> Vec<(String, String, Option<String>)> {
    query_model(
        model_id,
        "SELECT n.name, n.range_ref, scope.name FROM named_ranges n \
         LEFT JOIN sheets scope ON scope.id = n.scope_sheet_id \
         ORDER BY n.name, COALESCE(scope.name, '')",
        20,
    )
    .unwrap()
    .rows
    .into_iter()
    .map(|row| {
        (
            row[0].as_str().unwrap().to_string(),
            row[1].as_str().unwrap().to_string(),
            row[2].as_str().map(str::to_string),
        )
    })
    .collect()
}

fn range_of(model_id: &str, name: &str) -> String {
    names(model_id)
        .into_iter()
        .find(|(candidate, ..)| candidate == name)
        .unwrap_or_else(|| panic!("{name} in {:?}", names(model_id)))
        .1
}

fn set_number(sheet: &str, cell: &str, value: i64) -> SpreadsheetModelOperation {
    SpreadsheetModelOperation::SetCell {
        sheet: sheet.into(),
        cell: cell.into(),
        value: Some(json!(value)),
        formula: None,
    }
}

fn apply(model_id: &str, operation: SpreadsheetModelOperation) {
    apply_operations(model_id, "user", vec![operation]).unwrap();
}

/// A cold session rebuilt from the projection alone.
fn rehydrate(model_id: &str) {
    evict_session(model_id);
    warm_session(model_id).unwrap();
}

fn cached_calc_column(path: &Path) -> Vec<Data> {
    let mut workbook = crate::spreadsheet::open_calamine_workbook(path).unwrap();
    let range = workbook.worksheet_range("Calc").unwrap();
    (0..5)
        .map(|row| range.get_value((row, 0)).cloned().unwrap_or(Data::Empty))
        .collect()
}

/// The finding: names lived only in DuckDB, so `=SUM(Rev)` turned into
/// #NAME? the moment the file opened, and every export after any edit wrote
/// that #NAME? over Excel's saved result.
#[test]
fn imported_names_calculate_and_unsupported_ones_keep_their_saved_results() {
    let dir = tempfile::tempdir().unwrap();
    let model_id = import(dir.path(), &named_workbook(dir.path()));
    let opened = calc(&model_id);
    assert_eq!(opened[0], ("15".into(), "n".into()), "{opened:?}");
    assert_eq!(opened[1], ("20".into(), "n".into()), "{opened:?}");
    // The engine cannot evaluate a named constant: Excel's 21 stays.
    assert_eq!(opened[2], ("21".into(), "n".into()), "{opened:?}");
    assert_eq!(opened[3], ("#REF!".into(), "e".into()), "{opened:?}");
    assert_eq!(opened[4], ("30".into(), "n".into()), "{opened:?}");
    // ...and says so, while the calculated cells carry no warning.
    let warnings = query_model(
        &model_id,
        "SELECT d.cell_ref, d.message FROM diagnostics d JOIN sheets s ON s.id = d.sheet_id \
         WHERE s.name = 'Calc' AND d.diagnostic_kind = 'formula_error' ORDER BY d.cell_ref",
        10,
    )
    .unwrap()
    .rows;
    let warned = |cell: &str| {
        warnings
            .iter()
            .find(|row| row[0] == json!(cell))
            .map(|row| row[1].as_str().unwrap().to_string())
    };
    assert!(
        warned("A3").is_some_and(|message| message.contains("could not recalculate")),
        "{warnings:?}"
    );
    assert_eq!(warned("A1"), None, "{warnings:?}");

    apply(&model_id, set_number("Data", "B1", 4));
    assert_eq!(displays(&model_id), ["15", "20", "21", "#REF!", "30"]);
    apply(&model_id, set_number("Data", "A1", 20));
    assert_eq!(displays(&model_id), ["25", "40", "21", "#REF!", "50"]);

    let exported = dir.path().join("exported.xlsx");
    let message = export_model_xlsx(&model_id, None, &exported, false).unwrap();
    assert!(
        message.contains("Calculation limitation: 1 formula cell(s)"),
        "{message}"
    );
    assert_eq!(
        cached_calc_column(&exported),
        [
            Data::Float(25.0),
            Data::Float(40.0),
            Data::Float(21.0),
            Data::Error(calamine::CellErrorType::Ref),
            Data::Float(50.0),
        ]
    );
    let reimported = import(dir.path(), &exported);
    assert_eq!(displays(&reimported), ["25", "40", "21", "#REF!", "50"]);
    assert_eq!(names(&reimported).len(), 4, "{:?}", names(&reimported));
}

#[test]
fn sheet_and_row_edits_keep_names_in_step_and_undo_restores_them() {
    let dir = tempfile::tempdir().unwrap();
    let model_id = import(dir.path(), &named_workbook(dir.path()));

    apply(
        &model_id,
        SpreadsheetModelOperation::RenameSheet {
            old: "Data".into(),
            new: "R&D".into(),
        },
    );
    assert_eq!(displays(&model_id)[..2], ["15", "20"]);
    assert_eq!(range_of(&model_id, "Rev"), "'R&D'!$A$1:$A$2");
    rehydrate(&model_id);
    assert_eq!(displays(&model_id)[..2], ["15", "20"]);
    // The agent's workbook map reads the same projection.
    let map = workbook_map(&model_id).unwrap();
    let rev = map["namedRanges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|name| name["name"] == "Rev")
        .cloned();
    assert_eq!(
        rev.as_ref().map(|name| name["range"].clone()),
        Some(json!("'R&D'!$A$1:$A$2")),
        "{map}"
    );
    assert_eq!(rev.map(|name| name["sheet"].clone()), Some(json!("R&D")));

    let insert = SpreadsheetModelOperation::InsertRows {
        sheet_name: "R&D".into(),
        row: 1,
        count: 2,
    };
    let inserted = apply_operations(&model_id, "user", vec![insert]).unwrap();
    assert_eq!(range_of(&model_id, "Rev"), "'R&D'!$A$3:$A$4");
    assert_eq!(range_of(&model_id, "Local"), "'R&D'!$A$3");
    rehydrate(&model_id);
    assert_eq!(displays(&model_id)[..2], ["15", "20"]);
    // The change inspector's revert reads the inverse from the ledger.
    revert_batch(&model_id, inserted.sequence, "user").unwrap();
    assert_eq!(range_of(&model_id, "Rev"), "'R&D'!$A$1:$A$2");
    assert_eq!(displays(&model_id)[..2], ["15", "20"]);

    // A delete shrinks the range it cuts into and breaks the cell it
    // removes, as in Excel; undo puts both back.
    apply(
        &model_id,
        SpreadsheetModelOperation::DeleteRows {
            sheet_name: "R&D".into(),
            row: 1,
            count: 1,
        },
    );
    assert_eq!(range_of(&model_id, "Rev"), "'R&D'!$A$1:$A$1");
    assert_eq!(range_of(&model_id, "Local"), "#REF!");
    assert_eq!(displays(&model_id)[..2], ["5", "#REF!"]);
    undo(&model_id).unwrap();
    assert_eq!(range_of(&model_id, "Rev"), "'R&D'!$A$1:$A$2");
    assert_eq!(range_of(&model_id, "Local"), "'R&D'!$A$1");
    assert_eq!(displays(&model_id)[..2], ["15", "20"]);
    rehydrate(&model_id);
    assert_eq!(displays(&model_id)[..2], ["15", "20"]);
    // Replaying the ledger writes the same names.
    let live = names(&model_id);
    restore_model_from_events(&model_id, None).unwrap();
    assert_eq!(names(&model_id), live);
    rehydrate(&model_id);
    assert_eq!(displays(&model_id)[..2], ["15", "20"]);

    // A sheet's own names go with it.
    apply(
        &model_id,
        SpreadsheetModelOperation::DeleteSheet {
            name: "Calc".into(),
        },
    );
    let left: Vec<String> = names(&model_id).into_iter().map(|name| name.0).collect();
    assert_eq!(left, ["Broken", "Rate", "Rev"]);
}

/// Deleting the sheet a name refers to breaks the name, as in Excel: a
/// formula using it shows #REF!, not the result saved before the delete,
/// in the live session and after a rehydrate alike.
#[test]
fn deleting_the_sheet_a_name_refers_to_breaks_the_name() {
    let dir = tempfile::tempdir().unwrap();
    let model_id = import(dir.path(), &named_workbook(dir.path()));
    let delete = SpreadsheetModelOperation::DeleteSheet {
        name: "Data".into(),
    };
    let deleted = apply_operations(&model_id, "user", vec![delete]).unwrap();
    let broken = || ("#REF!".to_string(), "e".to_string());
    let expected = [
        broken(),
        broken(),
        ("21".into(), "n".into()),
        broken(),
        broken(),
    ];
    assert_eq!(calc(&model_id), expected);
    assert_eq!(range_of(&model_id, "Rev"), "#REF!$A$1:$A$2");
    assert_eq!(range_of(&model_id, "Local"), "#REF!$A$1");
    rehydrate(&model_id);
    assert_eq!(calc(&model_id), expected);

    revert_batch(&model_id, deleted.sequence, "user").unwrap();
    assert_eq!(range_of(&model_id, "Rev"), "Data!$A$1:$A$2");
    assert_eq!(range_of(&model_id, "Local"), "Data!$A$1");
    assert_eq!(displays(&model_id), ["15", "20", "21", "#REF!", "30"]);
}

/// The rebuild path writes the names too: without them a rebuilt
/// `=SUM(Rev)` keeps its text and loses its meaning.
#[test]
fn a_rebuilt_export_keeps_the_names() {
    let dir = tempfile::tempdir().unwrap();
    let model_id = import(dir.path(), &named_workbook(dir.path()));
    apply(&model_id, set_number("Data", "A1", 20));
    let exported = dir.path().join("rebuilt.xlsx");
    super::export::rebuild_verified_model_for_test(&model_id, &exported);

    let reimported = import(dir.path(), &exported);
    assert_eq!(displays(&reimported)[..2], ["25", "40"]);
    let mut reimported_names = names(&reimported);
    reimported_names.sort();
    assert_eq!(
        reimported_names,
        [
            ("Broken".into(), "#REF!".into(), None),
            ("Local".into(), "Data!$A$1".into(), Some("Calc".into())),
            ("Rate".into(), "0.21".into(), None),
            ("Rev".into(), "Data!$A$1:$A$2".into(), None),
        ] as [(String, String, Option<String>); 4]
    );
    let _: Value = workbook_map(&reimported).unwrap();
}

fn workbook_xml(path: &Path) -> String {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    crate::ooxml::zip_text(&mut archive, "xl/workbook.xml").unwrap()
}

/// A display on any sheet, by cell.
fn display(model_id: &str, sheet: &str, cell: &str) -> String {
    let (column, row) = crate::spreadsheet::a1::parse_cell_ref(cell).unwrap();
    query_model(
        model_id,
        &format!(
            "SELECT display_value FROM cells WHERE sheet_name = '{sheet}' \
             AND row_index = {row} AND column_index = {column}"
        ),
        1,
    )
    .unwrap()
    .rows
    .first()
    .and_then(|row| row[0].as_str().map(str::to_string))
    .unwrap_or_default()
}

/// A copied sheet gets its source's names, as in Excel, and GlassWork's
/// values use them, so the in-place export must write them: without them
/// the file the user opens computes other numbers.
#[test]
fn an_in_place_export_writes_the_names_of_copied_sheets() {
    let dir = tempfile::tempdir().unwrap();
    let model_id = import(dir.path(), &named_workbook(dir.path()));
    for (source, name, index) in [("Calc", "Calc2", 2), ("Data", "Data2", 3)] {
        apply(
            &model_id,
            SpreadsheetModelOperation::CopySheet {
                source: source.into(),
                name: name.into(),
                index,
            },
        );
    }
    apply(&model_id, set_number("Data2", "A1", 100));
    apply(
        &model_id,
        SpreadsheetModelOperation::SetCell {
            sheet: "Data2".into(),
            cell: "C1".into(),
            value: None,
            formula: Some("=SUM(Rev)".into()),
        },
    );
    assert_eq!(display(&model_id, "Calc2", "A2"), "20");
    assert_eq!(display(&model_id, "Data2", "C1"), "105");

    let exported = dir.path().join("copied.xlsx");
    let message = export_model_xlsx(&model_id, None, &exported, false).unwrap();
    assert!(message.starts_with("Lossless in-place export"), "{message}");
    let written = workbook_xml(&exported);
    for element in [
        r#"<definedName name="Local" localSheetId="2">Data!$A$1</definedName>"#,
        r#"<definedName name="Rev" localSheetId="3">Data2!$A$1:$A$2</definedName>"#,
    ] {
        assert!(written.contains(element), "{element} in {written}");
    }
    let reimported = import(dir.path(), &exported);
    assert_eq!(display(&reimported, "Calc2", "A2"), "20");
    assert_eq!(display(&reimported, "Data2", "C1"), "105");
    assert_eq!(names(&reimported), names(&model_id));
}

#[test]
fn absolute_names_follow_axis_edits_in_the_retained_package() {
    use SpreadsheetModelOperation::{DeleteCols, DeleteRows, InsertCols, InsertRows};
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.xlsx");
    let mut workbook = Workbook::new();
    workbook
        .add_worksheet()
        .set_name("North's Desk")
        .unwrap()
        .write_number(2, 2, 5)
        .unwrap();
    workbook
        .add_worksheet()
        .set_name("Calc")
        .unwrap()
        .write_formula(0, 0, "=SUM(Amount)")
        .unwrap();
    let original = "'North''s Desk'!$B$2:$D$4";
    for name in ["Amount", "Calc!Amount", "Alias"] {
        workbook.define_name(name, original).unwrap();
    }
    workbook.save(&source).unwrap();
    for (rows, insert, at, count, expected) in [
        (true, true, 1, 1, "$B$3:$D$5"),
        (true, true, 3, 1, "$B$2:$D$5"),
        (true, true, 5, 1, "$B$2:$D$4"),
        (false, true, 1, 1, "$C$2:$E$4"),
        (false, true, 3, 1, "$B$2:$E$4"),
        (false, true, 5, 1, "$B$2:$D$4"),
        (true, false, 1, 1, "$B$1:$D$3"),
        (true, false, 3, 1, "$B$2:$D$3"),
        (true, false, 5, 1, "$B$2:$D$4"),
        (false, false, 1, 1, "$A$2:$C$4"),
        (false, false, 3, 1, "$B$2:$C$4"),
        (false, false, 5, 1, "$B$2:$D$4"),
        (true, false, 2, 3, "#REF!"),
        (false, false, 2, 3, "#REF!"),
    ] {
        let trial = tempfile::tempdir().unwrap();
        let id = import(trial.path(), &source);
        let sheet_name = "North's Desk".into();
        let op = match (rows, insert) {
            (true, true) => InsertRows {
                sheet_name,
                row: at,
                count,
            },
            (true, false) => DeleteRows {
                sheet_name,
                row: at,
                count,
            },
            (false, true) => InsertCols {
                sheet_name,
                col: at,
                count,
            },
            (false, false) => DeleteCols {
                sheet_name,
                col: at,
                count,
            },
        };
        apply(&id, op);
        let expected = if expected == "#REF!" {
            expected.to_string()
        } else {
            format!("'North''s Desk'!{expected}")
        };
        let check = |id: &str, range: &str| {
            let actual = names(id);
            assert_eq!(
                actual,
                [
                    ("Alias".into(), range.into(), None),
                    ("Amount".into(), range.into(), None),
                    ("Amount".into(), range.into(), Some("Calc".into())),
                ],
                "rows={rows} insert={insert} at={at} count={count}"
            );
        };
        check(&id, &expected);
        undo(&id).unwrap();
        check(&id, original);
        super::apply::redo(&id).unwrap();
        check(&id, &expected);
        let mut current = id;
        for round in 0..2 {
            let saved = trial.path().join(format!("round-{round}.xlsx"));
            export_model_xlsx(&current, None, &saved, false).unwrap();
            evict_session(&current);
            current = import(trial.path(), &saved);
            check(&current, &expected);
        }
        evict_session(&current);
    }
}

#[test]
fn saved_total_matches_direct_sum_on_a_fresh_import() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.xlsx");
    let mut workbook = Workbook::new();
    let rows = workbook.add_worksheet().set_name("Rows").unwrap();
    for (r, value) in [1, 2, 4, 8].into_iter().enumerate() {
        rows.write_number(r as u32, 0, value).unwrap();
    }
    let sums = workbook.add_worksheet().set_name("Calc").unwrap();
    for (r, formula) in ["=SUM(Total)", "=SUM(Rows!$A$1:$A$3)"]
        .into_iter()
        .enumerate()
    {
        sums.write_formula(r as u32, 0, Formula::new(formula).set_result("7"))
            .unwrap();
    }
    workbook.define_name("Total", "=Rows!$A$1:$A$3").unwrap();
    workbook.save(&source).unwrap();
    let original = std::fs::read(&source).unwrap();
    let id = import(dir.path(), &source);
    assert_eq!(displays(&id), ["7", "7"]);
    apply(
        &id,
        SpreadsheetModelOperation::DeleteRows {
            sheet_name: "Rows".into(),
            row: 3,
            count: 1,
        },
    );
    assert_eq!(displays(&id), ["3", "3"]);
    let saved = dir.path().join("saved.xlsx");
    std::fs::write(&saved, b"existing destination").unwrap();
    assert!(export_model_xlsx(&id, None, &saved, false).is_err());
    assert_eq!(std::fs::read(&saved).unwrap(), b"existing destination");
    assert_eq!(std::fs::read(&source).unwrap(), original);
    let saved = dir.path().join("new.xlsx");
    export_model_xlsx(&id, None, &saved, false).unwrap();
    assert!(
        workbook_xml(&saved).contains(r#"<definedName name="Total">Rows!$A$1:$A$2</definedName>"#)
    );
    assert_eq!(
        &cached_calc_column(&saved)[..2],
        &[Data::Float(3.0), Data::Float(3.0)]
    );
    evict_session(&id);
    let fresh = import(dir.path(), &saved);
    assert_ne!(fresh, id);
    assert_eq!(displays(&fresh), ["3", "3"]);
    evict_session(&fresh);
}
