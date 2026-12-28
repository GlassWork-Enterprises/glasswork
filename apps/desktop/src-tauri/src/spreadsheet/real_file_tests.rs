//! Real-file round trips through the app's own path: streaming import,
//! op-ledger batches, the UI's export. Ignored by default because the
//! workbooks are local files; run with
//! `GLASSWORK_REAL_XLSX_PLAN=<plan.json> cargo test --lib real_file -- --ignored`.
//!
//! The plan is `{"source", "outDir", "label", "batches": [[op, ...], ...],
//! "reimportBatches"?: [[op, ...], ...], "omitCells"?: true}`; ops use the
//! operation wire shape. `omitCells` leaves the projected cells out of the
//! report, for a memory measurement: holding every cell of a large workbook
//! as JSON costs more than the workbook does.
//! An `.xls` source is first converted to XLSX, as opening one in the app does.
//! The test writes `<label>_export.xlsx` (and `<label>_reexport.xlsx` when
//! `reimportBatches` is present) plus `<label>_report.json` holding each
//! export message, the agent's `artifact_verify` of each export against the
//! file it came from, and every projected cell, for an outside checker.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use serde_json::{json, Value};

use crate::agent::artifact_verify_tool::ArtifactVerifyTool;
use crate::agent::tools::Tool;
use crate::security::sandbox::FileSandbox;
use crate::spreadsheet::operation::SpreadsheetOperationContext;
use crate::spreadsheet::ops::SpreadsheetModelOperation;
use crate::spreadsheet::{import_spreadsheet_file_streaming, SpreadsheetFileImportRequest};
use crate::storage::spreadsheet_model;

fn import(source: &Path, model_root: &Path, title: &str) -> String {
    let created = import_spreadsheet_file_streaming(
        SpreadsheetFileImportRequest {
            model_root,
            path: source,
            project_id: None,
            session_id: None,
            title: title.to_string(),
        },
        &SpreadsheetOperationContext::default(),
    )
    .expect("streaming import")
    .expect("xlsx takes the streaming import");
    crate::spreadsheet::warm_session(&created.model_id).expect("warm session");
    created.model_id
}

fn apply(model_id: &str, batches: Option<&Value>) -> Vec<Value> {
    let mut receipts = Vec::new();
    for batch in batches.and_then(Value::as_array).into_iter().flatten() {
        let operations: Vec<SpreadsheetModelOperation> =
            serde_json::from_value(batch.clone()).expect("plan batch parses as operations");
        let started = Instant::now();
        let outcome = crate::spreadsheet::apply_operations(model_id, "agent", operations);
        let ms = started.elapsed().as_millis();
        receipts.push(match outcome {
            Ok(outcome) => json!({"ok": true, "sequence": outcome.sequence, "ms": ms}),
            Err(error) => json!({"ok": false, "error": error.to_string(), "ms": ms}),
        });
    }
    receipts
}

/// The UI's Export XLSX path. A rebuild that needs consent is reported,
/// then confirmed, so the checker sees the file either way.
fn export(model_id: &str, path: &Path) -> Value {
    let request = |confirm_rebuild| crate::ArtifactModeExportRequest {
        kind: "spreadsheet".to_string(),
        title: "real-file".to_string(),
        format: "xlsx".to_string(),
        export_id: None,
        model_id: Some(model_id.to_string()),
        snapshot_id: None,
        source_path: None,
        sheet_name: None,
        body_text: None,
        columns: Vec::new(),
        rows: Vec::new(),
        confirm_rebuild,
        save_in_place: false,
    };
    let started = Instant::now();
    let mut receipt = match crate::export_artifact_mode_to_path(path, request(false)) {
        Ok((_, message)) => json!({"message": message}),
        Err(refusal) => {
            let confirmed = crate::export_artifact_mode_to_path(path, request(true));
            json!({"refusal": refusal, "confirmed": confirmed.map(|(_, message)| message)})
        }
    };
    receipt["ms"] = json!(started.elapsed().as_millis());
    receipt
}

/// The check the Workbench prompt prescribes after an edit: verify the
/// export against the file it was made from.
async fn verify(export: &Path, baseline: &Path) -> Value {
    let tool =
        ArtifactVerifyTool::with_cwd(Arc::new(parking_lot::Mutex::new(FileSandbox::new())), None);
    let result = tool
        .execute(json!({"path": export, "baselinePath": baseline}))
        .await;
    match result.output {
        Some(output) if result.success => serde_json::from_str(&output).unwrap_or(json!(output)),
        _ => json!({"toolError": result.error}),
    }
}

/// Every projected cell, read in pages because `query_model` caps a result;
/// only their number when the plan omits them.
fn cells(model_id: &str, omit: bool) -> Value {
    const PAGE: usize = 5000;
    if omit {
        let count = spreadsheet_model::query_model(model_id, "SELECT COUNT(*) FROM cells", 1)
            .expect("count projected cells");
        return json!({"omitted": true, "count": count.rows[0][0]});
    }
    let mut rows = Vec::new();
    loop {
        let page = spreadsheet_model::query_model(
            model_id,
            &format!(
                "SELECT sheet_name, cell_ref, display_value, value_json, value_type, formula, \
                 number_format FROM cells ORDER BY sheet_name, row_index, column_index \
                 LIMIT {PAGE} OFFSET {}",
                rows.len()
            ),
            PAGE,
        )
        .expect("query projected cells");
        let done = page.rows.len() < PAGE;
        rows.extend(page.rows);
        if done {
            return json!({"columns": page.columns, "rows": rows});
        }
    }
}

#[tokio::test]
#[ignore = "needs GLASSWORK_REAL_XLSX_PLAN pointing at a local plan file"]
async fn real_file_edit_and_export() {
    // `--ignored` runs every ignored test; without a plan this one has
    // nothing to check.
    let Ok(plan_path) = std::env::var("GLASSWORK_REAL_XLSX_PLAN") else {
        eprintln!("GLASSWORK_REAL_XLSX_PLAN is not set: skipping the real-file round trip");
        return;
    };
    let _ =
        crate::storage::db::init_with_connection(rusqlite::Connection::open_in_memory().unwrap());
    let plan: Value = serde_json::from_str(&std::fs::read_to_string(plan_path).unwrap()).unwrap();
    let source = PathBuf::from(plan["source"].as_str().expect("plan.source"));
    let out_dir = PathBuf::from(plan["outDir"].as_str().expect("plan.outDir"));
    let label = plan["label"].as_str().expect("plan.label");
    let omit_cells = plan["omitCells"].as_bool().unwrap_or(false);
    let models = tempfile::tempdir().unwrap();

    let source = if source.extension().is_some_and(|ext| ext == "xls") {
        crate::artifact_import::convert_legacy_xls_to_xlsx(
            models.path(),
            &source,
            &SpreadsheetOperationContext::default(),
            |_| Ok(()),
        )
        .expect("convert XLS")
        .path
    } else {
        source
    };
    let started = Instant::now();
    let model_id = import(&source, models.path(), label);
    let import_ms = started.elapsed().as_millis();
    let receipts = apply(&model_id, plan.get("batches"));
    let export_path = out_dir.join(format!("{label}_export.xlsx"));
    let mut report = json!({
        "importMs": import_ms,
        "batches": receipts,
        "export": export(&model_id, &export_path),
        "verify": verify(&export_path, &source).await,
        "cells": cells(&model_id, omit_cells),
    });
    if plan.get("reimportBatches").is_some() && export_path.is_file() {
        let model_id = import(&export_path, models.path(), &format!("{label} again"));
        report["reimportBatches"] = json!(apply(&model_id, plan.get("reimportBatches")));
        let reexport_path = out_dir.join(format!("{label}_reexport.xlsx"));
        report["reexport"] = export(&model_id, &reexport_path);
        report["reexportVerify"] = verify(&reexport_path, &export_path).await;
        report["reexportCells"] = cells(&model_id, omit_cells);
    }
    std::fs::write(
        out_dir.join(format!("{label}_report.json")),
        serde_json::to_string_pretty(&report).unwrap(),
    )
    .unwrap();
}
