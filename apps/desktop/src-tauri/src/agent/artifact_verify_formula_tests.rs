//! Regression coverage for artifact_verify's formula-cell listing, driving
//! the public `ArtifactVerifyTool` end-to-end instead of private helpers.
//!
//! The fixed bug: `extract_formula_cells` paired each
//! `<f>` formula with the wrong cell ref. Its original single regex let the
//! lazy gap between the cell open tag and `<f>` walk across `</c>`
//! boundaries, so the leftmost match started at the FIRST cell in the sheet
//! XML (A1, no formula) and captured the formula from a later cell (D3). A
//! verify run reported "A1 has SUM(D2)" for a workbook whose only formula
//! sits at D3 — this test pins the correct attribution.

use super::artifact_verify_tool::ArtifactVerifyTool;
use super::tools::Tool;
use crate::security::sandbox::FileSandbox;
use parking_lot::Mutex;
use rust_xlsxwriter::Workbook;
use std::sync::Arc;
use tempfile::tempdir;

/// The listing must name the cell that actually holds the formula (D3),
/// not an earlier formula-less cell (A1).
#[tokio::test]
async fn artifact_verify_lists_formulas_against_their_own_cells() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("formula_at_d3.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Sheet1").unwrap();
    // A1 holds plain text so a cell WITHOUT a formula precedes the formula
    // cell in the sheet XML — the exact shape that trips the regex.
    sheet.write_string(0, 0, "Label").unwrap();
    sheet.write_number(1, 3, 5.0).unwrap(); // D2
    sheet.write_formula(2, 3, "=SUM(D2)").unwrap(); // D3 — the only formula
    workbook.save(&path).unwrap();

    let tool = ArtifactVerifyTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
    let result = tool
        .execute(serde_json::json!({ "path": path.to_string_lossy() }))
        .await;
    assert!(result.success, "verify failed: {:?}", result.error);
    let value: serde_json::Value = serde_json::from_str(&result.output.unwrap()).unwrap();

    let sheets = value["structure"]["sheets"]
        .as_array()
        .expect("structure.sheets array");
    let sheet = sheets
        .iter()
        .find(|entry| entry["name"] == "Sheet1")
        .expect("Sheet1 entry");
    let cells = sheet["formulaCells"]
        .as_array()
        .expect("formulaCells array");
    assert_eq!(
        cells.len(),
        1,
        "workbook has exactly one formula: {cells:?}"
    );
    assert_eq!(
        cells[0]["cell"], "D3",
        "the SUM(D2) formula lives at D3, but the listing said {}",
        cells[0]["cell"]
    );
    let formula = cells[0]["formula"].as_str().unwrap_or_default();
    assert!(
        formula.contains("SUM(D2)"),
        "formula text should be SUM(D2), got {formula:?}"
    );
}

/// A self-closing styled-empty cell (`<c r="A1" s="1"/>`) has no `</c>`, so
/// a bounding regex that only recognizes the bodied form absorbs the NEXT
/// cell's body and misattributes its formula. GlassWork's own zip surgery
/// emits exactly this shape for styled empty cells (AutoColor on blanks),
/// so the listing must attribute the formula to B1, not A1.
#[tokio::test]
async fn artifact_verify_handles_self_closing_cells_before_formulas() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("self_closing_before_formula.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Sheet1").unwrap();
    // A blank-but-formatted A1 serializes as a self-closing cell; the only
    // formula sits right after it in the same row.
    let bold = rust_xlsxwriter::Format::new().set_bold();
    sheet.write_blank(0, 0, &bold).unwrap(); // A1: <c r="A1" s="1"/>
    sheet.write_formula(0, 1, "=SUM(1,2)").unwrap(); // B1 — the only formula
    workbook.save(&path).unwrap();

    let tool = ArtifactVerifyTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
    let result = tool
        .execute(serde_json::json!({ "path": path.to_string_lossy() }))
        .await;
    assert!(result.success, "verify failed: {:?}", result.error);
    let value: serde_json::Value = serde_json::from_str(&result.output.unwrap()).unwrap();

    let sheets = value["structure"]["sheets"]
        .as_array()
        .expect("structure.sheets array");
    let sheet = sheets
        .iter()
        .find(|entry| entry["name"] == "Sheet1")
        .expect("Sheet1 entry");
    let cells = sheet["formulaCells"]
        .as_array()
        .expect("formulaCells array");
    assert_eq!(
        cells.len(),
        1,
        "workbook has exactly one formula: {cells:?}"
    );
    assert_eq!(
        cells[0]["cell"], "B1",
        "the SUM(1,2) formula lives at B1, but the listing said {}",
        cells[0]["cell"]
    );
}

/// A workbook can open and contain the expected revenue while having lost
/// every formula cache and an opaque chart. Verification must reject that
/// result, and must distinguish preexisting errors from newly introduced ones.
#[tokio::test]
async fn artifact_verify_baseline_detects_writer_regressions() {
    use std::collections::BTreeMap;
    let dir = tempdir().unwrap();
    let baseline = dir.path().join("baseline.xlsx");
    let output = dir.path().join("output.xlsx");
    let mut workbook = Workbook::new();
    workbook
        .add_worksheet()
        .set_name("Model")
        .unwrap()
        .write_formula(0, 0, rust_xlsxwriter::Formula::new("=1+2").set_result("3"))
        .unwrap();
    workbook.save(&baseline).unwrap();
    std::fs::copy(&baseline, &output).unwrap();
    let original_sheet = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><f>1+2</f><v>3</v></c><c r="B1" t="str"><f>IF(1,"",0)</f><v/></c><c r="C1" t="e"><f>1/0</f><v>#DIV/0!</v></c></row></sheetData></worksheet>"#;
    crate::ooxml::rewrite_zip_with_replacements(&baseline, &baseline, BTreeMap::from([
        ("xl/worksheets/sheet1.xml".into(), original_sheet.as_bytes().to_vec()),
        ("xl/charts/chartEx1.xml".into(), br#"<cx:chartSpace xmlns:cx="http://schemas.microsoft.com/office/drawing/2014/chartex"/>"#.to_vec()),
    ])).unwrap();
    let tool = ArtifactVerifyTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
    let clean = tool
        .execute(serde_json::json!({"path": baseline, "baselinePath": baseline}))
        .await;
    assert!(clean.success, "{:?}", clean.error);
    let clean: serde_json::Value = serde_json::from_str(&clean.output.unwrap()).unwrap();
    assert_eq!(clean["ok"], true, "{clean}");
    // The chartEx part here has no drawing placement: it is a retained
    // part (and its loss is reported below), not a chart a reader sees.
    assert_eq!(clean["structure"]["integrity"]["extendedChartCount"], 0);
    assert_eq!(clean["structure"]["integrity"]["preservedPartCount"], 1);
    assert_eq!(
        clean["structure"]["integrity"]["emptyStringFormulaCacheCount"],
        1
    );
    let broken_sheet = original_sheet.replace("<v>3</v>", "<v/>").replace(
        "t=\"str\"><f>IF(1,\"\",0)</f><v/>",
        "t=\"e\"><f>IF(1,\"\",0)</f><v>#NAME?</v>",
    );
    crate::ooxml::rewrite_zip_with_replacements(
        &output,
        &output,
        BTreeMap::from([("xl/worksheets/sheet1.xml".into(), broken_sheet.into_bytes())]),
    )
    .unwrap();
    let result = tool
        .execute(serde_json::json!({"path": output, "baselinePath": baseline}))
        .await;
    assert!(result.success, "{:?}", result.error);
    let value: serde_json::Value = serde_json::from_str(&result.output.unwrap()).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["preservation"]["lostFormulaCacheCount"], 1);
    assert_eq!(value["preservation"]["newCachedErrorCount"], 1);
    assert_eq!(
        value["preservation"]["droppedParts"][0],
        "xl/charts/chartEx1.xml"
    );
    let without_baseline = tool.execute(serde_json::json!({"path": output})).await;
    let value: serde_json::Value = serde_json::from_str(&without_baseline.output.unwrap()).unwrap();
    assert_eq!(
        value["ok"], false,
        "missing numeric cache must not pass without a baseline either"
    );
}

/// The verify the Workbench prompt prescribes after a historical update:
/// edit an input, export, verify against the original. Recalculated
/// dependents are what a correct edit produces, so they pass with review
/// evidence; a result that became text fails and is in the samples, and
/// text that became a number again is a fill that passes.
#[tokio::test]
async fn baseline_verify_passes_a_recalculating_edit_and_fails_a_number_that_became_text() {
    use rust_xlsxwriter::Formula;
    let _ =
        crate::storage::db::init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
    let dir = tempdir().unwrap();
    let source = dir.path().join("model.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet().set_name("Model").unwrap();
    sheet.write_number(0, 1, 10.0).unwrap(); // B1, the input
    sheet
        .write_formula(0, 0, Formula::new("=B1*2").set_result("20"))
        .unwrap(); // A1
    sheet
        .write_formula(
            1,
            0,
            Formula::new("=IF(B1>15,\"High\",B1)").set_result("10"),
        )
        .unwrap(); // A2
    workbook.save(&source).unwrap();
    let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
        crate::spreadsheet::SpreadsheetFileImportRequest {
            model_root: &dir.path().join("models"),
            path: &source,
            project_id: None,
            session_id: None,
            title: "Baseline recalculation".into(),
        },
        &crate::spreadsheet::operation::SpreadsheetOperationContext::default(),
    )
    .unwrap()
    .unwrap();
    let recalculated = edit_export_verify(
        &imported.model_id,
        &source,
        12.0,
        &dir.path().join("model_v02.xlsx"),
    )
    .await;
    assert_eq!(recalculated["ok"], true, "{recalculated}");
    assert_eq!(recalculated["preservation"]["ok"], true);
    assert_eq!(recalculated["preservation"]["reviewRequired"], true);
    assert_eq!(recalculated["preservation"]["changedFormulaCacheCount"], 2);
    assert_eq!(
        recalculated["preservation"]["changedFormulaCacheTypeCount"],
        0
    );
    assert!(
        recalculated["guidance"]
            .as_str()
            .is_some_and(|text| text.starts_with("Every required check passed")),
        "{recalculated}"
    );
    // The recalculation guidance is for a passing verify only: a required
    // probe that fails on the same file keeps the failure guidance.
    let tool = ArtifactVerifyTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
    let result = tool
        .execute(serde_json::json!({
            "path": dir.path().join("model_v02.xlsx"),
            "baselinePath": source,
            "expectedText": ["Not in this workbook"],
        }))
        .await;
    let missing_probe: serde_json::Value = serde_json::from_str(&result.output.unwrap()).unwrap();
    assert_eq!(missing_probe["ok"], false, "{missing_probe}");
    assert_eq!(missing_probe["preservation"]["reviewRequired"], true);
    assert!(
        missing_probe["guidance"]
            .as_str()
            .is_some_and(|text| text.starts_with("A required verification check failed")),
        "{missing_probe}"
    );

    let flipped = edit_export_verify(
        &imported.model_id,
        &source,
        20.0,
        &dir.path().join("model_v03.xlsx"),
    )
    .await;
    assert_eq!(flipped["ok"], false, "{flipped}");
    assert_eq!(flipped["preservation"]["changedFormulaCacheTypeCount"], 1);
    let first = &flipped["preservation"]["changedFormulaCaches"][0];
    assert_eq!(first["cell"], "A2", "{flipped}");
    assert_eq!(first["before"]["type"], "n");
    assert_eq!(first["after"]["type"], "str");
    assert!(flipped["guidance"]
        .as_str()
        .is_some_and(|text| text.starts_with("A required verification check failed")));

    // The reverse is a fill: against the export that shows "High", an input
    // that brings A2 back to a number passes with review evidence.
    let filled = edit_export_verify(
        &imported.model_id,
        &dir.path().join("model_v03.xlsx"),
        12.0,
        &dir.path().join("model_v04.xlsx"),
    )
    .await;
    assert_eq!(filled["ok"], true, "{filled}");
    assert_eq!(filled["preservation"]["changedFormulaCacheTypeCount"], 1);
    assert_eq!(filled["preservation"]["changedToTextFormulaCacheCount"], 0);
    assert_eq!(filled["preservation"]["reviewRequired"], true);
    crate::spreadsheet::evict_session(&imported.model_id);
}

/// Set the input B1, export the model, and verify the export against the
/// original workbook through the public tool.
async fn edit_export_verify(
    model_id: &str,
    baseline: &std::path::Path,
    input: f64,
    output: &std::path::Path,
) -> serde_json::Value {
    use crate::spreadsheet::ops::{SpreadsheetCellEdit, SpreadsheetModelOperation};
    crate::spreadsheet::apply_operations(
        model_id,
        "user",
        vec![SpreadsheetModelOperation::SetCells {
            sheet_name: "Model".into(),
            cells: vec![SpreadsheetCellEdit {
                cached_value_type: None,
                cell_ref: "B1".into(),
                value: Some(serde_json::json!(input)),
                formula: None,
                number_format: None,
            }],
        }],
    )
    .unwrap();
    crate::spreadsheet::export_model_xlsx(model_id, None, output, false).unwrap();
    let tool = ArtifactVerifyTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
    let result = tool
        .execute(serde_json::json!({"path": output, "baselinePath": baseline}))
        .await;
    assert!(result.success, "{:?}", result.error);
    serde_json::from_str(&result.output.unwrap()).unwrap()
}

/// Deleting a row, inserting a column and renaming a sheet move cells, and
/// verifying the export against the original compared them by address: the
/// shifted last rows read as removed formulas and the renamed sheet as
/// missing, so a correct edit failed and the agent was told to fix it. The
/// export now records where the original's cells went, and verify follows
/// that record when the baseline is that original.
#[tokio::test]
async fn baseline_verify_follows_cells_a_structural_edit_moved() {
    use crate::spreadsheet::ops::SpreadsheetModelOperation;
    use rust_xlsxwriter::Formula;
    let _ =
        crate::storage::db::init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
    let dir = tempdir().unwrap();
    let source = dir.path().join("bookings.xlsx");
    let mut workbook = Workbook::new();
    let bookings = workbook.add_worksheet().set_name("Bookings").unwrap();
    bookings.write_string(0, 0, "Player").unwrap();
    for row in 1..=5u32 {
        let minutes = f64::from(row * 30);
        bookings.write_string(row, 0, format!("P{row}")).unwrap();
        bookings.write_number(row, 1, minutes).unwrap();
        bookings
            .write_formula(
                row,
                2,
                Formula::new(format!("=B{}/60", row + 1)).set_result((minutes / 60.0).to_string()),
            )
            .unwrap();
    }
    bookings
        .write_formula(7, 2, Formula::new("=SUM(C2:C6)").set_result("7.5"))
        .unwrap(); // C8
    let rates = workbook.add_worksheet().set_name("Rates").unwrap();
    rates.write_number(0, 1, 65.0).unwrap();
    rates
        .write_formula(0, 2, Formula::new("=B1*2").set_result("130"))
        .unwrap();
    workbook.save(&source).unwrap();
    let imported = crate::spreadsheet::import_spreadsheet_file_streaming(
        crate::spreadsheet::SpreadsheetFileImportRequest {
            model_root: &dir.path().join("models"),
            path: &source,
            project_id: None,
            session_id: None,
            title: "Structural verify".into(),
        },
        &crate::spreadsheet::operation::SpreadsheetOperationContext::default(),
    )
    .unwrap()
    .unwrap();
    crate::spreadsheet::apply_operations(
        &imported.model_id,
        "agent",
        vec![
            SpreadsheetModelOperation::DeleteRows {
                sheet_name: "Bookings".into(),
                row: 3,
                count: 1,
            },
            SpreadsheetModelOperation::InsertCols {
                sheet_name: "Bookings".into(),
                col: 2,
                count: 1,
            },
            SpreadsheetModelOperation::RenameSheet {
                old: "Rates".into(),
                new: "Rate card".into(),
            },
        ],
    )
    .unwrap();
    let export = dir.path().join("bookings_v02.xlsx");
    let message =
        crate::spreadsheet::export_model_xlsx(&imported.model_id, None, &export, false).unwrap();
    assert!(message.contains("Lossless in-place export"), "{message}");
    let tool = ArtifactVerifyTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);
    let verify = |baseline: std::path::PathBuf| {
        let tool = &tool;
        let export = &export;
        async move {
            let result = tool
                .execute(serde_json::json!({"path": export, "baselinePath": baseline}))
                .await;
            assert!(result.success, "{:?}", result.error);
            serde_json::from_str::<serde_json::Value>(&result.output.unwrap()).unwrap()
        }
    };

    let value = verify(source.clone()).await;
    let preservation = &value["preservation"];
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(preservation["structuralMapping"], "applied", "{value}");
    assert_eq!(preservation["removedFormulaCount"], 0, "{value}");
    assert_eq!(preservation["missingSheetCount"], 0, "{value}");
    // Row 3 held P2, 60 and its formula; nothing else was deleted.
    let deleted: Vec<&str> = preservation["structurallyDeleted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|cell| cell["cell"].as_str().unwrap())
        .collect();
    assert_eq!(deleted, ["A3", "B3", "C3"], "{value}");
    assert_eq!(preservation["reviewRequired"], true);
    // Only the total changed: every moved input and formula matches itself.
    assert_eq!(preservation["changedScalarCount"], 0, "{value}");
    assert_eq!(preservation["changedFormulaCacheCount"], 1, "{value}");
    let total = &preservation["changedFormulaCaches"][0];
    assert_eq!(
        (&total["sheet"], &total["cell"], &total["after"]["value"]),
        (&"Bookings".into(), &"D7".into(), &"6.5".into()),
        "{value}"
    );

    // Against any other file the record does not apply: cells are compared
    // at their own addresses, and the moves read as damage, as before.
    let other = dir.path().join("bookings_copy.xlsx");
    let app = {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&source).unwrap()).unwrap();
        crate::ooxml::zip_text(&mut archive, "docProps/app.xml").unwrap()
    };
    crate::ooxml::rewrite_zip_with_replacements(
        &source,
        &other,
        std::collections::BTreeMap::from([(
            "docProps/app.xml".into(),
            format!("{app}<!-- a copy -->").into_bytes(),
        )]),
    )
    .unwrap();
    let value = verify(other).await;
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(
        value["preservation"]["structuralMapping"],
        "baseline_not_source"
    );
    assert_eq!(value["preservation"]["missingSheets"][0], "Rates");
    crate::spreadsheet::evict_session(&imported.model_id);
}
