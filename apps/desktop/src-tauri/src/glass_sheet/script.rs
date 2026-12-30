//! Workmate code-panel Python scripts (Track M v0) — the Excel-macro
//! analogue for spreadsheet models.
//!
//! Flow per run:
//!
//! 1. dump the active sheet's occupied cells to a temp workspace as JSON
//!    (bounded: refuses sheets above `SCRIPT_MAX_DUMP_CELLS`),
//! 2. run the user's code through the agent's existing `PythonTool`
//!    (same interpreter discovery, timeout, and trust model — no second
//!    runtime) with the bundled `glasswork_sheet` prelude importable,
//! 3. the prelude prints collected edits as ONE JSON sentinel line at
//!    exit; Rust parses it, guards the model scope, and applies ONE
//!    `SetCells` batch through the op ledger as actor "script" — undo and
//!    `cells_updated` events come for free from the apply path.
//!
//! stdout (minus the sentinel) and any Python traceback surface to the
//! panel verbatim; a failed script applies nothing.

use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::agent::python_tool::PythonTool;
use crate::agent::tools::Tool;
use crate::spreadsheet::a1::{column_label_one_based, parse_cell_ref};
use crate::spreadsheet::ops::{SpreadsheetCellEdit, SpreadsheetModelOperation};
use crate::spreadsheet::{apply_operations, SpreadsheetApplyOutcome};
use crate::storage::spreadsheet_model::{get_model_record, open_duckdb};
use duckdb::params as duck_params;

/// Ledger actor for script-originated batches; asserted in tests so panel
/// edits stay attributable next to "user" and "agent".
pub const SCRIPT_ACTOR: &str = "script";

/// Must match `_SENTINEL` in `glasswork_sheet.py`.
pub const SCRIPT_SENTINEL_PREFIX: &str = "__GLASSWORK_SHEET_EDITS__:";

/// Occupied-cell cap for the sheet dump AND the returned edit batch. A
/// 200k-cell dump is already tens of MB of JSON; anything larger needs the
/// agent path, not the panel.
pub const SCRIPT_MAX_CELLS: usize = 200_000;

/// Must match `_CONTEXT_FILENAME` in `glasswork_sheet.py`.
const CONTEXT_FILENAME: &str = "glasswork_sheet_context.json";
const PRELUDE_FILENAME: &str = "glasswork_sheet.py";
const USER_SCRIPT_FILENAME: &str = "_workmate_script.py";
const PRELUDE_SOURCE: &str = include_str!("glasswork_sheet.py");

/// The prelude import comes first so its exit sentinel is registered even
/// when the user script never imports `glasswork_sheet`; `runpy` keeps the
/// user code in its own `__main__` namespace with real tracebacks pointing
/// at `_workmate_script.py`.
const DRIVER_SOURCE: &str = "import glasswork_sheet\nimport runpy\nrunpy.run_path(\"_workmate_script.py\", run_name=\"__main__\")\n";

/// Result of one panel script run. `apply` is present only when the script
/// exited successfully and produced at least one edit.
#[derive(Debug)]
pub struct ScriptRunOutcome {
    /// Script stdout with the sentinel line removed.
    pub stdout: String,
    /// Python traceback / apply failure, verbatim for the output box.
    pub error: Option<String>,
    /// Number of edits the script collected (0 when it errored).
    pub edit_count: usize,
    pub apply: Option<SpreadsheetApplyOutcome>,
}

/// JSON payload printed by the prelude's sentinel line.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptEditsPayload {
    pub model_id: String,
    pub sheet_name: String,
    #[serde(default)]
    pub edits: Vec<ScriptEdit>,
}

#[derive(Debug, Deserialize)]
pub struct ScriptEdit {
    #[serde(rename = "ref")]
    pub cell_ref: String,
    /// `Null` clears the cell; strings starting with `=` are formulas.
    #[serde(default)]
    pub value: Value,
}

/// Split script stdout into (stdout without sentinel lines, last sentinel
/// payload). The last sentinel wins: the prelude prints exactly one at
/// exit, after anything the user code printed.
pub fn split_sentinel(stdout: &str) -> (String, Option<&str>) {
    let mut kept: Vec<&str> = Vec::new();
    let mut payload = None;
    for line in stdout.lines() {
        match line.trim().strip_prefix(SCRIPT_SENTINEL_PREFIX) {
            Some(rest) => payload = Some(rest),
            None => kept.push(line),
        }
    }
    (kept.join("\n").trim().to_string(), payload)
}

/// Turn a sentinel payload into ONE `SetCells` operation, enforcing the
/// scope guard: a payload may only target the model (and dump sheet) the
/// panel launched the script for.
pub fn edits_to_operation(
    payload: &ScriptEditsPayload,
    expected_model_id: &str,
    expected_sheet_name: &str,
) -> Result<Option<SpreadsheetModelOperation>, String> {
    if payload.model_id != expected_model_id {
        return Err(format!(
            "Script edits target model '{}' but this panel is bound to model '{}'.",
            payload.model_id, expected_model_id
        ));
    }
    if payload.sheet_name != expected_sheet_name {
        return Err(format!(
            "Script edits target sheet '{}' but the dump was taken from sheet '{}'.",
            payload.sheet_name, expected_sheet_name
        ));
    }
    if payload.edits.len() > SCRIPT_MAX_CELLS {
        return Err(format!(
            "Script produced {} edits; the panel caps a batch at {SCRIPT_MAX_CELLS}.",
            payload.edits.len()
        ));
    }
    if payload.edits.is_empty() {
        return Ok(None);
    }
    let cells = payload
        .edits
        .iter()
        .map(|edit| {
            let (col, row) = parse_cell_ref(&edit.cell_ref)
                .ok_or_else(|| format!("Script produced an invalid cell ref: {}", edit.cell_ref))?;
            let cell_ref = format!("{}{row}", column_label_one_based(col));
            Ok(match &edit.value {
                Value::Null => SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref,
                    value: None,
                    formula: None,
                    number_format: None,
                },
                Value::String(text) if text.starts_with('=') => SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref,
                    value: None,
                    formula: Some(text.clone()),
                    number_format: None,
                },
                other @ (Value::String(_) | Value::Number(_) | Value::Bool(_)) => {
                    SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref,
                        value: Some(other.clone()),
                        formula: None,
                        number_format: None,
                    }
                }
                other => {
                    return Err(format!(
                        "Script produced an unsupported value for {cell_ref}: {other}"
                    ))
                }
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Some(SpreadsheetModelOperation::SetCells {
        sheet_name: payload.sheet_name.clone(),
        cells,
    }))
}

/// The active sheet's occupied cells, serialized for the prelude.
#[derive(Debug)]
pub struct SheetDump {
    pub ledger_seq: i64,
    pub snapshot_id: String,
    pub sheet_name: String,
    /// `{"modelId", "sheetName", "cells": {"A1": value, ...}}`
    pub context_json: String,
}

/// Dump the named sheet (or the model's first sheet) from the committed
/// DuckDB projection. Cell values prefer the typed `value_json` and fall
/// back to the display string for legacy rows.
pub fn dump_sheet(model_id: &str, sheet_name: Option<&str>) -> Result<SheetDump, String> {
    let workbook_owner = crate::storage::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    let stringify = |error: Box<dyn std::error::Error + Send + Sync>| error.to_string();
    let record = get_model_record(model_id).map_err(stringify)?;
    let conn = open_duckdb(&record.duckdb_path).map_err(stringify)?;
    let conn = conn.lock();

    let mut sheets_stmt = conn
        .prepare("SELECT id, name FROM sheets WHERE model_id = ?1 ORDER BY sheet_index")
        .map_err(|error| error.to_string())?;
    let mut sheet_rows = sheets_stmt
        .query(duck_params![record.model_id.as_str()])
        .map_err(|error| error.to_string())?;
    let mut sheets: Vec<(String, String)> = Vec::new();
    while let Some(row) = sheet_rows.next().map_err(|error| error.to_string())? {
        sheets.push((
            row.get(0).map_err(|error| error.to_string())?,
            row.get(1).map_err(|error| error.to_string())?,
        ));
    }
    let (sheet_id, resolved_name) = match sheet_name {
        Some(name) => sheets
            .iter()
            .find(|(_, candidate)| candidate == name)
            .cloned()
            .ok_or_else(|| format!("Sheet '{name}' was not found in this model."))?,
        None => sheets
            .first()
            .cloned()
            .ok_or_else(|| "Model has no sheets.".to_string())?,
    };

    let cell_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cells WHERE model_id = ?1 AND sheet_id = ?2",
            duck_params![record.model_id.as_str(), sheet_id.as_str()],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    ensure_cell_budget(cell_count.max(0) as usize, &resolved_name)?;

    let mut cells_stmt = conn
        .prepare(
            "SELECT cell_ref, value_json, COALESCE(display_value, '')
             FROM cells
             WHERE model_id = ?1 AND sheet_id = ?2
             ORDER BY row_index, column_index",
        )
        .map_err(|error| error.to_string())?;
    let mut rows = cells_stmt
        .query(duck_params![record.model_id.as_str(), sheet_id.as_str()])
        .map_err(|error| error.to_string())?;
    let mut cells = serde_json::Map::new();
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let cell_ref: String = row.get(0).map_err(|error| error.to_string())?;
        let value_json: Option<String> = row.get(1).map_err(|error| error.to_string())?;
        let display: String = row.get(2).map_err(|error| error.to_string())?;
        let value = value_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .filter(|value| !value.is_null())
            .unwrap_or(Value::String(display));
        cells.insert(cell_ref, value);
    }

    let context_json = serde_json::json!({
        "modelId": record.model_id,
        "sheetName": resolved_name,
        "cells": Value::Object(cells),
    })
    .to_string();
    Ok(SheetDump {
        ledger_seq: crate::storage::spreadsheet_model::served_ledger_sequence(
            &conn,
            &record.model_id,
        )
        .map_err(stringify)?,
        snapshot_id: record
            .active_snapshot_id
            .ok_or("Sheet has no readable snapshotId")?,
        sheet_name: resolved_name,
        context_json,
    })
}

/// Refuse dumps above the panel's cell budget with an actionable message.
pub fn ensure_cell_budget(cell_count: usize, sheet_name: &str) -> Result<(), String> {
    if cell_count > SCRIPT_MAX_CELLS {
        return Err(format!(
            "Sheet '{sheet_name}' has {cell_count} occupied cells; the script panel caps \
             dumps at {SCRIPT_MAX_CELLS}. Use the agent for sheets this large."
        ));
    }
    Ok(())
}

/// Run one panel script end to end. Errors returned as `Err` are host
/// faults (dump/workspace/parse failures); script faults (tracebacks,
/// rejected applies) come back inside the outcome for the output box.
pub async fn run_script(
    model_id: &str,
    sheet_name: Option<&str>,
    code: &str,
) -> Result<ScriptRunOutcome, String> {
    crate::spreadsheet::date_system::require_model(model_id).map_err(|e| e.to_string())?;
    let dump = {
        let model_id = model_id.to_string();
        let sheet_name = sheet_name.map(str::to_string);
        tokio::task::spawn_blocking(move || dump_sheet(&model_id, sheet_name.as_deref()))
            .await
            .map_err(|error| format!("Sheet dump worker failed: {error}"))??
    };

    let workspace = create_workspace()?;
    let run = execute_in_workspace(&workspace, &dump, code).await;
    let _ = std::fs::remove_dir_all(&workspace);
    let result = run?;

    let (stdout, sentinel) = split_sentinel(result.output.as_deref().unwrap_or(""));
    if !result.success {
        return Ok(ScriptRunOutcome {
            stdout,
            error: Some(
                result
                    .error
                    .unwrap_or_else(|| "Python script failed.".to_string()),
            ),
            edit_count: 0,
            apply: None,
        });
    }
    // The driver always imports the prelude, so a successful exit without a
    // sentinel means the script bypassed normal shutdown (os._exit). Treat
    // it as "no edits" rather than a failure.
    let Some(sentinel) = sentinel else {
        return Ok(ScriptRunOutcome {
            stdout,
            error: None,
            edit_count: 0,
            apply: None,
        });
    };
    let payload: ScriptEditsPayload = serde_json::from_str(sentinel)
        .map_err(|error| format!("Could not parse script edits: {error}"))?;
    let edit_count = payload.edits.len();
    let Some(operation) = edits_to_operation(&payload, model_id, &dump.sheet_name)? else {
        return Ok(ScriptRunOutcome {
            stdout,
            error: None,
            edit_count: 0,
            apply: None,
        });
    };

    let apply = {
        let model_id = model_id.to_string();
        let expected_snapshot = dump.snapshot_id.clone();
        let expected_sequence = dump.ledger_seq;
        tokio::task::spawn_blocking(move || {
            crate::storage::spreadsheet_access::at_snapshot(
                &model_id,
                &expected_snapshot,
                expected_sequence,
                || apply_operations(&model_id, SCRIPT_ACTOR, vec![operation]),
            )
            .map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| format!("Spreadsheet apply worker failed: {error}"))?
    };
    match apply {
        Ok(outcome) => Ok(ScriptRunOutcome {
            stdout,
            error: None,
            edit_count,
            apply: Some(outcome),
        }),
        // An apply failure (bad formula, deleted sheet mid-run) is a script
        // fault: the session recovered, nothing landed, show why.
        Err(error) => Ok(ScriptRunOutcome {
            stdout,
            error: Some(format!("Script edits could not be applied: {error}")),
            edit_count,
            apply: None,
        }),
    }
}

fn create_workspace() -> Result<PathBuf, String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "glasswork-workmate-script-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("Could not create script workspace: {error}"))?;
    Ok(dir)
}

async fn execute_in_workspace(
    workspace: &Path,
    dump: &SheetDump,
    code: &str,
) -> Result<crate::agent::tools::ToolResult, String> {
    let write = |name: &str, contents: &str| {
        std::fs::write(workspace.join(name), contents)
            .map_err(|error| format!("Could not write {name}: {error}"))
    };
    write(PRELUDE_FILENAME, PRELUDE_SOURCE)?;
    write(CONTEXT_FILENAME, &dump.context_json)?;
    write(USER_SCRIPT_FILENAME, code)?;
    // The workspace is the cwd, so `import glasswork_sheet` resolves via
    // sys.path[0]; the PythonTool brings interpreter fallback + timeout.
    let tool = PythonTool::new(workspace.to_path_buf());
    Ok(tool
        .execute(serde_json::json!({ "code": DRIVER_SOURCE }))
        .await)
}

// ── Tests ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spreadsheet::evict_session;
    use crate::storage::db::init_with_connection;
    use crate::storage::spreadsheet_model::{
        create_model, query_model, SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
    };
    use rusqlite::Connection;
    use serde_json::json;
    use std::collections::BTreeMap;
    use tempfile::tempdir;

    fn model_with_sheet(dir: &std::path::Path, name: &str, column_b: &[&str]) -> String {
        create_model(
            dir,
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Script model".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: name.to_string(),
                    rows: column_b
                        .iter()
                        .enumerate()
                        .map(|(index, value)| vec![format!("r{}", index + 1), value.to_string()])
                        .collect(),
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id
    }

    fn payload(model_id: &str, sheet_name: &str, edits: Value) -> ScriptEditsPayload {
        serde_json::from_value(json!({
            "modelId": model_id,
            "sheetName": sheet_name,
            "edits": edits,
        }))
        .unwrap()
    }

    #[test]
    fn split_sentinel_strips_the_sentinel_and_keeps_stdout() {
        let stdout = format!(
            "hello\n{SCRIPT_SENTINEL_PREFIX}{}\n",
            r#"{"modelId":"m","sheetName":"Sheet1","edits":[]}"#
        );
        let (clean, sentinel) = split_sentinel(&stdout);
        assert_eq!(clean, "hello");
        assert_eq!(
            sentinel,
            Some(r#"{"modelId":"m","sheetName":"Sheet1","edits":[]}"#)
        );

        // No sentinel: stdout passes through untouched.
        let (clean, sentinel) = split_sentinel("plain output");
        assert_eq!(clean, "plain output");
        assert_eq!(sentinel, None);

        // Multiple sentinel lines: the last one wins, none leak to stdout.
        let stdout = format!(
            "{SCRIPT_SENTINEL_PREFIX}first\nline\n{SCRIPT_SENTINEL_PREFIX}{}",
            r#"{"modelId":"m","sheetName":"S","edits":[]}"#
        );
        let (clean, sentinel) = split_sentinel(&stdout);
        assert_eq!(clean, "line");
        assert_eq!(
            sentinel,
            Some(r#"{"modelId":"m","sheetName":"S","edits":[]}"#)
        );
    }

    /// Scope guard: a sentinel that names a different model (or sheet) than
    /// the one the panel launched the script for must be rejected.
    #[test]
    fn edits_to_operation_rejects_foreign_model_and_sheet() {
        let foreign = payload(
            "other-model",
            "Sheet1",
            json!([{ "ref": "A1", "value": 1 }]),
        );
        let error = edits_to_operation(&foreign, "panel-model", "Sheet1").unwrap_err();
        assert!(error.contains("other-model"), "got: {error}");
        assert!(error.contains("panel-model"), "got: {error}");

        let wrong_sheet = payload("m", "Elsewhere", json!([{ "ref": "A1", "value": 1 }]));
        let error = edits_to_operation(&wrong_sheet, "m", "Sheet1").unwrap_err();
        assert!(error.contains("Elsewhere"), "got: {error}");
    }

    #[test]
    fn edits_map_values_formulas_and_clears() {
        let parsed = payload(
            "m",
            "Sheet1",
            json!([
                { "ref": "A1", "value": 42 },
                { "ref": "B2", "value": "=SUM(A1:A2)" },
                { "ref": "C3", "value": "label" },
                { "ref": "D4", "value": null },
                { "ref": "E5" },
            ]),
        );
        let operation = edits_to_operation(&parsed, "m", "Sheet1").unwrap().unwrap();
        let SpreadsheetModelOperation::SetCells { sheet_name, cells } = operation else {
            panic!("expected one SetCells batch");
        };
        assert_eq!(sheet_name, "Sheet1");
        assert_eq!(cells.len(), 5);
        assert_eq!(cells[0].value, Some(json!(42)));
        assert_eq!(cells[0].formula, None);
        assert_eq!(cells[1].formula.as_deref(), Some("=SUM(A1:A2)"));
        assert_eq!(cells[1].value, None);
        assert_eq!(cells[2].value, Some(json!("label")));
        // null and missing values both clear.
        assert_eq!(
            (cells[3].value.clone(), cells[3].formula.clone()),
            (None, None)
        );
        assert_eq!(
            (cells[4].value.clone(), cells[4].formula.clone()),
            (None, None)
        );

        // Empty edit lists produce no operation.
        assert!(
            edits_to_operation(&payload("m", "Sheet1", json!([])), "m", "Sheet1")
                .unwrap()
                .is_none()
        );

        // Invalid refs are rejected, not silently dropped.
        let bad = payload("m", "Sheet1", json!([{ "ref": "nope", "value": 1 }]));
        assert!(edits_to_operation(&bad, "m", "Sheet1").is_err());
    }

    #[test]
    fn cell_budget_guard_refuses_oversized_dumps() {
        assert!(ensure_cell_budget(SCRIPT_MAX_CELLS, "Sheet1").is_ok());
        let error = ensure_cell_budget(SCRIPT_MAX_CELLS + 1, "Sheet1").unwrap_err();
        assert!(error.contains("200000"), "got: {error}");
    }

    #[test]
    fn dump_sheet_resolves_names_and_serializes_cells() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with_sheet(dir.path(), "Data", &["5", "7"]);

        let dump = dump_sheet(&model_id, Some("Data")).unwrap();
        assert_eq!(dump.sheet_name, "Data");
        let context: Value = serde_json::from_str(&dump.context_json).unwrap();
        assert_eq!(context["modelId"], json!(model_id));
        assert_eq!(context["cells"]["A1"], json!("r1"));
        // A1, B1, A2, B2 occupied.
        assert_eq!(context["cells"].as_object().unwrap().len(), 4);

        // Default = first sheet; unknown names are refused.
        assert_eq!(dump_sheet(&model_id, None).unwrap().sheet_name, "Data");
        assert!(dump_sheet(&model_id, Some("Missing")).is_err());
    }

    /// Actor attribution: script edits go through the SAME apply path as
    /// user/agent edits and land in the ledger as actor "script".
    #[test]
    fn script_edits_apply_as_actor_script_via_the_ledger() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with_sheet(dir.path(), "Sheet1", &["1"]);

        let parsed = payload(
            &model_id,
            "Sheet1",
            json!([
                { "ref": "C1", "value": 123 },
                { "ref": "D1", "value": "=B1*2" },
            ]),
        );
        let operation = edits_to_operation(&parsed, &model_id, "Sheet1")
            .unwrap()
            .unwrap();
        let outcome = apply_operations(&model_id, SCRIPT_ACTOR, vec![operation]).unwrap();
        assert_eq!(outcome.actor, "script");

        // The ledger event itself records the actor.
        let actor: String = crate::storage::db::with_db(|conn| {
            Ok(conn.query_row(
                "SELECT actor FROM spreadsheet_model_events
                 WHERE model_id = ?1 ORDER BY sequence DESC LIMIT 1",
                rusqlite::params![model_id],
                |row| row.get(0),
            )?)
        })
        .unwrap();
        assert_eq!(actor, "script");

        // And the edits landed with live recalc (D1 = B1*2 = 2).
        let result = query_model(
            &model_id,
            "SELECT cell_ref, display_value FROM cells
             WHERE cell_ref IN ('C1', 'D1') ORDER BY cell_ref",
            10,
        )
        .unwrap();
        assert_eq!(
            result.rows,
            vec![
                vec![json!("C1"), json!("123")],
                vec![json!("D1"), json!("2")]
            ]
        );

        evict_session(&model_id);
    }

    fn python_unavailable() -> bool {
        crate::background_process::std_command("python3")
            .arg("--version")
            .output()
            .is_err()
    }

    /// End to end: dump -> prelude -> sentinel -> apply as "script".
    #[tokio::test(flavor = "multi_thread")]
    async fn run_script_reads_the_dump_and_applies_one_batch() {
        if python_unavailable() {
            return;
        }
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with_sheet(dir.path(), "Sheet1", &["10", "20"]);

        let code = "import glasswork_sheet as gs\n\
                    print('B1 is', gs.get('B1'))\n\
                    gs.set('C1', 123)\n\
                    gs.set('C2', '=SUM(B1:B2)')\n";
        let outcome = run_script(&model_id, Some("Sheet1"), code).await.unwrap();
        assert_eq!(outcome.error, None);
        assert!(
            outcome.stdout.contains("B1 is 10"),
            "stdout: {}",
            outcome.stdout
        );
        assert!(!outcome.stdout.contains(SCRIPT_SENTINEL_PREFIX));
        assert_eq!(outcome.edit_count, 2);
        let apply = outcome.apply.expect("edits should apply");
        assert_eq!(apply.actor, "script");

        let result = query_model(
            &model_id,
            "SELECT display_value FROM cells WHERE cell_ref = 'C2'",
            10,
        )
        .unwrap();
        assert_eq!(result.rows, vec![vec![json!("30")]]);

        evict_session(&model_id);
    }

    /// A failing script applies nothing and surfaces the traceback.
    #[tokio::test(flavor = "multi_thread")]
    async fn failing_script_applies_nothing_and_reports_the_traceback() {
        if python_unavailable() {
            return;
        }
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = model_with_sheet(dir.path(), "Sheet1", &["1"]);

        let code = "import glasswork_sheet as gs\n\
                    gs.set('C1', 999)\n\
                    raise ValueError('boom')\n";
        let outcome = run_script(&model_id, None, code).await.unwrap();
        assert!(outcome.apply.is_none());
        assert_eq!(outcome.edit_count, 0);
        let error = outcome.error.expect("traceback expected");
        assert!(error.contains("ValueError"), "got: {error}");
        assert!(error.contains("boom"), "got: {error}");

        let result = query_model(
            &model_id,
            "SELECT display_value FROM cells WHERE cell_ref = 'C1'",
            10,
        )
        .unwrap();
        assert!(
            result.rows.is_empty(),
            "C1 must not land: {:?}",
            result.rows
        );

        evict_session(&model_id);
    }
}
