use super::evidence::{
    parse_answer_anchors, split_anchor_workbook, EvidenceRecord, ParsedAnswerAnchor,
};
use super::grounding::GroundingLedger;
use super::path_util::resolve_path;
use super::tool_gate::{AdmittedCall, PublicationRefusalCheck};
use super::tools::{Tool, ToolResult};
use super::types::ToolCategory;
use crate::security::sandbox::{AccessDecision, FileOperation, FileSandbox};
use crate::spreadsheet::a1::{
    column_index_one_based, column_label_one_based, normalize_cell_ref, parse_a1_range,
    parse_cell_ref,
};
use crate::spreadsheet::ops::SpreadsheetModelOperation;
use crate::storage::spreadsheet_model::{
    self, SpreadsheetModelCreateInput, SpreadsheetModelQueryResult, SpreadsheetModelSheetInput,
    SpreadsheetModelSourceInput,
};
use async_trait::async_trait;
use calamine::{Data, Reader};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Manager};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SheetData {
    name: String,
    headers: Vec<String>,
    rows: Vec<Vec<Value>>,
}

pub(super) fn calamine_data_to_json(value: &Data) -> Value {
    match value {
        Data::Empty => Value::Null,
        Data::String(value) => Value::String(value.clone()),
        Data::Float(value) => json!(value),
        Data::Int(value) => json!(value),
        Data::Bool(value) => Value::Bool(*value),
        Data::DateTime(value) => Value::String(value.to_string()),
        Data::DateTimeIso(value) | Data::DurationIso(value) => Value::String(value.clone()),
        Data::Error(value) => Value::String(format!("#ERROR:{value:?}")),
    }
}

pub struct SpreadsheetReadTool {
    sandbox: Arc<Mutex<FileSandbox>>,
    default_cwd: Option<String>,
}

impl SpreadsheetReadTool {
    pub fn with_cwd(sandbox: Arc<Mutex<FileSandbox>>, cwd: Option<String>) -> Self {
        Self {
            sandbox,
            default_cwd: cwd,
        }
    }
}

#[async_trait]
impl Tool for SpreadsheetReadTool {
    fn name(&self) -> &str {
        "spreadsheet_read"
    }

    fn description(&self) -> &str {
        "Read an Excel (.xlsx, .xlsm, .xls, .xlsb), ODS, CSV or TSV file as structured JSON. Returns sheet \
         name(s), headers (first row), and rows. If the path has an active \
         GlassWork spreadsheet model, this refuses the potentially stale file \
         read and returns the modelId to use with spreadsheet_model_query."
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Reads a local file. No network or filesystem mutations."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Path to the .xlsx, .xlsm, .xls, .xlsb, .ods, .csv or .tsv file" },
                "sheet": { "type": "string", "description": "Optional workbook sheet name. Defaults to all sheets; ignored for CSV/TSV." },
                "max_rows": { "type": "integer", "description": "Maximum rows to return per sheet. Default 1000." },
                "prefer_live_model": { "type": "boolean", "description": "Default true. Set false only when the user explicitly asks for the last saved file on disk rather than the live GlassWork model." }
            },
            "required": ["path"]
        })
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let raw_path = match input.get("path").and_then(Value::as_str) {
            Some(path) => path,
            None => return ToolResult::error("Missing 'path' parameter"),
        };
        let path = resolve_path(raw_path, self.default_cwd.as_deref());
        let max_rows = input
            .get("max_rows")
            .and_then(Value::as_u64)
            .unwrap_or(1000) as usize;
        let target_sheet = input
            .get("sheet")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        if self.sandbox.lock().check_path(&path, FileOperation::Read) == AccessDecision::Denied {
            return ToolResult::error(format!(
                "Access denied: reading '{}' is blocked by security policy",
                path.display()
            ));
        }

        let prefer_live_model = input
            .get("prefer_live_model")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if prefer_live_model {
            match crate::agent::resources::resolve_spreadsheet_source(&path) {
                crate::agent::resources::SpreadsheetResolution::Live(live) => {
                    return ToolResult::error(format!(
                        "Refusing a potentially stale file read for '{}': the newest live \
                         Workbench spreadsheet version is '{}' (model {}, {} ledger batch(es) \
                         applied since import). Query that model with spreadsheet_model_query. \
                         Set prefer_live_model=false only if the user explicitly wants the last \
                         saved file on disk.",
                        path.display(),
                        live.source_path,
                        live.model_id,
                        live.applied_batches,
                    ));
                }
                crate::agent::resources::SpreadsheetResolution::Reusable(reuse) => {
                    return ToolResult::error(format!(
                        "Refusing a potentially stale file read for '{}': live spreadsheet \
                         model {} has {} ledger batch(es) applied since import. Query that \
                         model with spreadsheet_model_query. Set prefer_live_model=false \
                         only if the user explicitly wants the last saved file on disk.",
                        path.display(),
                        reuse.model_id,
                        reuse.applied_batches,
                    ));
                }
                crate::agent::resources::SpreadsheetResolution::BoundCreated(created) => {
                    return ToolResult::error(format!(
                        "'{}' does not exist yet: it is the bound export target of spreadsheet \
                         model {} ({} ledger batch(es) applied), which lands on disk at export. \
                         Query that model with spreadsheet_model_query.",
                        path.display(),
                        created.model_id,
                        created.applied_batches,
                    ));
                }
                crate::agent::resources::SpreadsheetResolution::Fresh => {}
            }
        }

        let extension = spreadsheet_extension(&path).unwrap_or_default();
        let result = match extension.as_str() {
            "csv" | "tsv" => read_spreadsheet_delimited(&path, extension == "tsv", max_rows),
            "xlsx" | "xlsm" | "xls" | "xlsb" | "ods" => {
                read_spreadsheet_workbook(&path, target_sheet.as_deref(), max_rows)
            }
            other => Err(format!("Unsupported spreadsheet format: '{other}'")),
        };

        match result {
            Ok(sheets) => ToolResult::ok(json!({
                "format": extension,
                "sheets": sheets,
            })),
            Err(error) => ToolResult::error(error),
        }
    }
}

fn spreadsheet_extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
}

fn read_spreadsheet_delimited(
    path: &Path,
    is_tsv: bool,
    max_rows: usize,
) -> Result<Vec<SheetData>, String> {
    let delimiter = if is_tsv { b'\t' } else { b',' };
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .delimiter(delimiter)
        .from_path(path)
        .map_err(|error| format!("Failed to open CSV: {error}"))?;
    let headers = reader
        .headers()
        .map_err(|error| format!("Failed to read CSV headers: {error}"))?
        .iter()
        .map(ToOwned::to_owned)
        .collect();

    let mut rows = Vec::new();
    for (index, record) in reader.records().enumerate() {
        if index >= max_rows {
            break;
        }
        let record = record.map_err(|error| format!("Failed to read CSV row {index}: {error}"))?;
        rows.push(
            record
                .iter()
                .map(|cell| Value::String(cell.to_string()))
                .collect(),
        );
    }

    Ok(vec![SheetData {
        name: path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("Sheet1")
            .to_string(),
        headers,
        rows,
    }])
}

fn read_spreadsheet_workbook(
    path: &Path,
    target_sheet: Option<&str>,
    max_rows: usize,
) -> Result<Vec<SheetData>, String> {
    let mut workbook = crate::spreadsheet::open_calamine_workbook(path)
        .map_err(|error| format!("Failed to open workbook: {error}"))?;
    let sheet_names = workbook.sheet_names().to_vec();
    if sheet_names.is_empty() {
        return Err("Workbook has no sheets".to_string());
    }

    let target_names = match target_sheet {
        Some(name) if sheet_names.iter().any(|candidate| candidate == name) => {
            vec![name.to_string()]
        }
        Some(name) => {
            return Err(format!(
                "Sheet '{name}' not found. Available: {sheet_names:?}"
            ))
        }
        None => sheet_names,
    };

    let mut sheets = Vec::new();
    for name in target_names {
        let range = workbook
            .worksheet_range(&name)
            .map_err(|error| format!("Failed to read sheet '{name}': {error}"))?;
        let mut rows = range.rows();
        let headers = rows
            .next()
            .map(|row| {
                row.iter()
                    .map(|cell| match cell {
                        Data::Empty => String::new(),
                        Data::String(value) => value.clone(),
                        other => other.to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let rows = rows
            .take(max_rows)
            .map(|row| row.iter().map(calamine_data_to_json).collect())
            .collect();
        sheets.push(SheetData {
            name,
            headers,
            rows,
        });
    }

    Ok(sheets)
}

#[cfg(test)]
mod spreadsheet_read_tests {
    use super::*;
    use crate::storage::db::init_with_connection;
    use crate::storage::spreadsheet_model::{
        SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
    };
    use crate::storage::workbench::{self, WorkbenchSessionWrite};
    use calamine::{CellErrorType, ExcelDateTime, ExcelDateTimeType};
    use rusqlite::Connection;
    use rust_xlsxwriter::Workbook;
    use tempfile::tempdir;

    #[test]
    fn calamine_json_conversion_covers_every_value_variant() {
        let date = ExcelDateTime::new(45_291.5, ExcelDateTimeType::DateTime, false);
        let cases = [
            (Data::Empty, Value::Null),
            (Data::String("text".to_string()), json!("text")),
            (Data::Float(1.5), json!(1.5)),
            (Data::Int(2), json!(2)),
            (Data::Bool(true), json!(true)),
            (Data::DateTime(date), json!(date.to_string())),
            (
                Data::DateTimeIso("2026-07-26T12:00:00".to_string()),
                json!("2026-07-26T12:00:00"),
            ),
            (Data::DurationIso("PT90M".to_string()), json!("PT90M")),
            (Data::Error(CellErrorType::Div0), json!("#ERROR:Div0")),
        ];

        for (input, expected) in cases {
            assert_eq!(calamine_data_to_json(&input), expected);
        }
    }

    #[test]
    fn read_workbook_returns_sheets_headers_and_rows() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("quarters.xlsx");
        let mut workbook = Workbook::new();
        let q1 = workbook.add_worksheet().set_name("Q1").unwrap();
        q1.write_string(0, 0, "Month").unwrap();
        q1.write_string(0, 1, "Revenue").unwrap();
        q1.write_string(1, 0, "Jan").unwrap();
        q1.write_number(1, 1, 100.0).unwrap();
        q1.write_string(2, 0, "Feb").unwrap();
        q1.write_number(2, 1, 150.5).unwrap();
        let q2 = workbook.add_worksheet().set_name("Q2").unwrap();
        q2.write_string(0, 0, "Month").unwrap();
        q2.write_string(1, 0, "Apr").unwrap();
        workbook.save(&path).unwrap();

        let read_back = read_spreadsheet_workbook(&path, None, 1000).unwrap();
        assert_eq!(read_back.len(), 2);
        assert_eq!(read_back[0].name, "Q1");
        assert_eq!(read_back[0].headers, vec!["Month", "Revenue"]);
        assert_eq!(read_back[0].rows.len(), 2);
        assert_eq!(read_back[0].rows[1][1], json!(150.5));
        assert_eq!(read_back[1].name, "Q2");
        assert_eq!(read_back[1].rows.len(), 1);
    }

    #[test]
    fn read_csv_handles_quoted_commas() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("quoted.csv");
        std::fs::write(&path, "name,note\nAcme,\"hello, world\"\n").unwrap();

        let read_back = read_spreadsheet_delimited(&path, false, 1000).unwrap();
        assert_eq!(read_back.len(), 1);
        assert_eq!(read_back[0].headers, vec!["name", "note"]);
        assert_eq!(
            read_back[0].rows[0][1],
            Value::String("hello, world".into())
        );
    }

    #[tokio::test]
    async fn spreadsheet_read_refuses_an_unchanged_file_with_a_live_model() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let path = dir
            .path()
            .join(format!("live-{}.csv", uuid::Uuid::new_v4()));
        std::fs::write(&path, "Metric,Value\nCustomers,0\n").unwrap();
        let created = spreadsheet_model::create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Live source guard".to_string(),
                source_path: Some(path.to_string_lossy().into_owned()),
                format: "csv".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "live".to_string(),
                    rows: vec![
                        vec!["Metric".to_string(), "Value".to_string()],
                        vec!["Customers".to_string(), "0".to_string()],
                    ],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        let tool = SpreadsheetReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);

        let result = tool
            .execute(json!({ "path": path.to_string_lossy() }))
            .await;

        assert!(!result.success);
        let error = result.error.expect("live model refusal");
        assert!(error.contains(&created.model_id));
        assert!(error.contains("spreadsheet_model_query"));
    }

    #[tokio::test]
    async fn spreadsheet_read_prefers_the_active_workbench_version_family() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let nonce = uuid::Uuid::new_v4();
        let original = dir.path().join(format!("family-{nonce}.csv"));
        let current = dir.path().join(format!("family-{nonce}_v02.csv"));
        std::fs::write(&original, "Metric,Value\nPopulation,0\n").unwrap();
        std::fs::write(&current, "Metric,Value\nPopulation,68\n").unwrap();
        let model_input = |path: &Path, session_id: Option<String>| SpreadsheetModelCreateInput {
            project_id: None,
            session_id,
            title: "Version family".to_string(),
            source_path: Some(path.to_string_lossy().into_owned()),
            format: "csv".to_string(),
            sheets: vec![SpreadsheetModelSheetInput {
                name: "live".to_string(),
                rows: vec![
                    vec!["Metric".to_string(), "Value".to_string()],
                    vec!["Population".to_string(), "68".to_string()],
                ],
                formulas: BTreeMap::new(),
                number_formats: BTreeMap::new(),
                start_row: Some(1),
                start_column: Some(1),
            }],
            sources: Vec::new(),
            imported_metadata: BTreeMap::new(),
        };
        let old =
            spreadsheet_model::create_model(dir.path(), model_input(&original, None)).unwrap();
        let session_id = format!("workbench-family-{nonce}");
        workbench::upsert_session(WorkbenchSessionWrite {
            session: json!({
                "id": session_id.clone(),
                "projectId": null,
                "kind": "spreadsheet",
                "title": current.file_name().unwrap().to_string_lossy(),
                "sourcePath": current.to_string_lossy(),
                "createdAt": "2026-07-20T00:00:00Z",
                "updatedAt": "2026-07-20T00:00:01Z"
            }),
            event_type: "workbench.session_created".to_string(),
            actor: "test".to_string(),
            payload: json!({}),
        })
        .unwrap();
        let live =
            spreadsheet_model::create_model(dir.path(), model_input(&current, Some(session_id)))
                .unwrap();
        let tool = SpreadsheetReadTool::with_cwd(Arc::new(Mutex::new(FileSandbox::new())), None);

        let result = tool
            .execute(json!({ "path": original.to_string_lossy() }))
            .await;

        assert!(!result.success);
        let error = result.error.expect("live version-family refusal");
        assert!(error.contains(&live.model_id));
        assert!(error.contains(&current.to_string_lossy().to_string()));
        assert!(!error.contains(&old.model_id));
    }
}

pub struct SpreadsheetModelOpenTool {
    app: AppHandle,
    sandbox: Arc<Mutex<FileSandbox>>,
    default_cwd: Option<String>,
    project_id: Option<String>,
}

impl SpreadsheetModelOpenTool {
    pub fn new(
        app: AppHandle,
        sandbox: Arc<Mutex<FileSandbox>>,
        default_cwd: Option<String>,
        project_id: Option<String>,
    ) -> Self {
        Self {
            app,
            sandbox,
            default_cwd,
            project_id,
        }
    }
}

#[async_trait]
impl Tool for SpreadsheetModelOpenTool {
    fn name(&self) -> &str {
        "spreadsheet_model_open"
    }

    fn description(&self) -> &str {
        "Open a workbook or delimited dataset as a durable queryable spreadsheet \
         model. This is the single entry point: it returns the active Workbench \
         model for the file's version family when one exists, otherwise reuses \
         an unchanged existing model, and only imports the file when no reusable \
         model exists. New XLS imports first create and open an XLSX copy, leaving \
         the original unchanged; unsupported legacy features are disclosed. \
         A new import creates SQLite metadata plus a per-model \
         DuckDB file containing sheets, cells, formulas, values, sources, \
         assumptions, dependencies, diagnostics, named ranges, and exports \
         tables. With {\"create\": true}, creates an empty one-sheet model bound \
         to a NEW target path (which must not exist yet); build it with \
         spreadsheet_model_apply, and exports land at the bound path."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Spreadsheet file to open (.xlsx, .xlsm, .xls, .xlsb, .ods, .csv, .tsv) — or, with create:true, the not-yet-existing target file the new model is bound to."
                },
                "create": {
                    "type": "boolean",
                    "default": false,
                    "description": "Create an empty one-sheet model bound to 'path' instead of importing an existing file. Fails if the file already exists (import it instead)."
                },
                "title": { "type": "string" },
                "projectId": { "type": "string" },
                "sessionId": { "type": "string" },
                "maxRows": {
                    "type": "integer",
                    "description": "Per-sheet row cap. Defaults to 50000 (GLASSWORK_SPREADSHEET_MAX_ROWS overrides). Sheets over the cap import truncated and the model is flagged."
                }
            },
            "required": ["path"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Write
    }

    fn side_effects(&self) -> &str {
        "Opening a live or reusable model is read-only. When no model exists, reads the spreadsheet source and writes a model DuckDB file plus SQLite model metadata."
    }

    async fn execute(&self, input: Value) -> ToolResult {
        // Parsing, hashing, and materializing a workbook (row cap 50k) is
        // CPU-and-disk-bound; run it off the async executor exactly like
        // the apply and export tools below.
        let app = self.app.clone();
        let sandbox = self.sandbox.clone();
        let default_cwd = self.default_cwd.clone();
        let project_id = self.project_id.clone();
        tauri::async_runtime::spawn_blocking(move || {
            run_model_open(&app, &sandbox, default_cwd.as_deref(), project_id, &input)
        })
        .await
        .unwrap_or_else(|error| {
            ToolResult::error(format!("Spreadsheet model open worker failed: {error}"))
        })
    }
}

/// The blocking body of `spreadsheet_model_open` (see `execute`).
pub(crate) fn run_model_open(
    app: &AppHandle,
    sandbox: &Arc<Mutex<FileSandbox>>,
    default_cwd: Option<&str>,
    project_id: Option<String>,
    input: &Value,
) -> ToolResult {
    let raw_path = match input.get("path").and_then(Value::as_str) {
        Some(path) => path,
        None => return ToolResult::error("Missing 'path' parameter"),
    };
    let resolved = resolve_path(raw_path, default_cwd);
    // Canonicalize before the sandbox check so the checked path is the
    // file actually read (symlinks resolved) and so import affinity
    // compares stable paths. A missing file (create mode) keeps the
    // resolved form.
    let path = std::fs::canonicalize(&resolved).unwrap_or(resolved);
    let title = input
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            path.file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("Spreadsheet model")
                .to_string()
        });
    let project_id = input
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| project_id.clone());
    let session_id = input
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned);
    let app_data_dir = match app.path().app_data_dir() {
        Ok(path) => path,
        Err(error) => {
            return ToolResult::error(format!("Failed to locate app data directory: {error}"))
        }
    };
    let model_root = app_data_dir.join("artifacts").join("spreadsheet-models");

    if input
        .get("create")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        // Create mode binds a FUTURE export target, so gate on write
        // access to it.
        if sandbox.lock().check_path(&path, FileOperation::Write) == AccessDecision::Denied {
            return ToolResult::error(format!(
                "Access denied: writing '{}' is blocked by security policy",
                path.display()
            ));
        }
        return match create_empty_bound_model(&model_root, &path, &title, project_id, session_id) {
            Ok(created) => {
                warm_imported_model(app, &created.model_id);
                let mut value = serde_json::to_value(&created).unwrap_or_else(|_| json!({}));
                value["status"] = json!("created_new");
                value["message"] = json!(format!(
                    "Created an empty spreadsheet model bound to '{}'. Build it with \
                         spreadsheet_model_apply; exports land at the bound path.",
                    path.display()
                ));
                ToolResult::ok(&value)
            }
            Err(error) => ToolResult::error(error),
        };
    }

    // SECURITY: this sandbox Read check (plus the approval this
    // Write-category tool needs in runs without a model scope) is the
    // consent boundary the ToolGate's run-earned scope builds on — a
    // model id only enters the run's scope set through an import that
    // passed here. Paths inside the run's working directory need no such
    // approval: the user chose that folder
    // (see `ToolGate::resource_scope_violation`).
    if sandbox.lock().check_path(&path, FileOperation::Read) == AccessDecision::Denied {
        return ToolResult::error(format!(
            "Access denied: reading '{}' is blocked by security policy",
            path.display()
        ));
    }
    // Affinity ordering lives in `agent::resources` (live-family beats
    // exact path/hash so a superseded `Plan.xlsx` model never shadows the
    // live `Plan_v02.xlsx`); this open acts on the verdict. The live path
    // gets its own sandbox check because a successful result grants this
    // run model scope.
    match crate::agent::resources::resolve_spreadsheet_source(&path) {
        crate::agent::resources::SpreadsheetResolution::Live(live) => {
            let live_path = Path::new(&live.source_path);
            if sandbox.lock().check_path(live_path, FileOperation::Read) == AccessDecision::Denied {
                return ToolResult::error(format!(
                    "Access denied: reading live Workbench spreadsheet '{}' is blocked by security policy",
                    live_path.display()
                ));
            }
            return ToolResult::ok(json!({
                "status": "opened_live",
                "modelId": live.model_id,
                "sourcePath": live.source_path,
                "reused": true,
                "resolvedLiveVersion": true,
                "message": format!(
                    "'{}' belongs to the active Workbench spreadsheet version '{}'. No import was \
                     performed; continue with spreadsheet_model_query/apply against live model {} \
                     ({} ledger batch(es) applied since import).",
                    path.display(),
                    live.source_path,
                    live.model_id,
                    live.applied_batches
                ),
            }));
        }
        crate::agent::resources::SpreadsheetResolution::Reusable(reuse) => {
            return ToolResult::ok(json!({
                "status": "reused_existing",
                "modelId": reuse.model_id,
                "reused": true,
                "message": format!(
                    "'{}' is already imported as model {}; {} ledger batch(es) applied since. \
                     Continue with spreadsheet_model_query/apply against it instead of re-importing.",
                    path.display(),
                    reuse.model_id,
                    reuse.applied_batches
                ),
            }));
        }
        crate::agent::resources::SpreadsheetResolution::BoundCreated(created) => {
            return ToolResult::ok(json!({
                "status": "opened_created",
                "modelId": created.model_id,
                "sourcePath": path.to_string_lossy(),
                "reused": true,
                "message": format!(
                    "'{}' is the bound export target of model {}, created earlier in this \
                     session and not yet exported, so no file exists there yet. Continue \
                     against that model ({} ledger batch(es) applied); export writes the file.",
                    path.display(),
                    created.model_id,
                    created.applied_batches
                ),
            }));
        }
        crate::agent::resources::SpreadsheetResolution::Fresh => {}
    }
    // One probe before any format's reader (XLS conversion, the streaming
    // XLSX/CSV importers, Calamine), so a macOS privacy block reads the same
    // for every format. A missing file keeps each reader's own answer.
    if path.exists() {
        if let Err(error) = std::fs::File::open(&path) {
            return ToolResult::error(format!(
                "'{}' cannot be imported as a spreadsheet model: Could not open the file: {}. \
                 This file cannot be modeled, so do not edit it another way — tell the user it \
                 could not be opened and let them decide how to proceed.",
                path.display(),
                crate::utils::describe_read_error(&error)
            ));
        }
    }
    let stream_context = crate::spreadsheet::operation::SpreadsheetOperationContext::default();
    let converted_from = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xls"))
        .then(|| path.clone());
    let mut conversion_note = None;
    let path = if converted_from.is_some() {
        match crate::artifact_import::convert_legacy_xls_to_xlsx(
            &model_root,
            &path,
            &stream_context,
            |candidate| {
                if sandbox.lock().check_path(candidate, FileOperation::Write)
                    == AccessDecision::Denied
                {
                    Err(format!("Access denied: writing converted workbook '{}' is blocked by security policy", candidate.display()))
                } else {
                    Ok(())
                }
            },
        ) {
            Ok(converted) => {
                conversion_note = Some(converted.message);
                converted.path
            }
            Err(error) => {
                return ToolResult::error(format!("Could not convert XLS to XLSX: {error}"))
            }
        }
    } else {
        path
    };
    let title = if converted_from.is_some()
        && input
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .is_none()
    {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or(title)
    } else {
        title
    };
    match crate::spreadsheet::import_spreadsheet_file_streaming(
        crate::spreadsheet::SpreadsheetFileImportRequest {
            model_root: &model_root,
            path: &path,
            project_id: project_id.clone(),
            session_id: session_id.clone(),
            title: title.clone(),
        },
        &stream_context,
    ) {
        Ok(Some(created)) => {
            warm_imported_model(app, &created.model_id);
            let mut value = serde_json::to_value(&created).unwrap_or_else(|_| json!({}));
            value["status"] = json!("imported_new");
            value["truncated"] = json!(false);
            add_streaming_import_warning_receipt(
                &mut value,
                spreadsheet_model::model_import_warnings(&created.model_id),
            );
            add_xls_conversion_receipt(
                &mut value,
                converted_from.as_deref(),
                &path,
                conversion_note.as_deref(),
            );
            return ToolResult::ok(&value);
        }
        Ok(None) => {}
        Err(error) => {
            return ToolResult::error(format!(
                "'{}' cannot be imported as a spreadsheet model: {error}. This file cannot be \
                 modeled, so do not edit it another way — tell the user it could not be opened \
                 and let them decide how to proceed.",
                path.display()
            ));
        }
    }
    let max_rows = input
        .get("maxRows")
        .and_then(Value::as_u64)
        .map(|value| value as usize)
        .unwrap_or_else(agent_spreadsheet_import_max_rows);
    let format = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let import_bundle = match read_model_sheets(&path, max_rows) {
        Ok(bundle) => bundle,
        // A file the importer cannot open cannot be modeled, full stop.
        // Do not steer the model toward a lossy fallback (python,
        // file_write, raw OOXML edits) — the user decides what happens
        // to a workbook GlassWork cannot represent faithfully.
        Err(error) => {
            return ToolResult::error(format!(
                "'{}' cannot be imported as a spreadsheet model: {error}. This file \
                     cannot be modeled, so do not edit it another way — tell the user it \
                     could not be opened and let them decide how to proceed.",
                path.display()
            ))
        }
    };
    let truncated = import_bundle.truncated;
    let mut input = SpreadsheetModelCreateInput {
        project_id,
        session_id,
        title,
        source_path: Some(path.to_string_lossy().into_owned()),
        format,
        sheets: import_bundle.sheets,
        sources: import_bundle.sources,
        imported_metadata: import_bundle.metadata,
    };
    // Display-only rows lose formula result types; capture them from the
    // source before the model exists (creation no longer parses files).
    if let Err(error) = crate::spreadsheet::capture_legacy_formula_caches(
        &mut input,
        &crate::spreadsheet::operation::SpreadsheetOperationContext::default(),
    ) {
        return ToolResult::error(format!("Could not import spreadsheet model: {error}"));
    }
    match spreadsheet_model::create_model(&model_root, input) {
        Ok(created) => {
            if truncated {
                // Fail closed: an unflagged truncated model would
                // mislabel partial data as the complete workbook.
                if let Err(error) = spreadsheet_model::mark_model_truncated(&created.model_id) {
                    return ToolResult::error(format!(
                        "Imported, but could not record that sheets were truncated: {error}"
                    ));
                }
            }
            warm_imported_model(app, &created.model_id);
            let mut value = serde_json::to_value(&created).unwrap_or_else(|_| json!({}));
            value["status"] = json!("imported_new");
            if truncated {
                value["truncated"] = json!(true);
                value["message"] = json!(format!(
                    "At least one sheet hit the {max_rows}-row import cap; the model is a \
                         partial view of the file. Pass a larger maxRows to import more."
                ));
            }
            add_compatibility_import_warning_receipt(
                &mut value,
                spreadsheet_model::model_import_warnings(&created.model_id),
            );
            add_xls_conversion_receipt(
                &mut value,
                converted_from.as_deref(),
                &path,
                conversion_note.as_deref(),
            );
            ToolResult::ok(&value)
        }
        Err(error) => ToolResult::error(format!("Could not import spreadsheet model: {error}")),
    }
}

fn add_streaming_import_warning_receipt(
    value: &mut Value,
    warnings: Result<Vec<crate::sheet_core::ops::SpreadsheetImportWarning>, impl std::fmt::Display>,
) {
    let warnings = match warnings {
        Ok(warnings) => warnings,
        Err(_) => return add_import_warning_read_failure(value),
    };
    if warnings.is_empty() {
        value["message"] =
            json!("Imported the complete workbook through the bounded streaming path.");
    } else {
        value["importWarnings"] = match serde_json::to_value(&warnings) {
            Ok(warnings) => warnings,
            Err(_) => return add_import_warning_read_failure(value),
        };
        let unclear_dates = warnings.iter().any(|warning| {
            matches!(
                warning,
                crate::sheet_core::ops::SpreadsheetImportWarning::UnclearTextDates { .. }
            )
        });
        value["message"] = json!(format!(
            "Imported through the bounded streaming path with {} feature or calculation \
             limitation(s) — see importWarnings. Unsupported charts remain in the retained \
             source package but are not editable in the model. What-if data-table results \
             retain source caches and are not recalculated; they may be stale after input \
             edits. Disclose the listed limitations before relying on the results.{}",
            warnings.len(),
            if unclear_dates {
                " The columns under unclearTextDates are still text, so date formulas skip \
                 them. Ask the user whether the day or the month comes first before \
                 converting them; do not guess."
            } else {
                ""
            }
        ));
    }
}

fn add_import_warning_read_failure(value: &mut Value) {
    value["fidelityStatus"] = json!("unknown");
    let previous = value["message"]
        .as_str()
        .map(|message| format!("{message} "))
        .unwrap_or_default();
    value["message"] = json!(format!(
        "{previous}Import completed, but import warnings could not be read; fidelity status is \
         unknown. Do not claim the workbook is complete or free of limitations."
    ));
}

fn add_compatibility_import_warning_receipt(
    value: &mut Value,
    warnings: Result<Vec<crate::sheet_core::ops::SpreadsheetImportWarning>, impl std::fmt::Display>,
) {
    let warnings = match warnings {
        Ok(warnings) => warnings,
        Err(_) => return add_import_warning_read_failure(value),
    };
    if warnings.is_empty() {
        if value.get("message").is_none() {
            value["message"] = json!("Imported the workbook through the compatibility path.");
        }
        return;
    }
    value["importWarnings"] = match serde_json::to_value(&warnings) {
        Ok(warnings) => warnings,
        Err(_) => return add_import_warning_read_failure(value),
    };
    let truncation = value["message"]
        .as_str()
        .map(|message| format!("{message} "))
        .unwrap_or_default();
    value["message"] = json!(format!(
        "{truncation}Imported through the compatibility path with {} feature or calculation \
         limitation(s) — see importWarnings. Unsupported charts remain in the retained source \
         package but are not editable in the model. Disclose the listed limitations before \
         relying on the results.",
        warnings.len()
    ));
}

fn add_xls_conversion_receipt(
    value: &mut Value,
    original: Option<&Path>,
    converted: &Path,
    note: Option<&str>,
) {
    let Some(original) = original else {
        return;
    };
    value["convertedFrom"] = json!(original.to_string_lossy());
    value["sourcePath"] = json!(converted.to_string_lossy());
    let message = "Converted the legacy XLS to a new XLSX copy and opened that copy. The original \
        XLS is unchanged. Original formatting, charts, macros and other unsupported workbook \
        features were not retained; disclose these conversion limits.";
    value["message"] = json!([value["message"].as_str(), Some(message), note]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" "));
}

/// Warm the engine session so formulas evaluate now and the run's first
/// query returns computed values — the same mechanism Workbench's import
/// path uses (`glass_sheet::warm_session_and_emit`). Best-effort: a
/// warm failure must not fail the import.
fn warm_imported_model(app: &AppHandle, model_id: &str) {
    if let Err(error) = crate::glass_sheet::warm_session_and_emit(app, model_id) {
        tracing::warn!(
            target: "spreadsheet",
            "agent import warm-up failed for {model_id}: {error}"
        );
    }
}

/// Default per-sheet row cap for agent imports, overridable via
/// `GLASSWORK_SPREADSHEET_MAX_ROWS` (the same variable Workbench's UI import
/// honours). 50,000 is a deliberate memory trade: rows are held as
/// `Vec<Vec<String>>` during import and land in the model's DuckDB file, so
/// a 50k-row x 20-column sheet costs on the order of a million heap strings
/// (hundreds of MB peak for wide sheets) before settling on disk. Lower the
/// env var on constrained machines; an explicit `maxRows` argument wins.
fn agent_spreadsheet_import_max_rows() -> usize {
    std::env::var("GLASSWORK_SPREADSHEET_MAX_ROWS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(50_000)
}

/// Create an empty one-sheet model bound to `target`, which may not exist
/// yet — the binding records where exports land
/// (`retain_source_package` already degrades gracefully for absent files).
/// Refuses an existing file so "create" can never shadow real workbook
/// contents.
fn create_empty_bound_model(
    model_root: &Path,
    target: &Path,
    title: &str,
    project_id: Option<String>,
    session_id: Option<String>,
) -> Result<spreadsheet_model::SpreadsheetModelCreated, String> {
    if target.exists() {
        return Err(format!(
            "'{}' already exists. Import it (call without \"create\") instead of \
             creating an empty model over it.",
            target.display()
        ));
    }
    if spreadsheet_model::find_bound_created_model(target.to_string_lossy().as_ref())
        .map_err(|error| format!("Could not check the target's existing model: {error}"))?
        .is_some()
    {
        return Err(format!(
            "'{}' is already bound to a created workbook. Use mode:\"update\" to edit it, \
             or choose a new target path to create a separate workbook.",
            target.display()
        ));
    }
    let format = target
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "xlsx".to_string());
    spreadsheet_model::create_model(
        model_root,
        SpreadsheetModelCreateInput {
            project_id,
            session_id,
            title: title.to_string(),
            source_path: Some(target.to_string_lossy().into_owned()),
            format,
            sheets: vec![SpreadsheetModelSheetInput {
                name: "Sheet1".to_string(),
                rows: Vec::new(),
                formulas: BTreeMap::new(),
                number_formats: BTreeMap::new(),
                start_row: Some(1),
                start_column: Some(1),
            }],
            sources: Vec::new(),
            imported_metadata: BTreeMap::new(),
        },
    )
    .map_err(|error| format!("Could not create spreadsheet model: {error}"))
}

/// The map→aggregate→zoom comprehension path's first step (bounded-results
/// plan C6): a compact per-sheet inventory computed engine-side, cached by
/// model version — the agent reads sheet summaries instead of dumping cells.
pub struct SpreadsheetModelMapTool;

#[async_trait]
impl Tool for SpreadsheetModelMapTool {
    fn name(&self) -> &str {
        "spreadsheet_model_map"
    }

    fn description(&self) -> &str {
        "Compact deterministic inventory of a live workbook: per-sheet occupied \
         extents, populated/formula/error cell counts, chart counts, dominant \
         number formats, cross-sheet dependency edges, and a bounded named-range \
         preview with counts and SQL paging guidance. Read \
         this FIRST to understand a workbook — then check for the audit, \
         aggregate SQL for numbers, and narrow reads for evidence. Cached by \
         model version; recomputed only after edits."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "modelId": { "type": "string", "description": "Live spreadsheet model id." }
            },
            "required": ["modelId"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Reads the model's projection tables; caches the map keyed by model version."
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let Some(model_id) = input.get("modelId").and_then(Value::as_str) else {
            return ToolResult::error("Missing 'modelId' parameter");
        };
        match spreadsheet_model::workbook_map(model_id) {
            Ok(map) => ToolResult::ok(&map),
            Err(error) => ToolResult::error(format!("Could not build the workbook map: {error}")),
        }
    }
}

/// Hard row ceiling for agent-issued queries. The storage layer allows up
/// to 5,000 rows for bulk internal readers (export, the Workmate code
/// panel); agent transcripts need far less — the tool description points
/// the model at LIMIT/OFFSET paging past this.
const QUERY_MAX_ROWS: u64 = 500;

/// Byte budget for the serialized rows of one query result. Row COUNT
/// alone does not bound context cost — `value_json`/formula columns can
/// carry kilobyte cells — so drop tail rows once their serialized size
/// exceeds this, keeping at least one row, and flag `truncated` so the
/// model pages instead of re-asking bigger.
const QUERY_RESULT_ROWS_BYTE_BUDGET: usize = 48 * 1024;

fn truncate_query_result_for_context(result: &mut SpreadsheetModelQueryResult) {
    let mut used = 0usize;
    let mut keep = 0usize;
    for row in &result.rows {
        let size = serde_json::to_string(row).map_or(0, |serialized| serialized.len());
        if keep > 0 && used + size > QUERY_RESULT_ROWS_BYTE_BUDGET {
            break;
        }
        used += size;
        keep += 1;
    }
    if keep < result.rows.len() {
        result.rows.truncate(keep);
        result.row_count = result.rows.len();
        result.truncated = true;
    }
}

pub struct SpreadsheetModelQueryTool;

/// The DuckDB projection tables raw SQL can read, with their key columns —
/// shown in the sql parameter schema and appended to unclassified query failures so
/// the model never has to guess table or column names. Derived from
/// `storage::spreadsheet_model::apply_duckdb_schema`; a unit test keeps the two
/// in sync.
const QUERY_SQL_GUIDANCE: &str = "Send exactly one read-only DuckDB statement per call. \
    display_value may be empty text, not NULL. For dates use TRY_STRPTIME(NULLIF(display_value, ''), \
    '%m/%d/%Y') with the actual format; for numbers use TRY_CAST. Review/count failed conversions before filtering NULLs.";

const QUERY_SCHEMA_SUMMARY: &str = "Tables: \
    sheets(id, model_id, sheet_index, name, start_row, start_column, row_count, column_count, visibility); \
    cells(model_id, sheet_id, sheet_name, row_index, column_index, cell_ref, display_value, value_json, value_type, formula, number_format, source_id, assumption_id); \
    formulas(model_id, sheet_id, cell_ref, formula, normalized_formula); \
    cell_values(model_id, sheet_id, cell_ref, value_json, calculated_value_json); \
    formats(model_id, sheet_id, cell_ref, format_json); \
    comments(model_id, sheet_id, cell_ref, author, body); \
    sources(model_id, title, uri, source_type, excerpt, retrieved_at); \
    assumptions(model_id, label, value_json, source_id, rationale); \
    dependencies(model_id, sheet_id, cell_ref, depends_on_sheet_id, depends_on_cell_ref, depends_on_cell_end, depends_on_first_row, depends_on_last_row, depends_on_first_col, depends_on_last_col, dependency_kind); \
    diagnostics(model_id, sheet_id, cell_ref, diagnostic_kind, severity, message); \
    named_ranges(id, model_id, sheet_id, scope_sheet_id, name, range_ref, hidden); \
    column_widths(model_id, sheet_id, col, width); \
    row_heights(model_id, sheet_id, row, height); \
    cell_styles(model_id, sheet_id, cell_ref, font_color, bold, italic, underline, fill_color, border_json, align_h, align_v); \
    charts(id, model_id, sheet_id, sheet_name, anchor_cell, width_px, height_px, spec_json); \
    exports(model_id, snapshot_id, format, path, content_hash). \
    Example: SELECT sheet_name, cell_ref, display_value, formula FROM cells \
    WHERE sheet_name='Sheet1' ORDER BY row_index, column_index LIMIT 50. \
    There is no value column: display_value is formatted text, value_json the typed value, \
    value_type n/b/e/s (e = a real error). \
    Formula search: use the formula_search template with \
    {\"sheet\":\"Sheet1\",\"formula\":\"SUM(I4:I11)\"}; the formulas table has \
    sheet_id, not sheet_name. \
    Row lookup: after identifying table columns, use row_lookup with \
    {\"sheet\":\"tlog\",\"keyColumn\":\"A\",\"keyValue\":\"cust1\",\"valueColumn\":\"C\"} \
    instead of scanning the workbook repeatedly. \
    Tables carrying sheet_id join to sheets.id (never sheets.sheet_index); for common \
    cell/value/format inspection prefer the cell_range template with params \
    {\"sheet\":\"Sheet1\",\"range\":\"A1:C20\"}. \
    charts.id is what add_chart/update_chart/delete_chart reference as chart_id. \
    Note: column_widths.width and row_heights.height store pixels, not the \
    Excel units the edit operations take (chars = (px-5)/7, points = px/2). \
    Pattern matching: DuckDB has no REGEXP operator — use LIKE ('O%') or \
    regexp_matches(cell_ref, '^[NO]').";

/// The wrong guesses that cost real turns, turned into a one-line
/// correction: a sheet queried as if it were a table; a string literal in
/// double quotes, which DuckDB reads as a column; sheet_name on a table that
/// carries sheet_id (join sheets); and a column that exists but on a
/// different table. Known failures get a focused correction instead of the
/// full schema; unclassified failures still receive the schema.
fn query_failure_hint(error: &str) -> Option<String> {
    if error.contains("Only one read-only SQL statement") {
        return Some("Send exactly one read-only DuckDB statement per call. Remove the second statement or send it in a separate inspect query. No edits were made.".into());
    }
    if error.contains("Could not parse string") || error.contains("Conversion Error") {
        return Some("display_value is formatted text and may be an empty string (not NULL). Use TRY_STRPTIME(NULLIF(display_value, ''), '%m/%d/%Y') with the actual date format, or TRY_CAST for numeric conversions. Count and inspect nonblank values that convert to NULL before excluding them; do not silently drop invalid data. No edits were made.".into());
    }

    if let Some(name) = error
        .split_once("Table with name ")
        .and_then(|(_, rest)| rest.split_once(" does not exist"))
        .map(|(name, _)| name.trim())
        .filter(|name| !name.is_empty())
    {
        return Some(format!(
            "If '{name}' is a sheet, note that sheets are not tables: query the cells table \
             and filter by sheet name, e.g. SELECT cell_ref, display_value FROM cells \
             WHERE sheet_name='{name}'."
        ));
    }
    // DuckDB names a missing column in two forms; the second is the aliased
    // one ("Table \"d\" does not have a column named ...").
    let column = error
        .split_once("Referenced column \"")
        .or_else(|| error.split_once("does not have a column named \""))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(column, _)| column)
        .filter(|column| !column.is_empty())?;
    if column.contains(['\'', '%']) || column.contains(char::is_whitespace) {
        return Some(
            "DuckDB reads double quotes as column names: write string literals in single \
             quotes and double an embedded quote, e.g. formula LIKE '%''GAAP_Financials''%'."
                .into(),
        );
    }
    // DuckDB's candidate bindings name sheet_id when the table has it; a
    // table without one (sources, exports) falls through to the owners.
    if column == "sheet_name" && error.contains("\"sheet_id\"") {
        return Some(
            "This table has sheet_id, not sheet_name (only cells and charts have it): JOIN \
             sheets s ON s.id = t.sheet_id AND s.model_id = t.model_id, then filter on s.name."
                .into(),
        );
    }
    let owners: Vec<&str> = QUERY_SCHEMA_SUMMARY
        .split("); ")
        .filter_map(|entry| entry.split_once('('))
        .filter(|(_, columns)| {
            columns
                .trim_end_matches(['.', ')'])
                .split(',')
                .any(|name| name.trim() == column)
        })
        .map(|(table, _)| table.rsplit(' ').next().unwrap_or(table).trim())
        .collect();
    if owners.is_empty() {
        return None;
    }
    Some(format!(
        "Column '{column}' exists on {}, not on the table you queried — join or query that \
         table instead.",
        owners.join(", ")
    ))
}

#[async_trait]
impl Tool for SpreadsheetModelQueryTool {
    fn name(&self) -> &str {
        "spreadsheet_model_query"
    }

    fn description(&self) -> &str {
        "Run a named safe query template or exactly one read-only SQL statement against a queryable spreadsheet model's DuckDB tables. \
         Use this to inspect sheets, cells, formulas, sources, assumptions, \
         dependencies, diagnostics, and model outputs without dumping a whole workbook. \
         Successful result rows are captured as citeable spreadsheet evidence; select \
         sheet_name and cell_ref whenever possible so citations identify the live cells. \
         For row-oriented table lookups, inspect a bounded header range once and then \
         use row_lookup; do not repeatedly scan all sheets or all populated rows. \
         Tables for raw SQL: sheets, cells, formulas, cell_values, formats, comments, \
         sources, assumptions, dependencies, diagnostics, named_ranges, column_widths, \
         row_heights, cell_styles, charts, exports."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "modelId": { "type": "string" },
                "sql": { "type": "string", "description": format!("{QUERY_SQL_GUIDANCE} {QUERY_SCHEMA_SUMMARY}") },
                "template": {
                    "type": "string",
                    "enum": [
                        "formula_audit",
                        "source_coverage",
                        "hardcode_audit",
                        "dependency_trace",
                        "assumption_book",
                        "diagnostics",
                        "scenario_outputs",
                        "cell_range",
                        "formula_search",
                        "row_lookup"
                    ]
                },
                "params": {
                    "type": "object",
                    "description": "Params (unknown fields rejected): formula_audit/diagnostics{sheet?}; hardcode_audit{sheet?,minColumn?:2} (includes text constants); source_coverage{sheet?,missingOnly?:true}; dependency_trace{cell,sheet?}; formula_search{formula,sheet?}; row_lookup{sheet,keyColumn,keyValue,valueColumn} (columns: A, BC); cell_range{sheet,range,styles?:false} (one A1 rectangle). Omit sheet for workbook-wide audits. assumption_book/scenario_outputs take none. cell_range returns one row per non-empty cell; styles:true adds formatting."
                },
                "maxRows": { "type": "integer", "default": 200, "description": "Row cap, default 200, hard limit 500. Results are also size-capped; when 'truncated' is true, narrow the query or page with LIMIT/OFFSET instead of raising maxRows. cell_range returns one row per cell (A1:I63 can be 567 rows), so read tall ranges in row bands. maxCells is summary's cell budget and does not apply to query." }
            },
            "required": ["modelId"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Reads a spreadsheet model DuckDB file. Named templates are preferred; raw SQL must be read-only."
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let model_id = match input.get("modelId").and_then(Value::as_str) {
            Some(value) => value,
            None => return ToolResult::error("Missing 'modelId' parameter"),
        };
        // Hard-clamped regardless of what the model asks: an uncapped
        // maxRows let one query dump 5,000 wide rows (~300k tokens) into
        // the transcript, blowing provider per-request rate ceilings.
        let max_rows = input
            .get("maxRows")
            .and_then(Value::as_u64)
            .unwrap_or(200)
            .min(QUERY_MAX_ROWS) as usize;
        let result = if let Some(template) = input.get("template").and_then(Value::as_str) {
            spreadsheet_model::query_model_template(
                model_id,
                template,
                input.get("params").unwrap_or(&Value::Null),
                max_rows,
            )
        } else if let Some(sql) = input.get("sql").and_then(Value::as_str) {
            spreadsheet_model::query_model(model_id, sql, max_rows)
        } else {
            return ToolResult::error(format!(
                "Missing 'sql' or 'template' parameter. Available templates: {}. {QUERY_SCHEMA_SUMMARY}",
                spreadsheet_model::spreadsheet_model_query_template_names().join(", ")
            ));
        };
        match result {
            Ok(mut result) => {
                truncate_query_result_for_context(&mut result);
                ToolResult::ok(&result)
            }
            // Put an actionable fix first; avoid an unrelated schema dump when
            // the error is already understood.
            Err(error) => {
                let error = error.to_string();
                if input.get("template").is_some() {
                    return ToolResult::error(format!("Spreadsheet model query failed: {error}. Correct the named template parameter and retry; no edits were made."));
                }
                match query_failure_hint(&error) {
                    Some(hint) => ToolResult::error(format!(
                        "Spreadsheet model query failed: {error}. Recovery: {hint}"
                    )),
                    None => ToolResult::error(format!(
                        "Spreadsheet model query failed: {error}. {QUERY_SCHEMA_SUMMARY}"
                    )),
                }
            }
        }
    }

    fn evidence_from_result(&self, input: &Value, result: &ToolResult) -> Vec<EvidenceRecord> {
        spreadsheet_query_evidence(input, result)
            .into_iter()
            .collect()
    }
}

/// Capture one immutable evidence passage per successful model query. The
/// passage keeps every returned row together so a 200-row audit doesn't add
/// 200 citation markers to the model context. During answer finalization the
/// shared evidence registry resolves each marker to the row-sized excerpt
/// that supports that particular claim.
fn spreadsheet_query_evidence(input: &Value, result: &ToolResult) -> Option<EvidenceRecord> {
    if !result.success {
        return None;
    }
    let query: SpreadsheetModelQueryResult =
        serde_json::from_str(result.output.as_deref()?).ok()?;
    if query.rows.is_empty() || query.columns.is_empty() {
        return None;
    }

    let model_id = query.model_id.trim();
    if model_id.is_empty() {
        return None;
    }
    let record = spreadsheet_model::get_model_record(model_id).ok();
    let source_title = spreadsheet_model::model_title(model_id)
        .ok()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| format!("Spreadsheet model {model_id}"));
    let source_path = record
        .as_ref()
        .and_then(|model| model.source_path.clone())
        .filter(|path| !path.trim().is_empty());
    let location = source_path
        .clone()
        .unwrap_or_else(|| format!("glasswork://spreadsheet/{model_id}"));

    let anchors = spreadsheet_query_cell_anchors(&query);
    let (anchor_kind, anchor_label) = spreadsheet_query_anchor(&anchors);
    let (passage_text, numeric_cells) = spreadsheet_query_passage(&query, &anchors);
    let query_template = input
        .get("template")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let query_sql = input
        .get("sql")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let query_kind = if query_template.is_some() {
        "template"
    } else {
        "sql"
    };
    // Raw SQL can synthesize cell_ref/display_value aliases. It provides
    // query provenance, but cannot attest a model cell's numeric value.
    let numeric_cells = if query_template == Some("cell_range") && query_sql.is_none() {
        numeric_cells
    } else {
        Vec::new()
    };
    let mut evidence = EvidenceRecord::captured(
        "spreadsheet",
        source_title,
        location,
        passage_text,
        None,
        json!({
            "modelId": model_id,
            "sourcePath": source_path,
            "queryKind": query_kind,
            "queryTemplate": query_template,
            "querySql": query_sql,
            "queryRowCount": query.row_count,
            "resultTruncated": query.truncated,
            "columns": query.columns,
            "cellAnchors": anchors,
            (super::evidence::NUMERIC_CELL_EVIDENCE_KEY): numeric_cells,
            "liveModelSnapshot": true,
        }),
    )?;
    evidence.anchor_kind = Some(anchor_kind);
    evidence.anchor_label = Some(anchor_label);
    if let Some(first) = anchors.first() {
        if let Some((sheet, cell)) = first.split_once('!') {
            if let Some(metadata) = evidence.metadata.as_object_mut() {
                metadata.insert("sheetName".to_string(), Value::String(sheet.to_string()));
                metadata.insert("cellRef".to_string(), Value::String(cell.to_string()));
            }
        }
    }
    Some(evidence)
}

/// Narrow broad spreadsheet-query evidence to the row that supports the
/// accepted answer, then make the row's live cell the Workbench handoff
/// target. Work mode can intentionally omit inline citation markers; this
/// keeps its source-level chip precise instead of inheriting the first row
/// (often A1) from a multi-row query.
pub(crate) fn resolve_spreadsheet_evidence_for_claim(
    evidence: EvidenceRecord,
    claim: &str,
) -> EvidenceRecord {
    let original = evidence.clone();
    let mut resolved = evidence
        .resolve_for_claim(Some(claim))
        .unwrap_or_else(|| original.clone());
    // Typed predicate verification already selected the exact captured row.
    // A lexical second pass must not move a comparison to a different value.
    if resolved
        .metadata
        .get(super::evidence::VERIFIED_NUMERIC_CELL_CLAIM_KEY)
        .and_then(Value::as_bool)
        == Some(true)
    {
        return resolved;
    }
    let row_anchor = best_spreadsheet_row_for_claim(&original.passage_text, claim);
    if let Some((line, start, end, _, _)) = &row_anchor {
        resolved.excerpt = line.clone();
        resolved.source_offset_start = Some(*start);
        resolved.source_offset_end = Some(*end);
    }
    let anchor = row_anchor
        .map(|(_, _, _, sheet_name, cell_ref)| (sheet_name, cell_ref))
        .or_else(|| spreadsheet_anchor_from_excerpt(&resolved.excerpt));
    let Some((sheet_name, cell_ref)) = anchor else {
        return resolved;
    };
    resolved.anchor_kind = Some("spreadsheet_cell".to_string());
    resolved.anchor_label = Some(format!("{sheet_name}!{cell_ref}"));
    if let Some(metadata) = resolved.metadata.as_object_mut() {
        metadata.insert("sheetName".to_string(), Value::String(sheet_name));
        metadata.insert("cellRef".to_string(), Value::String(cell_ref));
    }
    resolved
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedAnswerAnchor {
    pub kind: String,
    pub raw: String,
    pub reference: String,
    pub model_id: Option<String>,
    pub source_path: Option<String>,
    pub sheet_name: Option<String>,
    pub cell_ref: Option<String>,
    pub range_ref: Option<String>,
    pub alive: bool,
    pub role: String,
    pub display_value: Option<String>,
    pub formula: Option<String>,
    pub number_format: Option<String>,
    pub label: Option<String>,
    pub unit: Option<String>,
    pub source_id: Option<String>,
    pub assumption: Option<Value>,
}

/// The live models an answer may take values from.
#[derive(Debug, Default)]
pub(crate) struct AnswerModels {
    pub ids: Vec<String>,
    /// Model id to the file this run last saved it as.
    pub saved_as: HashMap<String, String>,
}

/// A workbook that an answer may take values from.
struct AnswerWorkbook {
    model_id: String,
    source_path: Option<String>,
    saved_path: Option<String>,
    title: Option<String>,
}

impl AnswerWorkbook {
    /// Whether an anchor's `[name]` means this workbook: its resource id, its
    /// title, or the path it came from or was saved as, or the end of one.
    fn is_named(&self, name: &str) -> bool {
        let name = name.replace('\\', "/").to_lowercase();
        if name.is_empty() {
            return false;
        }
        let title = self.title.as_deref().unwrap_or_default().trim();
        name == self.model_id.to_lowercase()
            || name == title.to_lowercase()
            || [&self.source_path, &self.saved_path]
                .into_iter()
                .flatten()
                .map(|path| path.replace('\\', "/").to_lowercase())
                .any(|path| path == name || path.ends_with(&format!("/{name}")))
    }
}

/// The workbooks behind an answer: the caller's, then any other that this
/// run's evidence came from.
fn answer_workbooks(
    models: &AnswerModels,
    ledger: &super::evidence::EvidenceRegistry,
) -> Vec<AnswerWorkbook> {
    let evidence = ledger.records_for_source_types(&["spreadsheet"]);
    let cited = evidence
        .iter()
        .filter_map(|record| record.metadata.get("modelId")?.as_str());
    let mut seen = HashSet::new();
    models
        .ids
        .iter()
        .map(String::as_str)
        .chain(cited)
        .filter(|model_id| seen.insert(model_id.to_string()))
        .map(|model_id| AnswerWorkbook {
            model_id: model_id.to_string(),
            source_path: spreadsheet_model::get_model_record(model_id)
                .ok()
                .and_then(|record| record.source_path),
            saved_path: models.saved_as.get(model_id).cloned(),
            title: spreadsheet_model::model_title(model_id).ok(),
        })
        .collect()
}

/// The shortest name an anchor can use for this workbook and no other: the
/// file name, a longer end of the path, or the resource id.
fn answer_workbook_name(workbook: &AnswerWorkbook, workbooks: &[AnswerWorkbook]) -> String {
    let path = workbook.source_path.as_deref().unwrap_or_default();
    let path = path.replace('\\', "/");
    path.rmatch_indices('/')
        .map(|(slash, _)| &path[slash + 1..])
        .chain(workbook.title.as_deref())
        .find(|name| {
            // `]]` would end the anchor early.
            !name.contains("]]")
                && !name.ends_with(']')
                && workbooks
                    .iter()
                    .filter(|other| other.is_named(name))
                    .count()
                    == 1
        })
        .unwrap_or(&workbook.model_id)
        .to_string()
}

/// How an anchor refers to a cell that this run's evidence read: with its
/// workbook only when the answer has more than one.
fn evidence_reference(
    record: &EvidenceRecord,
    reference: &str,
    workbooks: &[AnswerWorkbook],
) -> String {
    let model_id = record.metadata.get("modelId").and_then(Value::as_str);
    match workbooks
        .iter()
        .find(|workbook| Some(workbook.model_id.as_str()) == model_id)
    {
        Some(workbook) if workbooks.len() > 1 => {
            format!("[{}]{reference}", answer_workbook_name(workbook, workbooks))
        }
        _ => reference.to_string(),
    }
}

/// Resolve an answer's anchors against the workbooks it may take values from.
/// An anchor that names its workbook resolves there. One that names none
/// resolves when only one workbook has what it points at, or when all that do
/// agree on it; otherwise it stays dead with no model id, because showing one
/// workbook's number for another's looks right and is wrong.
pub(crate) fn resolve_answer_anchors(
    answer: &str,
    models: &AnswerModels,
    ledger: &super::evidence::EvidenceRegistry,
) -> Vec<ResolvedAnswerAnchor> {
    let workbooks = answer_workbooks(models, ledger);
    let mut parsed_anchors = parse_answer_anchors(answer);
    // Prompt compliance is not a correctness boundary. When a model returns
    // a plain A1 reference instead of explicit anchor syntax, promote an
    // unambiguous cell that came from this run's spreadsheet evidence. This
    // is evidence-bounded (never a global A1 regex over arbitrary prose) and
    // gives the renderer a live navigation target instead of a dead string.
    if parsed_anchors.is_empty() {
        parsed_anchors = bare_answer_cell_anchors(answer, ledger, &workbooks);
    }
    // Presentation must not depend on perfect anchor syntax or on repeating
    // every cell reference in prose. A small final query already proves the
    // exact cells behind a lookup; surface those cells in the Answer map even
    // when the model states only the total.
    if parsed_anchors.is_empty() {
        parsed_anchors = latest_small_query_cell_anchors(ledger, &workbooks);
    }
    let mut resolved = parsed_anchors
        .into_iter()
        .map(|parsed| resolve_answer_anchor(parsed, &workbooks))
        .collect::<Vec<_>>();
    attach_answer_anchor_context(&mut resolved);
    append_plain_value_anchors(answer, &mut resolved);
    let mut seen = HashSet::new();
    resolved.retain(|anchor| {
        seen.insert((
            anchor.kind.to_ascii_lowercase(),
            anchor.reference.to_ascii_uppercase(),
        ))
    });
    resolved
}

fn resolve_answer_anchor(
    parsed: ParsedAnswerAnchor,
    workbooks: &[AnswerWorkbook],
) -> ResolvedAnswerAnchor {
    let (named, reference) = split_anchor_workbook(&parsed.reference);
    let fits = workbooks
        .iter()
        .filter(|workbook| named.as_deref().is_none_or(|name| workbook.is_named(name)))
        .collect::<Vec<_>>();
    if let [workbook] = fits.as_slice() {
        return resolve_anchor_in_workbook(&parsed, &reference, Some(workbook));
    }
    let mut found = fits
        .into_iter()
        .map(|workbook| resolve_anchor_in_workbook(&parsed, &reference, Some(workbook)))
        .filter(|anchor| anchor.alive)
        .collect::<Vec<_>>();
    // Agreement is about the content shown. A range, a name or a batch shows
    // none, so opening the first workbook for one would be a guess.
    let agree = found.len() == 1
        || (matches!(parsed.kind.as_str(), "cell" | "val" | "assumption")
            && found.windows(2).all(|pair| {
                let shown = |anchor: &ResolvedAnswerAnchor| {
                    (
                        anchor.sheet_name.clone(),
                        anchor.display_value.clone(),
                        anchor.formula.clone(),
                    )
                };
                shown(&pair[0]) == shown(&pair[1])
            }));
    if agree && !found.is_empty() {
        return found.swap_remove(0);
    }
    resolve_anchor_in_workbook(&parsed, &reference, None)
}

/// Read what an anchor points at in one workbook. With no workbook, or nothing
/// there, the anchor stays dead.
fn resolve_anchor_in_workbook(
    parsed: &ParsedAnswerAnchor,
    reference: &str,
    workbook: Option<&AnswerWorkbook>,
) -> ResolvedAnswerAnchor {
    let mut resolved = ResolvedAnswerAnchor {
        kind: parsed.kind.clone(),
        raw: parsed.raw.clone(),
        reference: parsed.reference.clone(),
        model_id: workbook.map(|workbook| workbook.model_id.clone()),
        source_path: workbook.and_then(|workbook| workbook.source_path.clone()),
        sheet_name: None,
        cell_ref: None,
        range_ref: None,
        alive: false,
        role: "ghost".to_string(),
        display_value: None,
        formula: None,
        number_format: None,
        label: None,
        unit: None,
        source_id: None,
        assumption: None,
    };
    let Some(workbook) = workbook else {
        return resolved;
    };
    let model_id = workbook.model_id.as_str();
    match parsed.kind.as_str() {
        "cell" | "range" | "val" => {
            let (sheet, raw_ref) = reference
                .rsplit_once('!')
                .map(|(sheet, value)| (Some(sheet.trim_matches('\'').to_string()), value))
                .unwrap_or((None, reference));
            let mut endpoints = raw_ref.split(':');
            let Some(cell_ref) = endpoints.next().and_then(normalize_cell_ref) else {
                return resolved;
            };
            let end_ref = endpoints
                .next()
                .and_then(normalize_cell_ref)
                .unwrap_or_else(|| cell_ref.clone());
            let range_ref = if end_ref == cell_ref {
                cell_ref.clone()
            } else {
                format!("{cell_ref}:{end_ref}")
            };
            resolved.sheet_name = sheet.clone();
            resolved.cell_ref = Some(cell_ref.clone());
            resolved.range_ref = Some(range_ref);
            if let Ok(mut cells) =
                spreadsheet_model::read_live_cells(model_id, &[(sheet, cell_ref)])
            {
                if let Some(cell) = cells.pop() {
                    resolved.alive = true;
                    resolved.sheet_name = Some(cell.sheet_name);
                    resolved.cell_ref = Some(cell.cell_ref);
                    resolved.display_value = cell
                        .display_value
                        .or_else(|| cell.calculated_value_json.as_ref().map(value_display));
                    resolved.formula = cell.formula;
                    resolved.number_format = cell.number_format;
                    resolved.source_id = cell.source_id;
                    resolved.role = if cell.value_type.as_deref() == Some("e") {
                        "error"
                    } else if resolved.formula.is_some() {
                        "output"
                    } else {
                        "input"
                    }
                    .to_string();
                }
            }
        }
        "name" => {
            if let Ok(Some(range)) = spreadsheet_model::resolve_named_range(model_id, reference) {
                resolved.alive = true;
                resolved.role = "output".to_string();
                resolved.sheet_name = Some(range.sheet_name);
                resolved.range_ref = Some(range.range_ref.clone());
                resolved.cell_ref = range
                    .range_ref
                    .split(':')
                    .next()
                    .and_then(normalize_cell_ref);
            }
        }
        "assumption" => {
            if let Ok(book) = spreadsheet_model::query_model_template(
                model_id,
                "assumption_book",
                &json!({}),
                500,
            ) {
                if let Some(row) = book.rows.into_iter().find(|row| {
                    row.get(1)
                        .and_then(Value::as_str)
                        .is_some_and(|label| label.eq_ignore_ascii_case(reference))
                }) {
                    resolved.alive = true;
                    resolved.role = "input".to_string();
                    resolved.assumption = row.get(2).cloned();
                    resolved.display_value = row.get(2).map(value_display);
                }
            }
        }
        "batch" => {
            if let Ok(sequence) = reference.parse::<i64>() {
                if let Ok(batches) = spreadsheet_model::list_change_batches(model_id) {
                    if batches.iter().any(|batch| batch.sequence == sequence) {
                        resolved.alive = true;
                        resolved.role = "touched".to_string();
                        resolved.display_value = Some(format!("Batch {sequence}"));
                    }
                }
            }
        }
        _ => {}
    }
    resolved
}

/// Attach the business label and unit that explain a live value. This is
/// presentation metadata, derived from nearby cells rather than guessed
/// from the answer, and is shared by chip tooltips and the final-narrative
/// validator below.
fn attach_answer_anchor_context(anchors: &mut [ResolvedAnswerAnchor]) {
    for anchor in anchors.iter_mut().filter(|anchor| {
        anchor.alive
            && matches!(anchor.kind.as_str(), "cell" | "val")
            && anchor.sheet_name.is_some()
            && anchor.cell_ref.is_some()
    }) {
        let (Some(model_id), Some(sheet), Some(cell_ref)) = (
            anchor.model_id.as_deref(),
            anchor.sheet_name.as_deref(),
            anchor.cell_ref.as_deref(),
        ) else {
            continue;
        };
        let Some((col, row)) = parse_cell_ref(cell_ref) else {
            continue;
        };
        let sheet_sql = format!("'{}'", sheet.replace('\'', "''"));
        let sql = format!(
            "SELECT row_index, column_index, COALESCE(display_value, ''), formula
             FROM cells
             WHERE sheet_name = {sheet_sql}
               AND (
                 (row_index = {row} AND column_index BETWEEN {} AND {})
                 OR
                 (column_index = {col} AND row_index BETWEEN {} AND {})
               )
             ORDER BY row_index, column_index",
            col.saturating_sub(8).max(1),
            col + 4,
            row.saturating_sub(40).max(1),
            row.saturating_sub(1),
        );
        let Ok(result) = spreadsheet_model::query_model(model_id, &sql, 100) else {
            continue;
        };
        let mut row_labels = Vec::new();
        let mut column_labels = Vec::new();
        let mut right_labels = Vec::new();
        for item in result.rows {
            let Some(item_row) = item
                .first()
                .and_then(Value::as_i64)
                .map(|value| value as usize)
            else {
                continue;
            };
            let Some(item_col) = item
                .get(1)
                .and_then(Value::as_i64)
                .map(|value| value as usize)
            else {
                continue;
            };
            let Some(text) = item.get(2).and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            let formula = item.get(3).filter(|value| !value.is_null());
            if formula.is_some() || !looks_like_business_label(text) {
                continue;
            }
            if item_row == row && item_col < col {
                row_labels.push((item_col, text.to_string()));
            } else if item_col == col && item_row < row {
                column_labels.push((item_row, text.to_string()));
            } else if item_row == row && item_col > col {
                right_labels.push((item_col, text.to_string()));
            }
        }
        row_labels.sort_by_key(|(position, _)| std::cmp::Reverse(*position));
        column_labels.sort_by_key(|(position, _)| std::cmp::Reverse(*position));
        right_labels.sort_by_key(|(position, _)| *position);

        let row_label = row_labels.first().map(|(_, label)| label.as_str());
        let column_label = column_labels.first().map(|(_, label)| label.as_str());
        anchor.label = business_label(row_label, column_label);
        anchor.unit = anchor
            .label
            .as_deref()
            .and_then(unit_from_label)
            .or_else(|| {
                right_labels
                    .iter()
                    .map(|(_, label)| label.as_str())
                    .find_map(unit_from_label)
            })
            .or_else(|| unit_from_number_format(anchor.number_format.as_deref()));
    }
}

fn looks_like_business_label(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    let numeric = trimmed
        .trim_matches(|character: char| {
            character.is_whitespace()
                || matches!(
                    character,
                    '$' | ',' | '%' | '(' | ')' | '+' | '-' | '\u{20ac}' | '\u{00a3}' | '\u{00a5}'
                )
        })
        .parse::<f64>()
        .is_ok();
    !numeric
}

fn business_label(row_label: Option<&str>, column_label: Option<&str>) -> Option<String> {
    match (row_label, column_label) {
        (Some(row), Some(_)) if business_metric(row).is_some() => Some(row.to_string()),
        (Some(row), Some(column)) if business_metric(column).is_some() => {
            Some(format!("{row} {column}"))
        }
        (Some(row), _) => Some(row.to_string()),
        (None, Some(column)) => Some(column.to_string()),
        _ => None,
    }
}

fn unit_from_label(label: &str) -> Option<String> {
    let lowered = label.to_ascii_lowercase();
    for separator in [" per ", " / "] {
        if let Some((_, unit)) = lowered.rsplit_once(separator) {
            let unit = unit.trim();
            if !unit.is_empty() && unit.len() <= 40 {
                return Some(unit.to_string());
            }
        }
    }
    None
}

fn unit_from_number_format(format: Option<&str>) -> Option<String> {
    let format = format?;
    if format.contains('%') {
        Some("%".to_string())
    } else if format.contains('$') {
        Some("$".to_string())
    } else if format.contains('\u{20ac}') {
        Some("EUR".to_string())
    } else if format.contains('\u{00a3}') {
        Some("GBP".to_string())
    } else if format.contains('\u{00a5}') {
        Some("JPY".to_string())
    } else {
        None
    }
}

fn business_metric(value: &str) -> Option<&'static str> {
    let value = value.to_ascii_lowercase();
    let contains_any = |terms: &[&str]| terms.iter().any(|term| value.contains(term));
    if contains_any(&["margin", "rate", "growth", "percentage", "percent"]) {
        Some("margin/rate")
    } else if contains_any(&["revenue", "sales", "income"]) {
        Some("revenue")
    } else if contains_any(&["cogs", "cost", "expense"]) {
        Some("cost")
    } else if contains_any(&["profit", "ebitda"]) {
        Some("profit")
    } else if contains_any(&["price"]) {
        Some("price")
    } else if contains_any(&["units", "unit count", "count", "quantity", "volume"]) {
        Some("units/count")
    } else {
        None
    }
}

/// Reasons a workbook answer's prose does not match the live cells it
/// cites, or that an anchor does not say which workbook it means. Only
/// clearly classified business metrics are checked; ambiguous
/// labels fail open rather than forcing brittle prose.
pub(crate) fn spreadsheet_narrative_issues(
    answer: &str,
    models: &AnswerModels,
    ledger: &super::evidence::EvidenceRegistry,
) -> Vec<String> {
    let anchors = resolve_answer_anchors(answer, models, ledger);
    let mut issues = unplaced_anchor_issues(&anchors, &answer_workbooks(models, ledger));
    for anchor in anchors
        .iter()
        .filter(|anchor| anchor.kind == "val" && anchor.alive)
    {
        let Some(label) = anchor.label.as_deref() else {
            continue;
        };
        let Some(expected_metric) = business_metric(label) else {
            continue;
        };
        let marker = if answer.contains(&anchor.raw) {
            anchor.raw.as_str()
        } else {
            continue;
        };
        let Some(start) = answer.find(marker) else {
            continue;
        };
        let line_start = answer[..start].rfind('\n').map_or(0, |index| index + 1);
        let line_end = answer[start..]
            .find('\n')
            .map_or(answer.len(), |index| start + index);
        let clause = &answer[line_start..line_end];
        let actual_metric = business_metric(clause);
        if actual_metric != Some(expected_metric) {
            issues.push(format!(
                "{} is labeled {:?} ({expected_metric}) in the workbook, but its answer line was {:?}",
                anchor.reference,
                label,
                clause.trim()
            ));
            continue;
        }
        if let Some(unit) = anchor
            .unit
            .as_deref()
            .filter(|unit| !matches!(*unit, "$" | "%" | "EUR" | "GBP" | "JPY"))
        {
            if !clause
                .to_ascii_lowercase()
                .contains(&unit.to_ascii_lowercase())
            {
                issues.push(format!(
                    "{} uses unit {:?} in the workbook label, but its answer line omitted that unit",
                    anchor.reference, unit
                ));
            }
        }
    }
    issues
}

fn unplaced_anchor_issues(
    anchors: &[ResolvedAnswerAnchor],
    workbooks: &[AnswerWorkbook],
) -> Vec<String> {
    let names = workbooks
        .iter()
        .map(|workbook| format!("[{}]", answer_workbook_name(workbook, workbooks)))
        .collect::<Vec<_>>()
        .join(", ");
    anchors
        .iter()
        .filter(|anchor| anchor.model_id.is_none() && !names.is_empty())
        .map(|anchor| {
            format!(
                "{} fits no single workbook this run opened. Put the one it means before the \
                 sheet, as in [[val:[Budget.xlsx]Sheet1!B4]]: {names}",
                anchor.raw
            )
        })
        .collect()
}

/// Turn an evidence-bounded plain workbook value into the protocol marker
/// before the answer is emitted or persisted. The model prompt is the primary
/// contract; this is the host-side correctness backstop. Only `val` anchors
/// that the live projection resolved can rewrite text, and only the first
/// occurrence citations.ts would draw as a chip (the resolver's `raw`) is
/// replaced.
pub(crate) fn anchorize_plain_workbook_values(
    answer: &str,
    anchors: &[ResolvedAnswerAnchor],
) -> String {
    let mut replacements = anchors
        .iter()
        .filter(|anchor| anchor.kind == "val" && anchor.alive)
        .filter_map(|anchor| {
            if anchor.raw.starts_with("[[") {
                return None;
            }
            let span = plain_value_spans(answer, anchor.display_value.as_deref()?)
                .into_iter()
                .find(|span| value_chip_fits(answer, span.start))?;
            Some((
                span.start,
                span.end,
                format!("[[val:{}]]", anchor.reference),
            ))
        })
        .collect::<Vec<_>>();
    replacements.sort_by_key(|(start, _, _)| std::cmp::Reverse(*start));

    let mut anchored = answer.to_string();
    let mut replaced_from = answer.len();
    for (start, end, marker) in replacements {
        if end > replaced_from {
            continue;
        }
        anchored.replace_range(start..end, &marker);
        replaced_from = start;
    }
    anchored
}

fn latest_small_query_cell_anchors(
    ledger: &super::evidence::EvidenceRegistry,
    workbooks: &[AnswerWorkbook],
) -> Vec<ParsedAnswerAnchor> {
    ledger
        .records_for_source_types(&["spreadsheet"])
        .into_iter()
        .rev()
        .find_map(|record| {
            let references = record.metadata.get("cellAnchors")?.as_array()?;
            if references.is_empty() || references.len() > 16 {
                return None;
            }
            let mut seen = HashSet::new();
            let anchors = references
                .iter()
                .filter_map(Value::as_str)
                .filter(|reference| seen.insert(reference.to_ascii_uppercase()))
                .map(|reference| ParsedAnswerAnchor {
                    kind: "cell".to_string(),
                    reference: evidence_reference(&record, reference, workbooks),
                    raw: reference.to_string(),
                    start: 0,
                    end: 0,
                })
                .collect::<Vec<_>>();
            (!anchors.is_empty()).then_some(anchors)
        })
        .unwrap_or_default()
}

fn bare_answer_cell_anchors(
    answer: &str,
    ledger: &super::evidence::EvidenceRegistry,
    workbooks: &[AnswerWorkbook],
) -> Vec<ParsedAnswerAnchor> {
    let mut candidates = BTreeMap::<String, String>::new();
    for record in ledger.records_for_source_types(&["spreadsheet"]) {
        let Some(anchors) = record.metadata.get("cellAnchors").and_then(Value::as_array) else {
            continue;
        };
        for reference in anchors.iter().filter_map(Value::as_str) {
            let Some((_, cell_ref)) = reference.rsplit_once('!') else {
                continue;
            };
            let key = cell_ref.to_ascii_uppercase();
            let reference = evidence_reference(&record, reference, workbooks);
            match candidates.get(&key) {
                Some(existing) if !existing.eq_ignore_ascii_case(&reference) => {
                    // The answer says only "cell B4" but the evidence contains
                    // multiple B4s. Ambiguity must fail closed.
                    candidates.insert(key, String::new());
                }
                None => {
                    candidates.insert(key, reference);
                }
                _ => {}
            }
        }
    }

    let mut promoted = Vec::new();
    for (cell_ref, reference) in candidates {
        if reference.is_empty() {
            continue;
        }
        // A bare token can be prose (Q2 2026, model names, etc.), even when
        // the ledger happens to contain a matching cell. Require cell wording.
        // Same span rule as citations.ts: bold around the phrase
        // (`**Cell Q2**`) is the whole anchor, bold around the reference
        // stays with it, and an unpaired `**` stays text.
        let cell = regex::escape(&cell_ref);
        let pattern = regex::Regex::new(&format!(
            r"(?i)\*\*cell\s+{cell}\b\*\*|\bcell\s+(\*\*{cell}\*\*|{cell}\b)"
        ))
        .expect("escaped cell reference regex");
        let Some(found) = pattern
            .captures_iter(answer)
            .filter_map(|captures| captures.get(1).or_else(|| captures.get(0)))
            .find(|found| !inside_backtick_code(&answer[..found.start()]))
        else {
            continue;
        };
        promoted.push(ParsedAnswerAnchor {
            kind: "cell".to_string(),
            reference,
            raw: found.as_str().to_string(),
            start: found.start(),
            end: found.end(),
        });
    }
    promoted.sort_by_key(|anchor| anchor.start);
    promoted
}

fn inside_backtick_code(prefix: &str) -> bool {
    let mut delimiter_length = 0;
    let mut bytes = prefix.bytes().peekable();
    while let Some(byte) = bytes.next() {
        if byte != b'`' {
            continue;
        }
        let mut length = 1;
        while bytes.peek() == Some(&b'`') {
            bytes.next();
            length += 1;
        }
        if delimiter_length == 0 {
            delimiter_length = length;
        } else if length == delimiter_length {
            delimiter_length = 0;
        }
    }
    delimiter_length > 0
}

/// When the model omitted anchor syntax for both a cell and its displayed
/// value, make the value interactive too. Candidates come only from the
/// already-resolved cells for this answer; duplicate display values fail
/// closed so a value chip always has one navigation target.
fn append_plain_value_anchors(answer: &str, anchors: &mut Vec<ResolvedAnswerAnchor>) {
    let existing_value_refs = anchors
        .iter()
        .filter(|anchor| anchor.kind == "val")
        .map(|anchor| anchor.reference.to_ascii_uppercase())
        .collect::<HashSet<_>>();
    let mut counts = BTreeMap::<String, usize>::new();
    for display in anchors
        .iter()
        .filter(|anchor| anchor.kind == "cell" && anchor.alive)
        .filter_map(|anchor| anchor.display_value.as_deref())
    {
        *counts.entry(display.to_string()).or_default() += 1;
    }

    let mut value_anchors = Vec::new();
    for anchor in anchors
        .iter()
        .filter(|anchor| anchor.kind == "cell" && anchor.alive)
    {
        if existing_value_refs.contains(&anchor.reference.to_ascii_uppercase()) {
            continue;
        }
        let Some(display) = anchor.display_value.as_deref() else {
            continue;
        };
        if display.contains('\n')
            || !display.chars().any(|character| character.is_ascii_digit())
            || counts.get(display) != Some(&1)
        {
            continue;
        }
        // Every occurrence counts as evidence (the narrative check reads
        // it), but `raw` prefers the one a chip can replace.
        let spans = plain_value_spans(answer, display);
        let Some(span) = spans
            .iter()
            .find(|span| value_chip_fits(answer, span.start))
            .or(spans.first())
        else {
            continue;
        };
        let mut value_anchor = anchor.clone();
        value_anchor.kind = "val".to_string();
        value_anchor.raw = answer[span.clone()].to_string();
        value_anchors.push(value_anchor);
    }
    anchors.extend(value_anchors);
}

/// Word-bounded occurrences of a plain workbook value. Same span rule as
/// citations.ts: bold around the value (`**$3,283.4**`) belongs to it, and
/// an unpaired `**` stays text.
fn plain_value_spans(answer: &str, value: &str) -> Vec<std::ops::Range<usize>> {
    if value.is_empty() {
        return Vec::new();
    }
    let value = regex::escape(value);
    let pattern = regex::Regex::new(&format!(r"\*\*{value}\*\*|{value}"))
        .expect("escaped display-value regex");
    let word = |character: char| character.is_ascii_alphanumeric() || character == '_';
    pattern
        .find_iter(answer)
        .filter(|found| {
            !answer[..found.start()]
                .chars()
                .next_back()
                .is_some_and(word)
                && !answer[found.end()..].chars().next().is_some_and(word)
        })
        .map(|found| found.range())
        .collect()
}

/// Whether a value chip can replace the span starting at `start`. A chip
/// splits the text around it into tokens that render one at a time, so a
/// value inside a code span or a bold phrase (`**Total: $3,283.4**`) stays
/// text: the delimiters would straddle the chip.
fn value_chip_fits(answer: &str, start: usize) -> bool {
    let prefix = &answer[..start];
    let line = prefix.rsplit('\n').next().unwrap_or(prefix);
    !inside_backtick_code(prefix) && line.matches("**").count().is_multiple_of(2)
}

fn value_display(value: &Value) -> String {
    value
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| value.to_string())
}

fn best_spreadsheet_row_for_claim(
    passage: &str,
    claim: &str,
) -> Option<(String, i64, i64, String, String)> {
    let claim_upper = claim.to_ascii_uppercase();
    let claim_numbers = spreadsheet_numbers(claim);
    let claim_words = spreadsheet_words(claim);
    passage
        .lines()
        .scan(0usize, |offset, line| {
            let start = *offset;
            *offset += line.len() + 1;
            Some((start, line))
        })
        .filter_map(|(byte_start, line)| {
            let (sheet_name, cell_ref) = spreadsheet_anchor_from_excerpt(line)?;
            let fields = line.split('|').map(str::trim).collect::<Vec<_>>();
            let display_value = fields.iter().find_map(|field| {
                field
                    .strip_prefix("display_value:")
                    .map(str::trim)
                    .filter(|value| !value.eq_ignore_ascii_case("null"))
            });
            let mut score = 0i64;
            if claim_upper
                .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '$')
                .any(|part| part == cell_ref)
            {
                score += 1_000;
            }
            if let Some(display_value) = display_value {
                let display_numbers = spreadsheet_numbers(display_value);
                score += display_numbers
                    .iter()
                    .filter(|value| {
                        claim_numbers
                            .iter()
                            .any(|claim| numbers_equal(**value, *claim))
                    })
                    .count() as i64
                    * 500;
                score += spreadsheet_words(display_value)
                    .iter()
                    .filter(|word| claim_words.contains(*word))
                    .count() as i64
                    * 10;
            }
            let line_words = spreadsheet_words(line);
            score += line_words.intersection(&claim_words).count() as i64;
            (score > 0).then(|| {
                let start = passage[..byte_start].chars().count() as i64;
                let end = start + line.chars().count() as i64;
                (score, line.to_string(), start, end, sheet_name, cell_ref)
            })
        })
        .max_by_key(|(score, _, _, _, _, _)| *score)
        .map(|(_, line, start, end, sheet_name, cell_ref)| (line, start, end, sheet_name, cell_ref))
}

fn spreadsheet_words(value: &str) -> std::collections::HashSet<String> {
    value
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
        .filter(|word| word.len() > 2)
        .filter(|word| {
            !matches!(
                word.as_str(),
                "spreadsheet"
                    | "sheet_name"
                    | "cell_ref"
                    | "display_value"
                    | "formula"
                    | "null"
                    | "row"
                    | "live"
                    | "model"
                    | "query"
            )
        })
        .collect()
}

fn spreadsheet_numbers(value: &str) -> Vec<f64> {
    static NUMBER: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| {
        regex::Regex::new(r"-?[0-9][0-9,]*(?:\.[0-9]+)?").expect("spreadsheet number regex")
    });
    NUMBER
        .find_iter(value)
        .filter_map(|matched| matched.as_str().replace(',', "").parse::<f64>().ok())
        .collect()
}

fn numbers_equal(left: f64, right: f64) -> bool {
    let scale = left.abs().max(right.abs()).max(1.0);
    (left - right).abs() <= f64::EPSILON * scale * 8.0
}

fn spreadsheet_anchor_from_excerpt(excerpt: &str) -> Option<(String, String)> {
    excerpt.lines().find_map(|line| {
        let mut fields = line.split('|').map(str::trim);
        let row_label = fields.next()?;
        if !row_label.starts_with("Row ") {
            return None;
        }
        let anchor = fields.next()?;
        let (sheet_name, cell_ref) = anchor.rsplit_once('!')?;
        let top_cell = cell_ref.split(':').next()?;
        Some((sheet_name.trim().to_string(), normalize_cell_ref(top_cell)?))
    })
}

fn spreadsheet_query_cell_anchors(query: &SpreadsheetModelQueryResult) -> Vec<String> {
    let normalized = query
        .columns
        .iter()
        .map(|column| column.trim().to_ascii_lowercase())
        .collect::<Vec<_>>();
    let sheet_index = normalized
        .iter()
        .position(|column| matches!(column.as_str(), "sheet_name" | "sheet"));
    let cell_index = normalized
        .iter()
        .position(|column| matches!(column.as_str(), "cell_ref" | "cell"));
    let Some(cell_index) = cell_index else {
        return Vec::new();
    };
    let mut anchors = Vec::new();
    for row in &query.rows {
        let Some(cell) = row
            .get(cell_index)
            .and_then(Value::as_str)
            .and_then(normalize_cell_ref)
        else {
            continue;
        };
        let sheet = sheet_index
            .and_then(|index| row.get(index))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let anchor = match sheet {
            Some(sheet) => format!("{sheet}!{cell}"),
            None => cell,
        };
        if !anchors.iter().any(|existing| existing == &anchor) {
            anchors.push(anchor);
        }
    }
    anchors
}

fn spreadsheet_query_anchor(anchors: &[String]) -> (String, String) {
    match anchors {
        [] => ("spreadsheet_query".to_string(), "Query row 1".to_string()),
        [only] => ("spreadsheet_cell".to_string(), only.clone()),
        few if few.len() <= 3 => ("spreadsheet_cells".to_string(), few.join(", ")),
        many => {
            let sheet = many
                .first()
                .and_then(|anchor| anchor.split_once('!'))
                .map(|(sheet, _)| sheet)
                .filter(|sheet| {
                    many.iter().all(|anchor| {
                        anchor
                            .split_once('!')
                            .is_some_and(|(candidate, _)| candidate == *sheet)
                    })
                });
            (
                "spreadsheet_cells".to_string(),
                sheet
                    .map(|sheet| format!("{sheet} · {} cells", many.len()))
                    .unwrap_or_else(|| format!("{} model cells", many.len())),
            )
        }
    }
}

fn spreadsheet_query_passage(
    query: &SpreadsheetModelQueryResult,
    anchors: &[String],
) -> (String, Vec<super::numeric_cell_claim::CapturedCell>) {
    let anchor_by_row = query
        .rows
        .iter()
        .map(|row| spreadsheet_row_anchor(&query.columns, row))
        .collect::<Vec<_>>();
    let mut cells = Vec::new();
    let mut offset = 0i64;
    let mut lines = Vec::with_capacity(query.rows.len() + 1);
    lines.push(format!(
        "Live spreadsheet model query returned {} row{}{}.",
        query.row_count,
        if query.row_count == 1 { "" } else { "s" },
        if query.truncated {
            " (result truncated)"
        } else {
            ""
        }
    ));
    offset += lines[0].chars().count() as i64 + 1;
    for (index, row) in query.rows.iter().enumerate() {
        let fields = query
            .columns
            .iter()
            .zip(row)
            .map(|(column, value)| format!("{column}: {}", spreadsheet_evidence_value(value)))
            .collect::<Vec<_>>()
            .join(" | ");
        let row_anchor = anchor_by_row[index]
            .as_deref()
            .map(|anchor| format!("{anchor} | "))
            .unwrap_or_default();
        let line = format!("Row {} | {row_anchor}{fields}", index + 1);
        let end = offset + line.chars().count() as i64;
        if end <= super::evidence::MAX_CAPTURED_PASSAGE_CHARS as i64 {
            if let Some((sheet, cell)) = anchor_by_row[index]
                .as_deref()
                .and_then(|a| a.split_once('!'))
            {
                let field = |name: &str| {
                    query
                        .columns
                        .iter()
                        .position(|c| c == name)
                        .and_then(|i| row.get(i))
                        .and_then(Value::as_str)
                };
                if let (Some(value), Some(value_type)) =
                    (field("display_value"), field("value_type"))
                {
                    cells.push(super::numeric_cell_claim::CapturedCell {
                        sheet: sheet.to_string(),
                        cell: cell.to_string(),
                        value: value.to_string(),
                        value_type: value_type.to_string(),
                        quote: line.clone(),
                        start: offset,
                        end,
                    });
                }
            }
        }
        offset = end + 1;
        lines.push(line);
    }
    if anchors.is_empty() {
        lines.push("No sheet_name/cell_ref columns were selected; this citation anchors the returned query row rather than a specific cell.".to_string());
    }
    (lines.join("\n"), cells)
}

fn spreadsheet_row_anchor(columns: &[String], row: &[Value]) -> Option<String> {
    let query = SpreadsheetModelQueryResult {
        model_id: String::new(),
        columns: columns.to_vec(),
        rows: vec![row.to_vec()],
        row_count: 1,
        truncated: false,
        total_matched: Some(1),
        complete: None,
        snapshot_id: None,
        ledger_seq: None,
    };
    spreadsheet_query_cell_anchors(&query).into_iter().next()
}

fn spreadsheet_evidence_value(value: &Value) -> String {
    let value = match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".to_string()),
    };
    let compact = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= 2_000 {
        compact
    } else {
        format!("{}…", compact.chars().take(1_999).collect::<String>())
    }
}

const INSPECT_EXAMPLE: &str = "{\"target\":\"/path/to/model.xlsx\",\"request\":{\"type\":\"summary\",\"sheet\":\"Model\",\"range\":\"A1:H40\"}}";

/// Teach the correct call shape on every rejection. A 0ms failure that only
/// says "bad input" costs the model another turn to guess; one that shows a
/// valid call ends the loop.
fn inspect_teach(problem: impl std::fmt::Display) -> String {
    let problem = problem.to_string();
    format!(
        "Spreadsheet model inspect failed: {}. Valid example call: {INSPECT_EXAMPLE}",
        problem.trim_end_matches('.')
    )
}

pub struct SpreadsheetModelInspectTool;

#[async_trait]
impl Tool for SpreadsheetModelInspectTool {
    fn name(&self) -> &str {
        "spreadsheet_model_inspect"
    }

    fn description(&self) -> &str {
        "See what a live spreadsheet model actually RENDERS, so you can verify your own edits. \
         Returns, for a sheet range: each cell's display text, value type, formula, number format \
         and resolved style; plus a 'problems' list of defects you cannot otherwise detect — \
         error cells, numbers too wide for their column (Excel's ####), text overflowing into \
         neighbours, cells that break their row/column formatting pattern, and hardcoded values \
         sitting in a line of formulas. Charts report their bound series values resolved back to \
         cells, so you can confirm the picture matches the numbers. \
         Use this after any styling, number-format, column-width, or chart change; an empty \
         'problems' list is your pass condition. Report findings in your own words — never paste \
         inspect display text into an answer as a literal; workbook values reach the user as \
         [[val:Sheet!Ref]] anchors."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "modelId": { "type": "string" },
                "sheet": {
                    "type": "string",
                    "description": "Sheet name. Defaults to the sheet named in 'range', else the first sheet."
                },
                "range": {
                    "type": "string",
                    "description": "A1 range such as 'A1:H40' or 'Model!A1:H40'. A bare cell ('B4') inspects that one cell. Defaults to the sheet's occupied extents, clamped to maxCells."
                },
                "maxCells": {
                    "type": "integer",
                    "default": 300,
                    "description": "Cell budget (hard cap 1000). Oversized ranges are clamped and reported in 'truncated', never rejected."
                },
                "include": {
                    "type": "array",
                    "items": {
                        "type": "string",
                        "enum": ["cells", "charts", "outliers"]
                    },
                    "description": "Sections to return. Defaults to all three. Use [\"outliers\"] for a cheap problems-only pass."
                }
            },
            "required": ["modelId"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Reads a spreadsheet model's projection. Makes no changes."
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let model_id = match input.get("modelId").and_then(Value::as_str) {
            Some(value) if !value.trim().is_empty() => value.trim().to_string(),
            _ => return ToolResult::error(inspect_teach("missing 'modelId'")),
        };

        let mut request = crate::storage::spreadsheet_inspect::InspectRequest::new(model_id);
        // Accept the aliases models reach for rather than failing the call.
        request.sheet = input
            .get("sheet")
            .or_else(|| input.get("sheetName"))
            .or_else(|| input.get("sheet_name"))
            .and_then(Value::as_str)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        request.range = input
            .get("range")
            .or_else(|| input.get("cellRange"))
            .or_else(|| input.get("cell"))
            .or_else(|| input.get("ref"))
            .and_then(Value::as_str)
            .map(|value| value.replace('$', "").trim().to_string())
            .filter(|value| !value.is_empty());
        if let Some(max_cells) = input
            .get("maxCells")
            .and_then(|value| value.as_u64().or_else(|| value.as_str()?.parse().ok()))
        {
            request.max_cells = max_cells as usize;
        }
        if let Some(include) = input.get("include").and_then(Value::as_array) {
            let wanted: Vec<&str> = include.iter().filter_map(Value::as_str).collect();
            if !wanted.is_empty() {
                request.include_cells = wanted.contains(&"cells");
                request.include_charts = wanted.contains(&"charts");
                request.include_outliers = wanted.contains(&"outliers");
            }
        }

        match tauri::async_runtime::spawn_blocking(move || {
            crate::storage::spreadsheet_inspect::inspect_model(&request)
        })
        .await
        {
            Ok(Ok(report)) => ToolResult::ok(&report),
            Ok(Err(error)) => ToolResult::error(inspect_teach(error)),
            Err(error) => ToolResult::error(inspect_teach(error)),
        }
    }
}

const RENDER_EXAMPLE: &str = "{\"target\":\"/path/to/model.xlsx\",\"request\":{\"type\":\"render\",\"sheet\":\"Model\",\"range\":\"A1:H40\"}}";

/// Teach the correct call shape on every rejection, listing EVERY problem
/// at once. A failure that names one problem at a time costs the model a
/// turn per problem; one that shows a valid call ends the loop.
fn render_teach(problems: &[String]) -> String {
    format!(
        "Spreadsheet model render failed: {}. Valid example call: {RENDER_EXAMPLE}",
        problems
            .iter()
            .map(|problem| problem.trim_end_matches('.'))
            .collect::<Vec<_>>()
            .join("; ")
    )
}

/// Normalised render input, or the full list of what was wrong with it.
fn parse_render_input(
    input: &Value,
) -> Result<crate::spreadsheet::render::RenderRequest, Vec<String>> {
    let mut problems: Vec<String> = Vec::new();

    let model_id = match input.get("modelId").and_then(Value::as_str) {
        Some(value) if !value.trim().is_empty() => value.trim().to_string(),
        _ => {
            problems.push("missing 'modelId' (get one from spreadsheet_model_open)".to_string());
            String::new()
        }
    };
    let mut request = crate::spreadsheet::render::RenderRequest::new(model_id);

    // Accept the aliases models reach for rather than failing the call.
    request.sheet = input
        .get("sheet")
        .or_else(|| input.get("sheetName"))
        .or_else(|| input.get("sheet_name"))
        .and_then(Value::as_str)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    request.range = input
        .get("range")
        .or_else(|| input.get("cellRange"))
        .or_else(|| input.get("region"))
        .and_then(Value::as_str)
        .map(|value| value.replace('$', "").trim().to_string())
        .filter(|value| !value.is_empty());

    for (key, field) in [
        ("headers", &mut request.headers),
        ("gridlines", &mut request.gridlines),
        ("autoColor", &mut request.auto_color),
    ] {
        match input.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::Bool(value)) => *field = *value,
            Some(other) => problems.push(format!("'{key}' must be true or false, got {other}")),
        }
    }

    match input.get("scale") {
        None | Some(Value::Null) => {}
        Some(value) => match value.as_f64() {
            Some(scale) if scale.is_finite() => request.scale = Some(scale),
            _ => problems.push(format!(
                "'scale' must be a number between {} and {}, got {value}",
                crate::spreadsheet::render::layout::MIN_SCALE,
                crate::spreadsheet::render::layout::MAX_SCALE
            )),
        },
    }

    match input.get("highlight") {
        None | Some(Value::Null) => {}
        // One range as a bare string is unambiguous, so accept it rather
        // than spending a round trip teaching bracket syntax.
        Some(Value::String(one)) if !one.trim().is_empty() => {
            request.highlight = vec![one.trim().to_string()]
        }
        Some(Value::Array(values)) => {
            request.highlight = values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            if values.len() > crate::spreadsheet::render::MAX_HIGHLIGHTS {
                problems.push(format!(
                    "'highlight' takes at most {} ranges, got {}",
                    crate::spreadsheet::render::MAX_HIGHLIGHTS,
                    values.len()
                ));
            }
        }
        Some(other) => problems.push(format!(
            "'highlight' must be an A1 range or an array of them, such as [\"B2:C4\"], got {other}"
        )),
    }

    match input.get("outputDir") {
        None | Some(Value::Null) => {}
        Some(Value::String(dir)) if !dir.trim().is_empty() => {
            request.output_dir = Some(PathBuf::from(dir.trim()))
        }
        Some(other) => problems.push(format!("'outputDir' must be a directory path, got {other}")),
    }

    if problems.is_empty() {
        Ok(request)
    } else {
        Err(problems)
    }
}

/// The A1 ranges a teaching text names that the render parser refuses
/// (`A:O` has no row). A sheet prefix (`Model!`) is stripped first.
#[cfg(test)]
pub(crate) fn unparsable_a1_ranges(text: &str) -> Vec<&str> {
    use crate::spreadsheet::a1::{parse_a1_range, parse_cell_ref};
    text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, ':' | '!' | '$')))
        .filter(|token| {
            token
                .split_once(':')
                .is_some_and(|(start, end)| !start.is_empty() && !end.is_empty())
        })
        .filter(|token| {
            let body = token.rsplit('!').next().unwrap_or(token);
            parse_a1_range(body)
                .or_else(|| parse_cell_ref(body).map(|cell| (cell, cell)))
                .is_none()
        })
        .collect()
}

/// What a render `range` description must say about oversized regions:
/// refused without scale; with an explicit scale, clamped to
/// MAX_RENDER_ROWS x MAX_RENDER_COLS and drawn (`resolve_scale` clamps an
/// explicit scale to the floor and never refuses it).
#[cfg(test)]
pub(crate) fn assert_render_range_text_is_true(range: &str) {
    use crate::spreadsheet::render::{layout, MAX_RENDER_COLS, MAX_RENDER_ROWS};
    assert!(
        layout::resolve_scale(9000.0, 9000.0, None).is_err()
            && layout::resolve_scale(9000.0, 9000.0, Some(layout::MIN_SCALE)).is_ok(),
        "the refusal is scale-less only"
    );
    assert!(
        range.contains("Without scale") && range.contains("refused"),
        "{range}"
    );
    assert!(
        range.contains(&format!(
            "explicit scale clamps the region to {MAX_RENDER_ROWS} rows x {MAX_RENDER_COLS} columns"
        )),
        "{range}"
    );
}

pub struct SpreadsheetModelRenderTool {
    sandbox: Arc<Mutex<FileSandbox>>,
    cwd: Option<String>,
}

impl SpreadsheetModelRenderTool {
    pub fn new(sandbox: Arc<Mutex<FileSandbox>>, cwd: Option<String>) -> Self {
        Self { sandbox, cwd }
    }
}

#[async_trait]
impl Tool for SpreadsheetModelRenderTool {
    fn name(&self) -> &str {
        "spreadsheet_model_render"
    }

    fn description(&self) -> &str {
        "LOOK at a region of a live spreadsheet model: rasterizes the sheet exactly as the grid \
         paints it — values with their number formats, fills, fonts, alignment, per-edge borders, \
         real column widths and row heights, the AutoColor lens — and attaches the PNG so you can \
         see it. \
         Call spreadsheet_model_inspect FIRST: it answers the same questions as data, costs almost \
         nothing, and is machine-assertable. Reach for render only when inspect is clean and the \
         layout is still in doubt, or when the task is inherently visual. An image costs roughly \
         3,000 tokens; rendering after every batch is the most expensive habit you can form. \
         Read the returned JSON before you look at the picture: 'truncatedCells' lists values cut \
         off by their column (the grid clips silently — there is no ####), 'overflowCells' lists \
         text spilling into empty neighbours, and 'charts' reports each chart. \
         Charts draw for real when they can: 'rasterized' true means the chart in the image is the \
         same chart the user sees, drawn by the same code. 'rasterized' false means only its \
         placement box was drawn and 'notRasterizedReason' says why — a browser still downloading \
         reads very differently from a spec the chart engine rejected. Never conclude a chart is \
         correct from an unrasterized box; use spreadsheet_model_inspect for its series values. \
         Report findings in your own words — never paste rendered values into \
         an answer as a literal; workbook values reach the user as [[val:Sheet!Ref]] anchors."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "modelId": {
                    "type": "string",
                    "description": "Live model handle from spreadsheet_model_open."
                },
                "sheet": {
                    "type": "string",
                    "description": "Sheet name. Defaults to the sheet named in 'range', else the first sheet."
                },
                "range": {
                    "type": "string",
                    "description": "A1 region to draw, e.g. 'A1:H40' or 'Model!A1:H40'. Omit to draw the sheet's occupied extents capped at 50 rows x 15 columns. Without scale, a region must fit the image at the 0.75 readability floor: within about 15 default-width columns and 57 default-height rows. A larger region is refused; render it as bands (A1:O50 then P1:AD50, A51:O100 and so on). An explicit scale clamps the region to 200 rows x 40 columns and reports the rest; its image can exceed the 1568px cap."
                },
                "headers": {
                    "type": "boolean",
                    "default": true,
                    "description": "Draw the A/B/C and 1/2/3 bands so cell addresses are readable in the image."
                },
                "gridlines": { "type": "boolean", "default": true },
                "autoColor": {
                    "type": "boolean",
                    "default": true,
                    "description": "Apply the AutoColor font-colour lens the grid applies by default (inputs blue, formulas black, cross-sheet green, external purple). Set false to see persisted workbook styles only."
                },
                "highlight": {
                    "type": ["array", "string"],
                    "items": { "type": "string" },
                    "maxItems": 32,
                    "description": "A1 cells or ranges to outline in selection blue, for pointing at the cells you just edited. One range may be passed as a bare string."
                },
                "scale": {
                    "type": "number",
                    "minimum": 0.75,
                    "maximum": 3,
                    "description": "Device pixels per CSS pixel. Omit to auto-fit the long edge to 1568px, which is the largest size worth sending."
                },
                "outputDir": {
                    "type": "string",
                    "description": "Where to write the PNG. Defaults to the OS temp dir; a render is a preview, not a deliverable."
                }
            },
            "required": ["modelId"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Reads a spreadsheet model's projection and writes one preview PNG to a temp directory. Makes no change to the model."
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let request = match parse_render_input(&input) {
            Ok(request) => request,
            Err(problems) => return ToolResult::error(render_teach(&problems)),
        };
        // A caller-supplied output directory is a real filesystem write and
        // takes the same sandbox check every writing tool takes.
        let mut request = request;
        if let Some(dir) = request.output_dir.as_deref() {
            let resolved = resolve_path(&dir.to_string_lossy(), self.cwd.as_deref());
            if self
                .sandbox
                .lock()
                .check_path(&resolved, FileOperation::Write)
                == AccessDecision::Denied
            {
                return ToolResult::error(render_teach(&[format!(
                    "writing 'outputDir' {} is blocked by security policy; omit it to use the temp directory",
                    resolved.display()
                )]));
            }
            request.output_dir = Some(resolved);
        }
        let request = request;

        match tauri::async_runtime::spawn_blocking(move || {
            crate::spreadsheet::render::render_model(&request)
        })
        .await
        {
            Ok(Ok(report)) => {
                let images = super::render::attach_render_image(&report.png_path);
                let mut result = ToolResult::ok(&report);
                result.images = images;
                result
            }
            Ok(Err(error)) => ToolResult::error(render_teach(&[error.to_string()])),
            Err(error) => ToolResult::error(render_teach(&[error.to_string()])),
        }
    }
}

/// §12 slice 4: the workbook-wide structural audit ("Model Check").
pub struct SpreadsheetModelCheckTool;

#[async_trait]
impl Tool for SpreadsheetModelCheckTool {
    fn name(&self) -> &str {
        "spreadsheet_model_check"
    }

    fn description(&self) -> &str {
        "Audit a spreadsheet model's structural hygiene: cached error values, \
         circular references, hardcoded constants inside formula bands, \
         formulas inconsistent with their band's pattern (R1C1-normalized), \
         plug constants embedded in formula text (=B12*1.15), formulas that \
         use an empty cell, and obvious semantic number-format mismatches \
         (for example a margin without a percentage format or revenue without \
         a currency format). A mistake repeated by copies of one formula, or \
         one format used across a sheet, is a single finding whose evidence \
         lists every cell: fix them all, not only the anchor. The audit \
         is total or loud: it returns every finding, or complete=false with \
         a cursor to page and truncatedRuleIds for rules whose scan budget \
         was exceeded — page with the cursor until complete is true or the \
         cursor stops advancing, and report any truncatedRuleIds as \
         unaudited rather than clean. findingCount is always the audit-wide \
         total. Findings are also recorded as check_* rows queryable via \
         spreadsheet_model_query's diagnostics template, and a repeat run \
         after a fix removes the resolved rows. Run this before handoff on \
         any model you edited structurally, and fix or report every \
         error-severity finding."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "modelId": { "type": "string" },
                "sheet": {
                    "type": "string",
                    "description": "Restrict the audit to one sheet by name; omit to audit the whole workbook."
                },
                "rules": {
                    "type": "array",
                    "items": {
                        "type": "string",
                        "enum": [
                            "hardcoded_constant_in_formula_band",
                            "inconsistent_formula_in_band",
                            "plug_constant_in_formula",
                            "semantic_number_format",
                            "reference_to_empty_cell",
                            "error_value",
                            "circular_reference"
                        ]
                    },
                    "description": "Subset of rules to run; omit to run them all."
                },
                "cursor": {
                    "type": "string",
                    "description": "Continuation cursor from the previous page, unmodified."
                },
                "maxFindings": { "type": "integer", "default": 100, "maximum": 500 }
            },
            "required": ["modelId"]
        })
    }

    fn category(&self) -> ToolCategory {
        // Read: the audit takes no user-visible action and changes no cell.
        // Its one write is disclosed in side_effects: derived check_* rows
        // through a reconcile-class event (no undo entry, no snapshot).
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        "Reads the model projection and records audit findings as check_* diagnostics rows via a reconcile-class ledger event (no operations, no undo entry, no snapshot); a repeat run removes resolved rows."
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let model_id = match input.get("modelId").and_then(Value::as_str) {
            Some(value) => value.to_string(),
            None => return ToolResult::error("Missing 'modelId' parameter"),
        };
        let sheet = input
            .get("sheet")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let rules = match input.get("rules") {
            None | Some(Value::Null) => None,
            Some(Value::Array(items)) => {
                let mut rules = Vec::with_capacity(items.len());
                for item in items {
                    match item.as_str() {
                        Some(rule) => rules.push(rule.to_string()),
                        None => {
                            return ToolResult::error(format!(
                                "'rules' entries must be strings. Known rules: {}",
                                crate::spreadsheet::model_check::MODEL_CHECK_RULES.join(", ")
                            ))
                        }
                    }
                }
                Some(rules)
            }
            Some(_) => {
                return ToolResult::error(format!(
                    "'rules' must be an array of rule names. Known rules: {}",
                    crate::spreadsheet::model_check::MODEL_CHECK_RULES.join(", ")
                ))
            }
        };
        let cursor = input
            .get("cursor")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let max_findings = input
            .get("maxFindings")
            .and_then(Value::as_u64)
            .unwrap_or(100) as usize;
        let outcome = tauri::async_runtime::spawn_blocking(move || {
            crate::spreadsheet::model_check::run_model_check(
                &model_id,
                crate::spreadsheet::model_check::ModelCheckOptions {
                    sheet,
                    rules,
                    cursor,
                    max_findings,
                    ..Default::default()
                },
            )
            .map_err(|error| error.to_string())
        })
        .await
        .unwrap_or_else(|error| Err(format!("Model check worker failed: {error}")));
        match outcome {
            Ok(report) => ToolResult::ok(&report),
            Err(error) => ToolResult::error(format!("Model check failed: {error}")),
        }
    }
}

pub struct SpreadsheetModelApplyTool {
    app: AppHandle,
    actor: String,
    grounding: Arc<Mutex<GroundingLedger>>,
    run_stop: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl SpreadsheetModelApplyTool {
    pub fn new(app: AppHandle, actor: String, grounding: Arc<Mutex<GroundingLedger>>) -> Self {
        Self {
            app,
            actor,
            grounding,
            run_stop: None,
        }
    }

    pub fn stopped_by(mut self, run_stop: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.run_stop = Some(run_stop);
        self
    }
}

/// One-line valid call shown in every apply validation error, so a model can
/// copy the shape on its next attempt instead of guessing field names.
/// Agents reach apply only through the `spreadsheet_edit` facade (which
/// binds the model id itself), so, like `EXPORT_EXAMPLE`, it is a facade
/// call: the internal `{"modelId":...}` shape is refused there.
pub(crate) const APPLY_EXAMPLE: &str = r##"{"target":"/path/to/model.xlsx","expectedSnapshotId":"snapshot_from_inspect","expectedLedgerSeq":12,"operations":[{"type":"set_cells","sheet_name":"Sheet1","cells":[{"cell_ref":"B2","value":123,"number_format":"$#,##0.00"},{"cell_ref":"B3","formula":"=B2*2"}]}]}"##;

/// Canonical operation type names paired with a valid example of that
/// operation, matching `SpreadsheetModelOperation`'s serde tags and field
/// names. Used for casing normalization and for teaching errors: when an
/// add_sheet call fails, the model must see an add_sheet example, not a
/// set_cells one it has to translate.
const APPLY_OPERATION_TYPES: &[(&str, &str)] = &[
    (
        "set_cell",
        r#"{"type":"set_cell","sheet":"Sheet1","cell":"B2","value":123}"#,
    ),
    (
        "set_cells",
        r#"{"type":"set_cells","sheet_name":"Sheet1","cells":[{"cell_ref":"B2","value":123},{"cell_ref":"B3","formula":"=B2*2"}]}"#,
    ),
    (
        "set_researched_cells",
        r##"{"type":"set_researched_cells","sheet_name":"Sheet1","cells":[{"cell_ref":"B10","value":123,"number_format":"$#,##0.00","evidence_number":1}]}"##,
    ),
    (
        "fill_down",
        r#"{"type":"fill_down","sheet_name":"Amortization","source_ref":"A7:H7","target_end_row":364}"#,
    ),
    (
        "insert_rows",
        r#"{"type":"insert_rows","sheet_name":"Sheet1","row":4,"count":2}"#,
    ),
    (
        "delete_rows",
        r#"{"type":"delete_rows","sheet_name":"Sheet1","row":4,"count":2}"#,
    ),
    (
        "insert_cols",
        r#"{"type":"insert_cols","sheet_name":"Sheet1","col":3,"count":1}"#,
    ),
    (
        "delete_cols",
        r#"{"type":"delete_cols","sheet_name":"Sheet1","col":3,"count":1}"#,
    ),
    (
        "set_column_width",
        r#"{"type":"set_column_width","sheet_name":"Sheet1","col":2,"width":15}"#,
    ),
    (
        "set_row_height",
        r#"{"type":"set_row_height","sheet_name":"Sheet1","row":3,"height":15}"#,
    ),
    (
        "set_cell_styles",
        r##"{"type":"set_cell_styles","sheet_name":"Sheet1","styles":[{"range":"A1:D1","bold":true,"fill_color":"#FFF2CC","border":{"edges":"outline","style":"thin"},"align":{"h":"center","v":"middle"}},{"cell":"B4","font_color":"#0000FF"}]}"##,
    ),
    (
        "autofit_columns",
        r#"{"type":"autofit_columns","sheet_name":"Sheet1","columns":"A:D"}"#,
    ),
    ("add_sheet", r#"{"type":"add_sheet","name":"Inputs"}"#),
    (
        "rename_sheet",
        r#"{"type":"rename_sheet","old":"Sheet2","new":"Inputs"}"#,
    ),
    (
        "delete_sheet",
        r#"{"type":"delete_sheet","name":"Scratch"}"#,
    ),
    (
        "add_comment",
        r#"{"type":"add_comment","sheet":"Sheet1","cell":"B2","body":"Check this figure"}"#,
    ),
    (
        "add_assumption",
        r#"{"type":"add_assumption","label":"WACC","value":0.09,"rationale":"Peer median"}"#,
    ),
    (
        "attach_source",
        r#"{"type":"attach_source","sheet":"Sheet1","cell":"B2","title":"10-K","uri":"https://example.com/10k"}"#,
    ),
    (
        "remove_source",
        r#"{"type":"remove_source","sheet":"Sheet1","cell":"B2"}"#,
    ),
    (
        "add_chart",
        r#"{"type":"add_chart","sheet_name":"Sheet1","anchor_cell":"H2","spec":{"kind":"column","title":"Revenue by quarter","categories":"Sheet1!$B$1:$E$1","series":[{"name":"Sheet1!$A$2","values":"Sheet1!$B$2:$E$2"}]}}"#,
    ),
    (
        "update_chart",
        r#"{"type":"update_chart","chart_id":"chart_abc123","spec":{"kind":"line","categories":"Sheet1!$B$1:$E$1","series":[{"values":"Sheet1!$B$2:$E$2"}]}}"#,
    ),
    (
        "delete_chart",
        r#"{"type":"delete_chart","chart_id":"chart_abc123"}"#,
    ),
    (
        "add_assertion",
        r#"{"type":"add_assertion","label":"Balance sheet balances","formula":"=ABS(Model!B50-Model!B80)<1","sheet_name":"Model"}"#,
    ),
    (
        "remove_assertion",
        r#"{"type":"remove_assertion","assertion_id":"assertion_abc123"}"#,
    ),
    (
        "copy_sheet",
        r#"{"type":"copy_sheet","source":"Model","name":"Model (copy)","index":1}"#,
    ),
    (
        "move_sheet",
        r#"{"type":"move_sheet","name":"Summary","index":0}"#,
    ),
    (
        "detach_source",
        r#"{"type":"detach_source","sheet":"Sheet1","cell":"B2","source_id":"src_abc123"}"#,
    ),
    (
        "set_sheet_tab_color",
        r##"{"type":"set_sheet_tab_color","name":"Summary","color":"#7ee787"}"##,
    ),
    (
        "set_freeze_panes",
        r#"{"type":"set_freeze_panes","sheet_name":"Sheet1","rows":1,"columns":0}"#,
    ),
    ("undo", r#"{"type":"undo"}"#),
    ("redo", r#"{"type":"redo"}"#),
];

fn apply_operation_type_names() -> Vec<&'static str> {
    APPLY_OPERATION_TYPES
        .iter()
        .map(|(name, _)| *name)
        .collect()
}

/// Tool schemas come from the executable operation protocol. The small
/// additions below are tool conveniences expanded before the ledger boundary.
pub(crate) fn operation_items_schema() -> Value {
    let settings =
        schemars::gen::SchemaSettings::draft07().with(|settings| settings.inline_subschemas = true);
    let mut schema = serde_json::to_value(
        settings
            .into_generator()
            .into_root_schema_for::<SpreadsheetModelOperation>(),
    )
    .expect("operation schema serializes");
    fn compact(value: &mut Value) {
        match value {
            Value::Object(object) => {
                for key in ["$schema", "title", "description", "default"] {
                    object.remove(key);
                }
                for (key, nested) in object.iter_mut() {
                    match nested {
                        // A properties map's keys are field names, and a
                        // field may be named title: compact each field's
                        // schema, never the map itself.
                        Value::Object(fields) if key == "properties" => {
                            fields.values_mut().for_each(compact)
                        }
                        _ => compact(nested),
                    }
                }
            }
            Value::Array(values) => values.iter_mut().for_each(compact),
            _ => {}
        }
    }
    compact(&mut schema);
    let variants = schema["oneOf"].as_array_mut().expect("tagged operations");
    variants.retain(|variant| variant["properties"]["type"]["enum"][0] != "detach_source");
    let number_format = json!({"anyOf":[{"type":"string"},{"type":"object","properties":{"code":{"type":"string"}},"required":["code"],"additionalProperties":false},{"type":"null"}]});
    for variant in variants.iter_mut() {
        let name = variant["properties"]["type"]["enum"][0]
            .as_str()
            .unwrap()
            .to_string();
        let properties = variant["properties"].as_object_mut().unwrap();
        // 1-based indices; schemars renders u32 as minimum 0 and a 0 reaches
        // the engine as "Column number '0' is not valid."
        for field in ["row", "col", "count", "target_end_row"] {
            if let Some(spec) = properties.get_mut(field) {
                spec["minimum"] = json!(1);
            }
        }
        if name == "add_chart" {
            properties.remove("chart_id");
        }
        if name == "add_assertion" {
            properties.remove("assertion_id");
        }
        if name == "set_cell" {
            properties.insert("number_format".into(), number_format.clone());
        }
        if name == "set_cells" {
            properties.get_mut("cells").unwrap()["items"]["properties"]["number_format"] =
                number_format.clone();
        }
        if name == "set_column_width" {
            properties.get_mut("width").unwrap()["description"] =
                json!("Excel character units, e.g. 15");
        }
        if name == "set_row_height" {
            properties.get_mut("height").unwrap()["description"] = json!("Points, e.g. 15");
        }
        if name == "set_cell_styles" {
            let style = &mut properties.get_mut("styles").unwrap()["items"];
            style["properties"]["range"] = json!({"type":"string","description":format!("A1 rectangle; at most {STYLE_RANGE_CELL_CAP} cells")});
            style.as_object_mut().unwrap().remove("required");
            // Keep exclusivity without an untagged oneOf that provider schema
            // adapters cannot safely lower to anyOf.
            style["anyOf"] = json!([{"required":["cell"]},{"required":["range"]}]);
            style["not"] = json!({"required":["cell","range"]});
        }
    }
    variants.push(json!({"type":"object","properties":{"type":{"type":"string","enum":["autofit_columns"]},"sheet_name":{"type":"string"},"columns":{"type":"string","description":"Column span, e.g. A:D"}},"required":["type","sheet_name","columns"]}));
    variants.push(json!({"type":"object","properties":{"type":{"type":"string","enum":["set_researched_cells"]},"sheet_name":{"type":"string"},"cells":{"type":"array","minItems":1,"items":{"type":"object","properties":{"cell_ref":{"type":"string"},"value":{},"number_format":number_format,"evidence_number":{"type":"integer","minimum":1}},"required":["cell_ref","value","evidence_number"]}}},"required":["type","sheet_name","cells"]}));
    for name in ["undo", "redo"] {
        variants.push(json!({"type":"object","properties":{"type":{"type":"string","enum":[name]}},"required":["type"],"additionalProperties":false}));
    }
    schema
}

pub(crate) const OPERATIONS_GUIDANCE: &str = "Apply related edits as one undoable batch. Put style/autofit operations in the outer operations array, never inside set_cells.cells. Use numbers/booleans for typed inputs. Strings parse like Excel input; prefix an apostrophe to force text (e.g. '00123). Formulas win over values. Set numeric formats with set_cells cells[].number_format (or set_cell.number_format), not set_cell_styles. number_format accepts an Excel code string, {code:...}, or general to reset. A cell edit with number_format but no value or formula clears the cell; resend the value or formula with the format. Build repetitive formulas as a template row plus fill_down; determine the last actual data row before filling. Styles accept cell OR range; absent fields keep current styles, null clears them. align is {h: left|center|right, v: top|middle|bottom}. Colors are #RRGGBB. autofit_columns must be last and adds an undo step. undo/redo must be the sole operation. Sheet index positions are 0-based. Chart ranges are sheet-qualified A1; x_axis is always the category axis and y_axis the value axis, for every kind (bar draws x_axis vertically; scatter's x_axis holds its x values): value label and num_format go on y_axis; update_chart.spec replaces the whole spec; point_colors colors points within a series. Assertions must be deterministic. set_researched_cells attaches captured evidence atomically. Export is a separate top-level field, and may accompany operations when a saved file is requested.";

/// Prefix a validation problem with a valid one-line example call. Every
/// apply validation error goes through here: a 0ms rejection must teach the
/// correct shape, not just name the failure.
fn apply_teach(problem: impl std::fmt::Display) -> String {
    format!("{problem}. Valid example call: {APPLY_EXAMPLE}")
}

/// Guidance appended to teaching errors for row/column operations, where
/// models commonly send a column letter or a stringified number — and, for
/// the size ops, the wrong unit (a real run wrote "size 15" as 15 pixels).
const ROW_COL_NOTE: &str = " Note: row/col are 1-based numeric indices; \
     column letters like \"B\" are also accepted for col. set_column_width \
     'width' is in Excel character units and set_row_height 'height' is in \
     points — the same numbers Excel's own UI shows.";

/// Teaching error for a failed operation of a known type: show an example
/// of THAT operation type wrapped in a full call, so the model's next
/// attempt needs no field-name translation. Unknown types fall back to the
/// generic set_cells example via `apply_teach`.
fn apply_teach_op(type_name: &str, problem: impl std::fmt::Display) -> String {
    let note = match type_name {
        "insert_rows" | "delete_rows" | "insert_cols" | "delete_cols" | "set_column_width"
        | "set_row_height" => ROW_COL_NOTE,
        _ => "",
    };
    match APPLY_OPERATION_TYPES
        .iter()
        .find(|(name, _)| *name == type_name)
    {
        Some((name, op_example)) => format!(
            "{problem}. Valid {name} example call: {{\"target\":\"/path/to/model.xlsx\",\"operations\":[{op_example}]}}{note}"
        ),
        None => apply_teach(problem),
    }
}

/// Explicit, unambiguous field aliases per operation type: `(canonical,
/// aliases)`. Ops addressed by `sheet` accept `sheet_name` and vice versa;
/// sheet-management ops accept the obvious synonyms models reach for
/// (a real run sent add_sheet with `sheet_name` instead of `name`). Never
/// aliases between distinct semantics.
fn operation_field_aliases(type_name: &str) -> &'static [(&'static str, &'static [&'static str])] {
    match type_name {
        "add_sheet" | "delete_sheet" => &[("name", &["sheet_name", "sheet"])],
        "rename_sheet" => &[("old", &["from", "old_name"]), ("new", &["to", "new_name"])],
        "set_cell" | "add_comment" | "attach_source" | "remove_source" => {
            &[("sheet", &["sheet_name"])]
        }
        "set_cells"
        | "set_researched_cells"
        | "insert_rows"
        | "delete_rows"
        | "insert_cols"
        | "delete_cols"
        | "set_column_width"
        | "set_row_height" => &[("sheet_name", &["sheet"])],
        "fill_down" => &[
            ("sheet_name", &["sheet"]),
            ("source_ref", &["source", "source_range", "range"]),
            ("target_end_row", &["end_row", "to_row", "last_row"]),
        ],
        "set_cell_styles" => &[("sheet_name", &["sheet"]), ("styles", &["cells"])],
        "autofit_columns" => &[
            ("sheet_name", &["sheet"]),
            ("columns", &["cols", "column", "col"]),
        ],
        "add_chart" | "update_chart" => &[
            ("sheet_name", &["sheet"]),
            ("anchor_cell", &["anchor", "cell"]),
        ],
        "add_assertion" => &[
            ("sheet_name", &["sheet", "scope"]),
            ("formula", &["expression", "check"]),
        ],
        _ => &[],
    }
}

/// Rename alias fields onto their canonical names before serde sees the
/// operation. The canonical field always wins when both are present.
fn normalize_operation_fields(type_name: &str, raw: &mut Value) {
    let Some(object) = raw.as_object_mut() else {
        return;
    };
    for (canonical, aliases) in operation_field_aliases(type_name) {
        if object.contains_key(*canonical) {
            continue;
        }
        for alias in *aliases {
            if let Some(value) = object.remove(*alias) {
                object.insert((*canonical).to_string(), value);
                break;
            }
        }
    }
}

/// Numeric fields models commonly send as strings, per operation type:
/// `(field, kind)`. `Column` also accepts column letters.
fn operation_scalar_fields(type_name: &str) -> &'static [(&'static str, ScalarKind)] {
    use ScalarKind::{Column, Integer, Number};
    match type_name {
        "insert_cols" | "delete_cols" => &[("col", Column), ("count", Integer)],
        "set_column_width" => &[("col", Column), ("width", Number)],
        "insert_rows" | "delete_rows" => &[("row", Integer), ("count", Integer)],
        "fill_down" => &[("target_end_row", Integer)],
        "set_row_height" => &[("row", Integer), ("height", Number)],
        "add_assertion" => &[("tolerance", Number)],
        _ => &[],
    }
}

#[derive(Debug, Clone, Copy)]
enum ScalarKind {
    /// 1-based column index; pure-alpha strings fold as column letters
    /// ("B" -> 2, "AA" -> 27), pure-digit strings parse numerically.
    Column,
    /// Unsigned integer; pure-digit strings parse numerically. Letters are
    /// NEVER accepted — "B" for a row is a real mistake worth teaching.
    Integer,
    /// Float (width in Excel character units, height in points; converted
    /// to engine pixels after parsing); numeric strings parse.
    Number,
}

/// Coerce string scalars onto the numbers serde expects, in place. Only
/// unambiguous inputs coerce; anything else is left untouched so the
/// serde failure still produces a teaching error.
fn normalize_operation_scalars(type_name: &str, raw: &mut Value) {
    let Some(object) = raw.as_object_mut() else {
        return;
    };
    for (field, kind) in operation_scalar_fields(type_name) {
        let Some(Value::String(text)) = object.get(*field) else {
            continue;
        };
        if let Some(coerced) = coerce_scalar(*kind, text) {
            object.insert((*field).to_string(), coerced);
        }
    }
}

/// The durable operation type uses an explicit enum so `general` can reset
/// a format without a magic code. At the agent boundary, also accept the
/// plain Excel format strings models and users naturally produce.
fn normalize_cell_number_formats(type_name: &str, raw: &mut Value) {
    if type_name != "set_cells" {
        return;
    }
    let Some(cells) = raw.get_mut("cells").and_then(Value::as_array_mut) else {
        return;
    };
    for cell in cells {
        let Some(object) = cell.as_object_mut() else {
            continue;
        };
        let Some(Value::String(code)) = object.get("number_format") else {
            continue;
        };
        let code = code.trim().to_string();
        if code.eq_ignore_ascii_case("general") {
            object.insert(
                "number_format".to_string(),
                Value::String("general".to_string()),
            );
        } else if !code.is_empty() {
            object.insert("number_format".to_string(), json!({ "code": code }));
        }
    }
}

/// `SetCell` predates number formats while the batch edit carries them.
/// Promote the convenient singular shape when a format is present instead
/// of maintaining two divergent domain operations for the same edit.
fn promote_formatted_set_cell(raw: &mut Value) -> bool {
    let Some(object) = raw.as_object() else {
        return false;
    };
    if !object.contains_key("number_format") {
        return false;
    }
    let Some(sheet) = object.get("sheet").cloned() else {
        return false;
    };
    let Some(cell_ref) = object.get("cell").cloned() else {
        return false;
    };
    let mut cell = serde_json::Map::new();
    cell.insert("cell_ref".to_string(), cell_ref);
    for field in ["value", "formula", "number_format"] {
        if let Some(value) = object.get(field) {
            cell.insert(field.to_string(), value.clone());
        }
    }
    *raw = json!({
        "type": "set_cells",
        "sheet_name": sheet,
        "cells": [Value::Object(cell)],
    });
    true
}

fn coerce_scalar(kind: ScalarKind, text: &str) -> Option<Value> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let pure_digits = text.chars().all(|ch| ch.is_ascii_digit());
    match kind {
        ScalarKind::Column if !pure_digits => {
            column_index_one_based(text).map(|index| json!(index))
        }
        ScalarKind::Column | ScalarKind::Integer if pure_digits => {
            text.parse::<u64>().ok().map(|value| json!(value))
        }
        ScalarKind::Number => text
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number),
        _ => None,
    }
}

/// Pixels per Excel character unit and the column base padding for the
/// Calibri-11 default (maxDigitWidth 7): the exact inverse of surgery's
/// `excel_width_from_px` (xlsx_surgery.rs), so a tool width of 15 character
/// units exports as width="15".
const COL_PX_PER_CHAR: f64 = 7.0;
const COL_PX_BASE: f64 = 5.0;
/// Pixels per point for row heights (IronCalc's factor): the inverse of
/// surgery's px/2 row-height export.
const ROW_PX_PER_POINT: f64 = 2.0;

/// The tool contract speaks Excel units — set_column_width 'width' in
/// character units, set_row_height 'height' in points — because that is how
/// users and models phrase sizes ("make column B width 15"). Everything
/// internal (ops, ledger, DuckDB projection, grid) stays in pixels, so the
/// conversion happens here, before the op is constructed; existing ledger
/// events keep their pixel meaning and replay untouched.
fn excel_size_units_to_px(operation: SpreadsheetModelOperation) -> SpreadsheetModelOperation {
    match operation {
        SpreadsheetModelOperation::SetColumnWidth {
            sheet_name,
            col,
            width,
        } => SpreadsheetModelOperation::SetColumnWidth {
            sheet_name,
            col,
            width: width * COL_PX_PER_CHAR + COL_PX_BASE,
        },
        SpreadsheetModelOperation::SetRowHeight {
            sheet_name,
            row,
            height,
        } => SpreadsheetModelOperation::SetRowHeight {
            sheet_name,
            row,
            height: height * ROW_PX_PER_POINT,
        },
        other => other,
    }
}

/// Map common casings of a known operation type (`setCells`, `SetCells`,
/// `SET_CELLS`, `set-cells`) onto its canonical snake_case tag. Unknown
/// names return `None` and fail deserialization with a teaching error.
fn normalize_operation_type(raw: &str) -> Option<&'static str> {
    let folded: String = raw
        .trim()
        .chars()
        .filter(|ch| !matches!(ch, '_' | '-'))
        .collect::<String>()
        .to_ascii_lowercase();
    APPLY_OPERATION_TYPES
        .iter()
        .find(|(name, _)| name.replace('_', "") == folded)
        .map(|(name, _)| *name)
}

/// What one `spreadsheet_model_apply` call asks for: an operation batch, or
/// one of the undo/redo pseudo-operations (tool-surface only — they never
/// become ledger op variants; execute routes them to the domain undo/redo).
#[derive(Debug)]
enum SpreadsheetApplyAction {
    Apply(Vec<SpreadsheetModelOperation>),
    Undo,
    Redo,
}

/// Validated input for one `spreadsheet_model_apply` call.
#[derive(Debug)]
struct SpreadsheetApplyInput {
    model_id: String,
    action: SpreadsheetApplyAction,
    /// Trailing `autofit_columns` requests, resolved by execute AFTER the
    /// batch has applied (see [`AutofitColumns`]).
    autofits: Vec<AutofitColumns>,
}

/// A parsed `autofit_columns` request — tool-surface only, like undo/redo.
/// The widths depend on the display text the engine produces for the
/// operations before it (formulas, number formats), so it cannot be lowered
/// at parse time: execute measures the committed projection once the batch
/// has applied and lowers it to plain `SetColumnWidth` operations then.
#[derive(Debug, Clone, PartialEq)]
struct AutofitColumns {
    sheet_name: String,
    /// 1-based inclusive column span.
    first_col: u32,
    last_col: u32,
}

/// Excel's last column (XFD).
const MAX_SHEET_COLUMNS: u64 = 16_384;

/// A column span such as "C:P", one column ("B"), or 1-based numbers
/// ("3:16", 3) — the same spellings `col` accepts.
fn parse_column_span(value: &Value) -> Option<(u32, u32)> {
    let text = match value {
        Value::String(text) => text.replace('$', ""),
        Value::Number(number) => number.as_u64()?.to_string(),
        _ => return None,
    };
    let (first, last) = text
        .split_once(':')
        .unwrap_or((text.as_str(), text.as_str()));
    let column = |part: &str| {
        coerce_scalar(ScalarKind::Column, part)?
            .as_u64()
            .filter(|col| (1..=MAX_SHEET_COLUMNS).contains(col))
            .map(|col| col as u32)
    };
    let (first, last) = (column(first)?, column(last)?);
    Some((first.min(last), first.max(last)))
}

fn parse_autofit_columns(raw: &Value, operation_index: usize) -> Result<AutofitColumns, String> {
    let teach = |problem: String| {
        apply_teach_op(
            "autofit_columns",
            format!("Operation {operation_index} ('autofit_columns') {problem}"),
        )
    };
    let sheet_name = raw
        .get("sheet_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| teach("is missing non-empty 'sheet_name'".to_string()))?;
    let columns = raw
        .get("columns")
        .ok_or_else(|| teach("is missing 'columns'".to_string()))?;
    let (first_col, last_col) = parse_column_span(columns).ok_or_else(|| {
        teach(format!(
            "has invalid 'columns' {columns}: use a column range like \"C:P\", one column \
             like \"B\", or 1-based numbers like \"3:16\""
        ))
    })?;
    Ok(AutofitColumns {
        sheet_name: sheet_name.to_string(),
        first_col,
        last_col,
    })
}

/// Most cells one set_cell_styles operation may address through `range`
/// entries. The ledger stores one entry per cell, so an unbounded range
/// ("A1:A1048576") would append a million-entry event that replays forever.
const STYLE_RANGE_CELL_CAP: usize = 5_000;

/// Lower `range` style entries into the per-cell entries the ledger stores —
/// an agent-boundary macro like `expand_researched_cells`, so the durable
/// operation, undo, replay and the grid never learn a new shape. It works on
/// the raw JSON so each field's three states (absent / null / value) reach
/// every cell exactly as written.
///
/// One difference from a per-cell entry: `edges:"outline"` outlines the
/// RANGE, so a cell receives only the edges it has on the range's boundary
/// (one entry per edge; same-cell border entries merge edge-wise). Every
/// other border applies to each cell as written.
fn expand_style_ranges(raw: &mut Value, operation_index: usize) -> Result<(), String> {
    let teach = |problem: String| {
        apply_teach_op(
            "set_cell_styles",
            format!("Operation {operation_index} ('set_cell_styles') {problem}"),
        )
    };
    // A missing or non-array 'styles' is serde's error to teach.
    let Some(entries) = raw.get_mut("styles").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let mut expanded = Vec::with_capacity(entries.len());
    let mut range_cells = 0usize;
    for (entry_index, entry) in std::mem::take(entries).into_iter().enumerate() {
        let mut fields = match entry {
            Value::Object(fields) => fields,
            other => {
                expanded.push(other);
                continue;
            }
        };
        // A null address is an absent one: models null out the field they
        // are not using.
        let has_cell = fields.get("cell").is_some_and(|cell| !cell.is_null());
        if !has_cell {
            fields.remove("cell");
        }
        let range = fields.remove("range").filter(|range| !range.is_null());
        let range = match (has_cell, range) {
            (true, None) => {
                // The domain would only say "Invalid A1 cell reference".
                let cell = fields.get("cell").and_then(Value::as_str);
                if let Some(rect) = cell.filter(|cell| cell.contains(':')) {
                    return Err(teach(format!(
                        "styles entry {entry_index} has a rectangle in 'cell' (\"{rect}\"); use \
                         'range' for a rectangle"
                    )));
                }
                expanded.push(Value::Object(fields));
                continue;
            }
            (false, Some(range)) => range,
            (true, Some(_)) => {
                return Err(teach(format!(
                    "styles entry {entry_index} gives both 'cell' and 'range'; give exactly one"
                )))
            }
            (false, None) => {
                return Err(teach(format!(
                    "styles entry {entry_index} needs 'cell' (one A1 cell) or 'range' (an A1 \
                     rectangle such as \"A3:P3\")"
                )))
            }
        };
        // Expanding nothing over the range would drop the entry silently.
        if fields.is_empty() {
            return Err(teach(format!(
                "styles entry {entry_index} has a 'range' but no style fields"
            )));
        }
        let ((c1, r1), (c2, r2)) = range.as_str().and_then(parse_a1_range).ok_or_else(|| {
            teach(format!(
                "styles entry {entry_index} has invalid 'range' {range}: use an A1 rectangle \
                 such as \"A3:P3\""
            ))
        })?;
        let (first_col, last_col) = (c1.min(c2), c1.max(c2));
        let (first_row, last_row) = (r1.min(r2), r1.max(r2));
        range_cells = range_cells
            .saturating_add((last_col - first_col + 1).saturating_mul(last_row - first_row + 1));
        if range_cells > STYLE_RANGE_CELL_CAP {
            return Err(teach(format!(
                "'range' entries address more than {STYLE_RANGE_CELL_CAP} cells, the cap for one \
                 operation; style the used rows rather than whole columns, or split the operation"
            )));
        }
        let outline = match fields.get("border") {
            Some(border) if border.get("edges").and_then(Value::as_str) == Some("outline") => {
                fields.remove("border")
            }
            _ => None,
        };
        let border_on = |border: &Value, edge: &str| {
            let mut border = border.clone();
            border["edges"] = json!(edge);
            border
        };
        for row in first_row..=last_row {
            for col in first_col..=last_col {
                let cell = format!("{}{row}", column_label_one_based(col));
                let mut boundary_edges = [
                    ("top", row == first_row),
                    ("bottom", row == last_row),
                    ("left", col == first_col),
                    ("right", col == last_col),
                ]
                .into_iter()
                .filter_map(|(edge, on_boundary)| on_boundary.then_some(edge));
                // The entry's own fields ride with the first boundary edge;
                // each further edge is a border-only entry for the same cell.
                let mut first = fields.clone();
                if let Some(border) = &outline {
                    if let Some(edge) = boundary_edges.next() {
                        first.insert("border".to_string(), border_on(border, edge));
                    }
                }
                if first.is_empty() {
                    continue; // interior cell of a border-only outline
                }
                first.insert("cell".to_string(), json!(cell));
                expanded.push(Value::Object(first));
                if let Some(border) = &outline {
                    for edge in boundary_edges {
                        expanded.push(json!({ "cell": cell, "border": border_on(border, edge) }));
                    }
                }
            }
        }
    }
    raw["styles"] = Value::Array(expanded);
    Ok(())
}

/// Lower the research-to-cells agent macro into the durable operation
/// vocabulary. Evidence metadata is resolved from host-owned run state, not
/// copied from model arguments, and every lowered operation stays in the same
/// apply batch for one review entry and one undo.
fn expand_researched_cells(
    mut raw: Value,
    evidence: Option<&GroundingLedger>,
    operation_index: usize,
) -> Result<Vec<SpreadsheetModelOperation>, String> {
    let evidence = evidence.ok_or_else(|| {
        apply_teach_op(
            "set_researched_cells",
            format!(
                "Operation {operation_index} ('set_researched_cells') requires evidence from an earlier research tool call in this run"
            ),
        )
    })?;
    let sheet_name = raw
        .get("sheet_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            apply_teach_op(
                "set_researched_cells",
                format!(
                    "Operation {operation_index} ('set_researched_cells') is missing non-empty 'sheet_name'"
                ),
            )
        })?;
    let raw_cells = raw
        .get_mut("cells")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| {
            apply_teach_op(
                "set_researched_cells",
                format!(
                    "Operation {operation_index} ('set_researched_cells') requires a 'cells' array"
                ),
            )
        })?;
    if raw_cells.is_empty() {
        return Err(apply_teach_op(
            "set_researched_cells",
            format!(
                "Operation {operation_index} ('set_researched_cells') requires at least one cell"
            ),
        ));
    }

    let mut source_operations = Vec::with_capacity(raw_cells.len());
    for (cell_index, raw_cell) in raw_cells.iter_mut().enumerate() {
        let object = raw_cell.as_object_mut().ok_or_else(|| {
            apply_teach_op(
                "set_researched_cells",
                format!(
                    "Operation {operation_index} researched cell {cell_index} must be an object"
                ),
            )
        })?;
        if let Some(value) = object.remove("evidenceNumber") {
            object.entry("evidence_number".to_string()).or_insert(value);
        }
        let cell_ref = object
            .get("cell_ref")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
            .ok_or_else(|| {
                apply_teach_op(
                    "set_researched_cells",
                    format!(
                        "Operation {operation_index} researched cell {cell_index} is missing non-empty 'cell_ref'"
                    ),
                )
            })?;
        if !object.contains_key("value") || object.get("value").is_some_and(Value::is_null) {
            return Err(apply_teach_op(
                "set_researched_cells",
                format!(
                    "Operation {operation_index} researched cell {cell_index} ('{cell_ref}') requires a non-null 'value'"
                ),
            ));
        }
        if object.contains_key("formula") {
            return Err(apply_teach_op(
                "set_researched_cells",
                format!(
                    "Operation {operation_index} researched cell {cell_index} ('{cell_ref}') accepts a sourced value, not a formula"
                ),
            ));
        }
        let evidence_number = object
            .get("evidence_number")
            .and_then(Value::as_u64)
            .and_then(|number| usize::try_from(number).ok())
            .filter(|number| *number > 0)
            .ok_or_else(|| {
                apply_teach_op(
                    "set_researched_cells",
                    format!(
                        "Operation {operation_index} researched cell {cell_index} ('{cell_ref}') requires a positive integer 'evidence_number'"
                    ),
                )
            })?;
        let record = evidence.record_for_number(evidence_number).ok_or_else(|| {
            apply_teach_op(
                "set_researched_cells",
                format!(
                    "Operation {operation_index} researched cell {cell_index} ('{cell_ref}') cites evidence [{evidence_number}], but this run only has evidence [1]..[{}]",
                    evidence.evidence_count()
                ),
            )
        })?;
        object.remove("evidence_number");

        let title = if record.source_title.trim().is_empty() {
            record.location.clone()
        } else {
            record.source_title.clone()
        };
        let anchor = json!({
            "kind": record.anchor_kind.as_deref().unwrap_or("evidence"),
            "label": record.anchor_label.clone(),
            "pageNumber": record.page_number,
            "slideNumber": record.slide_number,
            "timecodeStartSeconds": record.timecode_start_seconds,
            "timecodeEndSeconds": record.timecode_end_seconds,
            "bbox": record.bbox,
            "sourceOffsetStart": record.source_offset_start,
            "sourceOffsetEnd": record.source_offset_end,
            "evidenceId": record.id.clone(),
            "sourceId": record.source_id.clone(),
            "metadata": record.metadata.clone(),
        });
        source_operations.push(SpreadsheetModelOperation::AttachSource {
            sheet: sheet_name.clone(),
            cell: cell_ref,
            title,
            uri: (!record.location.trim().is_empty()).then_some(record.location),
            source_type: (!record.source_type.trim().is_empty()).then_some(record.source_type),
            anchor: Some(anchor),
            excerpt: (!record.excerpt.trim().is_empty()).then_some(record.excerpt),
        });
    }

    raw["type"] = Value::String("set_cells".to_string());
    normalize_cell_number_formats("set_cells", &mut raw);
    let set_cells = serde_json::from_value::<SpreadsheetModelOperation>(raw).map_err(|error| {
        apply_teach_op(
            "set_researched_cells",
            format!(
                "Operation {operation_index} ('set_researched_cells') has invalid cell edits: {error}"
            ),
        )
    })?;
    let mut operations = Vec::with_capacity(source_operations.len() + 1);
    operations.push(set_cells);
    operations.extend(source_operations);
    Ok(operations)
}

#[cfg(test)]
impl SpreadsheetApplyInput {
    /// Test convenience: the parsed batch, panicking on pseudo-ops.
    fn operations(&self) -> &[SpreadsheetModelOperation] {
        match &self.action {
            SpreadsheetApplyAction::Apply(operations) => operations,
            other => panic!("expected an operation batch, got {other:?}"),
        }
    }

    /// Owned variant of `operations` for handing a batch to the domain.
    fn into_operations(self) -> Vec<SpreadsheetModelOperation> {
        match self.action {
            SpreadsheetApplyAction::Apply(operations) => operations,
            other => panic!("expected an operation batch, got {other:?}"),
        }
    }
}

/// Pure input validation for `spreadsheet_model_apply`. Forgiving where
/// safety allows — a single operation object is accepted where an array is
/// expected (and vice versa), and known operation types are casing-
/// normalized — and every rejection names the offending field and shows a
/// valid example call.
fn parse_apply_input_with_evidence(
    input: &Value,
    evidence: Option<&GroundingLedger>,
) -> Result<SpreadsheetApplyInput, String> {
    let model_id = input
        .get("modelId")
        .or_else(|| input.get("model_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            apply_teach("Missing required 'modelId' (string id of the open spreadsheet model)")
        })?;
    let raw_operations = match (input.get("operations"), input.get("operation")) {
        (Some(Value::Array(items)), _) => items.clone(),
        // Single operation object under the batch key: accept it as a
        // one-element batch instead of rejecting over the container shape.
        (Some(single @ Value::Object(_)), _) => vec![single.clone()],
        (Some(Value::String(_)), _) => {
            return Err(apply_teach(
                "'operations' must be a JSON array of operation objects, not a string",
            ))
        }
        // Symmetric leniency: an array under the singular key is a batch.
        (_, Some(Value::Array(items))) => items.clone(),
        (_, Some(operation)) if !operation.is_null() => vec![operation.clone()],
        _ => {
            return Err(apply_teach(
                "Missing 'operations' (array of typed operation objects)",
            ))
        }
    };
    if raw_operations.is_empty() {
        return Err(apply_teach(
            "'operations' must contain at least one operation",
        ));
    }
    let batch_size = raw_operations.len();
    let mut operations = Vec::with_capacity(batch_size);
    let mut autofits = Vec::new();
    for (index, mut raw) in raw_operations.into_iter().enumerate() {
        let mut type_name = match raw.get("type").and_then(Value::as_str) {
            Some(raw_type) => match normalize_operation_type(raw_type) {
                Some(canonical) => {
                    raw["type"] = Value::String(canonical.to_string());
                    canonical.to_string()
                }
                None => {
                    return Err(apply_teach(format!(
                        "Operation {index} has unknown type '{raw_type}'. Known types: {}",
                        apply_operation_type_names().join(", ")
                    )))
                }
            },
            None => {
                return Err(apply_teach(format!(
                    "Operation {index} is missing its 'type' field. Known types: {}",
                    apply_operation_type_names().join(", ")
                )))
            }
        };
        // Undo/redo are tool-surface pseudo-operations, intercepted before
        // serde (SpreadsheetModelOperation has no such variants). They
        // revert/re-apply a whole prior batch, so they cannot share a call
        // with other operations.
        if type_name == "undo" || type_name == "redo" {
            if batch_size != 1 {
                return Err(apply_teach(format!(
                    "'{type_name}' must be the only operation in the call — it reverts or \
                     re-applies the previous batch as a whole. Send it alone: \
                     {{\"target\":\"/path/to/model.xlsx\",\"operations\":[{{\"type\":\"{type_name}\"}}]}}"
                )));
            }
            let action = if type_name == "undo" {
                SpreadsheetApplyAction::Undo
            } else {
                SpreadsheetApplyAction::Redo
            };
            return Ok(SpreadsheetApplyInput {
                model_id,
                action,
                autofits: Vec::new(),
            });
        }
        if type_name == "set_cells" {
            if let Some(cells) = raw.get("cells").and_then(Value::as_array) {
                for (cell_index, cell) in cells.iter().enumerate() {
                    if let Some(nested_type) = cell.get("type").and_then(Value::as_str) {
                        return Err(apply_teach_op("set_cells", format!(
                            "operations[{index}].cells[{cell_index}] contains operation '{nested_type}', not a cell. Move it into the outer operations array as a sibling of set_cells; cells accepts only cell records with cell_ref. No edits were applied; correct and resend the batch."
                        )));
                    }
                    if cell.get("cell_ref").is_none() {
                        return Err(apply_teach_op("set_cells", format!(
                            "operations[{index}].cells[{cell_index}] is missing cell_ref (an A1 address such as B2). No edits were applied; correct and resend the batch."
                        )));
                    }
                }
            }
        }
        normalize_operation_fields(&type_name, &mut raw);
        if type_name == "autofit_columns" {
            autofits.push(parse_autofit_columns(&raw, index)?);
            continue;
        }
        // Autofit resolves after the batch has applied, so an operation
        // written after it would silently run BEFORE it. Reject the order
        // instead of reinterpreting it.
        if !autofits.is_empty() {
            return Err(apply_teach_op(
                "autofit_columns",
                format!(
                    "Operation {index} ('{type_name}') follows an autofit_columns. autofit_columns \
                     measures the text the other operations produce and applies after them, so \
                     it must come last in the call — move it to the end"
                ),
            ));
        }
        if type_name == "set_cell_styles" {
            expand_style_ranges(&mut raw, index)?;
        }
        // A non-deterministic assertion must fail at 0ms with the teaching
        // example; the authoritative gate (which also needs sheet context)
        // runs again in the domain layer before the ledger append.
        if type_name == "add_assertion" {
            if let Some(problem) = assertion_formula_problem(&raw) {
                return Err(apply_teach_op(
                    "add_assertion",
                    format!("Operation {index} ('add_assertion') is invalid: {problem}"),
                ));
            }
        }
        if type_name == "set_researched_cells" {
            operations.extend(expand_researched_cells(raw, evidence, index)?);
            continue;
        }
        if type_name == "set_cell" && promote_formatted_set_cell(&mut raw) {
            type_name = "set_cells".to_string();
        }
        normalize_operation_scalars(&type_name, &mut raw);
        normalize_cell_number_formats(&type_name, &mut raw);
        match serde_json::from_value::<SpreadsheetModelOperation>(raw) {
            Ok(operation) => operations.push(excel_size_units_to_px(operation)),
            Err(error) => {
                return Err(apply_teach_op(
                    &type_name,
                    format!("Operation {index} ('{type_name}') is invalid: {error}"),
                ))
            }
        }
    }
    Ok(SpreadsheetApplyInput {
        model_id,
        action: SpreadsheetApplyAction::Apply(operations),
        autofits,
    })
}

#[cfg(test)]
fn parse_apply_input(input: &Value) -> Result<SpreadsheetApplyInput, String> {
    parse_apply_input_with_evidence(input, None)
}

/// Context-free assertion-formula checks the tool boundary can make without
/// the model's sheet list: volatile/dynamic functions and the reserved
/// scratch address. Returns the problem, or `None` when the shape is
/// plausible (missing/empty formulas fall through to serde/domain errors).
fn assertion_formula_problem(raw: &Value) -> Option<String> {
    let formula = raw.get("formula").and_then(Value::as_str)?;
    if crate::calc::formula_may_depend_globally(formula) {
        return Some(format!(
            "assertion formula '{formula}' uses a dynamic or volatile function (INDIRECT, \
             OFFSET, RAND, RANDBETWEEN, NOW, TODAY); a durable assertion is re-evaluated after \
             every batch and must be deterministic — reference the cells directly instead"
        ));
    }
    if formula.to_ascii_uppercase().contains("XFD1048576") {
        return Some(format!(
            "assertion formula '{formula}' references XFD1048576, which is reserved as the \
             assertion scratch cell"
        ));
    }
    None
}

/// The apply tool's model-facing description. A named const so tests can
/// hold its teaching honest without constructing the tool (the
/// `OPERATIONS_GUIDANCE` idiom).
pub(crate) const APPLY_TOOL_DESCRIPTION: &str =
    "Apply typed operations to a spreadsheet model through the live \
     calculation engine: set_cell, set_cells, set_researched_cells, insert_rows, delete_rows, \
     insert_cols, delete_cols, set_column_width, set_row_height, autofit_columns, \
     set_cell_styles, add_sheet, rename_sheet, \
     delete_sheet, add_comment, add_assumption, attach_source, remove_source, add_chart, \
     update_chart, delete_chart, add_assertion, remove_assertion, plus undo/redo \
     pseudo-operations that \
     revert or re-apply the previous batch. Edits recalculate dependent \
     formulas immediately, update the DuckDB model, and append an \
     undoable event to the SQLite ledger. A non-empty `assertions` array \
     in the result means this batch broke a declared invariant — fix it \
     or explain it to the user, do not retry blindly. The result's \
     `errorTriage` field reports error values (#REF!, #DIV/0!, …) found \
     in the recalculated cells this batch wrote or dirtied, triaged \
     new / resolved / preexisting against the pre-batch state: treat \
     new errors as breakage this batch introduced — fix or explain \
     them before moving on. The field is absent when the scan finds \
     nothing. A successful add_chart or \
     update_chart completes a chart request — do not export or verify \
     unless the user asks for a file. For a value derived from research \
     or another external source, prefer set_researched_cells with the \
     stable evidence [n] returned by the research tool. The host resolves \
     that immutable evidence and writes value + provenance as one ledger \
     batch and one undo.";

#[async_trait]
impl Tool for SpreadsheetModelApplyTool {
    fn name(&self) -> &str {
        "spreadsheet_model_apply"
    }

    fn description(&self) -> &str {
        APPLY_TOOL_DESCRIPTION
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "modelId": {
                    "type": "string",
                    "description": "Id of the open spreadsheet model (given in the run context)."
                },
                "expectedLedgerSeq": { "type": "integer", "description": "ledgerSeq returned by the same read as expectedSnapshotId; includes projection reconciliation." },
                "expectedSnapshotId": { "type": "string", "description": "snapshotId returned by the read used to prepare these operations. A conflict requires re-reading and reviewing the edit, never blind retry." },
                "operations": {
                    "type": "array",
                    "items": operation_items_schema(),
                    "description": OPERATIONS_GUIDANCE
                },
                "operation": {
                    "type": "object",
                    "description": "Single-operation form: one tagged operation object, same shapes as 'operations' items. Use either 'operations' or 'operation'."
                }
            },
            "required": ["modelId", "operations", "expectedSnapshotId", "expectedLedgerSeq"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Write
    }

    fn side_effects(&self) -> &str {
        "Runs the spreadsheet calculation engine, writes model tables, appends ledger events, and emits live grid updates."
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let parsed = {
            let evidence = self.grounding.lock();
            parse_apply_input_with_evidence(&input, Some(&evidence))
        };
        let SpreadsheetApplyInput {
            model_id,
            action,
            autofits,
        } = match parsed {
            Ok(parsed) => parsed,
            Err(error) => return ToolResult::error(error),
        };
        let expected_snapshot = match input.get("expectedSnapshotId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            Some(value) => value.to_owned(),
            None => return ToolResult::error("Missing 'expectedSnapshotId': read the current workbook with inspect query/map, then pass its snapshotId. No operation was applied."),
        };
        let expected_sequence = match input.get("expectedLedgerSeq").and_then(Value::as_i64) {
            Some(sequence) => sequence,
            None => return ToolResult::error("Missing 'expectedLedgerSeq': pass ledgerSeq together with snapshotId from the same workbook read. No operation was applied."),
        };
        let app = self.app.clone();
        // Actor attribution is host-owned, never model-authored. Binding it
        // to the conversation run makes the ledger review panel able to
        // identify one agent run even if the model supplies or omits an
        // `actor` argument.
        let actor = self.actor.clone();
        let event_model_id = model_id.clone();
        let operation_context = self
            .run_stop
            .clone()
            .map(crate::spreadsheet::operation::SpreadsheetCancellationToken::from_flag)
            .map(|token| {
                crate::spreadsheet::operation::SpreadsheetOperationContext::new(
                    token,
                    Default::default(),
                )
            })
            .unwrap_or_default();
        let applied = tauri::async_runtime::spawn_blocking(move || {
            operation_context
                .checkpoint()
                .map_err(|error| error.to_string())?;
            crate::storage::spreadsheet_access::at_snapshot(
                &model_id,
                &expected_snapshot,
                expected_sequence,
                || {
                    let result = match action {
                        SpreadsheetApplyAction::Apply(operations) => apply_batch_then_autofit(
                            &model_id,
                            &actor,
                            operations,
                            &autofits,
                            &operation_context,
                        ),
                        // Same domain undo/redo as the UI buttons, attributed to
                        // the run's actor instead of "user".
                        SpreadsheetApplyAction::Undo => {
                            crate::spreadsheet::undo_as(&model_id, &actor)
                                .map(AppliedCall::batch)
                                .map_err(|error| error.to_string())
                        }
                        SpreadsheetApplyAction::Redo => {
                            crate::spreadsheet::redo_as(&model_id, &actor)
                                .map(AppliedCall::batch)
                                .map_err(|error| error.to_string())
                        }
                    };
                    result.map_err(Into::into)
                },
            )
            .map_err(|error| error.to_string())
        })
        .await
        .unwrap_or_else(|error| Err(format!("Spreadsheet apply worker failed: {error}")));
        let applied = match applied {
            Ok(applied) => applied,
            Err(error) => {
                return ToolResult::error(format!("Spreadsheet model operation failed: {error}"))
            }
        };
        // A stashed hydration reconcile (if this apply hydrated the session)
        // must precede the batch events. Every committed batch is emitted,
        // including the one before a failed autofit: the grid must show it.
        crate::glass_sheet::emit_pending_reconcile(&app, &event_model_id);
        for outcome in applied.outcomes() {
            crate::glass_sheet::emit_cells_updated(&app, outcome);
        }
        match applied.result_value(&event_model_id) {
            Ok(value) => ToolResult::ok(value),
            Err(error) => ToolResult::error(format!("Spreadsheet model operation failed: {error}")),
        }
    }
}

/// What one apply call committed: the operation batch, then the widths of
/// any `autofit_columns` requests as a second batch.
struct AppliedCall {
    /// `None` for an autofit-only call.
    batch: Option<crate::spreadsheet::SpreadsheetApplyOutcome>,
    /// `None` = no autofit was requested. `Some(Ok(None))` = no width needed
    /// to change (empty or already fitting columns), so nothing was appended.
    autofit: Option<Result<Option<crate::spreadsheet::SpreadsheetApplyOutcome>, String>>,
}

impl AppliedCall {
    fn batch(outcome: crate::spreadsheet::SpreadsheetApplyOutcome) -> Self {
        Self {
            batch: Some(outcome),
            autofit: None,
        }
    }

    fn autofit_outcome(&self) -> Option<&crate::spreadsheet::SpreadsheetApplyOutcome> {
        self.autofit.as_ref()?.as_ref().ok()?.as_ref()
    }

    /// Committed batches in ledger order.
    fn outcomes(&self) -> impl Iterator<Item = &crate::spreadsheet::SpreadsheetApplyOutcome> {
        self.batch.iter().chain(self.autofit_outcome())
    }

    /// The tool result. The operation batch's receipt is the top level, so
    /// `errorTriage` and `assertions` sit where the model already looks;
    /// the autofit batch always rides under `autofit`.
    ///
    /// An autofit that failed AFTER a committed batch is still a success:
    /// the run tracks edits (and the facade echoes resourceId) from
    /// successful results only, and that batch is in the ledger.
    fn result_value(&self, model_id: &str) -> Result<Value, String> {
        let mut value = match &self.batch {
            Some(batch) => edit_receipt(batch),
            None => json!({ "modelId": model_id }),
        };
        match &self.autofit {
            None => {}
            Some(Err(error)) if self.batch.is_none() => return Err(error.clone()),
            Some(Err(error)) => {
                value["autofit"] = json!({
                    "error": format!(
                        "The operations before autofit_columns WERE applied; resend only \
                         autofit_columns. It failed: {error}"
                    ),
                });
            }
            Some(Ok(Some(outcome))) => {
                // set_column_width takes character units; say these are not.
                value["autofit"] = json!({
                    "sequence": outcome.sequence,
                    "snapshotId": outcome.snapshot_id,
                    "columnWidths": outcome.column_widths,
                    "widthUnit": "px",
                });
            }
            Some(Ok(None)) => {
                value["autofit"] = json!({
                    "columnWidths": [],
                    "note": "No width changed: every column in the span is empty or already fits its text.",
                });
            }
        }
        Ok(value)
    }
}

/// How to read cells back, on every receipt that names a `changedRange`.
/// It says how, never when: the prompt decides when a read-back is needed
/// (after formula changes, not after values-only or styling batches).
const RECEIPT_READ_BACK_NOTE: &str = "Cell values are not echoed. To read them back, use an \
     inspect query request: template cell_range, params {\"sheet\": sheetName, \"range\": changedRange}.";

/// The same for a batch whose outcome lists no cells (`refetch`).
const RECEIPT_NO_RANGE_NOTE: &str = "This batch reports no changedRange. To read cells back, use \
     an inspect query request over the ranges you wrote: template cell_range, params {\"sheet\", \"range\"}.";

/// update_chart replaces the whole spec, so say where the current one lives.
const RECEIPT_CHART_SPEC_NOTE: &str = "Chart specs are not echoed. Before an update_chart, read \
     the current spec with an inspect query request: sql SELECT id, spec_json FROM charts.";

/// What the MODEL is told about one committed batch. The outcome itself is
/// the grid's patch — `{r,c,v,raw,t,nf,st}` for every changed cell — and
/// returning it cost a real run ~7k prompt tokens for a 185-cell batch,
/// re-sent on every later turn and never used: the model reads cells back
/// with an inspect query, as the xlsx skill teaches. The receipt keeps what
/// the model and the run act on and says where to read the rest; the grid
/// event still carries the full outcome.
///
/// `assertions` is always present because the Workbench prompt and the
/// workmate-spreadsheet skill tell the model to read that array in every
/// edit result.
pub(crate) fn edit_receipt(outcome: &crate::spreadsheet::SpreadsheetApplyOutcome) -> Value {
    let sheets: Vec<Value> = outcome.sheets.iter().map(sheet_receipt).collect();
    let mut notes = Vec::new();
    if sheets
        .iter()
        .any(|sheet| sheet.get("changedRange").is_some())
    {
        notes.push(RECEIPT_READ_BACK_NOTE);
    } else if outcome.refetch {
        notes.push(RECEIPT_NO_RANGE_NOTE);
    }
    let mut receipt = json!({
        "modelId": outcome.model_id,
        "sequence": outcome.sequence,
        "snapshotId": outcome.snapshot_id,
        "changedCellCount": outcome.changed_cell_count,
        "sheetNames": outcome.sheet_names,
        "sheets": sheets,
        "assertions": outcome.assertions,
    });
    if let Some(triage) = &outcome.error_triage {
        receipt["errorTriage"] = json!(triage);
    }
    if let Some(charts) = &outcome.charts {
        // update_chart/delete_chart need the ids. The list is every chart in
        // the workbook, so the specs stay in the charts table.
        receipt["charts"] = charts.iter().map(chart_receipt).collect();
        if !charts.is_empty() {
            notes.push(RECEIPT_CHART_SPEC_NOTE);
        }
    }
    // Widths and heights echo what the call itself set, in engine pixels
    // rather than the units it used; only autofit's are news to the model.
    if !outcome.column_widths.is_empty() {
        receipt["columnWidthsChanged"] = json!(outcome.column_widths.len());
    }
    if !outcome.row_heights.is_empty() {
        receipt["rowHeightsChanged"] = json!(outcome.row_heights.len());
    }
    if !notes.is_empty() {
        receipt["note"] = json!(notes.join(" "));
    }
    receipt
}

/// One sheet's line of a receipt: how much changed and the bounding A1
/// rectangle to read it back from.
fn sheet_receipt(sheet: &crate::spreadsheet::SpreadsheetUpdatedSheet) -> Value {
    let mut summary = json!({
        "sheetName": sheet.sheet_name,
        "changedCells": sheet.cells.len(),
        "formulaCells": sheet.cells.iter().filter(|cell| cell.f.is_some()).count(),
    });
    let rows = || sheet.cells.iter().map(|cell| cell.r.max(1));
    let cols = || sheet.cells.iter().map(|cell| cell.c.max(1) as usize);
    if let (Some(top), Some(bottom), Some(left), Some(right)) =
        (rows().min(), rows().max(), cols().min(), cols().max())
    {
        let first = format!("{}{top}", column_label_one_based(left));
        let last = format!("{}{bottom}", column_label_one_based(right));
        summary["changedRange"] = json!(if first == last {
            first
        } else {
            format!("{first}:{last}")
        });
    }
    summary
}

fn chart_receipt(chart: &crate::spreadsheet::ops::SpreadsheetChartState) -> Value {
    let mut entry = json!({
        "id": chart.id,
        "sheetName": chart.sheet_name,
        "anchorCell": chart.anchor_cell,
        "kind": chart.spec.kind,
    });
    if let Some(title) = &chart.spec.title {
        entry["title"] = json!(title);
    }
    entry
}

/// Apply one parsed call. Autofit cannot share the operation batch — its
/// widths depend on the display text the engine produces for that batch —
/// so it is measured against the committed projection afterwards and lands
/// as plain `SetColumnWidth` operations in its own ledger event (one more
/// undo step). A failure of the operation batch fails the call; an autofit
/// failure is carried in the result so the committed batch still reaches
/// the grid.
fn apply_batch_then_autofit(
    model_id: &str,
    actor: &str,
    operations: Vec<SpreadsheetModelOperation>,
    autofits: &[AutofitColumns],
    context: &crate::spreadsheet::operation::SpreadsheetOperationContext,
) -> Result<AppliedCall, String> {
    let batch = if operations.is_empty() {
        None
    } else {
        Some(
            crate::spreadsheet::apply_operations_with_context(model_id, actor, operations, context)
                .map_err(|error| error.to_string())?,
        )
    };
    let autofit =
        (!autofits.is_empty()).then(|| apply_autofits(model_id, actor, autofits, context));
    Ok(AppliedCall { batch, autofit })
}

fn apply_autofits(
    model_id: &str,
    actor: &str,
    autofits: &[AutofitColumns],
    context: &crate::spreadsheet::operation::SpreadsheetOperationContext,
) -> Result<Option<crate::spreadsheet::SpreadsheetApplyOutcome>, String> {
    let mut widths = Vec::new();
    for autofit in autofits {
        let fitted = crate::storage::spreadsheet_inspect::autofit_column_widths(
            model_id,
            &autofit.sheet_name,
            autofit.first_col,
            autofit.last_col,
        )
        .map_err(|error| error.to_string())?;
        widths.extend(fitted.into_iter().map(|(col, width)| {
            SpreadsheetModelOperation::SetColumnWidth {
                sheet_name: autofit.sheet_name.clone(),
                col,
                width,
            }
        }));
    }
    if widths.is_empty() {
        return Ok(None);
    }
    crate::spreadsheet::apply_operations_with_context(model_id, actor, widths, context)
        .map(Some)
        .map_err(|error| error.to_string())
}

pub struct SpreadsheetModelRestoreTool {
    app: AppHandle,
}

impl SpreadsheetModelRestoreTool {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

/// Restore a model from its ledger, evict the stale live session, and build
/// the full-refetch event open grids need — pre-restore caches would render
/// stale data indefinitely otherwise. Split from the tool so tests can drive
/// it without an AppHandle; the tool emits the returned outcome.
pub(crate) fn restore_model_and_refetch(
    model_id: &str,
    snapshot_id: Option<&str>,
) -> Result<
    (
        crate::spreadsheet::ops::SpreadsheetModelRestoreResult,
        crate::spreadsheet::SpreadsheetApplyOutcome,
    ),
    String,
> {
    let workbook_owner = crate::storage::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    let result = spreadsheet_model::restore_model_from_events(model_id, snapshot_id)
        .map_err(|error| error.to_string())?;
    // A live engine session still holds pre-restore state (engine cells,
    // projection mirrors, undo/redo stacks); evict it so the next touch
    // rehydrates from the restored projection instead of silently
    // diverging.
    crate::spreadsheet::evict_session(model_id);
    crate::spreadsheet::projection_refetch_outcome(model_id, "agent")
        .map(|outcome| (result, outcome))
        .map_err(|error| {
            format!("restore succeeded but the grid refresh event could not be built: {error}")
        })
}

#[async_trait]
impl Tool for SpreadsheetModelRestoreTool {
    fn name(&self) -> &str {
        "spreadsheet_model_snapshot_restore"
    }

    fn description(&self) -> &str {
        "Rebuild a spreadsheet model's materialized DuckDB tables from the append-only SQLite event ledger. \
         Optionally restore to a historical snapshot id."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "modelId": { "type": "string" },
                "expectedLedgerSeq": { "type": "integer", "description": "ledgerSeq returned by the same read as expectedSnapshotId; includes projection reconciliation." },
                "expectedSnapshotId": { "type": "string", "description": "snapshotId of the current state you read, not the historical restore target." },
                "snapshotId": {
                    "type": "string",
                    "description": "Optional historical snapshot id. If omitted, replay restores the latest ledger state."
                }
            },
            "required": ["modelId"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Write
    }

    fn side_effects(&self) -> &str {
        "Rebuilds materialized DuckDB model tables from the SQLite event ledger, updates the active snapshot pointer, and emits a grid refetch event."
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let model_id = match input.get("modelId").and_then(Value::as_str) {
            Some(value) => value,
            None => return ToolResult::error("Missing 'modelId' parameter"),
        };
        let snapshot_id = input.get("snapshotId").and_then(Value::as_str);
        let expected_snapshot = match input.get("expectedSnapshotId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            Some(value) => value,
            None => return ToolResult::error("Missing 'expectedSnapshotId': read the current workbook and pass its snapshotId before restoring. No restore was applied."),
        };
        let expected_sequence = match input.get("expectedLedgerSeq").and_then(Value::as_i64) {
            Some(sequence) => sequence,
            None => return ToolResult::error("Missing 'expectedLedgerSeq': pass ledgerSeq from the same read as expectedSnapshotId."),
        };
        match crate::storage::spreadsheet_access::at_snapshot(
            model_id,
            expected_snapshot,
            expected_sequence,
            || restore_model_and_refetch(model_id, snapshot_id).map_err(Into::into),
        ) {
            Ok((result, outcome)) => {
                // Open grids and chart views hold pre-restore state; the
                // refetch event tells them to drop caches and refetch from
                // the restored projection.
                crate::glass_sheet::emit_model_restored(&self.app, &outcome);
                ToolResult::ok(&result)
            }
            Err(error) => ToolResult::error(format!("Spreadsheet model restore failed: {error}")),
        }
    }
}

pub struct SpreadsheetModelExportTool {
    app: AppHandle,
    sandbox: Arc<Mutex<FileSandbox>>,
    default_cwd: Option<String>,
    /// The run's workbook binding (`AgentConfig::spreadsheet_model_scope`).
    /// Used as the default `modelId` when the call omits one, so a
    /// scope-bound Workbench run can say "export it" without knowing the id.
    model_scope: Option<String>,
    /// Re-judges every export name the allocator selects, against the
    /// `spreadsheet_edit` call the gate admitted.
    publications: Arc<PublicationRefusalCheck>,
    admitted: AdmittedCall,
}

impl SpreadsheetModelExportTool {
    pub fn new(
        app: AppHandle,
        sandbox: Arc<Mutex<FileSandbox>>,
        default_cwd: Option<String>,
        model_scope: Option<String>,
        publications: Arc<PublicationRefusalCheck>,
        admitted: AdmittedCall,
    ) -> Self {
        Self {
            app,
            sandbox,
            default_cwd,
            model_scope,
            publications,
            admitted,
        }
    }

    /// Default output path when the call omits 'path'.
    ///
    /// - IMPORTED models (a source file existed, so `source_hash` is
    ///   recorded) get the next free `_vNN` sibling of that source:
    ///   versioned copy by default, the user's original is only
    ///   overwritten by an explicit 'path'.
    /// - CREATED models (bound to a not-yet-existing target;
    ///   `source_hash` is None) keep their create contract — exports land
    ///   at the bound path, which GlassWork owns end to end.
    /// - Models without a source get a safe filename from the model title
    ///   in the user's Downloads folder, uniquified so the silent default
    ///   never clobbers an existing file — the same default the UI export
    ///   dialog presents (`artifact_mode_export`).
    fn default_export_path(&self, model_id: &str, format: &str) -> Result<PathBuf, String> {
        use tauri::Manager;
        let required_extension = crate::spreadsheet::model_export_extension(Some(model_id), format);
        if let Ok(record) = spreadsheet_model::get_model_record(model_id) {
            if let Some(source_path) = record.source_path {
                if record.source_hash.is_some() {
                    return Ok(crate::spreadsheet::export::versioned_default_export_path(
                        &source_path,
                        &required_extension,
                    ));
                }
                if format == "pdf" {
                    return Ok(PathBuf::from(source_path).with_extension("pdf"));
                }
                return Ok(std::path::PathBuf::from(source_path));
            }
        }
        let title = spreadsheet_model::model_title(model_id)
            .unwrap_or_else(|_| "spreadsheet-model".to_string());
        let filename = format!(
            "{}.{required_extension}",
            crate::spreadsheet::export::safe_filename(&title, "spreadsheet-model"),
        );
        uniquify_export_path(match self.app.path().download_dir() {
            Ok(downloads) => downloads.join(filename),
            Err(_) => resolve_path(&filename, self.default_cwd.as_deref()),
        })
    }
}

/// One-line valid call shown in every export validation error, mirroring
/// `APPLY_EXAMPLE`: a 0ms rejection must teach the correct shape. Agents
/// reach export only through the `spreadsheet_edit` facade (which binds
/// the model id itself), so the example is a facade call: an internal
/// `{"modelId":...}` shape copied to the facade's top level is refused.
pub(crate) const EXPORT_EXAMPLE: &str =
    r#"{"target":"model.xlsx","export":{"path":"model_v02.xlsx","format":"xlsx"}}"#;

/// Both the facade and internal adapter expose this one typed selection contract.
pub(crate) fn pdf_selection_schema() -> Value {
    json!({
        "type": "array", "minItems": 1, "maxItems": crate::spreadsheet::pdf_export::MAX_PDF_SELECTIONS,
        "description": "PDF only: visible sheets in workbook order. A range sets one A1 print area and removes repeat print titles; omitting it preserves existing sheet print settings. Hidden/unselected sheets remain dependencies but are not printed.",
        "items": {"type": "object", "properties": {"sheet": {"type": "string"}, "range": {"type": "string"}}, "required": ["sheet"], "additionalProperties": false}
    })
}

impl SpreadsheetModelExportTool {
    async fn export_pdf(
        &self,
        model_id: &str,
        path: &Path,
        publication: crate::storage::artifact_versions::ArtifactPublication,
        confirm_rebuild: bool,
        selections: Vec<crate::spreadsheet::pdf_export::PdfSelection>,
    ) -> ToolResult {
        let Some(binary) = super::office_support::office_binary() else {
            return ToolResult::error(
                "Selected-sheet PDF export requires installed LibreOffice. No PDF was published.",
            );
        };
        let model = model_id.to_string();
        let staged_selections = selections.clone();
        let staged = tauri::async_runtime::spawn_blocking(
            move || -> Result<_, crate::spreadsheet::export::ModelExportError> {
                let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
                let extension = crate::spreadsheet::model_export_extension(Some(&model), "xlsx");
                let source = directory.path().join(format!("workbook.{extension}"));
                let (receipt, snapshot_id, ledger_sequence) =
                    crate::spreadsheet::export::stage_model_workbook(
                        &model,
                        &source,
                        confirm_rebuild,
                    )?;
                use sha2::Digest;
                let source_hash = format!(
                    "{:x}",
                    sha2::Sha256::digest(
                        std::fs::read(&source).map_err(|error| error.to_string())?
                    )
                );
                let print_copy = directory.path().join(format!("selected.{extension}"));
                let coverage = crate::spreadsheet::pdf_export::prepare_print_copy(
                    &source,
                    &print_copy,
                    &staged_selections,
                )?;
                Ok((
                    directory,
                    print_copy,
                    receipt,
                    snapshot_id,
                    ledger_sequence,
                    source_hash,
                    coverage,
                ))
            },
        )
        .await;
        let (directory, print_copy, workbook, snapshot_id, ledger_sequence, source_hash, coverage) =
            match staged {
                Ok(Ok(staged)) => staged,
                Ok(Err(crate::spreadsheet::export::ModelExportError::NeedsRebuildConsent(
                    consent,
                ))) => return ToolResult::error(rebuild_consent_refusal(&consent)),
                Ok(Err(error)) => return ToolResult::error(format!("PDF staging failed: {error}")),
                Err(error) => {
                    return ToolResult::error(format!("PDF staging worker failed: {error}"))
                }
            };
        let converted = super::artifact_verify_tool::convert_office_to_pdf(
            &print_copy,
            Some(directory.path()),
            binary,
        )
        .await;
        if converted["status"] != "rendered" {
            return ToolResult::error(format!(
                "Native spreadsheet PDF conversion failed; nothing published: {converted}"
            ));
        }
        let Some(converted_path) = converted["path"].as_str() else {
            return ToolResult::error("Native PDF conversion returned no output path.");
        };
        let bytes = match std::fs::read(converted_path) {
            Ok(bytes) => bytes,
            Err(error) => {
                return ToolResult::error(format!("Could not read converted PDF: {error}"))
            }
        };
        let document = match crate::glass_pdf::PdfDocument::open(bytes) {
            Ok(document) => document,
            Err(error) => {
                return ToolResult::error(format!(
                    "Native conversion did not produce a readable PDF: {error}"
                ))
            }
        };
        let page_count = document.page_count();
        if page_count > crate::spreadsheet::pdf_export::MAX_PDF_PAGES {
            return ToolResult::error(format!("PDF has {page_count} pages, over the {}-page export limit. Narrow selections or change worksheet print settings; nothing was published.", crate::spreadsheet::pdf_export::MAX_PDF_PAGES));
        }
        let pdf_sha256 = match document.revision() {
            Ok(revision) => revision.content_hash.clone(),
            Err(error) => {
                return ToolResult::error(format!("Could not hash the converted PDF: {error}"))
            }
        };
        let published = crate::storage::artifact_versions::publish_artifact_with_validation(
            path,
            publication,
            None,
            |staging| {
                let bytes = document.bytes().map_err(String::from)?;
                std::fs::write(staging, bytes).map_err(|error| error.to_string())
            },
            |candidate| self.publications.check(&self.admitted, candidate),
        );
        match published {
            Ok((published, ())) => ToolResult::ok(json!({
                "modelId": model_id, "snapshotId": snapshot_id, "ledgerSeq": ledger_sequence,
                "path": published, "format": "pdf", "renderer": "libreoffice", "pageCount": page_count,
                "sourceWorkbookSha256": source_hash, "pdfSha256": pdf_sha256,
                "requestedSelections": selections, "printCoverageInWorkbookOrder": coverage,
                "perSelectionPageMapping": "unverified", "workbookStaging": workbook.message, "droppedParts": workbook.dropped_parts,
                "message": "Exported selected workbook print areas through LibreOffice from a private current-model copy. The source workbook was not replaced.",
                "limitations": ["Formula cache freshness and LibreOffice recalculation are unverified; conversion does not certify financial or semantic correctness.", "Excel print fidelity, font substitution, chart/merged-cell layout and clipping require visual review. Hidden rows/columns and worksheet print settings still apply.", "Selections print in workbook order. Total PDF pages are measured; per-selection page mapping and complete visible-cell coverage are unverified."]
            })),
            Err(error) => {
                ToolResult::error(format!("Could not publish selected workbook PDF: {error}"))
            }
        }
    }
}

/// Validated input for one `spreadsheet_model_export` call.
#[derive(Debug)]
pub(crate) struct SpreadsheetExportInput {
    model_id: String,
    path: Option<String>,
    format: String,
    /// The user's consent to a lossy rebuild. The export layer refuses a
    /// rebuild that drops retained parts or replaces the original without
    /// it; a call carrying it is Destructive, so the gate asks the user.
    confirm_rebuild: bool,
    /// Explicit escape hatch for intentionally preserving workbook errors.
    /// The default refuses to publish known formula failures.
    allow_formula_errors: bool,
    selections: Option<Vec<crate::spreadsheet::pdf_export::PdfSelection>>,
}

/// What the model is told when an export stops for rebuild consent: what
/// the copy would lose, in plain words, and that only the user can agree.
pub(crate) fn rebuild_consent_refusal(
    consent: &crate::spreadsheet::export::RebuildConsent,
) -> String {
    format!(
        "Spreadsheet model export not written: {consent} Tell the user exactly what the \
         rebuilt file would lose. Re-running this export with \"confirmRebuild\": true is a \
         destructive action that asks the user to approve it, unless they let this run act \
         without asking; set it only if the user wants the file anyway."
    )
}

/// Whether an export request carries `confirmRebuild`. The one reader for
/// the export this flag unlocks and the gate intent that classifies it, so
/// the flag the gate judges is the flag the export honours.
pub(crate) fn export_confirms_rebuild(export: &Value) -> bool {
    export
        .get("confirmRebuild")
        .or_else(|| export.get("confirm_rebuild"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

struct CheckedExportInput {
    model_id: Option<String>,
    path: Option<String>,
    format: String,
    confirm_rebuild: bool,
    allow_formula_errors: bool,
    selections: Option<Vec<crate::spreadsheet::pdf_export::PdfSelection>>,
}

/// Pure input validation for `spreadsheet_model_export`. Reports EVERY
/// problem at once (a model should not discover missing fields one retry
/// at a time) and shows a valid example call with the run's real scope id
/// when one is bound. `pub(crate)` so the loop's circuit-breaker tests can
/// exercise the real error text.
pub(crate) fn parse_export_input(
    input: &Value,
    model_scope: Option<&str>,
) -> Result<SpreadsheetExportInput, String> {
    let checked = check_export_input(input, model_scope, true)?;
    let Some(model_id) = checked.model_id else {
        return Err("Invalid export: missing modelId".into());
    };
    Ok(SpreadsheetExportInput {
        model_id,
        path: checked.path,
        format: checked.format,
        confirm_rebuild: checked.confirm_rebuild,
        allow_formula_errors: checked.allow_formula_errors,
        selections: checked.selections,
    })
}

/// Validate export options before the model id is bound — e.g. before the
/// workbook is opened and imported. Shares every check with
/// `parse_export_input` minus the model-id requirement, so early validation
/// can never disagree with the real parse and no placeholder scope leaks
/// into the call.
pub(crate) fn validate_export_options(input: &Value) -> Result<(), String> {
    check_export_input(input, None, false).map(|_| ())
}

fn check_export_input(
    input: &Value,
    model_scope: Option<&str>,
    require_model_id: bool,
) -> Result<CheckedExportInput, String> {
    let mut problems: Vec<String> = Vec::new();
    let object = input
        .as_object()
        .ok_or("Invalid export: expected an object")?;
    for (key, value) in object {
        match key.as_str() {
            "modelId" | "model_id" | "path" | "format" if !value.is_string() => {
                problems.push(format!("Invalid 'export.{key}' (expected a string)"));
            }
            "confirmRebuild" | "confirm_rebuild" | "allowFormulaErrors" | "allow_formula_errors" if !value.is_boolean() => {
                problems.push(format!("Invalid 'export.{key}' (expected a boolean)"));
            }
            "modelId" | "model_id" | "path" | "format" | "confirmRebuild" | "confirm_rebuild" | "allowFormulaErrors" | "allow_formula_errors" | "selections" => {}
            _ => problems.push(format!("Unknown export field '{key}' (use path, format, confirmRebuild, allowFormulaErrors or PDF selections)")),
        }
    }
    let model_id = input
        .get("modelId")
        .or_else(|| input.get("model_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| model_scope.map(ToOwned::to_owned));
    if require_model_id && model_id.is_none() {
        problems.push(
            "Missing 'modelId' (string id of the open spreadsheet model; \
             this run has no bound model to default to)"
                .to_string(),
        );
    }
    let format = input
        .get("format")
        .and_then(Value::as_str)
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "xlsx".to_string());
    if !matches!(format.as_str(), "xlsx" | "csv" | "pdf") {
        problems.push(format!(
            "Unsupported 'export.format' '{format}' (use \"xlsx\", \"csv\" or \"pdf\")"
        ));
    }
    let path = input
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned);
    let selections = match input.get("selections") {
        Some(value) => match serde_json::from_value::<
            Vec<crate::spreadsheet::pdf_export::PdfSelection>,
        >(value.clone())
        {
            Ok(selections) => {
                if let Err(error) = crate::spreadsheet::pdf_export::validate_selections(&selections)
                {
                    problems.push(error);
                }
                Some(selections)
            }
            Err(error) => {
                problems.push(format!("Invalid PDF selections: {error}"));
                None
            }
        },
        None => None,
    };
    if format == "pdf" {
        if selections.is_none() {
            problems.push("PDF export requires selections:[{\"sheet\":\"Summary\",\"range\":\"A1:H40\"}]; range is optional and preserves that sheet's print settings.".into());
        }
        if path.as_ref().is_some_and(|path| {
            !Path::new(path)
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
        }) {
            problems.push("PDF export path must end in .pdf; the source workbook cannot be overwritten by a PDF.".into());
        }
    } else if input.get("selections").is_some() {
        problems.push("selections is supported only for format:\"pdf\".".into());
    }
    let confirm_rebuild = export_confirms_rebuild(input);
    let allow_formula_errors = input
        .get("allowFormulaErrors")
        .or_else(|| input.get("allow_formula_errors"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !problems.is_empty() {
        return Err(format!(
            "{}. Valid example call: {EXPORT_EXAMPLE} ('export.path' is optional and defaults \
             to a new versioned _vNN sibling of the model's source file, or a safe filename in \
             your Downloads folder for models without one)",
            problems.join("; ")
        ));
    }
    Ok(CheckedExportInput {
        model_id,
        path,
        format,
        confirm_rebuild,
        allow_formula_errors,
        selections,
    })
}

/// Correct an EXPLICIT export path to the model's true export extension
/// (`model_export_extension`), mirroring the defaulted-path arm. Zip
/// surgery re-emits the original macro-enabled content types, so an
/// xlsm-sourced model exported to 'model.xlsx' produces a file Excel
/// refuses to open. Returns the corrected path plus a message note naming
/// the rewrite; when the required extension already matches the requested
/// format or the path (any case), the path passes through untouched.
pub(crate) fn enforce_export_extension(
    path: PathBuf,
    format: &str,
    required_extension: &str,
) -> (PathBuf, String) {
    if required_extension.eq_ignore_ascii_case(format) {
        return (path, String::new());
    }
    let already_correct = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(required_extension));
    if already_correct {
        return (path, String::new());
    }
    let corrected = path.with_extension(required_extension);
    let note = format!(
        " The requested path was renamed to keep the '.{required_extension}' extension: \
         the source workbook is macro-enabled, and Excel refuses macro-enabled content \
         under a '.{format}' name."
    );
    (corrected, note)
}

/// Collision-free filename for a DEFAULTED export path. The UI save dialog
/// prompts before overwriting; the agent's silent Downloads default must
/// not clobber a file the user may have edited, so collisions get numbered
/// variants (`title-1.xlsx` .. `title-99.xlsx`). Explicit paths keep
/// overwrite semantics — the caller named the file on purpose.
pub(crate) fn uniquify_export_path(path: PathBuf) -> Result<PathBuf, String> {
    if !path.exists() {
        return Ok(path);
    }
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("spreadsheet-model")
        .to_string();
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|ext| format!(".{ext}"))
        .unwrap_or_default();
    for suffix in 1..=99u32 {
        let candidate = path.with_file_name(format!("{stem}-{suffix}{extension}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(format!(
        "Default export filename collision: '{}' and 99 numbered variants already exist. \
         Pass an explicit 'path' to overwrite a specific file.",
        path.display()
    ))
}

fn formula_error_query() -> String {
    let engine_failure = crate::spreadsheet::engine_failure_message_sql("message");
    format!(
            "WITH formula_failures AS ( \
           SELECT COALESCE(s.name, d.sheet_id, '') AS sheet_name, \
                  COALESCE(d.cell_ref, '') AS cell_ref, d.message \
           FROM diagnostics d \
           LEFT JOIN sheets s ON s.id = d.sheet_id \
           WHERE d.diagnostic_kind = 'formula_error' \
           UNION \
           SELECT c.sheet_name, c.cell_ref, \
                  'Displayed formula error: ' || c.display_value AS message \
           FROM cells c \
           WHERE c.formula IS NOT NULL AND TRIM(c.formula) <> '' \
             AND c.value_type = 'e' \
         ) \
         , classified AS ( \
           SELECT sheet_name, cell_ref, STRING_AGG(DISTINCT message, ' / ') AS message, \
                  MAX(CASE WHEN {engine_failure} THEN 1 ELSE 0 END) AS engine_failure \
           FROM formula_failures GROUP BY sheet_name, cell_ref \
         ) \
         SELECT f.sheet_name, f.cell_ref, message, engine_failure, \
                CAST(SUM(engine_failure) OVER () AS BIGINT) AS engine_failure_count, \
                COALESCE(c.formula, '') AS formula, COALESCE(c.value_json, 'null') AS value_json, c.value_type \
         FROM classified f LEFT JOIN cells c ON c.sheet_name = f.sheet_name AND c.cell_ref = f.cell_ref \
         ORDER BY f.sheet_name, f.cell_ref"
        )
}

#[cfg(test)]
fn export_formula_errors(model_id: &str) -> Result<SpreadsheetModelQueryResult, String> {
    spreadsheet_model::query_model(model_id, &formula_error_query(), 20)
        .map_err(|error| error.to_string())
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportFormulaHealth {
    new_error_count: usize,
    inherited_error_count: usize,
    retained_calculation_limit_count: usize,
    new_errors: Vec<Value>,
}

/// Why an export with new formula errors is blocked. "Not proven inherited"
/// rather than "new": an error the preflight cannot match to the source is
/// counted here even when the source had it.
fn export_blocked_message(health: &ExportFormulaHealth) -> String {
    format!(
        "Export blocked: {} formula errors are not proven inherited from the source; {} inherited \
         errors and {} retained calculation limits pass. Examples: {}. Fix the errors your edits \
         caused, then retry export. Set export.allowFormulaErrors:true only when the user asks to \
         keep these errors, and name them in your answer.",
        health.new_error_count,
        health.inherited_error_count,
        health.retained_calculation_limit_count,
        serde_json::to_string(&health.new_errors).unwrap_or_default(),
    )
}

/// Compare current diagnostics to the immutable source, not a pre-edit live
/// snapshot (which could already contain errors introduced earlier in the run).
fn export_formula_health(model_id: &str) -> Result<ExportFormulaHealth, String> {
    struct Failure {
        message: String,
        engine: bool,
        formula: String,
        value: Value,
        value_type: Option<String>,
        inherited: bool,
    }
    let mut failures = spreadsheet_model::with_model_connection(model_id, |connection| {
        let mut statement = connection.prepare(&formula_error_query())?;
        let mut rows = statement.query([])?;
        let mut failures = BTreeMap::new();
        while let Some(row) = rows.next()? {
            failures.insert(
                (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
                Failure {
                    message: row.get(2)?,
                    engine: row.get::<_, i64>(3)? != 0,
                    formula: row.get(5)?,
                    value: serde_json::from_str(&row.get::<_, String>(6)?)?,
                    value_type: row.get(7)?,
                    inherited: false,
                },
            );
        }
        Ok(failures)
    })
    .map_err(|error| error.to_string())?;
    if failures.is_empty() {
        return Ok(ExportFormulaHealth::default());
    }
    if let Some(source) =
        spreadsheet_model::model_source_package(model_id).map_err(|error| error.to_string())?
    {
        let record =
            spreadsheet_model::get_model_record(model_id).map_err(|error| error.to_string())?;
        let source_hash = spreadsheet_model::source_file_hash(Path::new(&source));
        if source_hash.is_none() || source_hash != record.source_hash {
            return Err("Retained source package no longer matches the imported bytes; cannot classify errors as inherited. Re-import the original workbook.".into());
        }
        let context = crate::spreadsheet::operation::SpreadsheetOperationContext::default();
        let path = Path::new(&source);
        let plan = crate::spreadsheet::plan_xlsx_stream(path, &context)?;
        let sheets = plan.sheet_names().collect::<Vec<_>>();
        let sheet_names: Vec<String> = sheets.iter().map(|name| name.to_string()).collect();
        crate::spreadsheet::stream_xlsx_cells(path, &plan, &context, &mut |cell| {
            let key = (
                sheets[cell.sheet_index].to_string(),
                format!("{}{}", column_label_one_based(cell.column), cell.row),
            );
            let Some(failure) = failures.get_mut(&key) else {
                return Ok(());
            };
            let Some(formula) = cell.formula.as_deref() else {
                return Ok(());
            };
            // A structural batch stores the engine's spelling for cells it
            // did not write, so compare that spelling of the source too.
            let live_formula = failure.formula.trim_start_matches('=');
            let same_formula = formula.trim_start_matches('=') == live_formula
                || crate::calc::engine_printed_formula(&sheet_names, &key.0, &key.1, formula)
                    .is_some_and(|printed| printed.trim_start_matches('=') == live_formula);
            let same_value = cell.value_json.as_ref().is_some_and(|before| {
                match (before.as_f64(), failure.value.as_f64()) {
                    (Some(a), Some(b)) => (a - b).abs() <= 1e-12 * a.abs().max(b.abs()).max(1.0),
                    _ => before == &failure.value,
                }
            });
            // A text cache can have the exact spelling of a later error.
            // Only unchanged source kinds, formulas and values establish an
            // inherited error or a retained calculation limit.
            let same_kind = cell.value_type.is_some() && cell.value_type == failure.value_type;
            failure.inherited = same_formula && same_value && same_kind;
            Ok(())
        })?;
        if spreadsheet_model::source_file_hash(path) != source_hash {
            return Err(
                "Retained source package changed during formula preflight; retry after re-import."
                    .into(),
            );
        }
    }
    let mut health = ExportFormulaHealth::default();
    for ((sheet, cell), failure) in failures {
        if failure.inherited {
            if failure.engine {
                health.retained_calculation_limit_count += 1;
            } else {
                health.inherited_error_count += 1;
            }
        } else {
            health.new_error_count += 1;
            if health.new_errors.len() < 8 {
                health.new_errors.push(json!({"sheet":sheet,"cell":cell,"message":failure.message.chars().take(240).collect::<String>()}));
            }
        }
    }
    Ok(health)
}

#[async_trait]
impl Tool for SpreadsheetModelExportTool {
    fn name(&self) -> &str {
        "spreadsheet_model_export"
    }

    fn description(&self) -> &str {
        "Export a queryable spreadsheet model to XLSX, CSV, or selected-sheet PDF. \
         PDF requires selections:[{sheet,range?}] and installed LibreOffice; it uses a private \
         workbook copy with all dependency sheets retained. Cached formula freshness, Excel \
         print fidelity and per-selection page mapping are not certified. \
         XLSX exports patch the original workbook package when it was retained \
         (formatting, macros, and media survive; the message names any part repaired, \
         chart redrawn or not written, note not written, or reference to a deleted sheet \
         written as #REF!) and otherwise rebuild the \
         workbook from the model with provenance metadata; a rebuild that would drop \
         retained parts or replace the original is refused until re-run with \
         confirmRebuild, which asks the user. \
         'path' is optional and defaults \
         to a NEW versioned sibling of the model's source file (model.xlsx saves as \
         model_v02.xlsx next to it); models without a source file default to the user's \
         Downloads folder. Pass the source path itself only when the user explicitly asks \
         to overwrite the original (an automatic backup is taken)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "modelId": {
                    "type": "string",
                    "description": "Id of the open spreadsheet model (given in the run context)."
                },
                "path": {
                    "type": "string",
                    "description": "Output file path. Optional: defaults to the next free _vNN sibling of the model's source file (model.xlsx -> model_v02.xlsx), or a safe filename in the user's Downloads folder for models without a source. Pass the source path itself only when the user explicitly asks to overwrite the original."
                },
                "format": { "type": "string", "enum": ["xlsx", "csv", "pdf"], "default": "xlsx" },
                "selections": pdf_selection_schema(),
                "confirmRebuild": {
                    "type": "boolean",
                    "default": false,
                    "description": "The user's consent to a lossy REBUILT workbook (dropped charts, pivots, macros, or a replaced original). Only set true after an export refused asking for it; the call then asks the user."
                },
                "allowFormulaErrors": {
                    "type": "boolean",
                    "default": false,
                    "description": "Explicitly publish new or changed formula errors only when requested. Unchanged source errors and retained calculation limits are allowed and disclosed by default."
                }
            },
            "required": ["modelId"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Write
    }

    fn side_effects(&self) -> &str {
        "Writes an exported spreadsheet artifact to disk."
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let SpreadsheetExportInput {
            model_id,
            path,
            format,
            confirm_rebuild,
            allow_formula_errors,
            selections,
        } = match parse_export_input(&input, self.model_scope.as_deref()) {
            Ok(parsed) => parsed,
            Err(error) => return ToolResult::error(error),
        };
        let formula_health = match export_formula_health(&model_id) {
            Ok(health) => health,
            Err(error) => {
                return ToolResult::error(format!(
                    "Export preflight could not verify formula health: {error}"
                ))
            }
        };
        if !allow_formula_errors && formula_health.new_error_count > 0 {
            return ToolResult::error(export_blocked_message(&formula_health));
        }
        use crate::storage::artifact_versions::ArtifactPublication;
        // A created model owns its explicitly bound target. Imported and
        // unbound defaults must publish a new file even if another run wins
        // the candidate name while this export is rendering.
        let publication = if path.is_some()
            || (format != "pdf"
                && spreadsheet_model::get_model_record(&model_id).is_ok_and(|record| {
                    record.source_path.is_some() && record.source_hash.is_none()
                })) {
            ArtifactPublication::Replace
        } else {
            ArtifactPublication::NewVersion
        };
        let (path, extension_note) = match path {
            // Explicit paths must still honor the model's true extension:
            // an xlsm-sourced model exported under '.xlsx' is a file Excel
            // refuses to open.
            Some(raw) => enforce_export_extension(
                resolve_path(&raw, self.default_cwd.as_deref()),
                &format,
                &crate::spreadsheet::model_export_extension(Some(&model_id), &format),
            ),
            // The defaulted path never silently overwrites anything: a
            // source-bound model gets a fresh `_vNN` sibling of its source,
            // an unbound model a uniquified Downloads filename.
            None => match self.default_export_path(&model_id, &format) {
                Ok(path) => (path, String::new()),
                Err(error) => {
                    return ToolResult::error(format!("Spreadsheet model export failed: {error}"))
                }
            },
        };
        if self.sandbox.lock().check_path(&path, FileOperation::Write) == AccessDecision::Denied {
            return ToolResult::error(format!(
                "Access denied: writing '{}' is blocked by security policy",
                path.display()
            ));
        }
        if format == "pdf" {
            let mut result = self
                .export_pdf(
                    &model_id,
                    &path,
                    publication,
                    confirm_rebuild,
                    selections.expect("PDF selections validated"),
                )
                .await;
            if result.success {
                if let Some(mut receipt) = result
                    .output
                    .as_deref()
                    .and_then(|output| serde_json::from_str::<Value>(output).ok())
                {
                    receipt["formulaHealth"] = json!(formula_health);
                    result.output = Some(receipt.to_string());
                }
            }
            return result;
        }
        // Same surgery-first domain path as the UI export button, so the
        // agent's file carries identical fidelity.
        let worker_path = path.clone();
        let worker_model_id = model_id.clone();
        let worker_format = format.clone();
        let publications = self.publications.clone();
        let admitted = self.admitted.clone();
        let result = tauri::async_runtime::spawn_blocking(move || {
            crate::spreadsheet::export::export_model_artifact(
                &worker_path,
                crate::spreadsheet::export::ModelExportRequest {
                    model_id: &worker_model_id,
                    snapshot_id: None,
                    sheet_name: None,
                    format: &worker_format,
                    confirm_rebuild,
                },
                publication,
                &crate::spreadsheet::operation::SpreadsheetOperationContext::default(),
                |candidate| publications.check(&admitted, candidate),
            )
        })
        .await
        .unwrap_or_else(|error| Err(format!("Spreadsheet export worker failed: {error}").into()));
        match result {
            Ok(receipt) => {
                let absolute = std::fs::canonicalize(&receipt.path).unwrap_or(receipt.path);
                let mut value = json!({
                    "modelId": model_id,
                    "path": absolute.to_string_lossy(),
                    "format": format,
                    "formulaHealth": formula_health,
                    "message": format!(
                        "{} Wrote {}.{extension_note}",
                        receipt.message,
                        absolute.display()
                    ),
                });
                add_receipt_facts(&mut value, &receipt.dropped_parts, &receipt.kept_anchors);
                ToolResult::ok(value)
            }
            Err(crate::spreadsheet::export::ModelExportError::NeedsRebuildConsent(consent)) => {
                ToolResult::error(rebuild_consent_refusal(&consent))
            }
            Err(error) => ToolResult::error(format!("Spreadsheet model export failed: {error}")),
        }
    }
}

/// The export receipt's typed facts on the tool result, each only when
/// present: `droppedParts` (what a consented rebuild dropped) and
/// `keptAnchors` (anchors surgery left as written after rows or columns
/// moved). The message names both; these are the same facts as data.
fn add_receipt_facts(
    value: &mut Value,
    dropped_parts: &[String],
    kept_anchors: &[crate::spreadsheet::KeptAnchorWarning],
) {
    if !dropped_parts.is_empty() {
        value["droppedParts"] = json!(dropped_parts);
    }
    if !kept_anchors.is_empty() {
        value["keptAnchors"] = json!(kept_anchors);
    }
}

struct ModelImportBundle {
    sheets: Vec<SpreadsheetModelSheetInput>,
    sources: Vec<SpreadsheetModelSourceInput>,
    metadata: BTreeMap<String, String>,
    /// True when any sheet hit the row cap: the model is a partial view of
    /// the source file, recorded on the model row for later stages.
    truncated: bool,
}

fn read_model_sheets(path: &Path, max_rows: usize) -> Result<ModelImportBundle, String> {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "csv" | "tsv" => read_delimited_model_sheet(path, ext == "tsv", max_rows),
        "xlsx" | "xlsm" | "xlsb" | "ods" => read_workbook_model_sheets(path, max_rows),
        other => Err(format!(
            "Unsupported spreadsheet model import format: {other}"
        )),
    }
}

fn read_delimited_model_sheet(
    path: &Path,
    is_tsv: bool,
    max_rows: usize,
) -> Result<ModelImportBundle, String> {
    let delimiter = if is_tsv { b'\t' } else { b',' };
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .delimiter(delimiter)
        .from_path(path)
        .map_err(|error| format!("Failed to open delimited file: {error}"))?;
    let mut rows = Vec::new();
    let mut truncated = false;
    for (index, record) in reader.records().enumerate() {
        if index >= max_rows {
            truncated = true;
            break;
        }
        let record = record.map_err(|error| format!("Failed to read delimited row: {error}"))?;
        rows.push(record.iter().map(ToOwned::to_owned).collect());
    }
    Ok(ModelImportBundle {
        sheets: vec![SpreadsheetModelSheetInput {
            name: path
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or("Sheet1")
                .to_string(),
            rows,
            formulas: BTreeMap::new(),
            number_formats: BTreeMap::new(),
            start_row: Some(1),
            start_column: Some(1),
        }],
        sources: Vec::new(),
        metadata: BTreeMap::new(),
        truncated,
    })
}

fn read_workbook_model_sheets(path: &Path, max_rows: usize) -> Result<ModelImportBundle, String> {
    let is_xlsx_package = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.eq_ignore_ascii_case("xlsx") || value.eq_ignore_ascii_case("xlsm"))
        .unwrap_or(false);
    let manifest = if is_xlsx_package {
        crate::spreadsheet::xlsx_manifest::read_xlsx_manifest(path)
            .map_err(|error| format!("Could not read GlassWork spreadsheet manifest: {error}"))?
    } else {
        None
    };
    let package_metadata = if is_xlsx_package {
        Some(crate::spreadsheet::read_xlsx_import_metadata_with_progress(
            path,
            |_, _, _| Ok(()),
        )?)
    } else {
        None
    };
    let package_formula_maps = package_metadata.as_ref().map(|value| &value.formula_maps);
    let package_number_format_maps = package_metadata
        .as_ref()
        .map(|value| &value.number_format_maps);
    let mut workbook = crate::spreadsheet::open_calamine_workbook(path)
        .map_err(|error| format!("Failed to open workbook: {error}"))?;
    let mut sheets = Vec::new();
    let mut sources = manifest
        .as_ref()
        .map(parse_manifest_sources)
        .unwrap_or_default();
    let mut metadata = manifest
        .as_ref()
        .map(parse_manifest_metadata)
        .unwrap_or_default();
    if let Some(manifest) = &manifest {
        crate::storage::spreadsheet_model::store_source_cells(&mut metadata, manifest)
            .map_err(|error| format!("Could not retain source citations: {error}"))?;
    }
    let mut truncated = false;
    for name in workbook.sheet_names().to_vec() {
        let range = workbook
            .worksheet_range(&name)
            .map_err(|error| format!("Failed to read sheet '{name}': {error}"))?;
        if is_glasswork_sources_sheet(&name) {
            if sources.is_empty() {
                sources.extend(parse_glasswork_sources_sheet(&range));
            }
            continue;
        }
        if is_glasswork_metadata_sheet(&name) {
            if metadata.is_empty() {
                metadata.extend(parse_glasswork_metadata_sheet(&range));
            }
            continue;
        }
        // Empty user worksheets still carry identity, order, and visibility.
        // Skip only the two known GlassWork internal sheets above.
        let (start_row, start_column) = range.start().unwrap_or((0, 0));
        truncated |= range.height() > max_rows;
        let rows = range
            .rows()
            .take(max_rows)
            .map(|row| {
                let mut cells = row.iter().map(spreadsheet_data_to_text).collect::<Vec<_>>();
                while cells.last().is_some_and(|value| value.trim().is_empty()) {
                    cells.pop();
                }
                cells
            })
            .collect();
        let mut formulas = crate::spreadsheet::compatibility_formula_range(&mut workbook, &name)?
            .map(|range| spreadsheet_formula_map(&range))
            .unwrap_or_default();
        if let Some(package_formulas) = package_formula_maps
            .as_ref()
            .and_then(|formula_maps| formula_maps.get(&name))
        {
            formulas.extend(package_formulas.clone());
        }
        let mut number_formats = package_number_format_maps
            .as_ref()
            .and_then(|format_maps| format_maps.get(&name))
            .cloned()
            .unwrap_or_default();
        let first_imported_row = start_row as usize + 1;
        let last_imported_row = first_imported_row.saturating_add(max_rows.saturating_sub(1));
        number_formats.retain(|cell, _| {
            parse_cell_ref(cell)
                .is_some_and(|(_, row)| row >= first_imported_row && row <= last_imported_row)
        });

        sheets.push(SpreadsheetModelSheetInput {
            number_formats,
            name,
            rows,
            formulas,
            start_row: Some(start_row as usize + 1),
            start_column: Some(start_column as usize + 1),
        });
    }
    if let Some(package_metadata) = package_metadata.as_ref() {
        spreadsheet_model::store_workbook_features(
            &mut metadata,
            &package_metadata.workbook_features,
        )
        .map_err(|error| format!("Could not retain workbook features: {error}"))?;
        spreadsheet_model::store_sheet_visibility(
            &mut metadata,
            &package_metadata.sheet_visibility,
        )
        .map_err(|error| format!("Could not retain sheet visibility: {error}"))?;
        spreadsheet_model::store_import_warnings(&mut metadata, &package_metadata.import_warnings)
            .map_err(|error| format!("Could not retain import warnings: {error}"))?;
    }
    Ok(ModelImportBundle {
        sheets,
        sources,
        metadata,
        truncated,
    })
}

fn is_glasswork_sources_sheet(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case("GlassWork Sources")
}

fn is_glasswork_metadata_sheet(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case("GlassWork Model Metadata")
}

fn parse_manifest_metadata(manifest: &Value) -> BTreeMap<String, String> {
    [
        "modelId",
        "snapshotId",
        "duckdbPath",
        "exportedAt",
        "sheetCount",
    ]
    .into_iter()
    .filter_map(|key| {
        let value = manifest.get(key)?;
        let text = match value {
            Value::String(value) => value.clone(),
            Value::Number(value) => value.to_string(),
            Value::Bool(value) => value.to_string(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        Some((key.to_string(), text))
    })
    .collect()
}

fn parse_manifest_sources(manifest: &Value) -> Vec<SpreadsheetModelSourceInput> {
    manifest
        .get("sources")
        .and_then(Value::as_array)
        .map(|sources| {
            sources
                .iter()
                .filter_map(|source| {
                    let object = source.as_object()?;
                    let source_id = manifest_string_field(object, "id")
                        .or_else(|| manifest_string_field(object, "sourceId"));
                    let title = manifest_string_field(object, "title")
                        .or_else(|| source_id.clone())
                        .unwrap_or_else(|| "Imported source".to_string());
                    Some(SpreadsheetModelSourceInput {
                        source_id,
                        title,
                        uri: manifest_string_field(object, "uri"),
                        source_type: manifest_string_field(object, "source_type")
                            .or_else(|| manifest_string_field(object, "sourceType")),
                        anchor: object.get("anchor_json").cloned(),
                        excerpt: manifest_string_field(object, "excerpt"),
                        retrieved_at: manifest_string_field(object, "retrieved_at")
                            .or_else(|| manifest_string_field(object, "retrievedAt")),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn manifest_string_field(object: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    object
        .get(key)
        .and_then(|value| match value {
            Value::String(value) => Some(value.trim().to_string()),
            Value::Number(value) => Some(value.to_string()),
            Value::Bool(value) => Some(value.to_string()),
            _ => None,
        })
        .filter(|value| !value.is_empty())
}

fn parse_glasswork_sources_sheet(
    range: &calamine::Range<Data>,
) -> Vec<SpreadsheetModelSourceInput> {
    let mut rows = range.rows();
    let Some(header_row) = rows.next() else {
        return Vec::new();
    };
    let headers = header_row
        .iter()
        .enumerate()
        .map(|(index, cell)| (spreadsheet_data_to_text(cell).to_ascii_lowercase(), index))
        .collect::<BTreeMap<_, _>>();

    rows.filter_map(|row| {
        let get = |header: &str| {
            headers
                .get(&header.to_ascii_lowercase())
                .and_then(|index| row.get(*index))
                .map(spreadsheet_data_to_text)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        let source_id = get("Source ID");
        let title = get("Title")
            .or_else(|| source_id.clone())
            .unwrap_or_else(|| "Imported source".to_string());
        if source_id.is_none()
            && title == "Imported source"
            && get("URI").is_none()
            && get("Excerpt").is_none()
        {
            return None;
        }
        Some(SpreadsheetModelSourceInput {
            source_id,
            title,
            uri: get("URI"),
            source_type: get("Type"),
            anchor: None,
            excerpt: get("Excerpt"),
            retrieved_at: get("Retrieved At"),
        })
    })
    .collect()
}

fn parse_glasswork_metadata_sheet(range: &calamine::Range<Data>) -> BTreeMap<String, String> {
    let allowed_keys = [
        "modelId",
        "snapshotId",
        "duckdbPath",
        "exportedAt",
        "sheetCount",
    ];
    range
        .rows()
        .filter_map(|row| {
            let key = row
                .first()
                .map(spreadsheet_data_to_text)
                .map(|value| value.trim().to_string())
                .filter(|value| allowed_keys.iter().any(|allowed| *allowed == value))?;
            let value = row
                .get(1)
                .map(spreadsheet_data_to_text)
                .unwrap_or_default()
                .trim()
                .to_string();
            Some((key, value))
        })
        .collect()
}

fn spreadsheet_formula_map(range: &calamine::Range<String>) -> BTreeMap<String, String> {
    let (start_row, start_column) = range.start().unwrap_or((0, 0));
    let mut formulas = BTreeMap::new();
    for (row, column, formula) in range.used_cells() {
        let trimmed = formula.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cell = format!(
            "{}{}",
            column_label_one_based(start_column as usize + column + 1),
            start_row as usize + row + 1
        );
        formulas.insert(
            cell,
            if trimmed.starts_with('=') {
                trimmed.to_string()
            } else {
                format!("={trimmed}")
            },
        );
    }
    formulas
}

fn spreadsheet_data_to_text(value: &Data) -> String {
    match value {
        Data::Empty => String::new(),
        Data::String(value) => value.clone(),
        Data::Float(value) => value.to_string(),
        Data::Int(value) => value.to_string(),
        Data::Bool(value) => value.to_string(),
        Data::DateTime(value) => value.to_string(),
        Data::DateTimeIso(value) | Data::DurationIso(value) => value.clone(),
        Data::Error(value) => format!("#ERROR:{value:?}"),
    }
}

/// Synthetic apply results shared by this module's tests and by the tests
/// of the consumers (facade, user-facing activity) that read a receipt.
#[cfg(test)]
pub(crate) mod receipt_fixtures {
    use super::*;
    use crate::spreadsheet::{
        SpreadsheetApplyMetrics, SpreadsheetApplyOutcome, SpreadsheetAssertionResult,
        SpreadsheetErrorTriage, SpreadsheetErrorTriageCell, SpreadsheetSheetTabColor,
        SpreadsheetUpdatedCell, SpreadsheetUpdatedColumnWidth, SpreadsheetUpdatedSheet,
    };

    /// A filled rectangle of changed cells in the grid's wire shape; the
    /// first `formulas` of them are formula cells.
    pub(crate) fn block(
        sheet_name: &str,
        rows: std::ops::RangeInclusive<u32>,
        cols: std::ops::RangeInclusive<u32>,
        formulas: usize,
    ) -> SpreadsheetUpdatedSheet {
        let cells = rows
            .flat_map(|r| cols.clone().map(move |c| (r, c)))
            .enumerate()
            .map(|(index, (r, c))| SpreadsheetUpdatedCell {
                r,
                c,
                v: "1,234.50".to_string(),
                f: (index < formulas).then(|| format!("=SUM(A{r}:A{})", r + 10)),
                nf: Some("#,##0.00".to_string()),
                t: Some("n"),
                st: None,
                raw: Some("1234.5".to_string()),
            })
            .collect();
        SpreadsheetUpdatedSheet {
            sheet_name: sheet_name.to_string(),
            cells,
        }
    }

    pub(crate) fn outcome(sheets: Vec<SpreadsheetUpdatedSheet>) -> SpreadsheetApplyOutcome {
        SpreadsheetApplyOutcome {
            model_id: "sheet_model_123".to_string(),
            actor: "agent-run-7".to_string(),
            sequence: 12,
            snapshot_id: Some("snapshot_12".to_string()),
            changed_cell_count: sheets.iter().map(|sheet| sheet.cells.len()).sum(),
            refetch: false,
            sheet_names: sheets
                .iter()
                .map(|sheet| sheet.sheet_name.clone())
                .collect(),
            sheet_tab_colors: sheets
                .iter()
                .map(|sheet| SpreadsheetSheetTabColor {
                    sheet_name: sheet.sheet_name.clone(),
                    color: Some("#1F4E79".to_string()),
                })
                .collect(),
            sheet_freeze_panes: Vec::new(),
            sheets,
            column_widths: Vec::new(),
            row_heights: Vec::new(),
            charts: None,
            assertions: Vec::new(),
            error_triage: None,
            metrics: SpreadsheetApplyMetrics::default(),
        }
    }

    /// A batch that broke a declared assertion and introduced one error.
    pub(crate) fn broken_outcome(sheets: Vec<SpreadsheetUpdatedSheet>) -> SpreadsheetApplyOutcome {
        let mut broken = outcome(sheets);
        broken.assertions = vec![SpreadsheetAssertionResult {
            assertion_id: "assert_1".to_string(),
            label: "Balance sheet balances".to_string(),
            status: "fail".to_string(),
            severity: "error".to_string(),
            sheet_name: Some("Model".to_string()),
            message: "Assets no longer equal liabilities plus equity".to_string(),
            expected: Some(json!(true)),
            actual: Some(json!(false)),
            cell_ref: Some("B4".to_string()),
        }];
        broken.error_triage = Some(SpreadsheetErrorTriage {
            summary: "1 new error".to_string(),
            new: vec![SpreadsheetErrorTriageCell {
                sheet_name: "Model".to_string(),
                cell: "B4".to_string(),
                error: "#DIV/0!".to_string(),
            }],
            resolved: Vec::new(),
            preexisting: Vec::new(),
            new_omitted: 0,
            resolved_omitted: 3,
            preexisting_omitted: 0,
        });
        broken
    }

    /// The apply tool's result for the batch behind
    /// `fixtures/spreadsheet/edit_result.json` (see the RECEIPT LOCK in
    /// facades.rs).
    pub(crate) fn golden_result() -> Value {
        AppliedCall::batch(broken_outcome(vec![
            block("Inputs", 2..=4, 2..=3, 0),
            block("Model", 4..=4, 2..=2, 1),
        ]))
        .result_value("sheet_model_123")
        .expect("a committed batch is a success")
    }

    pub(crate) fn column_width(sheet_name: &str, col: u32) -> SpreadsheetUpdatedColumnWidth {
        SpreadsheetUpdatedColumnWidth {
            sheet_name: sheet_name.to_string(),
            col,
            width: Some(96.0),
        }
    }

    /// Every success shape the apply tool returns for a committed batch.
    pub(crate) fn result_shapes() -> Vec<(&'static str, Value)> {
        let mut widths = outcome(Vec::new());
        widths.sequence = 13;
        widths.column_widths = vec![column_width("Inputs", 2)];
        [
            ("batch", None),
            ("batch + autofit", Some(Ok(Some(widths)))),
            ("batch + nothing to fit", Some(Ok(None))),
            (
                "batch + failed autofit",
                Some(Err("Sheet 'Nope' not found.".to_string())),
            ),
        ]
        .into_iter()
        .map(|(label, autofit)| {
            let call = AppliedCall {
                batch: Some(outcome(vec![block("Inputs", 2..=4, 2..=3, 1)])),
                autofit,
            };
            let value = call
                .result_value("sheet_model_123")
                .expect("a committed batch is a success");
            (label, value)
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn agent_xlsb_model_import_refuses_loss_and_preserves_ordinary_formulas() {
        use crate::spreadsheet::{xlsb_fixture, FormulaKind};
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("Control.xlsb");
        for kind in [
            FormulaKind::Shared,
            FormulaKind::SparseShared,
            FormulaKind::Ordinary,
        ] {
            std::fs::write(&source, xlsb_fixture(kind)).unwrap();
            let imported = super::read_workbook_model_sheets(&source, 100).unwrap();
            assert_eq!(imported.sheets[0].formulas["B1"], "=A1+1");
            assert_eq!(imported.sheets[0].formulas["B2"], "=A2+1");
        }
        for kind in [
            FormulaKind::Array,
            FormulaKind::Missing,
            FormulaKind::WrongRow,
            FormulaKind::WrongColumn,
            FormulaKind::MissingExtra,
            FormulaKind::Empty,
            FormulaKind::Mixed,
            FormulaKind::Unreadable,
            FormulaKind::InvalidRow,
        ] {
            let bytes = xlsb_fixture(kind);
            std::fs::write(&source, &bytes).unwrap();
            let error = match super::read_workbook_model_sheets(&source, 100) {
                Ok(_) => panic!("lossy XLSB must refuse"),
                Err(error) => error,
            };
            assert!(
                error.contains("XLSB") || error.contains("Failed to read sheet"),
                "{error}"
            );
            assert_eq!(std::fs::read(&source).unwrap(), bytes);
        }
    }

    /// OP LOCK — `APPLY_OPERATION_TYPES` is a hand-written mirror of the
    /// `SpreadsheetModelOperation` enum, and `normalize_operation_type`
    /// rejects anything absent from it. Four shipped operations
    /// (copy_sheet, move_sheet, detach_source, set_sheet_tab_color) were
    /// implemented in the engine and reachable from the UI but invisible to
    /// the agent, because nothing checked the two lists against each other.
    ///
    /// This reads the enum back out of ops.rs, the way the render TOKEN LOCK
    /// reads the TypeScript, so adding a variant fails HERE instead of
    /// silently shrinking the agent's surface.
    #[test]
    fn every_engine_operation_is_reachable_by_the_agent() {
        let ops_source = include_str!("../sheet_core/ops.rs");
        let start = ops_source
            .find("pub enum SpreadsheetModelOperation {")
            .expect("SpreadsheetModelOperation enum must exist");
        let body = &ops_source[start..];
        let end = body.find("\n}").expect("enum must close");
        let body = &body[..end];

        let mut variants: Vec<String> = Vec::new();
        for line in body.lines().skip(1) {
            // Variants sit at exactly one indent level inside the enum.
            let Some(rest) = line.strip_prefix("    ") else {
                continue;
            };
            if rest.starts_with(' ') || rest.starts_with('#') || rest.starts_with("//") {
                continue;
            }
            let name: String = rest.chars().take_while(|ch| ch.is_alphanumeric()).collect();
            if name.is_empty() || !name.starts_with(char::is_uppercase) {
                continue;
            }
            // CamelCase -> snake_case, matching serde's rename_all.
            let mut snake = String::new();
            for (index, ch) in name.chars().enumerate() {
                if ch.is_uppercase() && index > 0 {
                    snake.push('_');
                }
                snake.extend(ch.to_lowercase());
            }
            variants.push(snake);
        }
        assert!(
            variants.len() > 20,
            "parsed too few variants ({}); the enum shape changed and this lock needs updating",
            variants.len()
        );

        let exposed: std::collections::HashSet<&str> =
            apply_operation_type_names().into_iter().collect();
        let missing: Vec<&String> = variants
            .iter()
            .filter(|variant| !exposed.contains(variant.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "these engine operations are unreachable by the agent because they are absent \
             from APPLY_OPERATION_TYPES: {missing:?}"
        );

        // The third copy: the frontend's `SpreadsheetOperation` union, which
        // the change inspector switches on. It lacked `fill_down` for months
        // and every fill showed as "Unsupported operation". Equal sets, so a
        // tag the engine dropped fails here too.
        let frontend = include_str!("../../../src/lib/ipc/spreadsheet.ts");
        let union = frontend
            .split_once("export type SpreadsheetOperation =")
            .expect("the SpreadsheetOperation union exists")
            .1;
        let union = &union[..union.find("\nexport ").expect("the union ends")];
        let tag = regex::Regex::new(r"type: '([a-z_]+)'").unwrap();
        let typed: std::collections::BTreeSet<String> = tag
            .captures_iter(union)
            .map(|found| found[1].to_string())
            .collect();
        let engine: std::collections::BTreeSet<String> = variants.into_iter().collect();
        assert_eq!(
            typed, engine,
            "lib/ipc/spreadsheet.ts's SpreadsheetOperation union and the engine's \
             SpreadsheetModelOperation enum name different operations"
        );
    }

    use super::*;

    #[test]
    fn import_receipts_keep_model_identity_when_warning_read_fails() {
        use crate::sheet_core::ops::SpreadsheetImportWarning;
        for streaming in [true, false] {
            let add_receipt =
                |value: &mut Value, result: Result<Vec<SpreadsheetImportWarning>, String>| {
                    if streaming {
                        add_streaming_import_warning_receipt(value, result);
                    } else {
                        add_compatibility_import_warning_receipt(value, result);
                    }
                };
            let mut clean = json!({"modelId": "sheet_model_123", "status": "imported_new"});
            add_receipt(&mut clean, Ok(Vec::new()));
            assert!(clean.get("fidelityStatus").is_none());
            if streaming {
                assert_eq!(
                    clean["message"],
                    "Imported the complete workbook through the bounded streaming path."
                );
            } else {
                assert_eq!(
                    clean["message"],
                    "Imported the workbook through the compatibility path."
                );
            }

            let mut unavailable = json!({"modelId": "sheet_model_123", "status": "imported_new"});
            add_receipt(&mut unavailable, Err("warning read failed".to_string()));
            assert_eq!(unavailable["modelId"], "sheet_model_123");
            assert_eq!(unavailable["status"], "imported_new");
            assert_eq!(unavailable["fidelityStatus"], "unknown");
            assert!(unavailable.get("importWarnings").is_none());
            let message = unavailable["message"].as_str().unwrap();
            assert!(message.contains("unknown"));
            assert!(!message.contains("Imported the complete workbook"));
            assert!(!message.contains("no limitations"));
        }
    }

    #[test]
    fn legacy_xlsx_compatibility_bundle_and_receipt_retain_package_fidelity() {
        use crate::sheet_core::ops::{SpreadsheetImportWarning, SpreadsheetModelOperation};
        use crate::spreadsheet::{apply_operations, export_model_xlsx};
        use crate::storage::db::init_with_connection;
        use crate::storage::spreadsheet_model::{
            create_model, query_model, SpreadsheetModelCreateInput,
        };
        use rusqlite::Connection;
        use rust_xlsxwriter::{Chart, ChartType, Workbook};

        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("legacy-agent-import.xlsx");
        let mut workbook = Workbook::new();
        let data = workbook.add_worksheet();
        data.set_name("Data").unwrap();
        data.write_string(0, 0, "Q1").unwrap();
        data.write_number(0, 1, 10.0).unwrap();
        let mut chart = Chart::new(ChartType::Column);
        chart
            .add_series()
            .set_categories("Data!$A$1:$A$1")
            .set_values("Data!$B$1:$B$1");
        data.insert_chart(0, 3, &chart).unwrap();
        let hidden = workbook.add_worksheet();
        hidden.set_name("Hidden").unwrap();
        hidden.set_hidden(true);
        let very_hidden = workbook.add_worksheet();
        very_hidden.set_name("VeryHidden").unwrap();
        let metadata = workbook.add_worksheet();
        metadata.set_name("GlassWork Model Metadata").unwrap();
        metadata.write_string(0, 0, "modelId").unwrap();
        metadata.write_string(0, 1, "legacy-model").unwrap();
        metadata.set_hidden(true);
        workbook.save(&path).unwrap();

        let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut workbook_xml = crate::ooxml::zip_text(&mut archive, "xl/workbook.xml").unwrap();
        drop(archive);
        let marker = r#"<sheet name="VeryHidden""#;
        let insert_at = workbook_xml.find(marker).unwrap() + marker.len();
        workbook_xml.insert_str(insert_at, r#" state="veryHidden""#);
        crate::ooxml::rewrite_zip_with_replacements(
            &path,
            &path,
            BTreeMap::from([
                ("xl/workbook.xml".to_string(), workbook_xml.into_bytes()),
                (
                    "xl/charts/chart1.xml".to_string(),
                    b"<c:chartSpace><c:chart><c:plotArea><c:stockChart/></c:plotArea></c:chart></c:chartSpace>"
                        .to_vec(),
                ),
            ]),
        )
        .unwrap();

        let mut source_archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let source_chart =
            crate::ooxml::zip_text(&mut source_archive, "xl/charts/chart1.xml").unwrap();
        drop(source_archive);

        let bundle = read_workbook_model_sheets(&path, 100).unwrap();
        assert_eq!(
            bundle
                .sheets
                .iter()
                .map(|sheet| (sheet.name.as_str(), sheet.rows.is_empty()))
                .collect::<Vec<_>>(),
            vec![("Data", false), ("Hidden", true), ("VeryHidden", true)],
            "blank user sheets must survive; only known internal metadata sheets are excluded"
        );
        assert_eq!(
            bundle.metadata.get("modelId").map(String::as_str),
            Some("legacy-model")
        );
        let visibility: BTreeMap<String, String> = serde_json::from_str(
            bundle
                .metadata
                .get("glasswork.sheetVisibility.v1")
                .expect("compatibility bundle must retain sheet visibility"),
        )
        .unwrap();
        assert_eq!(visibility.get("Hidden").map(String::as_str), Some("hidden"));
        assert_eq!(
            visibility.get("VeryHidden").map(String::as_str),
            Some("veryHidden")
        );
        let warnings = spreadsheet_model::import_warnings_from_metadata(&bundle.metadata);
        assert_eq!(
            warnings,
            vec![
                SpreadsheetImportWarning::CompatibilityImport {
                    reason: crate::spreadsheet::ops::CompatibilityImportReason::GlassWorkSheetsWithoutManifest {},
                },
                SpreadsheetImportWarning::UnsupportedNativeChart {
                    sheet: "Data".to_string(),
                    chart_part: "xl/charts/chart1.xml".to_string(),
                },
            ]
        );

        let mut receipt = json!({"status": "imported_new"});
        add_compatibility_import_warning_receipt(&mut receipt, Ok::<_, &str>(warnings.clone()));
        assert_eq!(receipt["importWarnings"], json!(&warnings));
        assert!(receipt["message"]
            .as_str()
            .unwrap()
            .contains("not editable in the model"));
        assert!(receipt["message"]
            .as_str()
            .unwrap()
            .contains("compatibility path"));

        let created = create_model(
            directory.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Legacy agent import".to_string(),
                source_path: Some(path.to_string_lossy().into_owned()),
                format: "xlsx".to_string(),
                sheets: bundle.sheets,
                sources: bundle.sources,
                imported_metadata: bundle.metadata,
            },
        )
        .unwrap();
        let visibility = query_model(
            &created.model_id,
            "SELECT name, visibility FROM sheets ORDER BY sheet_index",
            10,
        )
        .unwrap();
        assert_eq!(
            visibility.rows,
            vec![
                vec![json!("Data"), json!("visible")],
                vec![json!("Hidden"), json!("hidden")],
                vec![json!("VeryHidden"), json!("veryHidden")],
            ]
        );
        apply_operations(
            &created.model_id,
            "test",
            vec![SpreadsheetModelOperation::SetCell {
                sheet: "Data".to_string(),
                cell: "A2".to_string(),
                value: Some(json!("unrelated edit")),
                formula: None,
            }],
        )
        .unwrap();
        let exported = directory.path().join("legacy-agent-edited.xlsx");
        export_model_xlsx(&created.model_id, None, &exported, false).unwrap();
        let mut exported_archive =
            zip::ZipArchive::new(std::fs::File::open(&exported).unwrap()).unwrap();
        assert_eq!(
            crate::ooxml::zip_text(&mut exported_archive, "xl/charts/chart1.xml").unwrap(),
            source_chart,
            "agent compatibility import must retain the unsupported chart part byte-identically"
        );
        drop(exported_archive);

        let reopened = read_workbook_model_sheets(&exported, 100).unwrap();
        assert_eq!(
            reopened
                .sheets
                .iter()
                .map(|sheet| (sheet.name.as_str(), sheet.rows.is_empty()))
                .collect::<Vec<_>>(),
            vec![("Data", false), ("Hidden", true), ("VeryHidden", true)]
        );
        // The export wrote a manifest, so the saved workbook no longer
        // needs the compatibility importer: the finding stays, the reason
        // goes.
        assert_eq!(
            spreadsheet_model::import_warnings_from_metadata(&reopened.metadata),
            warnings[1..]
        );
        spreadsheet_model::delete_model(&created.model_id).unwrap();
    }

    /// SL5: the apply result carries a post-apply error triage; a model
    /// that never learns the field exists cannot act on it.
    #[test]
    fn apply_description_teaches_the_error_triage_contract() {
        assert!(
            APPLY_TOOL_DESCRIPTION.contains("errorTriage"),
            "the description must name the result field: {APPLY_TOOL_DESCRIPTION}"
        );
        assert!(
            APPLY_TOOL_DESCRIPTION.contains("new / resolved / preexisting"),
            "the description must teach the triage buckets: {APPLY_TOOL_DESCRIPTION}"
        );
        assert!(
            APPLY_TOOL_DESCRIPTION.contains("absent when the scan finds nothing"),
            "an absent field must mean scanned-clean, not unscanned: {APPLY_TOOL_DESCRIPTION}"
        );
    }

    #[test]
    fn inspect_include_items_have_an_explicit_wire_type() {
        let schema = SpreadsheetModelInspectTool.parameters_schema();
        assert_eq!(
            schema["properties"]["include"]["items"]["type"],
            json!("string"),
            "Moonshot rejects enum-only array item schemas before a run starts"
        );
    }

    /// One query must never dominate the context window: fat rows are
    /// dropped from the tail under a byte budget, and a single oversized
    /// row is kept (a truncated answer beats an empty one).
    #[test]
    fn query_results_are_size_capped_for_context() {
        let fat_cell = "x".repeat(4 * 1024);
        let mut result = SpreadsheetModelQueryResult {
            model_id: "sheet_model_test".to_string(),
            columns: vec!["value".to_string()],
            rows: (0..100).map(|_| vec![json!(fat_cell.clone())]).collect(),
            row_count: 100,
            truncated: false,
            total_matched: None,
            complete: None,
            snapshot_id: None,
            ledger_seq: None,
        };
        truncate_query_result_for_context(&mut result);
        assert!(result.truncated);
        assert!(result.row_count < 100);
        assert_eq!(result.rows.len(), result.row_count);
        assert!(!result.rows.is_empty());

        let huge_cell = "y".repeat(2 * QUERY_RESULT_ROWS_BYTE_BUDGET);
        let mut single = SpreadsheetModelQueryResult {
            model_id: "sheet_model_test".to_string(),
            columns: vec!["value".to_string()],
            rows: vec![vec![json!(huge_cell)], vec![json!("tail")]],
            row_count: 2,
            truncated: false,
            total_matched: None,
            complete: None,
            snapshot_id: None,
            ledger_seq: None,
        };
        truncate_query_result_for_context(&mut single);
        assert!(single.truncated);
        assert_eq!(single.rows.len(), 1);

        let mut small = SpreadsheetModelQueryResult {
            model_id: "sheet_model_test".to_string(),
            columns: vec!["value".to_string()],
            rows: vec![vec![json!("a")], vec![json!("b")]],
            row_count: 2,
            truncated: false,
            total_matched: None,
            complete: None,
            snapshot_id: None,
            ledger_seq: None,
        };
        truncate_query_result_for_context(&mut small);
        assert!(!small.truncated);
        assert_eq!(small.rows.len(), 2);
    }

    fn researched_cells_evidence() -> GroundingLedger {
        let mut evidence = GroundingLedger::default();
        let mut record = EvidenceRecord::captured(
            "web",
            "FY26 filing",
            "https://example.com/fy26",
            "Reported revenue was $123 million in FY26.",
            Some("revenue"),
            json!({"publisher": "Example Corp"}),
        )
        .expect("captured research evidence");
        record.anchor_kind = Some("passage".to_string());
        record.anchor_label = Some("Revenue section".to_string());
        evidence.register(&[record]);
        evidence
    }

    #[test]
    fn render_reports_every_problem_at_once_and_ends_with_a_worked_example() {
        // One turn per problem is the failure mode this teaching pattern
        // exists to kill: a model that learns of its bad 'scale' only after
        // fixing its bad 'highlight' burns a round trip per field.
        let problems = parse_render_input(&json!({
            "scale": "big",
            "highlight": 4,
            "headers": "yes"
        }))
        .expect_err("rejected");
        let message = render_teach(&problems);
        assert!(message.contains("missing 'modelId'"), "{message}");
        assert!(message.contains("'scale' must be a number"), "{message}");
        assert!(
            message.contains("'highlight' must be an A1 range"),
            "{message}"
        );
        assert!(
            message.contains("'headers' must be true or false"),
            "{message}"
        );
        assert!(message.contains(RENDER_EXAMPLE), "{message}");
    }

    #[test]
    fn render_schema_states_the_default_extent_and_the_refusal() {
        use crate::spreadsheet::render::{DEFAULT_RENDER_COLS, DEFAULT_RENDER_ROWS};
        let tool = SpreadsheetModelRenderTool::new(Arc::new(Mutex::new(FileSandbox::new())), None);
        let schema = tool.parameters_schema();
        let range = schema["properties"]["range"]["description"]
            .as_str()
            .unwrap();
        assert!(
            range.contains(&format!(
                "{DEFAULT_RENDER_ROWS} rows x {DEFAULT_RENDER_COLS} columns"
            )),
            "{range}"
        );
        // Both limits hold at once: the floor caps the long edge.
        let refusal =
            crate::spreadsheet::render::layout::resolve_scale(9000.0, 9000.0, None).unwrap_err();
        let fit = "15 default-width columns and 57 default-height rows";
        assert!(
            range.contains(fit) && refusal.contains(fit),
            "{range} / {refusal}"
        );
        assert!(!range.contains("20 columns"), "{range}");
        assert!(!range.contains("rather than failing"), "{range}");
        // The refusal holds only without scale: an explicit scale is clamped
        // to the floor, never refused, and the region to the hard cap.
        assert_render_range_text_is_true(range);
        // Every example band is a range the render parser accepts.
        assert_eq!(unparsable_a1_ranges(range), Vec::<&str>::new(), "{range}");
    }

    /// Teaching examples reach the model through the inspect and
    /// spreadsheet_edit facades, which refuse 'modelId': each must be a call
    /// the facade accepts, and a problem ending in '.' must not print "..".
    #[test]
    fn teaching_examples_are_facade_calls() {
        for (example, kind) in [(INSPECT_EXAMPLE, "summary"), (RENDER_EXAMPLE, "render")] {
            assert!(!example.contains("modelId"), "{example}");
            let call: Value = serde_json::from_str(example).expect("example is valid JSON");
            let (parsed_kind, _) = super::super::facades::parse_inspect_request(&call)
                .unwrap_or_else(|error| panic!("{example}: {error}"));
            assert_eq!(parsed_kind, kind, "{example}");
        }
        let op_error = apply_teach_op("set_cells", "x");
        assert!(
            !op_error.contains("modelId") && !op_error.contains("<model-id>"),
            "{op_error}"
        );
        // Each taught apply call is a whole spreadsheet_edit call: the facade
        // reads it as an operations batch, and that batch passes the apply
        // parser once the facade has bound the target to a model.
        let evidence = researched_cells_evidence();
        let taught = APPLY_OPERATION_TYPES
            .iter()
            .map(|(name, _)| (*name, apply_teach_op(name, "x")))
            .chain([("set_cells", apply_teach("x"))]);
        for (name, teaching) in taught {
            let (_, example) = teaching
                .split_once("example call: ")
                .unwrap_or_else(|| panic!("{name} teaches no call: {teaching}"));
            let call: Value = serde_json::Deserializer::from_str(example)
                .into_iter()
                .next()
                .expect("an example call")
                .unwrap_or_else(|error| panic!("{name}: {error}: {example}"));
            let action = super::super::facades::parse_spreadsheet_edit_action(&call, false)
                .unwrap_or_else(|error| panic!("{name}: {error}: {call}"));
            let super::super::facades::SpreadsheetEditAction::Operations(operations) = action
            else {
                panic!("{name} teaches a call that is not an operations batch: {call}");
            };
            let bound = json!({ "modelId": "m1", "operations": operations });
            let evidence = (name == "set_researched_cells").then_some(&evidence);
            parse_apply_input_with_evidence(&bound, evidence)
                .unwrap_or_else(|error| panic!("{name}: {error}: {call}"));
        }
        assert!(!render_teach(&["Narrow it.".into()]).contains(".."));
        assert!(!inspect_teach("Narrow it.").contains(".."));
    }

    /// Replay the three malformed calls from the October 16 spreadsheet run.
    #[test]
    fn latest_run_failures_teach_valid_recovery() {
        let multi = query_failure_hint("Only one read-only SQL statement is allowed.").unwrap();
        assert!(multi.contains("separate inspect query"));
        let date = query_failure_hint(
            "Invalid Input Error: Could not parse string \"\" according to format specifier",
        )
        .unwrap();
        assert!(date.contains("TRY_STRPTIME") && date.contains("Count and inspect"));
        let mut input = json!({"modelId":"m1", "operations":[
            {"type":"add_sheet", "name":"Retention_Calc"},
            {"type":"set_cells", "sheet_name":"Retention_Calc", "cells":[
                {"cell_ref":"A1", "value":"Player"},
                {"type":"autofit_columns", "sheet_name":"Retention_Calc", "columns":"A:B"}
            ]}
        ]});
        let error = parse_apply_input(&input).unwrap_err();
        assert!(
            error.contains("operations[1].cells[1]") && error.contains("No edits were applied")
        );
        let misplaced = input["operations"][1]["cells"]
            .as_array_mut()
            .unwrap()
            .pop()
            .unwrap();
        input["operations"].as_array_mut().unwrap().push(misplaced);
        parse_apply_input(&input)
            .expect("moving the operation to its taught location must recover");
        let schema = super::super::facades::inspect_parameters_schema(
            super::super::facades::InspectMask::for_profile(
                super::super::config::AgentRunProfile::Workroom,
            ),
        );
        assert!(
            schema["properties"]["request"]["properties"]["sql"]["description"]
                .as_str()
                .unwrap()
                .contains("exactly one")
        );
    }

    #[test]
    fn query_failures_name_the_specific_fix() {
        let sheet_as_table = query_failure_hint(
            "Catalog Error: Table with name Summary does not exist! Did you mean \"formulas\"?",
        )
        .expect("a missing table gets a hint");
        assert!(
            sheet_as_table.contains("sheet_name='Summary'"),
            "{sheet_as_table}"
        );

        let wrong_table = query_failure_hint(
            "Binder Error: Referenced column \"calculated_value_json\" not found in FROM clause!",
        )
        .expect("a misplaced column gets a hint");
        assert!(wrong_table.contains("cell_values"), "{wrong_table}");

        assert!(query_failure_hint("Parser Error: syntax error at or near \"SELCT\"").is_none());

        // Verbatim from 2026-10 runs (classes/4_duckdb_query_schema.json):
        // DuckDB names a missing column in two forms, and reads a
        // double-quoted literal as a column.
        for error in [
            "Binder Error: Table \"d\" does not have a column named \"sheet_name\"\n\nCandidate bindings: : \"sheet_id\"",
            "Binder Error: Referenced column \"sheet_name\" not found in FROM clause!\nCandidate bindings: \"sheet_id\", \"updated_at\"",
        ] {
            let hint = query_failure_hint(error).expect("sheet_name gets the join");
            assert!(hint.contains("JOIN sheets s ON s.id"), "{hint}");
        }
        let literal = query_failure_hint(
            "Binder Error: Referenced column \"%'GAAP_Financials'%\" not found in FROM clause!",
        )
        .expect("a double-quoted literal gets a hint");
        assert!(literal.contains("single quotes"), "{literal}");
        let no_sheet_id = query_failure_hint(
            "Binder Error: Referenced column \"sheet_name\" not found in FROM clause!\nCandidate bindings: \"title\"",
        )
        .expect("sheet_name still names its tables");
        assert!(no_sheet_id.contains("cells, charts"), "{no_sheet_id}");
        let style = query_failure_hint("Binder Error: Referenced column \"bold\" not found")
            .expect("a style column gets its table");
        assert!(style.contains("cell_styles"), "{style}");
    }

    #[test]
    fn render_accepts_one_highlight_range_as_a_bare_string() {
        let request = parse_render_input(&json!({
            "modelId": "sheet_model_1",
            "sheet": "Sensitivity",
            "range": "A1:H30",
            "highlight": "A4:H15"
        }))
        .expect("a single range needs no brackets");
        assert_eq!(request.highlight, vec!["A4:H15".to_string()]);
    }

    #[test]
    fn render_defaults_match_what_the_grid_shows_by_default() {
        // Headers, gridlines and the AutoColor lens are all ON in the grid,
        // so a bare call must produce the picture the USER would see rather
        // than a stripped-down one.
        let request = parse_render_input(&json!({"modelId": "mdl_1"})).expect("accepted");
        assert!(request.headers);
        assert!(request.gridlines);
        assert!(request.auto_color);
        assert!(request.scale.is_none(), "scale auto-fits unless asked");
        assert!(
            request.output_dir.is_none(),
            "a preview belongs in the temp dir"
        );
    }

    #[test]
    fn render_accepts_the_argument_aliases_models_reach_for() {
        let request = parse_render_input(&json!({
            "modelId": " mdl_1 ",
            "sheet_name": "Model",
            "cellRange": "$A$1:$H$40",
            "autoColor": false
        }))
        .expect("accepted");
        assert_eq!(request.model_id, "mdl_1");
        assert_eq!(request.sheet.as_deref(), Some("Model"));
        assert_eq!(request.range.as_deref(), Some("A1:H40"));
        assert!(!request.auto_color);
    }

    fn answer_models<const N: usize>(ids: [&String; N]) -> AnswerModels {
        AnswerModels {
            ids: ids.into_iter().cloned().collect(),
            ..AnswerModels::default()
        }
    }

    /// A live model of `Model!A1:B1`, labeled "Net income", with one value.
    fn net_income_model(dir: &Path, source: Option<&str>, value: &str) -> String {
        spreadsheet_model::create_model(
            &dir.join("duckdb"),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Untitled".to_string(),
                source_path: source.map(str::to_string),
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Model".to_string(),
                    rows: vec![vec!["Net income".to_string(), value.to_string()]],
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

    /// What each anchor's chip shows; `None` is a dead chip.
    fn shown(answer: &str, models: &AnswerModels) -> Vec<Option<String>> {
        resolve_answer_anchors(answer, models, &GroundingLedger::default())
            .into_iter()
            .map(|anchor| {
                assert_eq!(anchor.alive, anchor.display_value.is_some(), "{answer}");
                anchor.display_value
            })
            .collect()
    }

    fn values<const N: usize>(expected: [Option<&str>; N]) -> Vec<Option<String>> {
        expected
            .into_iter()
            .map(|value| value.map(str::to_string))
            .collect()
    }

    #[test]
    fn an_anchor_reads_the_workbook_it_names() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let broken = net_income_model(dir.path(), Some("/work/05-broken.xlsx"), "2115.0");
        let fixed = net_income_model(dir.path(), Some("/work/05-fixed.xlsx"), "1373.6");
        let models = answer_models([&broken, &fixed]);

        let answer = "Net income is [[val:[05-fixed.xlsx]Model!B1]], not \
                      [[val:'[05-broken.xlsx]Model'!B1]].";
        assert_eq!(
            shown(answer, &models),
            values([Some("1373.6"), Some("2115.0")])
        );
        let anchors = resolve_answer_anchors(answer, &models, &GroundingLedger::default());
        assert_eq!(anchors[0].model_id.as_deref(), Some(fixed.as_str()));
        assert_eq!(
            anchors[0].source_path.as_deref(),
            Some("/work/05-fixed.xlsx")
        );
        assert_eq!(anchors[0].label.as_deref(), Some("Net income"));
        assert_eq!(anchors[1].model_id.as_deref(), Some(broken.as_str()));

        // The name alone is enough whatever its case; an id works as well, and
        // a workbook this run never opened does not.
        for (name, value) in [
            ("05-FIXED.xlsx", Some("1373.6")),
            ("/work/05-fixed.xlsx", Some("1373.6")),
            (fixed.as_str(), Some("1373.6")),
            ("06-other.xlsx", None),
            ("fixed.xlsx", None),
        ] {
            let answer = format!("Net income is [[val:[{name}]Model!B1]].");
            assert_eq!(shown(&answer, &models), values([value]), "{name}");
        }
    }

    #[test]
    fn an_anchor_without_a_workbook_is_never_guessed() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let broken = net_income_model(dir.path(), Some("/work/05-broken.xlsx"), "2115.0");
        let fixed = net_income_model(dir.path(), Some("/work/05-fixed.xlsx"), "1373.6");
        let copy = net_income_model(dir.path(), Some("/work/05-fixed_v2.xlsx"), "1373.6");
        let unnamed = "Net income is [[val:Model!B1]].";

        // One workbook, as before: no name is needed.
        assert_eq!(
            shown(unnamed, &answer_models([&fixed])),
            values([Some("1373.6")])
        );
        // Two that disagree: no number, whichever was opened first.
        for models in [
            answer_models([&broken, &fixed]),
            answer_models([&fixed, &broken]),
        ] {
            assert_eq!(shown(unnamed, &models), values([None]));
            let anchors = resolve_answer_anchors(unnamed, &models, &GroundingLedger::default());
            assert_eq!(anchors[0].model_id, None);
            let issues =
                spreadsheet_narrative_issues(unnamed, &models, &GroundingLedger::default());
            assert_eq!(issues.len(), 1, "{issues:?}");
            assert!(issues[0].contains("[05-broken.xlsx]"), "{issues:?}");
            assert!(issues[0].contains("[05-fixed.xlsx]"), "{issues:?}");
        }
        // A file and its saved copy agree, so the number is right either way.
        let same = answer_models([&fixed, &copy]);
        assert_eq!(shown(unnamed, &same), values([Some("1373.6")]));
        assert!(
            spreadsheet_narrative_issues(unnamed, &same, &GroundingLedger::default()).is_empty()
        );
        let range = "See [[range:Model!A1:B1]].";
        assert!(!resolve_answer_anchors(range, &same, &GroundingLedger::default())[0].alive);
    }

    #[test]
    fn workbooks_that_share_a_name_are_told_apart() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let last = net_income_model(dir.path(), Some("/work/2025/Budget.xlsx"), "1");
        let this = net_income_model(dir.path(), Some("C:\\work\\2026\\Budget.xlsx"), "2");
        let csv = net_income_model(dir.path(), Some("/work/Budget.csv"), "3");
        let odd = net_income_model(dir.path(), Some("/work/Bob's Q4! [final].xlsx"), "4");
        let twice = net_income_model(dir.path(), Some("/work/a.xlsx"), "5");
        let again = net_income_model(dir.path(), Some("/work/a.xlsx"), "6");
        let mut models = answer_models([&last, &this, &csv, &odd, &twice, &again]);
        models
            .saved_as
            .insert(csv.clone(), "/work/Budget export.xlsx".to_string());

        for (reference, value) in [
            ("[Budget.xlsx]Model!B1", None),
            ("[2025/Budget.xlsx]Model!B1", Some("1")),
            ("[2026\\Budget.xlsx]Model!B1", Some("2")),
            ("[Budget.csv]Model!B1", Some("3")),
            ("[Budget export.xlsx]Model!B1", Some("3")),
            ("[Bob's Q4! [final].xlsx]Model!B1", Some("4")),
            ("'[Bob''s Q4! [final].xlsx]Model'!B1", Some("4")),
            ("[a.xlsx]Model!B1", None),
        ] {
            let answer = format!("[[val:{reference}]]");
            assert_eq!(shown(&answer, &models), values([value]), "{reference}");
        }

        // The names offered to the model always lead back to one workbook.
        let workbooks = answer_workbooks(&models, &GroundingLedger::default());
        let names = workbooks
            .iter()
            .map(|workbook| answer_workbook_name(workbook, &workbooks))
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "2025/Budget.xlsx",
                "2026/Budget.xlsx",
                "Budget.csv",
                "Bob's Q4! [final].xlsx",
                twice.as_str(),
                again.as_str(),
            ]
        );
        for (name, value) in names.iter().zip(1..) {
            let answer = format!("[[val:[{name}]Model!B1]]");
            let value = value.to_string();
            assert_eq!(
                shown(&answer, &models),
                values([Some(value.as_str())]),
                "{name}"
            );
        }
    }

    /// The fallbacks for an answer with no anchors at all name the workbook
    /// their evidence came from, not the first one the run read.
    #[test]
    fn implicit_anchors_carry_the_workbook_they_were_read_from() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let broken = net_income_model(dir.path(), Some("/work/05-broken.xlsx"), "2115.0");
        let fixed = net_income_model(dir.path(), Some("/work/05-fixed.xlsx"), "1373.6");
        let mut ledger = GroundingLedger::default();
        for model_id in [&broken, &fixed] {
            ledger.register(&[EvidenceRecord::captured(
                "spreadsheet",
                "Workbook",
                format!("glasswork://spreadsheet/{model_id}"),
                format!("Row 1 | Model!B1 | {model_id}"),
                None,
                json!({ "modelId": model_id, "cellAnchors": ["Model!B1"] }),
            )
            .unwrap()]);
        }

        let answer = "Net income is 1373.6.";
        let anchors = resolve_answer_anchors(answer, &AnswerModels::default(), &ledger);
        assert_eq!(anchors[0].reference, "[05-fixed.xlsx]Model!B1");
        assert_eq!(anchors[0].model_id.as_deref(), Some(fixed.as_str()));
        assert_eq!(
            anchorize_plain_workbook_values(answer, &anchors),
            "Net income is [[val:[05-fixed.xlsx]Model!B1]]."
        );
        // "Cell B1" fits both, so it is not turned into an anchor.
        let workbooks = answer_workbooks(&AnswerModels::default(), &ledger);
        assert!(bare_answer_cell_anchors("Cell B1 is net.", &ledger, &workbooks).is_empty());
    }

    #[test]
    fn bare_answer_cell_anchors_require_named_unambiguous_noncode_cells() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../fixtures/spreadsheet/implicit_answer_anchors.json"
        ))
        .unwrap();
        let mut ledger = GroundingLedger::default();
        ledger.register(&[EvidenceRecord::captured(
            "spreadsheet",
            "Synthetic summary",
            "synthetic.xlsx",
            "Cell evidence",
            None,
            json!({ "cellAnchors": fixture["cellAnchors"] }),
        )
        .unwrap()]);
        for test in fixture["cases"].as_array().unwrap() {
            let answer = test["answer"].as_str().unwrap();
            let anchors = bare_answer_cell_anchors(answer, &ledger, &[]);
            let references = anchors
                .iter()
                .map(|anchor| anchor.reference.as_str())
                .collect::<Vec<_>>();
            assert_eq!(json!(references), test["references"], "{answer}");
            let raw = anchors
                .iter()
                .map(|anchor| anchor.raw.as_str())
                .collect::<Vec<_>>();
            assert_eq!(json!(raw), test["raw"], "{answer}");
            for anchor in &anchors {
                assert_eq!(anchor.raw, answer[anchor.start..anchor.end]);
            }
        }
        let explicit = parse_answer_anchors("[[cell:Summary!Q2]]");
        assert_eq!(explicit.len(), 1);
        assert_eq!(explicit[0].reference, "Summary!Q2");
    }

    #[test]
    fn plain_value_anchors_rewrite_only_the_spans_citations_ts_chips() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../fixtures/spreadsheet/implicit_answer_anchors.json"
        ))
        .unwrap();
        let reference = fixture["valueAnchor"]["reference"].as_str().unwrap();
        let value = fixture["valueAnchor"]["value"].as_str().unwrap();
        for test in fixture["valueCases"].as_array().unwrap() {
            let answer = test["answer"].as_str().unwrap();
            let mut anchors = vec![ResolvedAnswerAnchor {
                kind: "cell".to_string(),
                raw: reference.to_string(),
                reference: reference.to_string(),
                model_id: None,
                source_path: None,
                sheet_name: None,
                cell_ref: None,
                range_ref: None,
                alive: true,
                role: "output".to_string(),
                display_value: Some(value.to_string()),
                formula: None,
                number_format: None,
                label: None,
                unit: None,
                source_id: None,
                assumption: None,
            }];
            append_plain_value_anchors(answer, &mut anchors);
            // Every case states the value, so the narrative check keeps its
            // evidence even where the value stays text.
            let value_anchor = anchors
                .iter()
                .find(|anchor| anchor.kind == "val")
                .unwrap_or_else(|| panic!("no value anchor for {answer:?}"));
            if let Some(raw) = test["raw"][0].as_str() {
                assert_eq!(value_anchor.raw, raw, "{answer}");
            }
            assert_eq!(
                anchorize_plain_workbook_values(answer, &anchors),
                test["anchored"].as_str().unwrap(),
                "{answer}"
            );
        }
    }

    #[test]
    fn spreadsheet_query_rows_become_cell_anchored_evidence() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("live forecast.xlsx");
        std::fs::write(&source, b"source package placeholder").unwrap();
        let created = spreadsheet_model::create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Live forecast".to_string(),
                source_path: Some(source.to_string_lossy().into_owned()),
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Summary".to_string(),
                    rows: vec![vec!["Revenue".to_string(), "$42.0m".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        let result = ToolResult::ok(&SpreadsheetModelQueryResult {
            model_id: created.model_id.clone(),
            columns: vec![
                "sheet_name".to_string(),
                "cell_ref".to_string(),
                "metric".to_string(),
                "display_value".to_string(),
            ],
            rows: vec![vec![
                json!("Summary"),
                json!("B1"),
                json!("Revenue"),
                json!("$42.0m"),
            ]],
            row_count: 1,
            truncated: false,
            total_matched: None,
            complete: None,
            snapshot_id: None,
            ledger_seq: None,
        });

        let evidence = SpreadsheetModelQueryTool.evidence_from_result(
            &json!({
                "modelId": created.model_id,
                "sql": "SELECT sheet_name, cell_ref, 'Revenue' AS metric, display_value FROM cells"
            }),
            &result,
        );

        assert_eq!(evidence.len(), 1);
        let cell = &evidence[0];
        assert_eq!(cell.source_type, "spreadsheet");
        assert_eq!(cell.source_title, "Live forecast");
        assert_eq!(cell.location, source.to_string_lossy());
        assert_eq!(cell.anchor_kind.as_deref(), Some("spreadsheet_cell"));
        assert_eq!(cell.anchor_label.as_deref(), Some("Summary!B1"));
        assert!(cell.passage_text.contains("Revenue"));
        assert!(cell.passage_text.contains("$42.0m"));
        assert_eq!(cell.metadata["modelId"], created.model_id);
        assert_eq!(cell.metadata["sheetName"], "Summary");
        assert_eq!(cell.metadata["cellRef"], "B1");
        assert_eq!(cell.metadata["queryKind"], "sql");
        assert_eq!(cell.metadata["numericCellEvidence"], json!([]));
        let mut registry = crate::agent::evidence::EvidenceRegistry::default();
        registry.register(&evidence);
        assert!(
            registry
                .resolve_cited_answer("Summary!B1 is 42 [1].")
                .citations
                .is_empty(),
            "SQL aliases cannot attest a cell's numeric value"
        );

        let mut ledger = GroundingLedger::default();
        ledger.register(&evidence);
        let models = answer_models([&created.model_id]);
        let anchors = resolve_answer_anchors(
            "Cell **B1** in Summary contains **$42.0m**.",
            &models,
            &ledger,
        );
        assert_eq!(anchors.len(), 2);
        assert_eq!(anchors[0].kind, "cell");
        assert_eq!(anchors[0].reference, "Summary!B1");
        assert!(anchors[0].alive);
        assert_eq!(anchors[0].display_value.as_deref(), Some("$42.0m"));
        assert_eq!(anchors[0].label.as_deref(), Some("Revenue"));
        assert_eq!(anchors[1].kind, "val");
        assert_eq!(anchors[1].reference, "Summary!B1");

        let map_only = resolve_answer_anchors("Total revenue is $42.0m.", &models, &ledger);
        assert_eq!(map_only.len(), 2);
        assert_eq!(map_only[0].kind, "cell");
        assert_eq!(map_only[0].reference, "Summary!B1");
        assert!(map_only[0].alive);
        assert_eq!(map_only[1].kind, "val");
        assert_eq!(map_only[1].reference, "Summary!B1");
        assert_eq!(
            anchorize_plain_workbook_values("Total revenue is $42.0m.", &map_only),
            "Total revenue is [[val:Summary!B1]]."
        );
        assert_eq!(
            anchorize_plain_workbook_values("Total revenue is [[val:Summary!B1]].", &map_only,),
            "Total revenue is [[val:Summary!B1]]."
        );
    }

    #[test]
    fn workbook_narrative_uses_the_live_cells_metric_and_unit() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let created = spreadsheet_model::create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Narrative labels".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Inputs".to_string(),
                    rows: vec![
                        vec!["Gross profit per orange".to_string(), "0.85".to_string()],
                        vec!["Gross margin".to_string(), "0.5667".to_string()],
                    ],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::from([
                        ("B1".to_string(), "$0.00".to_string()),
                        ("B2".to_string(), "0.0%".to_string()),
                    ]),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        let ledger = GroundingLedger::default();
        let models = answer_models([&created.model_id]);

        let bad = "Gross margin is [[val:Inputs!B1]] per orange.\n\
                   Gross margin is [[val:Inputs!B2]].";
        let issues = spreadsheet_narrative_issues(bad, &models, &ledger);
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(issues[0].contains("Gross profit per orange"));

        let good = "Gross profit per orange is [[val:Inputs!B1]] per orange.\n\
                    Gross margin is [[val:Inputs!B2]].";
        assert!(spreadsheet_narrative_issues(good, &models, &ledger).is_empty());
        crate::spreadsheet::evict_session(&created.model_id);
    }

    #[test]
    fn spreadsheet_aggregate_query_becomes_a_query_row_anchor() {
        let result = ToolResult::ok(&SpreadsheetModelQueryResult {
            model_id: "model-live".to_string(),
            columns: vec!["total_revenue".to_string()],
            rows: vec![vec![json!(42000000)]],
            row_count: 1,
            truncated: false,
            total_matched: None,
            complete: None,
            snapshot_id: None,
            ledger_seq: None,
        });

        let evidence = SpreadsheetModelQueryTool.evidence_from_result(
            &json!({"modelId":"model-live","template":"scenario_outputs"}),
            &result,
        );

        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].source_title, "Spreadsheet model model-live");
        assert_eq!(evidence[0].location, "glasswork://spreadsheet/model-live");
        assert_eq!(
            evidence[0].anchor_kind.as_deref(),
            Some("spreadsheet_query")
        );
        assert_eq!(evidence[0].anchor_label.as_deref(), Some("Query row 1"));
        assert!(evidence[0].passage_text.contains("total_revenue: 42000000"));
        assert_eq!(evidence[0].metadata["queryKind"], "template");
        assert_eq!(evidence[0].metadata["queryTemplate"], "scenario_outputs");
    }

    // parse_apply_input is the entire 0ms validation surface of
    // spreadsheet_model_apply. These shapes are reconstructed from a real
    // GLM-5.2 Workbench run that burned 37 instant failures; each rejection
    // must name the offending field AND show a valid example call.

    fn assert_teaches(error: &str, field: &str) {
        assert!(error.contains(field), "error should name {field}: {error}");
        assert!(
            error.contains(APPLY_EXAMPLE),
            "error should show the example call: {error}"
        );
    }

    #[test]
    fn missing_model_id_teaches_the_call_shape() {
        let error = parse_apply_input(&json!({
            "operations": [{"type": "set_cell", "sheet": "Sheet1", "cell": "B2", "value": 1}]
        }))
        .unwrap_err();
        assert_teaches(&error, "modelId");
    }

    #[test]
    fn missing_operations_teaches_the_call_shape() {
        let error = parse_apply_input(&json!({ "modelId": "m1" })).unwrap_err();
        assert_teaches(&error, "operations");
    }

    #[test]
    fn empty_operations_array_is_rejected_with_example() {
        let error = parse_apply_input(&json!({ "modelId": "m1", "operations": [] })).unwrap_err();
        assert_teaches(&error, "at least one operation");
    }

    #[test]
    fn operations_as_string_is_rejected_with_example() {
        let error = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": "[{\"type\":\"set_cell\"}]"
        }))
        .unwrap_err();
        assert_teaches(&error, "not a string");
    }

    #[test]
    fn single_operation_object_under_operations_is_accepted() {
        let parsed = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": {"type": "set_cell", "sheet": "Sheet1", "cell": "B2", "value": 10}
        }))
        .expect("single object accepted as one-element batch");
        assert_eq!(parsed.operations().len(), 1);
        assert!(matches!(
            parsed.operations()[0],
            SpreadsheetModelOperation::SetCell { .. }
        ));
    }

    #[test]
    fn array_under_singular_operation_key_is_accepted() {
        let parsed = parse_apply_input(&json!({
            "modelId": "m1",
            "operation": [
                {"type": "insert_rows", "sheet_name": "Sheet1", "row": 4, "count": 2},
                {"type": "delete_cols", "sheet_name": "Sheet1", "col": 3, "count": 1}
            ]
        }))
        .expect("array under 'operation' accepted as a batch");
        assert_eq!(parsed.operations().len(), 2);
    }

    #[test]
    fn snake_case_model_id_alias_is_accepted() {
        let parsed = parse_apply_input(&json!({
            "model_id": "m1",
            "operation": {"type": "add_sheet", "name": "Scratch"}
        }))
        .expect("model_id alias accepted");
        assert_eq!(parsed.model_id, "m1");
    }

    #[test]
    fn add_assertion_aliases_and_scalars_normalize_into_the_canonical_op() {
        // 'scope'/'sheet' fold to sheet_name, 'check'/'expression' to
        // formula, and a stringified tolerance coerces to a number.
        let parsed = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{
                "type": "add_assertion",
                "label": "A1 positive",
                "scope": "Model",
                "check": "=A1>0",
                "tolerance": "0.5"
            }]
        }))
        .unwrap();
        let operation = &parsed.operations()[0];
        match operation {
            SpreadsheetModelOperation::AddAssertion {
                label,
                formula,
                tolerance,
                sheet_name,
                severity,
                assertion_id,
            } => {
                assert_eq!(label, "A1 positive");
                assert_eq!(formula, "=A1>0");
                assert_eq!(*tolerance, Some(0.5));
                assert_eq!(sheet_name.as_deref(), Some("Model"));
                assert!(severity.is_none());
                assert!(assertion_id.is_none());
            }
            other => panic!("expected AddAssertion, got {other:?}"),
        }
        // The canonical op survives a serde round-trip with its wire tag.
        let wire = serde_json::to_value(operation).unwrap();
        assert_eq!(wire["type"], json!("add_assertion"));
        assert_eq!(wire["sheet_name"], json!("Model"));
        let round_tripped: SpreadsheetModelOperation = serde_json::from_value(wire).unwrap();
        assert_eq!(
            serde_json::to_value(&round_tripped).unwrap(),
            serde_json::to_value(operation).unwrap()
        );
    }

    #[test]
    fn volatile_assertion_formulas_fail_at_parse_time_with_the_teaching_example() {
        let error = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{
                "type": "add_assertion",
                "label": "Dynamic",
                "formula": "=INDIRECT(\"A1\")>0"
            }]
        }))
        .unwrap_err();
        assert!(error.contains("INDIRECT"), "names the function: {error}");
        assert!(
            error.contains("Valid add_assertion example call")
                && error.contains("Balance sheet balances"),
            "shows the add_assertion example: {error}"
        );

        let error = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{
                "type": "add_assertion",
                "label": "Scratch peek",
                "formula": "=XFD1048576=1"
            }]
        }))
        .unwrap_err();
        assert!(
            error.contains("XFD1048576") && error.contains("reserved"),
            "names the reserved scratch cell: {error}"
        );
    }

    #[test]
    fn common_casings_of_operation_types_are_normalized() {
        for raw_type in ["setCells", "SetCells", "SET_CELLS", "set-cells"] {
            let parsed = parse_apply_input(&json!({
                "modelId": "m1",
                "operations": [{
                    "type": raw_type,
                    "sheet_name": "Sheet1",
                    "cells": [{"cell_ref": "B2", "value": 123}]
                }]
            }))
            .unwrap_or_else(|error| panic!("'{raw_type}' should normalize: {error}"));
            assert!(matches!(
                parsed.operations()[0],
                SpreadsheetModelOperation::SetCells { .. }
            ));
        }
    }

    #[test]
    fn unknown_operation_type_lists_known_types_and_example() {
        let error = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{"type": "update_cell", "sheet": "Sheet1", "cell": "B2"}]
        }))
        .unwrap_err();
        assert_teaches(&error, "update_cell");
        assert!(
            error.contains("set_cell, set_cells"),
            "lists known types: {error}"
        );
    }

    #[test]
    fn operation_without_type_field_teaches() {
        let error = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{"sheet": "Sheet1", "cell": "B2", "value": 1}]
        }))
        .unwrap_err();
        assert_teaches(&error, "'type'");
        assert!(
            error.contains("Operation 0"),
            "names the operation index: {error}"
        );
    }

    #[test]
    fn missing_operation_field_error_names_index_type_and_field() {
        let error = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [
                {"type": "add_sheet", "name": "Scratch"},
                {"type": "set_cells", "cells": [{"cell_ref": "B2", "value": 1}]}
            ]
        }))
        .unwrap_err();
        assert!(
            error.contains("sheet_name"),
            "error should name the missing field: {error}"
        );
        assert!(
            error.contains("Valid set_cells example call")
                && error.contains("\"target\":\"/path/to/model.xlsx\""),
            "error should show the operation-specific example call: {error}"
        );
        assert!(
            error.contains("Operation 1"),
            "names the failing index: {error}"
        );
        assert!(
            error.contains("set_cells"),
            "names the operation type: {error}"
        );
    }

    #[test]
    fn well_formed_batch_parses_unchanged() {
        let parsed = parse_apply_input(&json!({
            "modelId": "m1",
            "actor": "user",
            "operations": [
                {"type": "set_cells", "sheet_name": "Sheet1",
                 "cells": [{"cell_ref": "B2", "value": 123}, {"cell_ref": "B3", "formula": "=B2*2"}]},
                {"type": "rename_sheet", "old": "Sheet2", "new": "Inputs"}
            ]
        }))
        .expect("canonical shape parses");
        assert_eq!(parsed.model_id, "m1");
        assert_eq!(parsed.operations().len(), 2);
    }

    #[test]
    fn add_sheet_accepts_sheet_name_and_sheet_aliases_for_name() {
        // Real run: the model sent add_sheet with 'sheet_name' and burned a
        // turn diagnosing "missing field `name`". Aliases absorb that.
        for alias in ["sheet_name", "sheet"] {
            let parsed = parse_apply_input(&json!({
                "modelId": "m1",
                "operations": [{"type": "add_sheet", alias: "Inputs"}]
            }))
            .unwrap_or_else(|error| panic!("add_sheet {alias} alias should parse: {error}"));
            match &parsed.operations()[0] {
                SpreadsheetModelOperation::AddSheet { name, .. } => assert_eq!(name, "Inputs"),
                other => panic!("expected AddSheet, got {other:?}"),
            }
        }
    }

    #[test]
    fn delete_sheet_accepts_sheet_name_alias_for_name() {
        let parsed = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{"type": "delete_sheet", "sheet_name": "Scratch"}]
        }))
        .expect("delete_sheet sheet_name alias should parse");
        match &parsed.operations()[0] {
            SpreadsheetModelOperation::DeleteSheet { name } => assert_eq!(name, "Scratch"),
            other => panic!("expected DeleteSheet, got {other:?}"),
        }
    }

    #[test]
    fn rename_sheet_accepts_from_to_and_old_name_new_name_aliases() {
        for (old_key, new_key) in [("from", "to"), ("old_name", "new_name")] {
            let parsed = parse_apply_input(&json!({
                "modelId": "m1",
                "operations": [{"type": "rename_sheet", old_key: "Sheet2", new_key: "Inputs"}]
            }))
            .unwrap_or_else(|error| {
                panic!("rename_sheet {old_key}/{new_key} aliases should parse: {error}")
            });
            match &parsed.operations()[0] {
                SpreadsheetModelOperation::RenameSheet { old, new } => {
                    assert_eq!(old, "Sheet2");
                    assert_eq!(new, "Inputs");
                }
                other => panic!("expected RenameSheet, got {other:?}"),
            }
        }
    }

    #[test]
    fn set_cell_accepts_sheet_name_alias_for_sheet() {
        let parsed = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{"type": "set_cell", "sheet_name": "Sheet1", "cell": "B2", "value": 1}]
        }))
        .expect("set_cell sheet_name alias should parse");
        match &parsed.operations()[0] {
            SpreadsheetModelOperation::SetCell { sheet, .. } => assert_eq!(sheet, "Sheet1"),
            other => panic!("expected SetCell, got {other:?}"),
        }
    }

    #[test]
    fn sheet_name_ops_accept_sheet_alias() {
        for op in [
            json!({"type": "set_cells", "sheet": "Sheet1", "cells": [{"cell_ref": "B2", "value": 1}]}),
            json!({"type": "insert_rows", "sheet": "Sheet1", "row": 4, "count": 2}),
            json!({"type": "delete_cols", "sheet": "Sheet1", "col": 3, "count": 1}),
            json!({"type": "set_column_width", "sheet": "Sheet1", "col": 2, "width": 120.0}),
            json!({"type": "set_row_height", "sheet": "Sheet1", "row": 3, "height": 56.0}),
        ] {
            parse_apply_input(&json!({ "modelId": "m1", "operations": [op.clone()] }))
                .unwrap_or_else(|error| panic!("'sheet' alias should parse for {op}: {error}"));
        }
    }

    #[test]
    fn set_cell_styles_parses_aliases_and_three_state_fields() {
        use crate::spreadsheet::ops::SpreadsheetCellStyleEdit;
        // 'sheet' and 'cells' aliases both fold onto the canonical fields;
        // absent vs explicit-null per aspect must survive the parse (absent
        // = leave unchanged, null = clear to default).
        let parsed = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{
                "type": "set_cell_styles",
                "sheet": "Sheet1",
                "cells": [
                    {"cell": "B4", "font_color": "#0000FF", "bold": true},
                    {"cell": "B5", "font_color": null}
                ]
            }]
        }))
        .expect("set_cell_styles aliases should parse");
        match &parsed.operations()[0] {
            SpreadsheetModelOperation::SetCellStyles { sheet_name, styles } => {
                assert_eq!(sheet_name, "Sheet1");
                assert_eq!(
                    styles[0],
                    SpreadsheetCellStyleEdit {
                        cell: "B4".to_string(),
                        font_color: Some(Some("#0000FF".to_string())),
                        bold: Some(Some(true)),
                        ..Default::default()
                    }
                );
                assert_eq!(
                    styles[1],
                    SpreadsheetCellStyleEdit {
                        cell: "B5".to_string(),
                        font_color: Some(None),
                        ..Default::default()
                    }
                );
            }
            other => panic!("expected SetCellStyles, got {other:?}"),
        }
    }

    #[test]
    fn set_cell_styles_rejects_unknown_fields_before_accepting_the_batch() {
        for address in [json!({"cell": "A1"}), json!({"range": "A1:A2"})] {
            for field in ["number_format", "invented_style"] {
                let mut style = address.clone();
                style[field] = json!("$#,##0.00");
                let error = parse_apply_input(&json!({
                    "modelId": "m1",
                    "operations": [
                        {"type": "set_cells", "sheet_name": "Amounts", "cells": [
                            {"cell_ref": "A1", "formula": "=47611.619999999995"}
                        ]},
                        {"type": "set_cell_styles", "sheet_name": "Amounts", "styles": [style]}
                    ]
                }))
                .expect_err("an invalid trailing style must refuse the whole parsed batch");
                assert!(error.contains("unknown field"), "{error}");
                assert!(error.contains(field), "{error}");
                assert!(error.contains("Operation 1"), "{error}");
            }
        }
    }

    #[test]
    fn set_cells_accepts_plain_excel_number_format_strings() {
        use crate::spreadsheet::ops::SpreadsheetNumberFormat;
        let parsed = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{
                "type": "set_cells",
                "sheet_name": "Sheet1",
                "cells": [
                    {"cell_ref": "B2", "value": 1270, "number_format": "$#,##0.00"},
                    {"cell_ref": "B3", "value": 1, "number_format": "general"}
                ]
            }]
        }))
        .expect("plain number format strings should normalize");
        match &parsed.operations()[0] {
            SpreadsheetModelOperation::SetCells { cells, .. } => {
                assert_eq!(
                    cells[0].number_format,
                    Some(SpreadsheetNumberFormat::Code("$#,##0.00".to_string()))
                );
                assert_eq!(
                    cells[1].number_format,
                    Some(SpreadsheetNumberFormat::General)
                );
            }
            other => panic!("expected SetCells, got {other:?}"),
        }

        let singular = parse_apply_input(&json!({
            "modelId": "m1",
            "operation": {
                "type": "set_cell",
                "sheet": "Sheet1",
                "cell": "B2",
                "value": 1270,
                "number_format": "$#,##0.00"
            }
        }))
        .expect("formatted singular edit should promote to the batch operation");
        assert!(matches!(
            singular.operations()[0],
            SpreadsheetModelOperation::SetCells { .. }
        ));
    }

    /// Exercise range-edge expansion and the trailing autofit together.
    #[test]
    fn header_outline_and_autofit_parse_as_one_range_and_a_fit() {
        let example = r#"[{"type":"set_cell_styles","sheet_name":"Sheet1","styles":[{"range":"A1:C1","bold":true,"align":{"h":"center","v":"middle"},"border":{"edges":"outline","style":"medium"}}]},{"type":"autofit_columns","sheet_name":"Sheet1","columns":"A:C"}]"#;
        let call = json!({
            "modelId": "m1",
            "operations": serde_json::from_str::<Value>(example)
                .expect("worked example is valid JSON")
        });
        let parsed = parse_apply_input(&call).expect("worked example must validate");
        let SpreadsheetModelOperation::SetCellStyles { styles, .. } = &parsed.operations()[0]
        else {
            panic!("worked example starts with a set_cell_styles op");
        };
        let edges_of = |cell: &str| {
            let mut edges: Vec<String> = styles
                .iter()
                .filter(|edit| edit.cell == cell)
                .filter_map(|edit| edit.border.clone().flatten()?.edges)
                .collect();
            edges.sort();
            edges
        };
        assert_eq!(edges_of("A1"), ["bottom", "left", "top"]);
        assert_eq!(edges_of("B1"), ["bottom", "top"]);
        assert_eq!(edges_of("C1"), ["bottom", "right", "top"]);
        assert_eq!(
            parsed.autofits,
            vec![AutofitColumns {
                sheet_name: "Sheet1".to_string(),
                first_col: 1,
                last_col: 3,
            }],
            "the worked example finishes with autofit_columns"
        );
    }

    #[test]
    fn apply_docs_teach_style_ranges_and_autofit_columns() {
        let schema = operation_items_schema();
        let style = schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|variant| variant["properties"]["type"]["enum"][0] == "set_cell_styles")
            .unwrap();
        assert_eq!(
            style["properties"]["styles"]["items"]["additionalProperties"],
            json!(false)
        );
        assert!(OPERATIONS_GUIDANCE.contains("set_cells cells[].number_format"));
        assert!(OPERATIONS_GUIDANCE.contains("v: top|middle|bottom"));
        assert!(OPERATIONS_GUIDANCE.contains("clears the cell"));
        assert_eq!(
            style["properties"]["styles"]["items"]["anyOf"],
            json!([{"required":["cell"]},{"required":["range"]}])
        );
        assert!(
            style["properties"]["styles"]["items"]["properties"]["range"]["description"]
                .as_str()
                .unwrap()
                .contains(&STYLE_RANGE_CELL_CAP.to_string())
        );
        assert!(APPLY_TOOL_DESCRIPTION.contains("autofit_columns"));
        assert_eq!(
            normalize_operation_type("AutofitColumns"),
            Some("autofit_columns")
        );
        for (skill, text) in [
            ("xlsx", include_str!("../../skills/xlsx.md")),
            (
                "workmate-spreadsheet",
                include_str!("../../skills/workmate-spreadsheet.md"),
            ),
        ] {
            assert!(
                (text.contains("`range`") || text.contains("by range"))
                    && text.contains("`autofit_columns`"),
                "{skill} skill must teach style ranges and autofit_columns"
            );
        }
    }

    fn parsed_styles(
        styles: Value,
    ) -> Result<Vec<crate::spreadsheet::ops::SpreadsheetCellStyleEdit>, String> {
        let parsed = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{"type": "set_cell_styles", "sheet_name": "Sheet1", "styles": styles}]
        }))?;
        match &parsed.operations()[0] {
            SpreadsheetModelOperation::SetCellStyles { styles, .. } => Ok(styles.clone()),
            other => panic!("expected SetCellStyles, got {other:?}"),
        }
    }

    #[test]
    fn style_range_expands_to_one_edit_per_cell_keeping_three_state_fields() {
        use crate::spreadsheet::ops::SpreadsheetCellStyleEdit;
        // value / explicit null / absent must reach every cell as written:
        // bold + fill set, font_color CLEARED, italic left alone.
        let styles = parsed_styles(json!([
            {"range": "A3:D3", "bold": true, "fill_color": "#FFF2CC", "font_color": null},
            {"cell": "B9", "italic": true}
        ]))
        .expect("range entry parses");
        let cells: Vec<&str> = styles.iter().map(|edit| edit.cell.as_str()).collect();
        assert_eq!(cells, ["A3", "B3", "C3", "D3", "B9"]);
        for edit in &styles[..4] {
            assert_eq!(
                *edit,
                SpreadsheetCellStyleEdit {
                    cell: edit.cell.clone(),
                    bold: Some(Some(true)),
                    fill_color: Some(Some("#FFF2CC".to_string())),
                    font_color: Some(None),
                    ..Default::default()
                }
            );
        }
        // A single cell and a reversed rectangle are both valid ranges.
        let single = parsed_styles(json!([{"range": "B2", "bold": true}])).unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].cell, "B2");
        let reversed = parsed_styles(json!([{"range": "$B$2:A1", "bold": true}])).unwrap();
        let cells: Vec<&str> = reversed.iter().map(|edit| edit.cell.as_str()).collect();
        assert_eq!(cells, ["A1", "B1", "A2", "B2"]);
    }

    #[test]
    fn style_entry_needs_exactly_one_of_cell_and_range() {
        let both = parsed_styles(json!([{"cell": "A1", "range": "A1:B1", "bold": true}]))
            .expect_err("cell + range is ambiguous");
        assert!(both.contains("both 'cell' and 'range'"), "{both}");
        let neither = parsed_styles(json!([{"bold": true}])).expect_err("no address");
        assert!(
            neither.contains("needs 'cell'") && neither.contains("'range'"),
            "{neither}"
        );
        let malformed =
            parsed_styles(json!([{"range": "A:A", "bold": true}])).expect_err("not a rectangle");
        assert!(malformed.contains("invalid 'range' \"A:A\""), "{malformed}");
        // The likeliest slip: the rectangle written into 'cell'.
        let rect_in_cell = parsed_styles(json!([{"cell": "A1:C1", "bold": true}]))
            .expect_err("a rectangle is not a cell");
        assert!(
            rect_in_cell.contains("\"A1:C1\"") && rect_in_cell.contains("use 'range'"),
            "{rect_in_cell}"
        );
        // Nothing to expand over the range: say so rather than drop the entry.
        let no_fields =
            parsed_styles(json!([{"range": "A1:C1"}])).expect_err("a range needs a style");
        assert!(no_fields.contains("no style fields"), "{no_fields}");
        for error in [&both, &neither, &malformed, &rect_in_cell, &no_fields] {
            assert!(
                error.contains("Valid set_cell_styles example call") && error.contains("\"range\""),
                "the rejection must teach the range form: {error}"
            );
        }

        // A null address counts as absent, not as a second address.
        let null_range = parsed_styles(json!([{"cell": "B4", "range": null, "bold": true}]))
            .expect("cell with a null range");
        assert_eq!(null_range.len(), 1);
        assert_eq!(null_range[0].cell, "B4");
        let null_cell = parsed_styles(json!([{"cell": null, "range": "A1:B1", "bold": true}]))
            .expect("range with a null cell");
        let cells: Vec<&str> = null_cell.iter().map(|edit| edit.cell.as_str()).collect();
        assert_eq!(cells, ["A1", "B1"]);
        let both_null = parsed_styles(json!([{"cell": null, "range": null, "bold": true}]))
            .expect_err("two nulls are no address");
        assert!(both_null.contains("needs 'cell'"), "{both_null}");
    }

    #[test]
    fn style_range_over_the_cap_is_rejected_naming_the_cap() {
        let at_cap = parsed_styles(json!([
            {"range": format!("A1:A{STYLE_RANGE_CELL_CAP}"), "bold": true}
        ]))
        .expect("a range of exactly the cap is allowed");
        assert_eq!(at_cap.len(), STYLE_RANGE_CELL_CAP);

        // The cap is per operation, so two ranges cannot sneak past it, and
        // a whole-column-sized range fails before anything is expanded.
        for styles in [
            json!([{"range": format!("A1:A{}", STYLE_RANGE_CELL_CAP + 1), "bold": true}]),
            json!([
                {"range": format!("A1:A{STYLE_RANGE_CELL_CAP}"), "bold": true},
                {"range": "B1", "bold": true}
            ]),
            json!([{"range": "A1:XFD1048576", "bold": true}]),
        ] {
            let error = parsed_styles(styles).expect_err("over the cap");
            assert!(
                error.contains(&format!("more than {STYLE_RANGE_CELL_CAP} cells")),
                "the rejection must name the cap: {error}"
            );
        }
    }

    #[test]
    fn range_outline_boxes_the_range_while_other_edges_apply_per_cell() {
        use crate::spreadsheet::ops::SpreadsheetCellStyleEdit;
        let edges_by_cell = |styles: &[SpreadsheetCellStyleEdit]| {
            let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for edit in styles {
                let cell = edges.entry(edit.cell.clone()).or_default();
                cell.extend(
                    edit.border
                        .clone()
                        .flatten()
                        .and_then(|border| border.edges),
                );
                cell.sort();
            }
            edges
        };
        let styles = parsed_styles(json!([
            {"range": "B2:D4", "bold": true, "border": {"edges": "outline", "style": "thin", "color": "#FF0000"}}
        ]))
        .expect("outline range parses");
        let edges = edges_by_cell(&styles);
        assert_eq!(edges.len(), 9, "every cell of the range is styled");
        assert_eq!(edges["B2"], ["left", "top"], "corner: two edges");
        assert_eq!(edges["D2"], ["right", "top"]);
        assert_eq!(edges["B4"], ["bottom", "left"]);
        assert_eq!(edges["D4"], ["bottom", "right"]);
        for (cell, edge) in [
            ("C2", "top"),
            ("C4", "bottom"),
            ("B3", "left"),
            ("D3", "right"),
        ] {
            assert_eq!(edges[cell], [edge], "{cell} is an edge cell: one edge");
        }
        assert!(edges["C3"].is_empty(), "the interior takes no border");
        // Non-border fields still reach every cell exactly once, and the
        // outline keeps its style and color on each emitted edge.
        assert_eq!(
            styles
                .iter()
                .filter(|edit| edit.bold == Some(Some(true)))
                .count(),
            9
        );
        assert!(styles
            .iter()
            .filter_map(|edit| edit.border.clone().flatten())
            .all(|border| border.style.as_deref() == Some("thin")
                && border.color.as_deref() == Some("#FF0000")));

        // A border-only outline draws the same box and writes nothing at all
        // to the interior cell: 4 corners x 2 edges + 4 edge cells x 1.
        let border_only = parsed_styles(json!([
            {"range": "B2:D4", "border": {"edges": "outline", "style": "thin"}}
        ]))
        .unwrap();
        assert_eq!(border_only.len(), 12);
        let mut boundary = edges.clone();
        boundary.remove("C3");
        assert_eq!(edges_by_cell(&border_only), boundary);

        // Every other edges value applies to each cell as written.
        for per_cell in ["all", "bottom", "none"] {
            let styles = parsed_styles(json!([
                {"range": "B2:D4", "border": {"edges": per_cell, "style": "thin"}}
            ]))
            .unwrap();
            assert_eq!(styles.len(), 9);
            assert!(edges_by_cell(&styles)
                .values()
                .all(|edges| edges == &[per_cell]));
        }
        // border:null is a field like any other: it clears every cell.
        let cleared = parsed_styles(json!([{"range": "B2:C2", "border": null}])).unwrap();
        let cells: Vec<&str> = cleared.iter().map(|edit| edit.cell.as_str()).collect();
        assert_eq!(cells, ["B2", "C2"]);
        assert!(cleared.iter().all(|edit| edit.border == Some(None)));
    }

    #[test]
    fn autofit_columns_parses_spans_and_must_come_last() {
        let autofit = |columns: Value| {
            parse_apply_input(&json!({
                "modelId": "m1",
                "operations": [{"type": "autofit_columns", "sheet": "Sheet1", "columns": columns}]
            }))
            .map(|parsed| {
                assert!(parsed.operations().is_empty(), "autofit is not a ledger op");
                (parsed.autofits[0].first_col, parsed.autofits[0].last_col)
            })
        };
        for (columns, expected) in [
            (json!("C:P"), (3, 16)),
            (json!("B"), (2, 2)),
            (json!("$c:$p"), (3, 16)),
            (json!("P:C"), (3, 16)),
            (json!("3:16"), (3, 16)),
            (json!(3), (3, 3)),
            (json!("XFD"), (16_384, 16_384)),
        ] {
            assert_eq!(autofit(columns.clone()), Ok(expected), "columns {columns}");
        }
        for columns in [
            json!("C1:P9"),
            json!(""),
            json!(0),
            json!("XFE"),
            json!(["C"]),
        ] {
            let error = autofit(columns.clone()).expect_err("invalid span");
            assert!(
                error.contains("invalid 'columns'")
                    && error.contains("Valid autofit_columns example call"),
                "columns {columns}: {error}"
            );
        }
        // 'col' — the spelling set_column_width taught — is an alias.
        let aliased = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{"type": "autofit_columns", "sheet_name": "Sheet1", "col": "B"}]
        }))
        .expect("col alias");
        assert_eq!(aliased.autofits[0].first_col, 2);

        // An operation written after autofit would run BEFORE it; teach the
        // order instead of silently reinterpreting the call.
        let error = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [
                {"type": "autofit_columns", "sheet_name": "Sheet1", "columns": "A:B"},
                {"type": "set_cell", "sheet": "Sheet1", "cell": "A1", "value": "Late header"}
            ]
        }))
        .expect_err("autofit must be last");
        assert!(
            error.contains("Operation 1 ('set_cell') follows an autofit_columns")
                && error.contains("must come last"),
            "{error}"
        );
    }

    #[test]
    fn column_ops_accept_column_letters_for_col() {
        // Real-run failure shape: models send {"col":"B"} because that is
        // how users talk about columns. Letters fold to 1-based indices.
        for (raw_col, expected) in [("B", 2u32), ("AA", 27), ("b", 2)] {
            let parsed = parse_apply_input(&json!({
                "modelId": "m1",
                "operations": [{"type": "insert_cols", "sheet_name": "Sheet1", "col": raw_col, "count": 1}]
            }))
            .unwrap_or_else(|error| panic!("col '{raw_col}' should coerce: {error}"));
            match &parsed.operations()[0] {
                SpreadsheetModelOperation::InsertCols { col, .. } => assert_eq!(*col, expected),
                other => panic!("expected InsertCols, got {other:?}"),
            }
        }
    }

    #[test]
    fn numeric_strings_coerce_for_row_col_count_width_and_height() {
        let parsed = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [
                {"type": "delete_cols", "sheet_name": "Sheet1", "col": "3", "count": "2"},
                {"type": "insert_rows", "sheet_name": "Sheet1", "row": "4", "count": "2"},
                {"type": "set_column_width", "sheet_name": "Sheet1", "col": "B", "width": "120"},
                {"type": "set_row_height", "sheet_name": "Sheet1", "row": "3", "height": "56.5"}
            ]
        }))
        .expect("numeric strings should coerce");
        match &parsed.operations()[0] {
            SpreadsheetModelOperation::DeleteCols { col, count, .. } => {
                assert_eq!((*col, *count), (3, 2));
            }
            other => panic!("expected DeleteCols, got {other:?}"),
        }
        match &parsed.operations()[1] {
            SpreadsheetModelOperation::InsertRows { row, count, .. } => {
                assert_eq!((*row, *count), (4, 2));
            }
            other => panic!("expected InsertRows, got {other:?}"),
        }
        // Coerced sizes then convert from Excel units to internal pixels:
        // 120 chars -> 120*7+5 px, 56.5 points -> 56.5*2 px.
        match &parsed.operations()[2] {
            SpreadsheetModelOperation::SetColumnWidth { col, width, .. } => {
                assert_eq!(*col, 2);
                assert!((*width - 845.0).abs() < f64::EPSILON);
            }
            other => panic!("expected SetColumnWidth, got {other:?}"),
        }
        match &parsed.operations()[3] {
            SpreadsheetModelOperation::SetRowHeight { row, height, .. } => {
                assert_eq!(*row, 3);
                assert!((*height - 113.0).abs() < f64::EPSILON);
            }
            other => panic!("expected SetRowHeight, got {other:?}"),
        }
    }

    #[test]
    fn size_ops_convert_excel_units_to_pixels() {
        // The tool contract is Excel-speak: "width 15" means 15 character
        // units (-> 15*7+5 = 110 px), "height 15" means 15 points (-> 30
        // px). Before this conversion the agent wrote 15 px — a sliver.
        let parsed = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [
                {"type": "set_column_width", "sheet_name": "Sheet1", "col": 2, "width": 15},
                {"type": "set_row_height", "sheet_name": "Sheet1", "row": 3, "height": 15}
            ]
        }))
        .expect("size ops parse");
        match &parsed.operations()[0] {
            SpreadsheetModelOperation::SetColumnWidth { width, .. } => {
                assert!((*width - 110.0).abs() < f64::EPSILON, "got {width}");
            }
            other => panic!("expected SetColumnWidth, got {other:?}"),
        }
        match &parsed.operations()[1] {
            SpreadsheetModelOperation::SetRowHeight { height, .. } => {
                assert!((*height - 30.0).abs() < f64::EPSILON, "got {height}");
            }
            other => panic!("expected SetRowHeight, got {other:?}"),
        }
    }

    #[test]
    fn size_teaching_text_names_excel_units() {
        // Every agent-visible size string must state the unit contract, or
        // the model reverts to guessing pixels.
        assert!(
            ROW_COL_NOTE.contains("Excel character units") && ROW_COL_NOTE.contains("points"),
            "ROW_COL_NOTE must teach both units: {ROW_COL_NOTE}"
        );
        let schema = operation_items_schema().to_string();
        assert!(schema.contains("Excel character units") && schema.contains("Points"));
        assert!(
            QUERY_SCHEMA_SUMMARY.contains("store pixels"),
            "query summary must flag that the tables stay in pixels: {QUERY_SCHEMA_SUMMARY}"
        );
        // A size-op teaching error carries the unit note.
        let error = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{"type": "set_column_width", "sheet_name": "Sheet1", "col": 2}]
        }))
        .unwrap_err();
        assert!(
            error.contains("Excel character units"),
            "size-op errors must teach the unit: {error}"
        );
    }

    #[test]
    fn row_fields_never_accept_column_letters() {
        // "B" for a row is a real mistake, not a spelling: the teaching
        // error (with the row/col note) must fire, not a silent guess.
        let error = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{"type": "insert_rows", "sheet_name": "Sheet1", "row": "B", "count": 1}]
        }))
        .unwrap_err();
        assert!(error.contains("insert_rows"), "names the op: {error}");
        assert!(
            error.contains("1-based numeric indices"),
            "row/col teaching note should be present: {error}"
        );
    }

    #[test]
    fn garbage_col_strings_still_fail_with_a_teaching_error() {
        let error = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{"type": "insert_cols", "sheet_name": "Sheet1", "col": "B2", "count": 1}]
        }))
        .unwrap_err();
        assert!(error.contains("insert_cols"), "names the op: {error}");
        assert!(
            error.contains(r#"{"type":"insert_cols","sheet_name":"Sheet1","col":3,"count":1}"#),
            "shows the insert_cols example: {error}"
        );
    }

    #[test]
    fn canonical_field_wins_when_alias_is_also_present() {
        let parsed = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{"type": "add_sheet", "name": "Canonical", "sheet_name": "Alias"}]
        }))
        .expect("canonical + alias should parse");
        match &parsed.operations()[0] {
            SpreadsheetModelOperation::AddSheet { name, .. } => assert_eq!(name, "Canonical"),
            other => panic!("expected AddSheet, got {other:?}"),
        }
    }

    #[test]
    fn invalid_operation_error_shows_an_example_of_that_operation_type() {
        // The real-run failure mode: an add_sheet error that shows a
        // set_cells example forces the model to translate field names.
        let cases = [
            (
                json!({"type": "add_sheet"}),
                r#"{"type":"add_sheet","name":"Inputs"}"#,
            ),
            (
                json!({"type": "rename_sheet", "old": "Sheet2"}),
                r#"{"type":"rename_sheet","old":"Sheet2","new":"Inputs"}"#,
            ),
            (
                json!({"type": "insert_rows", "sheet_name": "Sheet1"}),
                r#"{"type":"insert_rows","sheet_name":"Sheet1","row":4,"count":2}"#,
            ),
            (
                json!({"type": "attach_source", "sheet": "Sheet1", "cell": "B2"}),
                r#"{"type":"attach_source","sheet":"Sheet1","cell":"B2","title":"10-K","uri":"https://example.com/10k"}"#,
            ),
        ];
        for (op, expected_example) in cases {
            let error = parse_apply_input(&json!({ "modelId": "m1", "operations": [op.clone()] }))
                .unwrap_err();
            assert!(
                error.contains(expected_example),
                "error for {op} should show its own op example: {error}"
            );
            assert!(
                error.contains("\"target\":\"/path/to/model.xlsx\""),
                "op example should be wrapped in a full call: {error}"
            );
        }
    }

    #[test]
    fn every_taught_operation_example_parses() {
        // Each per-op example we teach must itself validate, or an error
        // message teaches a lie.
        let evidence = researched_cells_evidence();
        for (name, op_example) in APPLY_OPERATION_TYPES {
            let op: Value = serde_json::from_str(op_example)
                .unwrap_or_else(|error| panic!("{name} example is invalid JSON: {error}"));
            let call = json!({ "modelId": "m1", "operations": [op] });
            let parsed = if *name == "set_researched_cells" {
                parse_apply_input_with_evidence(&call, Some(&evidence))
            } else {
                parse_apply_input(&call)
            };
            parsed.unwrap_or_else(|error| panic!("{name} taught example must validate: {error}"));
        }
    }

    #[test]
    fn researched_cells_lower_to_one_value_batch_and_host_resolved_sources() {
        use crate::spreadsheet::ops::SpreadsheetNumberFormat;

        let evidence = researched_cells_evidence();
        let parsed = parse_apply_input_with_evidence(
            &json!({
                "modelId": "m1",
                "operations": [{
                    "type": "set_researched_cells",
                    "sheet_name": "Assumptions",
                    "cells": [
                        {
                            "cell_ref": "B10",
                            "value": 123,
                            "number_format": "$#,##0.00",
                            "evidence_number": 1
                        },
                        {
                            "cell_ref": "B11",
                            "value": 0.15,
                            "number_format": "0.0%",
                            "evidenceNumber": 1
                        }
                    ]
                }]
            }),
            Some(&evidence),
        )
        .expect("researched values should lower through captured evidence");

        let operations = parsed.operations();
        assert_eq!(operations.len(), 3, "one SetCells plus one source per cell");
        match &operations[0] {
            SpreadsheetModelOperation::SetCells { sheet_name, cells } => {
                assert_eq!(sheet_name, "Assumptions");
                assert_eq!(cells.len(), 2);
                assert_eq!(cells[0].cell_ref, "B10");
                assert_eq!(cells[0].value, Some(json!(123)));
                assert_eq!(
                    cells[0].number_format,
                    Some(SpreadsheetNumberFormat::Code("$#,##0.00".to_string()))
                );
                assert_eq!(
                    cells[1].number_format,
                    Some(SpreadsheetNumberFormat::Code("0.0%".to_string()))
                );
            }
            other => panic!("expected researched SetCells, got {other:?}"),
        }
        for (operation, expected_cell) in operations[1..].iter().zip(["B10", "B11"]) {
            match operation {
                SpreadsheetModelOperation::AttachSource {
                    sheet,
                    cell,
                    title,
                    uri,
                    source_type,
                    anchor,
                    excerpt,
                } => {
                    assert_eq!(sheet, "Assumptions");
                    assert_eq!(cell, expected_cell);
                    assert_eq!(title, "FY26 filing");
                    assert_eq!(uri.as_deref(), Some("https://example.com/fy26"));
                    assert_eq!(source_type.as_deref(), Some("web"));
                    assert_eq!(anchor.as_ref().unwrap()["kind"], "passage");
                    assert_eq!(anchor.as_ref().unwrap()["label"], "Revenue section");
                    assert!(anchor.as_ref().unwrap()["evidenceId"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("ev_")));
                    assert!(excerpt
                        .as_deref()
                        .is_some_and(|text| text.contains("revenue")));
                }
                other => panic!("expected researched AttachSource, got {other:?}"),
            }
        }
    }

    #[test]
    fn researched_cells_reject_missing_or_unknown_evidence() {
        let call = json!({
            "modelId": "m1",
            "operations": [{
                "type": "set_researched_cells",
                "sheet_name": "Sheet1",
                "cells": [{"cell_ref": "B10", "value": 123, "evidence_number": 2}]
            }]
        });
        let evidence = researched_cells_evidence();
        let error = parse_apply_input_with_evidence(&call, Some(&evidence)).unwrap_err();
        assert!(error.contains("only has evidence [1]..[1]"), "{error}");
        assert!(error.contains("set_researched_cells"), "{error}");

        let error = parse_apply_input(&call).unwrap_err();
        assert!(
            error.contains("requires evidence from an earlier research tool call"),
            "{error}"
        );
    }

    #[test]
    fn researched_cells_apply_and_undo_value_with_source_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = undo_fixture_model(dir.path(), "Research model");
        let evidence = researched_cells_evidence();
        let parsed = parse_apply_input_with_evidence(
            &json!({
                "modelId": model_id,
                "operations": [{
                    "type": "set_researched_cells",
                    "sheet_name": "Sheet1",
                    "cells": [{"cell_ref": "B1", "value": 42, "evidence_number": 1}]
                }]
            }),
            Some(&evidence),
        )
        .unwrap();
        crate::spreadsheet::apply_operations(
            &model_id,
            "agent:research-run",
            parsed.into_operations(),
        )
        .unwrap();

        let applied = crate::storage::spreadsheet_grid::fetch_range(&model_id, 0, 1, 2, 1, 2)
            .expect("fetch researched cell");
        let cell = applied.cells.iter().find(|cell| cell.c == 2).unwrap();
        assert_eq!(cell.v, "42");
        assert_eq!(
            cell.src.as_ref().map(|source| source.title.as_str()),
            Some("FY26 filing")
        );

        crate::spreadsheet::undo_as(&model_id, "agent:research-run").unwrap();
        let undone = crate::storage::spreadsheet_grid::fetch_range(&model_id, 0, 1, 2, 1, 2)
            .expect("fetch undone researched cell");
        let cell = undone.cells.iter().find(|cell| cell.c == 2).unwrap();
        assert_eq!(cell.v, "1");
        assert!(cell.src.is_none());
        crate::spreadsheet::evict_session(&model_id);
    }

    /// Minimal one-sheet model (A1="Metric", B1="1") for domain round-trips.
    fn undo_fixture_model(dir: &Path, title: &str) -> String {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        spreadsheet_model::create_model(
            dir,
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: title.to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["Metric".to_string(), "1".to_string()]],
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

    #[test]
    fn undo_redo_pseudo_ops_round_trip_with_run_actor_attribution() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = undo_fixture_model(dir.path(), "Undo model");

        // Apply an edit through the parsed tool surface.
        let parsed = parse_apply_input(&json!({
            "modelId": model_id,
            "operations": [{"type": "set_cell", "sheet": "Sheet1", "cell": "B1", "value": 2}]
        }))
        .unwrap();
        crate::spreadsheet::apply_operations(&model_id, "agent-run-7", parsed.into_operations())
            .unwrap();

        // The pseudo-ops parse BEFORE serde (they are not ledger op
        // variants), casing-normalized like every other type.
        for raw in ["undo", "UNDO", "Undo"] {
            let parsed = parse_apply_input(&json!({
                "modelId": model_id,
                "operations": [{"type": raw}]
            }))
            .unwrap_or_else(|error| panic!("'{raw}' must parse: {error}"));
            assert!(matches!(parsed.action, SpreadsheetApplyAction::Undo));
        }

        // The domain undo the tool routes to reverts the edit, attributed
        // to the run's actor instead of the UI's hardcoded "user".
        let outcome = crate::spreadsheet::undo_as(&model_id, "agent-run-7").unwrap();
        assert_eq!(outcome.actor, "agent-run-7");
        assert_eq!(outcome.sheets[0].cells[0].v, "1", "undo restores B1");

        let parsed = parse_apply_input(&json!({
            "modelId": model_id,
            "operations": [{"type": "redo"}]
        }))
        .unwrap();
        assert!(matches!(parsed.action, SpreadsheetApplyAction::Redo));
        let outcome = crate::spreadsheet::redo_as(&model_id, "agent-run-7").unwrap();
        assert_eq!(outcome.actor, "agent-run-7");
        assert_eq!(outcome.sheets[0].cells[0].v, "2", "redo re-applies B1");

        crate::spreadsheet::evict_session(&model_id);
    }

    /// One tool call the way `execute` runs it, minus the grid events.
    fn apply_call(model_id: &str, operations: Value) -> AppliedCall {
        let SpreadsheetApplyInput {
            model_id,
            action,
            autofits,
        } = parse_apply_input(&json!({ "modelId": model_id, "operations": operations }))
            .expect("call parses");
        let SpreadsheetApplyAction::Apply(operations) = action else {
            panic!("expected an operation batch");
        };
        apply_batch_then_autofit(
            &model_id,
            "agent-run-7",
            operations,
            &autofits,
            &crate::spreadsheet::operation::SpreadsheetOperationContext::default(),
        )
        .expect("operation batch applies")
    }

    fn overflow_messages(model_id: &str, range: &str) -> Vec<String> {
        let mut request = crate::storage::spreadsheet_inspect::InspectRequest::new(model_id);
        request.range = Some(range.to_string());
        request.include_charts = false;
        crate::storage::spreadsheet_inspect::inspect_model(&request)
            .expect("inspects")
            .problems
            .into_iter()
            .filter(|problem| problem.kind == "overflow")
            .map(|problem| problem.message)
            .collect()
    }

    /// Committed custom width of a column on the first sheet; `None` = default.
    fn custom_width(model_id: &str, col: u32) -> Option<f64> {
        crate::storage::spreadsheet_grid::fetch_range(model_id, 0, 1, 1, 1, 1)
            .expect("fetch widths")
            .col_widths
            .iter()
            .find(|width| width.c == col)
            .map(|width| width.w)
    }

    #[test]
    fn autofit_columns_then_inspect_reports_no_overflow() {
        // The production failure: adjacent headers (no empty neighbour to
        // spill into) in 89px columns, widened by guesswork, shipped clipped.
        let dir = tempfile::tempdir().unwrap();
        let model_id = undo_fixture_model(dir.path(), "Autofit model");
        let narrow = |col: &str| json!({"type": "set_column_width", "sheet_name": "Sheet1", "col": col, "width": 12});
        apply_call(
            &model_id,
            json!([
                {"type": "set_cells", "sheet_name": "Sheet1", "cells": [
                    {"cell_ref": "A3", "value": "Reporting segment name"},
                    {"cell_ref": "B3", "value": "Net revenue after returns"},
                    // Combining accents: two code points per letter. The
                    // checker counts code points, so the measurement must too.
                    {"cell_ref": "C3", "value": "Re\u{301}sume\u{301} des cou\u{302}ts \u{20ac}"},
                    // Display text, not the stored number: "$1,234,567.89".
                    {"cell_ref": "D3", "value": 1234567.891, "number_format": "$#,##0.00"},
                    {"cell_ref": "E3", "value": "x"},
                    {"cell_ref": "F3", "value": "n".repeat(120)},
                    {"cell_ref": "G3", "value": "end"}
                ]},
                {"type": "set_cell_styles", "sheet_name": "Sheet1", "styles": [
                    {"range": "A3:G3", "bold": true, "border": {"edges": "outline", "style": "medium"}}
                ]},
                narrow("A"), narrow("B"), narrow("C"), narrow("D"),
                {"type": "set_column_width", "sheet_name": "Sheet1", "col": "E", "width": 40}
            ]),
        );
        // The range outline lands on the grid as ONE box around A3:G3.
        let header = crate::storage::spreadsheet_grid::fetch_range(&model_id, 0, 3, 3, 1, 7)
            .expect("fetch header row");
        let drawn_edges = |col: u32| {
            let cell = header.cells.iter().find(|cell| cell.c == col).unwrap();
            let style = cell.st.as_ref().expect("header cell is styled");
            assert_eq!(style.b, Some(true));
            let border = style.bd.as_ref().expect("header cell is bordered");
            [&border.t, &border.b, &border.l, &border.r].map(Option::is_some)
        };
        assert_eq!(
            drawn_edges(1),
            [true, true, true, false],
            "A3: top, bottom, left"
        );
        assert_eq!(
            drawn_edges(4),
            [true, true, false, false],
            "D3: top, bottom only"
        );
        assert_eq!(
            drawn_edges(7),
            [true, true, false, true],
            "G3: top, bottom, right"
        );

        let before = overflow_messages(&model_id, "A3:E3");
        assert_eq!(before.len(), 4, "A3:D3 start clipped: {before:?}");
        assert!(
            before.iter().any(|message| message.contains("A3 text")
                && message.ends_with("is clipped in a 89px column; use autofit_columns.")),
            "clipped text must name the fix: {before:?}"
        );

        let applied = apply_call(
            &model_id,
            json!([{"type": "autofit_columns", "sheet_name": "Sheet1", "columns": "A:G"}]),
        );
        assert!(
            applied.batch.is_none(),
            "an autofit-only call has no operation batch"
        );
        assert_eq!(
            applied
                .autofit_outcome()
                .expect("widths applied")
                .column_widths
                .len(),
            7
        );
        // The widths are reported once, under `autofit`, with their unit
        // (set_column_width INPUT is character units; echoing px would be ~7x).
        let value = applied.result_value(&model_id).unwrap();
        assert_eq!(value["modelId"], json!(model_id));
        assert!(value.get("columnWidths").is_none(), "{value}");
        assert_eq!(
            value["autofit"]["columnWidths"].as_array().unwrap().len(),
            7
        );
        assert_eq!(value["autofit"]["widthUnit"], json!("px"));

        let after = overflow_messages(&model_id, "A3:E3");
        assert!(
            after.is_empty(),
            "autofit then inspect must agree: {after:?}"
        );
        // Tight fits: 22 glyphs -> ceil(158.4) + 26 chrome; and C3's 21 code
        // points (18 graphemes, 26 bytes) -> ceil(151.2) + 26.
        assert_eq!(custom_width(&model_id, 1), Some(185.0));
        assert_eq!(custom_width(&model_id, 3), Some(178.0));
        // A wide column shrinks to its content but never under the minimum
        // ("x" alone would be 34px).
        assert_eq!(custom_width(&model_id, 5), Some(40.0));
        // A paragraph stops at the ceiling; it stays clipped, and the message
        // no longer advises the autofit that cannot help.
        assert_eq!(custom_width(&model_id, 6), Some(600.0));
        let capped = overflow_messages(&model_id, "F3:F3");
        assert_eq!(capped.len(), 1);
        assert!(!capped[0].contains("autofit_columns"), "{capped:?}");

        // Fitting again changes nothing, appends nothing, and says so.
        let batches = spreadsheet_model::list_change_batches(&model_id)
            .unwrap()
            .len();
        let again = apply_call(
            &model_id,
            json!([{"type": "autofit_columns", "sheet_name": "Sheet1", "columns": "A:G"}]),
        );
        assert!(again.outcomes().next().is_none());
        let value = again.result_value(&model_id).unwrap();
        assert_eq!(value["autofit"]["columnWidths"], json!([]));
        // The same answer covers a span with no text, so it must not claim
        // that anything was fitted.
        assert!(value["autofit"]["note"]
            .as_str()
            .unwrap()
            .contains("is empty or already fits"));
        assert_eq!(
            spreadsheet_model::list_change_batches(&model_id)
                .unwrap()
                .len(),
            batches
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn autofit_in_the_same_call_measures_the_new_text_and_lands_as_plain_widths() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = undo_fixture_model(dir.path(), "Autofit ordering");
        // A1 holds "Metric" (6 glyphs -> 70px). The call rewrites it to 41
        // glyphs and autofits: the width must be for the NEW text.
        let header = "Net revenue after returns and allowances.";
        assert_eq!(header.chars().count(), 41);
        let applied = apply_call(
            &model_id,
            json!([
                {"type": "set_cell", "sheet": "Sheet1", "cell": "A1", "value": header},
                {"type": "autofit_columns", "sheet_name": "Sheet1", "columns": "A"}
            ]),
        );
        // ceil(41 * 7.2) + 26 chrome.
        assert_eq!(custom_width(&model_id, 1), Some(322.0));
        assert!(overflow_messages(&model_id, "A1:B1").is_empty());

        // The operation batch stays the top-level result (errorTriage and
        // assertions sit where the model already looks); autofit rides beside.
        let value = applied.result_value(&model_id).unwrap();
        let batch = applied.batch.as_ref().expect("operation batch");
        assert_eq!(value["sequence"], json!(batch.sequence));
        assert_eq!(value["changedCellCount"], json!(1));
        assert_eq!(
            value["autofit"]["columnWidths"],
            json!([{"sheetName": "Sheet1", "col": 1, "width": 322.0}])
        );
        assert!(value["autofit"]["sequence"].as_i64().unwrap() > batch.sequence);
        assert_eq!(applied.outcomes().count(), 2, "both batches reach the grid");

        // The ledger only ever sees the existing vocabulary: every recorded
        // batch deserializes as SpreadsheetModelOperation, and the autofit
        // batch is plain SetColumnWidth.
        let batches = spreadsheet_model::list_change_batches(&model_id).unwrap();
        let recorded = &batches.last().expect("autofit batch").operations;
        assert!(
            matches!(
                recorded.as_slice(),
                [SpreadsheetModelOperation::SetColumnWidth { col: 1, width, .. }] if *width == 322.0
            ),
            "autofit must lower to SetColumnWidth: {recorded:?}"
        );

        // Its own undo step: the widths revert, the header edit stays.
        crate::spreadsheet::undo_as(&model_id, "agent-run-7").unwrap();
        assert_eq!(
            custom_width(&model_id, 1),
            None,
            "undo restores the prior width"
        );
        let cell = |model_id: &str| {
            crate::storage::spreadsheet_grid::fetch_range(model_id, 0, 1, 1, 1, 1)
                .unwrap()
                .cells[0]
                .v
                .clone()
        };
        assert_eq!(cell(&model_id), header);
        crate::spreadsheet::undo_as(&model_id, "agent-run-7").unwrap();
        assert_eq!(cell(&model_id), "Metric");
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn a_failed_autofit_reports_the_batch_it_followed_as_applied() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = undo_fixture_model(dir.path(), "Autofit failure");
        let applied = apply_call(
            &model_id,
            json!([
                {"type": "set_cell", "sheet": "Sheet1", "cell": "B1", "value": 2},
                {"type": "autofit_columns", "sheet_name": "No such sheet", "columns": "A:B"}
            ]),
        );
        // The committed batch must still reach the grid...
        assert_eq!(applied.outcomes().count(), 1);
        // ...and the run: retain the committed batch as success with the
        // autofit failure beside it. A facade whose later export fails
        // separately acknowledges committed mutations through failure effects.
        let value = applied
            .result_value(&model_id)
            .expect("a committed batch is a success");
        assert_eq!(
            value["sequence"],
            json!(applied.batch.as_ref().unwrap().sequence)
        );
        assert_eq!(value["changedCellCount"], json!(1));
        let error = value["autofit"]["error"].as_str().expect("autofit error");
        assert!(
            error.contains("WERE applied; resend only autofit_columns")
                && error.contains("Sheet 'No such sheet' not found. This model has: Sheet1."),
            "{error}"
        );

        // With nothing committed before it, a failed autofit is a plain error.
        let alone = apply_call(
            &model_id,
            json!([{"type": "autofit_columns", "sheet_name": "No such sheet", "columns": "A:B"}]),
        );
        assert!(alone.outcomes().next().is_none());
        let error = alone.result_value(&model_id).unwrap_err();
        assert!(
            error.starts_with("Sheet 'No such sheet' not found"),
            "{error}"
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn edit_receipt_summarizes_a_185_cell_batch_without_the_cell_delta() {
        use receipt_fixtures::{block, outcome};
        // The production shape: 185 changed cells across three sheets.
        let outcome = outcome(vec![
            block("Inputs", 2..=21, 2..=6, 0),
            block("Model", 5..=14, 1..=7, 30),
            block("Summary", 3..=3, 27..=41, 15),
        ]);
        assert_eq!(outcome.changed_cell_count, 185);

        let receipt = edit_receipt(&outcome);
        assert_eq!(receipt["modelId"], json!("sheet_model_123"));
        assert_eq!(receipt["sequence"], json!(12));
        assert_eq!(receipt["snapshotId"], json!("snapshot_12"));
        assert_eq!(receipt["changedCellCount"], json!(185));
        assert_eq!(receipt["sheetNames"], json!(["Inputs", "Model", "Summary"]));
        assert_eq!(
            receipt["sheets"],
            json!([
                {"sheetName": "Inputs", "changedRange": "B2:F21", "changedCells": 100, "formulaCells": 0},
                {"sheetName": "Model", "changedRange": "A5:G14", "changedCells": 70, "formulaCells": 30},
                {"sheetName": "Summary", "changedRange": "AA3:AO3", "changedCells": 15, "formulaCells": 15},
            ])
        );
        let note = receipt["note"].as_str().expect("read-back note");
        assert!(
            note.contains("inspect")
                && note.contains("cell_range")
                && note.contains("changedRange"),
            "{note}"
        );
        assert!(!note.contains("spec_json"), "no chart changed: {note}");

        // No per-cell payload and none of the grid-only fields.
        for sheet in receipt["sheets"].as_array().unwrap() {
            assert!(
                sheet
                    .as_object()
                    .unwrap()
                    .values()
                    .all(|value| !value.is_array()),
                "a sheet line must not carry a cell list: {sheet}"
            );
        }
        for grid_only in [
            "actor",
            "refetch",
            "sheetTabColors",
            "sheetFreezePanes",
            "columnWidths",
            "rowHeights",
        ] {
            assert!(receipt.get(grid_only).is_none(), "{grid_only} is grid-only");
        }

        // ToolResult::ok pretty-prints, so that is the size the model pays for.
        let text = serde_json::to_string_pretty(&receipt).unwrap();
        let grid_delta = serde_json::to_string_pretty(&outcome).unwrap();
        assert!(!text.contains("\"raw\""), "{text}");
        assert!(
            text.len() < 1_500,
            "receipt is {} bytes: {text}",
            text.len()
        );
        assert!(
            grid_delta.len() > 20 * text.len(),
            "the grid delta it replaces is {} bytes",
            grid_delta.len()
        );
    }

    #[test]
    fn edit_receipt_bounds_a_ragged_cell_list_in_any_order() {
        use receipt_fixtures::{block, outcome};
        // Three scattered cells, listed bottom-up: A4, B3, D2. Neither the
        // first nor the last is a corner of the rectangle that holds them.
        let mut sheet = block("Model", 2..=4, 1..=4, 0);
        sheet
            .cells
            .retain(|cell| matches!((cell.r, cell.c), (4, 1) | (3, 2) | (2, 4)));
        sheet.cells.reverse();
        assert_eq!((sheet.cells[0].r, sheet.cells[0].c), (4, 1));
        let receipt = edit_receipt(&outcome(vec![sheet]));
        assert_eq!(
            receipt["sheets"],
            json!([{"sheetName": "Model", "changedRange": "A2:D4", "changedCells": 3, "formulaCells": 0}])
        );
    }

    #[test]
    fn edit_receipt_passes_error_triage_and_assertions_through_verbatim() {
        use receipt_fixtures::{block, broken_outcome, outcome};
        let broken = broken_outcome(vec![block("Model", 4..=4, 2..=2, 1)]);
        let wire = serde_json::to_value(&broken).unwrap();
        let receipt = edit_receipt(&broken);
        assert_eq!(receipt["assertions"], wire["assertions"]);
        assert_eq!(receipt["errorTriage"], wire["errorTriage"]);
        assert_eq!(receipt["errorTriage"]["new"][0]["error"], json!("#DIV/0!"));
        // A lone changed cell is a cell, not a degenerate range.
        assert_eq!(receipt["sheets"][0]["changedRange"], json!("B4"));

        // Clean batch: the taught `assertions` array is there and empty;
        // an absent errorTriage keeps meaning "scanned clean".
        let clean = edit_receipt(&outcome(vec![block("Model", 4..=4, 2..=2, 0)]));
        assert_eq!(clean["assertions"], json!([]));
        assert!(clean.get("errorTriage").is_none(), "{clean}");
    }

    #[test]
    fn edit_receipt_stays_well_formed_when_the_outcome_lists_no_cells() {
        use receipt_fixtures::{column_width, outcome};
        // Past REFETCH_CELL_LIMIT the outcome drops its cell list.
        let mut refetch = outcome(Vec::new());
        refetch.refetch = true;
        refetch.changed_cell_count = crate::spreadsheet::REFETCH_CELL_LIMIT + 1;
        refetch.sheet_names = vec!["Sheet1".to_string()];
        let receipt = edit_receipt(&refetch);
        assert_eq!(receipt["modelId"], json!("sheet_model_123"));
        assert_eq!(receipt["sequence"], json!(12));
        assert_eq!(
            receipt["changedCellCount"],
            json!(crate::spreadsheet::REFETCH_CELL_LIMIT + 1)
        );
        assert_eq!(receipt["sheetNames"], json!(["Sheet1"]));
        assert_eq!(receipt["sheets"], json!([]));
        let note = receipt["note"].as_str().expect("read-back note");
        assert!(
            note.contains("no changedRange") && note.contains("cell_range"),
            "{note}"
        );

        // A batch that changed no cells has nothing to read back; its width
        // changes are counted, not echoed (the call itself named them).
        let mut widths_only = outcome(Vec::new());
        widths_only.column_widths = vec![column_width("Sheet1", 1), column_width("Sheet1", 2)];
        let receipt = edit_receipt(&widths_only);
        assert!(receipt.get("note").is_none(), "{receipt}");
        assert_eq!(receipt["columnWidthsChanged"], json!(2));
        assert!(receipt.get("columnWidths").is_none(), "{receipt}");
        assert!(receipt.get("rowHeightsChanged").is_none(), "{receipt}");

        // Row heights the same way: a set_row_height over many rows must not
        // bring a per-row list back into the result.
        let mut heights_only = outcome(Vec::new());
        heights_only.row_heights = (1..=3)
            .map(|row| crate::spreadsheet::SpreadsheetUpdatedRowHeight {
                sheet_name: "Sheet1".to_string(),
                row,
                height: Some(30.0),
            })
            .collect();
        let receipt = edit_receipt(&heights_only);
        assert_eq!(receipt["rowHeightsChanged"], json!(3));
        assert!(receipt.get("rowHeights").is_none(), "{receipt}");
        assert!(receipt.get("columnWidthsChanged").is_none(), "{receipt}");
    }

    #[test]
    fn a_real_batch_returns_a_receipt_while_the_grid_still_gets_every_cell() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = undo_fixture_model(dir.path(), "Receipt model");
        let applied = apply_call(
            &model_id,
            json!([
                {"type": "set_cells", "sheet_name": "Sheet1", "cells": [
                    {"cell_ref": "B2", "value": 10},
                    {"cell_ref": "B3", "value": 20},
                    {"cell_ref": "D4", "formula": "=B2+B3"}
                ]},
                {"type": "add_chart", "sheet_name": "Sheet1", "anchor_cell": "F2", "spec": {
                    "kind": "column",
                    "title": "Totals",
                    "series": [{"name": "Value", "values": "Sheet1!$B$2:$B$3"}]
                }}
            ]),
        );

        // `execute` emits `outcomes()` to the grid: still the full patch.
        let grid: Vec<_> = applied.outcomes().collect();
        assert_eq!(grid.len(), 1);
        assert_eq!(grid[0].sheets[0].cells.len(), 3);
        let grid_wire = serde_json::to_value(grid[0]).unwrap();
        assert!(grid_wire["sheets"][0]["cells"][0].get("v").is_some());
        assert!(grid_wire.get("sheetTabColors").is_some());
        let chart = &grid[0].charts.as_ref().expect("chart list")[0];

        let value = applied.result_value(&model_id).unwrap();
        assert_eq!(value["modelId"], json!(model_id));
        assert_eq!(value["sequence"], json!(grid[0].sequence));
        assert_eq!(value["snapshotId"], json!(grid[0].snapshot_id));
        assert_eq!(value["changedCellCount"], json!(grid[0].changed_cell_count));
        assert_eq!(
            value["sheets"],
            json!([{"sheetName": "Sheet1", "changedRange": "B2:D4", "changedCells": 3, "formulaCells": 1}])
        );
        // The chart id is what update_chart/delete_chart take; the spec the
        // model just wrote is not echoed back.
        assert_eq!(
            value["charts"],
            json!([{
                "id": chart.id,
                "sheetName": "Sheet1",
                "anchorCell": "F2",
                "kind": "column",
                "title": "Totals"
            }])
        );
        // update_chart replaces the whole spec, so the note says where it is.
        let note = value["note"].as_str().expect("note");
        assert!(
            note.contains("cell_range") && note.contains("spec_json FROM charts"),
            "{note}"
        );
        apply_call(
            &model_id,
            json!([{"type": "delete_chart", "chart_id": value["charts"][0]["id"]}]),
        );

        // Undo/redo return the same outcome type through the same path.
        let undone = AppliedCall::batch(
            crate::spreadsheet::undo_as(&model_id, "agent-run-7").expect("undo delete_chart"),
        );
        assert!(undone.batch.as_ref().unwrap().charts.is_some());
        let value = undone.result_value(&model_id).unwrap();
        assert_eq!(value["charts"][0]["id"], json!(chart.id));
        assert!(value["charts"][0].get("spec").is_none(), "{value}");
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn undo_mixed_into_a_batch_teaches_the_single_op_rule() {
        let error = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [
                {"type": "set_cell", "sheet": "Sheet1", "cell": "B2", "value": 1},
                {"type": "undo"}
            ]
        }))
        .unwrap_err();
        assert!(
            error.contains("must be the only operation"),
            "teaches the rule: {error}"
        );
        assert!(
            error.contains(r#"{"type":"undo"}"#),
            "shows the lone-op call shape: {error}"
        );
        // Position-independent: a leading redo in a batch fails the same way.
        let error = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [
                {"type": "redo"},
                {"type": "set_cell", "sheet": "Sheet1", "cell": "B2", "value": 1}
            ]
        }))
        .unwrap_err();
        assert!(
            error.contains("must be the only operation"),
            "teaches the rule: {error}"
        );
    }

    #[test]
    fn chart_color_and_undo_teaching_is_present() {
        assert!(
            OPERATIONS_GUIDANCE.contains("point_colors")
                && OPERATIONS_GUIDANCE.contains("undo/redo must be the sole operation")
        );
        assert!(OPERATIONS_GUIDANCE.contains("x_axis is always the category axis"));
        assert!(OPERATIONS_GUIDANCE.contains("value label and num_format go on y_axis"));
        assert!(
            apply_operation_type_names().contains(&"undo")
                && apply_operation_type_names().contains(&"redo"),
            "known-types teaching must list the pseudo-ops"
        );
        assert_eq!(normalize_operation_type("UNDO"), Some("undo"));
        assert_eq!(normalize_operation_type("Redo"), Some("redo"));
        // The query schema teaches the chart id column and what it keys.
        assert!(
            QUERY_SCHEMA_SUMMARY.contains("charts(id,")
                && QUERY_SCHEMA_SUMMARY.contains("reference as chart_id"),
            "query summary must teach charts.id: {QUERY_SCHEMA_SUMMARY}"
        );
        // The taught point_colors example shape parses.
        let parsed = parse_apply_input(&json!({
            "modelId": "m1",
            "operations": [{
                "type": "add_chart", "sheet_name": "Sheet1", "anchor_cell": "H2",
                "spec": {"kind": "column", "categories": "Sheet1!$A$2:$A$4",
                         "series": [{"name": "Revenue", "values": "Sheet1!$B$2:$B$4",
                                     "point_colors": ["#000000", "#DD0000", "#FFCC00"]}]}
            }]
        }))
        .expect("point_colors add_chart parses");
        match &parsed.operations()[0] {
            SpreadsheetModelOperation::AddChart { spec, .. } => assert_eq!(
                spec.series[0].point_colors,
                Some(vec![
                    Some("#000000".to_string()),
                    Some("#DD0000".to_string()),
                    Some("#FFCC00".to_string())
                ])
            ),
            other => panic!("expected AddChart, got {other:?}"),
        }
    }

    #[test]
    fn snapshot_restore_evicts_the_live_engine_session() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = undo_fixture_model(dir.path(), "Restore model");

        let apply = |value: i64| {
            crate::spreadsheet::apply_operations(
                &model_id,
                "agent",
                vec![SpreadsheetModelOperation::SetCell {
                    sheet: "Sheet1".to_string(),
                    cell: "B1".to_string(),
                    value: Some(json!(value)),
                    formula: None,
                }],
            )
            .unwrap()
        };
        let first = apply(2);
        let second = apply(3);
        assert_eq!(
            crate::spreadsheet::undo_state(&model_id),
            (true, false),
            "session is hot with undo history"
        );

        // Restore to the first batch's snapshot through the tool's core
        // (the tool itself only adds the AppHandle emit around this).
        let (_result, refetch_outcome) = restore_model_and_refetch(
            &model_id,
            Some(&first.snapshot_id.clone().expect("batch snapshot")),
        )
        .expect("restore failed");

        // FINDING regression: the restore must hand the tool a refetch
        // event — without it, open grids render pre-restore data
        // indefinitely. `refetch: true`, the restored sheet list, the chart
        // list, and a sequence the grid's monotonic gate admits.
        assert!(refetch_outcome.refetch, "restore event must force refetch");
        assert_eq!(refetch_outcome.sheet_names, vec!["Sheet1".to_string()]);
        assert!(
            refetch_outcome.charts.is_some(),
            "chart list rides along so chart views re-render"
        );
        assert!(
            refetch_outcome.sequence >= second.sequence,
            "sequence {} must not be below the last live batch {} or the grid drops the event's sheet list",
            refetch_outcome.sequence,
            second.sequence
        );
        let payload = crate::spreadsheet::cells_updated_payload(&refetch_outcome);
        assert_eq!(payload["refetch"], json!(true));
        assert_eq!(payload["modelId"], json!(model_id.clone()));

        // The stale session (engine B1=3, mirrors, undo stack) is gone...
        assert_eq!(
            crate::spreadsheet::undo_state(&model_id),
            (false, false),
            "restore must evict the live session"
        );
        // ...and the next batch computes against the RESTORED state: a
        // formula on B1 sees 2, not the pre-restore 3.
        let outcome = crate::spreadsheet::apply_operations(
            &model_id,
            "agent",
            vec![SpreadsheetModelOperation::SetCell {
                sheet: "Sheet1".to_string(),
                cell: "C1".to_string(),
                value: None,
                formula: Some("=B1*10".to_string()),
            }],
        )
        .unwrap();
        let c1 = outcome.sheets[0]
            .cells
            .iter()
            .find(|cell| (cell.r, cell.c) == (1, 3))
            .expect("C1 in the outcome");
        assert_eq!(c1.v, "20", "engine rehydrated from the restored projection");

        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn apply_example_in_errors_is_itself_a_valid_call() {
        // The example we teach must parse, or the tool teaches a lie.
        let example: Value = serde_json::from_str(APPLY_EXAMPLE).expect("example is valid JSON");
        // It is a facade call: no internal model id for the model to copy.
        assert!(!APPLY_EXAMPLE.contains("modelId"), "{APPLY_EXAMPLE}");
        assert!(example["target"].is_string(), "{APPLY_EXAMPLE}");
        // The facade binds the model id and delegates the operations.
        let call = json!({"modelId": "m1", "operations": example["operations"].clone()});
        let parsed = parse_apply_input(&call).expect("taught example must validate");
        assert!(matches!(
            parsed.operations()[0],
            SpreadsheetModelOperation::SetCells { .. }
        ));
    }

    #[test]
    fn query_schema_summary_matches_the_real_duckdb_schema() {
        // Validate the actual initialized schema, including append-only
        // ALTERs. Searching CREATE text misses migrated columns and can
        // accidentally accept column-name substrings.
        let conn = duckdb::Connection::open_in_memory().unwrap();
        crate::storage::spreadsheet_model::apply_duckdb_schema(&conn).unwrap();
        let tables_text = QUERY_SCHEMA_SUMMARY
            .split("Example:")
            .next()
            .expect("summary has a table section")
            .trim_start_matches("Tables:");
        let mut taught_tables = 0;
        for segment in tables_text.split(';') {
            let segment = segment.trim().trim_end_matches('.');
            let (table, columns) = segment
                .split_once('(')
                .unwrap_or_else(|| panic!("unparseable summary segment: {segment}"));
            let table = table.trim();
            taught_tables += 1;
            let actual_columns: std::collections::BTreeSet<String> = conn
                .prepare(
                    "SELECT column_name FROM information_schema.columns
                     WHERE table_schema = 'main' AND table_name = ?1",
                )
                .unwrap()
                .query_map(duckdb::params![table], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(
                !actual_columns.is_empty(),
                "summary names unknown table '{table}'"
            );
            let taught: std::collections::BTreeSet<&str> = columns
                .trim_end_matches(')')
                .split(',')
                .map(str::trim)
                .collect();
            for column in &taught {
                assert!(
                    actual_columns.contains(*column),
                    "summary teaches unknown column {table}.{column}"
                );
            }
            // cells is the table models query most: teach every column a
            // model can use (value_type was missing).
            if table == "cells" {
                for column in &actual_columns {
                    assert!(
                        column == "id"
                            || column == "updated_at"
                            || taught.contains(column.as_str()),
                        "summary omits cells.{column}"
                    );
                }
            }
        }
        assert!(taught_tables >= 12, "summary should list the model tables");
        assert!(QUERY_SCHEMA_SUMMARY.contains("There is no value column"));
    }

    // parse_export_input mirrors parse_apply_input: the whole 0ms
    // validation surface of spreadsheet_model_export.

    #[test]
    fn export_defaults_model_id_from_the_run_scope() {
        let parsed = parse_export_input(&json!({}), Some("model-9")).expect("scope should default");
        assert_eq!(parsed.model_id, "model-9");
        assert_eq!(parsed.format, "xlsx");
        assert!(parsed.path.is_none(), "path stays unset for defaulting");
    }

    #[test]
    fn export_explicit_model_id_wins_over_scope_and_accepts_snake_case() {
        let parsed = parse_export_input(&json!({"model_id": "model-2"}), Some("model-9"))
            .expect("explicit id should parse");
        assert_eq!(parsed.model_id, "model-2");
    }

    #[test]
    fn export_without_model_id_or_scope_teaches_the_call_shape() {
        let error = parse_export_input(&json!({"path": "out.xlsx"}), None).unwrap_err();
        assert!(error.contains("modelId"), "names the field: {error}");
        assert!(
            error.contains(EXPORT_EXAMPLE),
            "shows the example call: {error}"
        );
        assert!(
            error.contains("'export.path' is optional"),
            "teaches the path default: {error}"
        );
    }

    #[test]
    fn export_reports_every_problem_at_once() {
        let error = parse_export_input(&json!({"format": "txt"}), None).unwrap_err();
        assert!(error.contains("modelId"), "names modelId: {error}");
        assert!(
            error.contains("'export.format' 'txt'"),
            "names format: {error}"
        );

        let scoped = parse_export_input(&json!({"format": "txt"}), Some("model-9")).unwrap_err();
        assert!(scoped.contains(EXPORT_EXAMPLE), "{scoped}");
        assert!(!scoped.contains("model-9"), "no internal id: {scoped}");
    }

    #[test]
    fn export_format_defaults_and_normalizes_case() {
        let parsed = parse_export_input(&json!({"modelId": "m1", "format": "CSV"}), None)
            .expect("uppercase format should normalize");
        assert_eq!(parsed.format, "csv");
    }

    #[test]
    fn pdf_export_requires_explicit_valid_selections_and_pdf_destination_before_import() {
        for export in [
            json!({"format":"pdf"}),
            json!({"format":"pdf", "selections":[]}),
            json!({"format":"pdf", "selections":[{"sheet":"Data", "range":"A1:B0"}]}),
            json!({"format":"pdf", "selections":[{"sheet":"Data", "ranges":"A1:B9"}]}),
            json!({"format":"pdf", "path":"source.xlsm", "selections":[{"sheet":"Data"}]}),
            json!({"format":"xlsx", "selections":[{"sheet":"Data"}]}),
        ] {
            assert!(parse_export_input(&export, Some("m1")).is_err(), "{export}");
        }
        let parsed = parse_export_input(&json!({"format":"PDF", "path":"report.PDF", "selections":[{"sheet":"Data", "range":"$A$1:$H$40"}]}), Some("m1")).unwrap();
        assert_eq!(parsed.format, "pdf");
        assert_eq!(parsed.selections.unwrap()[0].sheet, "Data");
    }

    #[test]
    #[ignore = "requires installed LibreOffice and bundled PDFium; run explicitly"]
    fn installed_libreoffice_exports_selected_workbook_print_areas() {
        use crate::spreadsheet::pdf_export::{prepare_print_copy, PdfSelection};
        let binary = super::super::office_support::office_binary()
            .expect("LibreOffice must be installed for the native selection gate");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        for (name, formula, cached) in [
            ("First", "=Dependency!A1*2", "42"),
            ("Second", "=First!B3*2", "84"),
        ] {
            let sheet = workbook.add_worksheet();
            sheet.set_name(name).unwrap();
            sheet
                .write_string(1, 0, format!("{name} selected heading"))
                .unwrap();
            sheet
                .write_formula(
                    2,
                    1,
                    rust_xlsxwriter::Formula::new(formula).set_result(cached),
                )
                .unwrap();
            sheet
                .write_string(7, 0, format!("{name} OUTSIDE PRINT RANGE"))
                .unwrap();
            // Hidden sheets with retained Print_Area still print in Calc;
            // the adapter must remove unselected scoped print names.
            sheet.set_print_area(0, 0, 7, 2).unwrap();
            sheet.set_repeat_rows(7, 7).unwrap();
        }
        workbook
            .add_worksheet()
            .set_name("Dependency")
            .unwrap()
            .write_number(0, 0, 21)
            .unwrap()
            .write_string(1, 0, "DEPENDENCY MUST NOT PRINT")
            .unwrap();
        workbook.save(&source).unwrap();
        // Excel-compatible sources may omit bookViews. Native conversion
        // then silently reveals sheet zero unless the adapter inserts it.
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&source).unwrap()).unwrap();
        let xml = crate::ooxml::zip_text(&mut archive, "xl/workbook.xml").unwrap();
        drop(archive);
        let xml = regex::Regex::new(r"(?s)<bookViews>.*?</bookViews>")
            .unwrap()
            .replace(&xml, "")
            .into_owned();
        crate::ooxml::rewrite_zip_with_replacements(
            &source,
            &source,
            BTreeMap::from([("xl/workbook.xml".into(), xml.into_bytes())]),
        )
        .unwrap();
        let original = std::fs::read(&source).unwrap();
        let one = dir.path().join("one/selected.xlsx");
        let both = dir.path().join("both/selected.xlsx");
        let select = |sheet: &str| PdfSelection {
            sheet: sheet.into(),
            range: Some("A2:C6".into()),
        };
        prepare_print_copy(&source, &one, &[select("Second")]).unwrap();
        let coverage =
            prepare_print_copy(&source, &both, &[select("Second"), select("First")]).unwrap();
        assert_eq!(
            coverage
                .iter()
                .map(|c| c.sheet.as_str())
                .collect::<Vec<_>>(),
            ["First", "Second"]
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (first, second) = runtime.block_on(async {
            tokio::join!(
                super::super::artifact_verify_tool::convert_office_to_pdf(
                    &one,
                    Some(dir.path()),
                    binary
                ),
                super::super::artifact_verify_tool::convert_office_to_pdf(
                    &both,
                    Some(dir.path()),
                    binary
                ),
            )
        });
        assert_eq!(first["status"], "rendered", "{first}");
        assert_eq!(second["status"], "rendered", "{second}");
        assert_ne!(
            first["path"], second["path"],
            "concurrent same-stem exports are isolated"
        );
        for (result, expected_pages, expected) in [
            (first, 1, vec!["Second selected heading", "84"]),
            (
                second,
                2,
                vec![
                    "First selected heading",
                    "42",
                    "Second selected heading",
                    "84",
                ],
            ),
        ] {
            let document = crate::glass_pdf::PdfDocument::open(
                std::fs::read(result["path"].as_str().unwrap()).unwrap(),
            )
            .unwrap();
            assert_eq!(document.page_count(), expected_pages);
            let text = document.plain_text().unwrap();
            for expected in expected {
                assert!(text.contains(expected), "{text:?}");
            }
            assert!(!text.contains("OUTSIDE PRINT RANGE"), "{text:?}");
            assert!(!text.contains("DEPENDENCY MUST NOT PRINT"), "{text:?}");
            if expected_pages == 1 {
                assert!(!text.contains("First selected heading"));
            } else {
                assert!(
                    text.find("First selected heading").unwrap()
                        < text.find("Second selected heading").unwrap()
                );
            }
            for page in 1..=expected_pages {
                assert!(!document.render_page(page, 600).unwrap().is_empty());
            }
        }
        assert_eq!(std::fs::read(&source).unwrap(), original);
    }

    #[test]
    fn rebuild_consent_refusal_names_the_loss_and_leaves_the_choice_to_the_user() {
        let message = rebuild_consent_refusal(&crate::spreadsheet::export::RebuildConsent {
            lost_features: vec!["2 charts".to_string(), "macros (VBA)".to_string()],
            dropped_parts: vec![
                "xl/charts/chart1.xml".to_string(),
                "xl/charts/chart2.xml".to_string(),
                "xl/vbaProject.bin".to_string(),
            ],
            overwrites_original: false,
            reason: "the in-place patch failed (cell sparklines)".to_string(),
        });
        assert!(
            message.contains("not include: 2 charts, macros (VBA)."),
            "{message}"
        );
        assert!(message.contains("Nothing was written"), "{message}");
        assert!(
            message.contains("\"confirmRebuild\": true is a destructive action that asks the user"),
            "{message}"
        );
    }

    /// The tool result carries kept anchors as typed data beside the
    /// message, in the shape agents read.
    #[test]
    fn export_result_carries_kept_anchors_as_typed_json() {
        let mut value = json!({ "message": "In-place export with kept anchors" });
        let kept = [crate::spreadsheet::KeptAnchorWarning {
            sheet: "Data".to_string(),
            anchor: crate::spreadsheet::KeptAnchor::ReferencingConditionalFormat,
            subject: "C2:C5".to_string(),
        }];
        add_receipt_facts(&mut value, &[], &kept);
        assert_eq!(
            value["keptAnchors"],
            json!([{
                "sheet": "Data",
                "anchor": "referencingConditionalFormat",
                "subject": "C2:C5"
            }])
        );
        assert!(value.get("droppedParts").is_none());
    }

    #[test]
    fn export_confirm_rebuild_defaults_false_and_accepts_both_casings() {
        let parsed = parse_export_input(&json!({"modelId": "m1"}), None).unwrap();
        assert!(!parsed.confirm_rebuild, "consent must be opt-in");
        let parsed =
            parse_export_input(&json!({"modelId": "m1", "confirmRebuild": true}), None).unwrap();
        assert!(parsed.confirm_rebuild);
        let parsed =
            parse_export_input(&json!({"modelId": "m1", "confirm_rebuild": true}), None).unwrap();
        assert!(
            parsed.confirm_rebuild,
            "snake_case is tolerated like model_id"
        );
    }

    #[test]
    fn export_formula_error_override_is_explicit_and_accepts_both_casings() {
        let parsed = parse_export_input(&json!({"modelId": "m1"}), None).unwrap();
        assert!(!parsed.allow_formula_errors);
        let parsed =
            parse_export_input(&json!({"modelId": "m1", "allowFormulaErrors": true}), None)
                .unwrap();
        assert!(parsed.allow_formula_errors);
        let parsed = parse_export_input(
            &json!({"modelId": "m1", "allow_formula_errors": true}),
            None,
        )
        .unwrap();
        assert!(parsed.allow_formula_errors);
    }

    #[test]
    fn export_preflight_permits_source_errors_but_blocks_new_and_changed_errors() {
        use crate::spreadsheet::operation::SpreadsheetOperationContext;
        use rust_xlsxwriter::{Formula, Workbook};
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source-errors.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        sheet
            .write_formula(0, 0, Formula::new("=1/0").set_result("#DIV/0!"))
            .unwrap();
        sheet
            .write_formula(
                0,
                1,
                Formula::new("=_FV(\"META\",\"Price\")").set_result("137.26"),
            )
            .unwrap();
        sheet.write_number(0, 2, 2.0).unwrap();
        sheet
            .write_formula(0, 3, Formula::new("=10/C1").set_result("5"))
            .unwrap();
        workbook.save(&source).unwrap();
        let created = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: dir.path(),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Source errors".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        let model = &created.model_id;
        let set = |cell: &str, value: Option<Value>, formula: Option<&str>| {
            crate::spreadsheet::apply_operations(
                model,
                "agent",
                vec![SpreadsheetModelOperation::SetCell {
                    sheet: "Model".into(),
                    cell: cell.into(),
                    value,
                    formula: formula.map(str::to_string),
                }],
            )
            .unwrap();
        };
        set("E1", Some(json!("unrelated")), None);
        let health = export_formula_health(model).unwrap();
        assert_eq!(health.new_error_count, 0, "{}", json!(health));
        assert_eq!(health.inherited_error_count, 1);
        assert_eq!(health.retained_calculation_limit_count, 1);
        set("C1", Some(json!(0)), None);
        let health = export_formula_health(model).unwrap();
        assert_eq!(health.new_error_count, 1, "{}", json!(health));
        assert_eq!(health.new_errors[0]["cell"], "D1");
        let message = export_blocked_message(&health);
        assert!(
            message.contains("1 formula errors are not proven inherited"),
            "{message}"
        );
        assert!(
            message.contains("export.allowFormulaErrors:true"),
            "{message}"
        );
        set("A1", None, Some("=2/0"));
        assert_eq!(export_formula_health(model).unwrap().new_error_count, 2);
        let retained = spreadsheet_model::model_source_package(model)
            .unwrap()
            .unwrap();
        std::fs::write(retained, b"changed externally").unwrap();
        assert!(export_formula_health(model)
            .err()
            .unwrap()
            .contains("no longer matches"));
        crate::spreadsheet::evict_session(model);
    }

    /// A structural batch (add/move/copy sheet) re-projects every cell, and
    /// untouched cells take the engine's printed formula, which drops unary
    /// plus and redundant parentheses. Source errors must stay inherited.
    #[test]
    fn export_preflight_keeps_source_errors_inherited_after_a_structural_batch() {
        use crate::spreadsheet::operation::SpreadsheetOperationContext;
        use rust_xlsxwriter::{Formula, Workbook};
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("structural-errors.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        sheet
            .write_formula(0, 0, Formula::new("=(1)/0").set_result("#DIV/0!"))
            .unwrap();
        sheet
            .write_formula(1, 0, Formula::new("=+1/0").set_result("#DIV/0!"))
            .unwrap();
        workbook.save(&source).unwrap();
        let created = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: dir.path(),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Structural errors".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        let model = &created.model_id;
        let health = export_formula_health(model).unwrap();
        assert_eq!(health.new_error_count, 0, "{}", json!(health));
        assert_eq!(health.inherited_error_count, 2, "{}", json!(health));
        crate::spreadsheet::apply_operations(
            model,
            "agent",
            vec![SpreadsheetModelOperation::AddSheet {
                name: "Notes".into(),
                index: None,
            }],
        )
        .unwrap();
        let health = export_formula_health(model).unwrap();
        assert_eq!(health.new_error_count, 0, "{}", json!(health));
        assert_eq!(health.inherited_error_count, 2, "{}", json!(health));
        crate::spreadsheet::evict_session(model);
    }

    #[test]
    fn export_preflight_allows_formula_text_after_edit_and_old_diagnostic_reopen() {
        use crate::spreadsheet::operation::SpreadsheetOperationContext;
        use calamine::{Data, Reader};
        use rust_xlsxwriter::{Formula, Workbook};
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        sheet
            .write_formula(3, 2, Formula::new("=NA()").set_result("#N/A"))
            .unwrap();
        sheet.write_number(2, 2, 5.0).unwrap();
        workbook.save(&source).unwrap();
        let created = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: dir.path(),
                path: &source,
                project_id: None,
                session_id: None,
                title: "Formula text guard".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        let model = &created.model_id;
        let set = |cell: &str, value: Option<Value>, formula: Option<&str>| {
            crate::spreadsheet::apply_operations(
                model,
                "agent",
                vec![SpreadsheetModelOperation::SetCell {
                    sheet: "Model".into(),
                    cell: cell.into(),
                    value,
                    formula: formula.map(str::to_string),
                }],
            )
            .unwrap();
        };
        set("A5", None, Some(r##"="#VALUE!""##));
        set("A7", None, Some(r##"=IF(C3=0,"#ERROR!","okay")"##));
        set("C3", Some(json!(0)), None);
        let health = export_formula_health(model).unwrap();
        assert_eq!(health.new_error_count, 0, "{}", json!(health));
        assert_eq!(health.inherited_error_count, 1);
        assert_eq!(health.retained_calculation_limit_count, 0);

        // Previous versions had no retained kind and could leave a spelling-
        // classified diagnostic behind. Reopening must backfill and rebuild it.
        spreadsheet_model::with_model_connection(model, |conn| {
            conn.execute("UPDATE cells SET value_type = NULL WHERE cell_ref = 'A5'", [])?;
            conn.execute("INSERT INTO diagnostics (id, model_id, sheet_id, cell_ref, severity, message, diagnostic_kind, created_at) SELECT 'legacy-text-error', model_id, sheet_id, cell_ref, 'error', 'A5 evaluates to #VALUE!', 'formula_error', '2026-10-03' FROM cells WHERE cell_ref = 'A5'", [])?;
            Ok(())
        }).unwrap();
        crate::spreadsheet::evict_session(model);
        crate::spreadsheet::warm_session(model).unwrap();
        let health = export_formula_health(model).unwrap();
        assert_eq!(health.new_error_count, 0, "{}", json!(health));
        assert_eq!(health.inherited_error_count, 1);
        assert_eq!(health.retained_calculation_limit_count, 0);

        let path = dir.path().join("formula-text-export.xlsx");
        crate::spreadsheet::export_model_xlsx(model, None, &path, false).unwrap();
        let mut exported = crate::spreadsheet::open_calamine_workbook(&path).unwrap();
        let values = exported.worksheet_range("Model").unwrap();
        assert_eq!(
            values.get_value((4, 0)),
            Some(&Data::String("#VALUE!".into()))
        );
        assert_eq!(
            values.get_value((6, 0)),
            Some(&Data::String("#ERROR!".into()))
        );
        assert_eq!(
            values.get_value((3, 2)),
            Some(&Data::Error(calamine::CellErrorType::NA))
        );
        set("B1", None, Some("=1/0"));
        let health = export_formula_health(model).unwrap();
        assert_eq!(
            health.new_error_count,
            1,
            "true new errors must still block: {}",
            json!(health)
        );
        assert_eq!(health.new_errors[0]["cell"], "B1");
        crate::spreadsheet::evict_session(model);
    }

    #[test]
    fn export_preflight_treats_text_cache_changing_to_same_spelling_error_as_new() {
        use crate::spreadsheet::operation::SpreadsheetOperationContext;
        use rust_xlsxwriter::{Formula, Workbook};
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let seed = dir.path().join("seed.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet().set_name("Model").unwrap();
        sheet.write_number(0, 1, 1.0).unwrap();
        // The retained source must contain t="str", even though this writer
        // infers an error cache from its spelling. Normalize that one cell.
        sheet
            .write_formula(
                0,
                0,
                Formula::new(r##"=IF(B1=1,"#DIV/0!",1/0)"##).set_result("#DIV/0!"),
            )
            .unwrap();
        workbook.save(&seed).unwrap();
        let xml = {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&seed).unwrap()).unwrap();
            crate::ooxml::zip_text(&mut archive, "xl/worksheets/sheet1.xml")
                .unwrap()
                .replace(r#"<c r="A1" t="e">"#, r#"<c r="A1" t="str">"#)
        };
        assert!(xml.contains(r#"<c r="A1" t="str">"#));
        crate::ooxml::rewrite_zip_with_replacements(
            &seed,
            &seed,
            BTreeMap::from([("xl/worksheets/sheet1.xml".into(), xml.into_bytes())]),
        )
        .unwrap();
        let created = crate::spreadsheet::import_spreadsheet_file_streaming(
            crate::spreadsheet::SpreadsheetFileImportRequest {
                model_root: dir.path(),
                path: &seed,
                project_id: None,
                session_id: None,
                title: "Same spelling".into(),
            },
            &SpreadsheetOperationContext::default(),
        )
        .unwrap()
        .unwrap();
        crate::spreadsheet::apply_operations(
            &created.model_id,
            "agent",
            vec![SpreadsheetModelOperation::SetCell {
                sheet: "Model".into(),
                cell: "B1".into(),
                value: Some(json!(0)),
                formula: None,
            }],
        )
        .unwrap();
        let health = export_formula_health(&created.model_id).unwrap();
        assert_eq!(health.new_error_count, 1, "{}", json!(health));
        assert_eq!(health.inherited_error_count, 0);
        assert_eq!(health.new_errors[0]["cell"], "A1");
        crate::spreadsheet::evict_session(&created.model_id);
    }

    #[test]
    fn typed_operation_schema_covers_the_public_parser_without_internal_ids() {
        let schema = operation_items_schema();
        let variants = schema["oneOf"].as_array().unwrap();
        let names: HashSet<_> = variants
            .iter()
            .map(|variant| variant["properties"]["type"]["enum"][0].as_str().unwrap())
            .collect();
        for name in apply_operation_type_names() {
            if name != "detach_source" {
                assert!(names.contains(name), "missing schema for {name}");
            }
        }
        assert!(!names.contains("detach_source"));
        let cells = variants
            .iter()
            .find(|variant| variant["properties"]["type"]["enum"][0] == "set_cells")
            .unwrap();
        assert_eq!(
            cells["properties"]["cells"]["items"]["required"],
            json!(["cell_ref"])
        );
        assert!(
            cells["properties"]["cells"]["items"]["properties"]["number_format"]["anyOf"]
                .is_array()
        );
        let chart = variants
            .iter()
            .find(|variant| variant["properties"]["type"]["enum"][0] == "add_chart")
            .unwrap();
        assert!(chart["properties"].get("chart_id").is_none());
        // Row/column indices are 1-based; schemars renders u32 as minimum 0.
        let variant = |name: &str| {
            variants
                .iter()
                .find(|variant| variant["properties"]["type"]["enum"][0] == name)
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        for (name, field) in [
            ("insert_rows", "row"),
            ("insert_rows", "count"),
            ("delete_cols", "col"),
            ("set_column_width", "col"),
            ("set_row_height", "row"),
            ("fill_down", "target_end_row"),
        ] {
            assert_eq!(
                variant(name)["properties"][field]["minimum"],
                json!(1),
                "{name}.{field}"
            );
        }
        // Sheet positions stay 0-based.
        assert_ne!(
            variant("add_sheet")["properties"]["index"]["minimum"],
            json!(1)
        );
    }

    /// Compaction strips schema annotations, not fields: attach_source and
    /// a chart spec have a field NAMED title, and attach_source requires
    /// it. Field docs stay stripped, so the guidance carries the one rule
    /// a stripped doc held (sheet positions are 0-based).
    #[test]
    fn operation_schema_compaction_keeps_fields_named_like_annotations() {
        fn every_required_field_is_declared(value: &Value, path: &str) {
            match value {
                Value::Object(object) => {
                    if let (Some(required), Some(properties)) = (
                        object.get("required").and_then(Value::as_array),
                        object.get("properties").and_then(Value::as_object),
                    ) {
                        for name in required.iter().filter_map(Value::as_str) {
                            assert!(
                                properties.contains_key(name),
                                "{path}: '{name}' is required but not declared"
                            );
                        }
                    }
                    for (key, nested) in object {
                        every_required_field_is_declared(nested, &format!("{path}/{key}"));
                    }
                }
                Value::Array(values) => {
                    for (index, nested) in values.iter().enumerate() {
                        every_required_field_is_declared(nested, &format!("{path}/{index}"));
                    }
                }
                _ => {}
            }
        }
        let schema = operation_items_schema();
        every_required_field_is_declared(&schema, "");
        let variants = schema["oneOf"].as_array().unwrap();
        let variant = |name: &str| {
            variants
                .iter()
                .find(|variant| variant["properties"]["type"]["enum"][0] == name)
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        assert_eq!(
            variant("attach_source")["properties"]["title"]["type"],
            json!("string")
        );
        let chart_spec = &variant("add_chart")["properties"]["spec"];
        assert!(
            chart_spec["properties"].get("title").is_some(),
            "{chart_spec}"
        );
        // Annotations are still stripped from field schemas.
        assert!(schema.get("$schema").is_none() && schema.get("title").is_none());
        assert!(
            variant("add_sheet")["properties"]["index"]
                .get("description")
                .is_none(),
            "field docs stay out of the schema"
        );
        assert!(
            OPERATIONS_GUIDANCE.contains("Sheet index positions are 0-based"),
            "{OPERATIONS_GUIDANCE}"
        );
    }

    /// The export refusal says blocked errors are "not proven inherited
    /// from the source" (an inherited error can be miscounted as new). The
    /// export schema and the xlsx skill must use the same term, or the model
    /// is told the blocked errors are all its own.
    #[test]
    fn export_texts_name_blocked_errors_as_the_refusal_does() {
        const TERM: &str = "not proven inherited from the source";
        let refusal = export_blocked_message(&ExportFormulaHealth::default());
        assert!(refusal.contains(TERM), "{refusal}");
        let schema = super::super::facades::spreadsheet_edit_parameters_schema();
        let export = schema["properties"]["export"]["description"]
            .as_str()
            .unwrap();
        let skill = include_str!("../../skills/xlsx.md");
        for (name, text) in [("export description", export), ("xlsx skill", skill)] {
            assert!(text.contains(TERM), "{name}: {text}");
            for stale in ["New or changed formula errors", "New/worsened"] {
                assert!(!text.contains(stale), "{name} still says '{stale}'");
            }
            // Verb first: "from the source block ..." reads as fill_down's
            // noun "source block".
            assert!(
                !text.contains("from the source block"),
                "{name} still reads 'the source block' as a noun"
            );
        }
        assert!(
            export.contains("Export refuses formula errors not proven inherited from the source"),
            "{export}"
        );
        assert!(
            skill.contains("refuses errors not proven inherited from the source"),
            "{skill}"
        );
    }

    #[test]
    fn export_preflight_catches_displayed_formula_errors() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = undo_fixture_model(dir.path(), "Export formula guard");
        crate::spreadsheet::apply_operations(
            &model_id,
            "agent",
            vec![SpreadsheetModelOperation::SetCell {
                sheet: "Sheet1".to_string(),
                cell: "C1".to_string(),
                value: None,
                formula: Some("=NOT_A_REAL_FUNCTION(B1)".to_string()),
            }],
        )
        .unwrap();
        let errors = export_formula_errors(&model_id).unwrap();
        assert_eq!(
            errors.total_matched.unwrap_or(errors.row_count as u64),
            1,
            "one failing cell must not be counted once per detection source"
        );
        assert!(
            errors
                .rows
                .iter()
                .any(|row| row.get(1) == Some(&json!("C1"))),
            "preflight must report the failing formula cell: {:?}",
            errors.rows
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    /// A General-with-literals code on a recalculated formula renders its
    /// value (the engine alone rendered #VALUE!), so the export preflight
    /// has no displayed formula error to report.
    #[test]
    fn general_with_literals_formula_is_not_a_displayed_formula_error() {
        use crate::spreadsheet::ops::{SpreadsheetCellEdit, SpreadsheetNumberFormat};
        let dir = tempfile::tempdir().unwrap();
        let model_id = undo_fixture_model(dir.path(), "Fiscal year label");
        crate::spreadsheet::apply_operations(
            &model_id,
            "agent",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Sheet1".to_string(),
                cells: vec![SpreadsheetCellEdit {
                    cached_value_type: None,
                    cell_ref: "C1".to_string(),
                    value: None,
                    formula: Some("=B1+2026".to_string()),
                    number_format: Some(SpreadsheetNumberFormat::Code("\"FY\"General".into())),
                }],
            }],
        )
        .unwrap();
        let display = spreadsheet_model::query_model(
            &model_id,
            "SELECT display_value FROM cells WHERE sheet_name = 'Sheet1' AND cell_ref = 'C1'",
            1,
        )
        .unwrap();
        assert_eq!(display.rows, vec![vec![json!("FY2027")]]);
        let errors = export_formula_errors(&model_id).unwrap();
        assert_eq!(
            errors.total_matched.unwrap_or(errors.row_count as u64),
            0,
            "{:?}",
            errors.rows
        );
        crate::spreadsheet::evict_session(&model_id);
    }

    #[test]
    fn export_preflight_separates_engine_failures_without_losing_total_coverage() {
        let dir = tempfile::tempdir().unwrap();
        let model_id = undo_fixture_model(dir.path(), "Export diagnostic categories");
        let mut operations = (10..35)
            .map(|row| SpreadsheetModelOperation::SetCell {
                sheet: "Sheet1".to_string(),
                cell: format!("A{row}"),
                value: None,
                formula: Some("=1/0".to_string()),
            })
            .collect::<Vec<_>>();
        operations.push(SpreadsheetModelOperation::SetCell {
            sheet: "Sheet1".to_string(),
            cell: "B1".to_string(),
            value: None,
            formula: Some("=NOPE((".to_string()),
        });
        crate::spreadsheet::apply_operations(&model_id, "agent", operations).unwrap();
        let errors = export_formula_errors(&model_id).unwrap();
        assert_eq!(errors.total_matched, Some(26));
        assert_eq!(errors.rows.len(), 20, "keep error samples bounded");
        assert!(
            errors.rows.iter().all(|row| row.get(4) == Some(&json!(1))),
            "engine count must cover all diagnostics, including rows beyond the sample: {:?}",
            errors.rows
        );
        assert!(errors.rows[0][2].as_str().unwrap().contains("#DIV/0!"));
        crate::spreadsheet::evict_session(&model_id);
    }

    // Explicit export paths must honor the model's true extension
    // (enforce_export_extension) and defaulted paths must never clobber
    // an existing file (uniquify_export_path).

    #[test]
    fn explicit_export_path_keeps_its_name_when_extensions_agree() {
        let (path, note) = enforce_export_extension(PathBuf::from("/tmp/out.xlsx"), "xlsx", "xlsx");
        assert_eq!(path, PathBuf::from("/tmp/out.xlsx"));
        assert!(note.is_empty(), "no note when nothing changed: {note}");

        // Already-correct .xlsm paths pass through too, any case.
        let (path, note) = enforce_export_extension(PathBuf::from("/tmp/out.XLSM"), "xlsx", "xlsm");
        assert_eq!(path, PathBuf::from("/tmp/out.XLSM"));
        assert!(note.is_empty(), "no note when nothing changed: {note}");
    }

    #[test]
    fn explicit_xlsx_path_is_rewritten_to_xlsm_with_a_note() {
        let (path, note) =
            enforce_export_extension(PathBuf::from("/tmp/portfolio model.xlsx"), "xlsx", "xlsm");
        assert_eq!(path, PathBuf::from("/tmp/portfolio model.xlsm"));
        assert!(note.contains("'.xlsm'"), "note names the extension: {note}");
        assert!(note.contains("macro-enabled"), "note explains why: {note}");

        // An extensionless explicit path gains the required extension too.
        let (path, _) = enforce_export_extension(PathBuf::from("/tmp/out"), "xlsx", "xlsm");
        assert_eq!(path, PathBuf::from("/tmp/out.xlsm"));
    }

    #[test]
    fn xlsm_sourced_model_exports_explicit_xlsx_path_as_xlsm() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        // Keep the source package valid: this test exercises extension
        // routing, while malformed-source refusal has its own coverage.
        let source = dir.path().join("macro model.xlsm");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        workbook
            .add_worksheet()
            .set_name("Sheet1")
            .unwrap()
            .write_number(0, 0, 1.0)
            .unwrap();
        workbook.save(&source).unwrap();
        let created = spreadsheet_model::create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Macro model".to_string(),
                source_path: Some(source.to_string_lossy().into_owned()),
                format: "xlsm".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["Metric".to_string(), "1".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();

        // The exact decision the explicit-path arm of execute makes.
        let requested = dir.path().join("out.xlsx");
        let (path, note) = enforce_export_extension(
            requested.clone(),
            "xlsx",
            &crate::spreadsheet::model_export_extension(Some(&created.model_id), "xlsx"),
        );
        assert_eq!(
            path,
            dir.path().join("out.xlsm"),
            "explicit .xlsx must be corrected for an xlsm-sourced model"
        );
        assert!(
            note.contains("'.xlsm'"),
            "tool message must state the corrected extension: {note}"
        );

        crate::spreadsheet::export_model_xlsx(&created.model_id, None, &path, false)
            .expect("export should preserve the source extension");
        assert!(path.is_file(), "file lands under the .xlsm name");
        assert!(!requested.exists(), "no stray .xlsx file is written");
    }

    #[test]
    fn tool_width_of_15_chars_round_trips_through_surgery_as_width_15() {
        // The full unit contract, end to end: the agent says "width 15"
        // (Excel character units), parsing converts to 110 px for the
        // ledger and grid, and the surgery export's inverse writes
        // width="15" back into the workbook — what the user asked for.
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        // A real source package so the export takes the surgery path.
        let source = dir.path().join("width units.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.set_name("Sheet1").unwrap();
        sheet.write_string(0, 0, "Metric").unwrap();
        sheet.write_number(0, 1, 42.0).unwrap();
        workbook.save(&source).unwrap();

        let imported = crate::parse_spreadsheet_workbook_model(&source.to_string_lossy())
            .expect("import fixture workbook");
        let created = spreadsheet_model::create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Width units".to_string(),
                source_path: Some(source.to_string_lossy().into_owned()),
                format: "xlsx".to_string(),
                sheets: imported
                    .sheets
                    .iter()
                    .map(|sheet| SpreadsheetModelSheetInput {
                        name: sheet.name.clone(),
                        rows: sheet.rows.clone(),
                        formulas: sheet.formulas.clone(),
                        number_formats: sheet.number_formats.clone(),
                        start_row: sheet.start_row,
                        start_column: sheet.start_column,
                    })
                    .collect(),
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();

        let parsed = parse_apply_input(&json!({
            "modelId": created.model_id,
            "operations": [
                {"type": "set_column_width", "sheet_name": "Sheet1", "col": 2, "width": 15}
            ]
        }))
        .expect("size op parses");
        crate::spreadsheet::apply_operations(&created.model_id, "agent", parsed.into_operations())
            .expect("apply width");

        let export_path = dir.path().join("width units export.xlsx");
        let message =
            crate::spreadsheet::export_model_xlsx(&created.model_id, None, &export_path, false)
                .expect("export");
        assert!(
            message.contains("Lossless in-place export"),
            "expected the surgery path: {message}"
        );
        let file = std::fs::File::open(&export_path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut sheet_xml = String::new();
        std::io::Read::read_to_string(
            &mut archive.by_name("xl/worksheets/sheet1.xml").unwrap(),
            &mut sheet_xml,
        )
        .unwrap();
        assert!(
            sheet_xml.contains(r#"<col min="2" max="2" width="15" customWidth="1"/>"#),
            "15 character units must round-trip as width=\"15\": {sheet_xml}"
        );
        crate::spreadsheet::evict_session(&created.model_id);
    }

    #[test]
    fn defaulted_export_path_uniquifies_instead_of_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("padel-model.xlsx");

        // Free path: unchanged.
        assert_eq!(uniquify_export_path(base.clone()).unwrap(), base);

        std::fs::write(&base, b"user-edited").unwrap();
        let first = uniquify_export_path(base.clone()).unwrap();
        assert_eq!(first, dir.path().join("padel-model-1.xlsx"));

        std::fs::write(&first, b"x").unwrap();
        assert_eq!(
            uniquify_export_path(base).unwrap(),
            dir.path().join("padel-model-2.xlsx")
        );
    }

    #[test]
    fn defaulted_export_path_errors_after_99_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("model.xlsx");
        std::fs::write(&base, b"x").unwrap();
        for suffix in 1..=99 {
            std::fs::write(dir.path().join(format!("model-{suffix}.xlsx")), b"x").unwrap();
        }
        let error = uniquify_export_path(base).unwrap_err();
        assert!(
            error.contains("explicit 'path'"),
            "error teaches the way out: {error}"
        );
    }

    // Import affinity, create mode, warm-on-import, and the truncation
    // flag: the testable cores of the import tool (execute itself only
    // adds the AppHandle warm emit and sandbox checks around these).

    #[test]
    fn open_affinity_reuses_unchanged_files_and_forks_changed_ones() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("padel revenue.csv");
        std::fs::write(&source, "Program,Revenue\nLessons,100\n").unwrap();
        // Execute canonicalizes before binding; mirror that here so the
        // stored source_path and the lookup path agree.
        let source = std::fs::canonicalize(&source).unwrap();

        assert!(
            matches!(
                crate::agent::resources::resolve_spreadsheet_source(&source),
                crate::agent::resources::SpreadsheetResolution::Fresh
            ),
            "nothing to reuse before the first import"
        );

        let bundle = read_model_sheets(&source, 100).unwrap();
        let created = spreadsheet_model::create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Padel revenue".to_string(),
                source_path: Some(source.to_string_lossy().into_owned()),
                format: "csv".to_string(),
                sheets: bundle.sheets,
                sources: bundle.sources,
                imported_metadata: bundle.metadata,
            },
        )
        .unwrap();

        // Unchanged file: the import tool must hand back the existing model.
        let crate::agent::resources::SpreadsheetResolution::Reusable(reuse) =
            crate::agent::resources::resolve_spreadsheet_source(&source)
        else {
            panic!("unchanged file reuses");
        };
        assert_eq!(reuse.model_id, created.model_id);
        assert_eq!(reuse.applied_batches, 0);

        // Changed file: hash mismatch, import must fork a fresh model.
        std::fs::write(&source, "Program,Revenue\nLessons,250\n").unwrap();
        assert!(
            matches!(
                crate::agent::resources::resolve_spreadsheet_source(&source),
                crate::agent::resources::SpreadsheetResolution::Fresh
            ),
            "a changed file must import fresh"
        );
    }

    #[test]
    fn open_affinity_prefers_the_active_workbench_version_family() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let nonce = uuid::Uuid::new_v4();
        let original = dir.path().join(format!("banana-{nonce}.csv"));
        let current = dir.path().join(format!("banana-{nonce}_v02.csv"));
        std::fs::write(&original, "Metric,Value\nPopulation,\n").unwrap();
        std::fs::write(&current, "Metric,Value\nPopulation,68\n").unwrap();
        let original = std::fs::canonicalize(original).unwrap();
        let current = std::fs::canonicalize(current).unwrap();
        let create = |path: &Path, session_id: Option<String>| {
            let bundle = read_model_sheets(path, 100).unwrap();
            spreadsheet_model::create_model(
                dir.path(),
                SpreadsheetModelCreateInput {
                    project_id: None,
                    session_id,
                    title: "Banana plan".to_string(),
                    source_path: Some(path.to_string_lossy().into_owned()),
                    format: "csv".to_string(),
                    sheets: bundle.sheets,
                    sources: bundle.sources,
                    imported_metadata: bundle.metadata,
                },
            )
            .unwrap()
        };
        let old = create(&original, None);
        let session_id = format!("workbench-banana-{nonce}");
        crate::storage::workbench::upsert_session(
            crate::storage::workbench::WorkbenchSessionWrite {
                session: json!({
                    "id": session_id.clone(),
                    "projectId": null,
                    "kind": "spreadsheet",
                    "title": "Banana plan v02",
                    "sourcePath": current.to_string_lossy(),
                    "createdAt": "2026-07-20T00:00:00Z",
                    "updatedAt": "2026-07-20T00:00:01Z"
                }),
                event_type: "workbench.session_created".to_string(),
                actor: "test".to_string(),
                payload: json!({}),
            },
        )
        .unwrap();
        let live = create(&current, Some(session_id));

        // The old exact-byte model still exists in storage...
        let hash = spreadsheet_model::source_file_hash(&original).unwrap();
        let exact = spreadsheet_model::find_reusable_model(&original.to_string_lossy(), &hash)
            .unwrap()
            .expect("old exact model still exists");
        assert_eq!(exact.model_id, old.model_id);
        // ...but resolution returns the LIVE family model, not that stale
        // exact match — the ordering `resources` exists to enforce.
        let crate::agent::resources::SpreadsheetResolution::Live(resolved) =
            crate::agent::resources::resolve_spreadsheet_source(&original)
        else {
            panic!("active version family resolves ahead of the exact match");
        };
        assert_eq!(resolved.model_id, live.model_id);
        assert_eq!(resolved.source_path, current.to_string_lossy());
    }

    #[test]
    fn create_mode_binds_an_empty_model_to_a_new_target_path() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("forecast.xlsx");

        let created =
            create_empty_bound_model(dir.path(), &target, "Forecast", None, None).unwrap();
        assert_eq!(created.sheet_count, 1);
        assert_eq!(created.cell_count, 0);

        // The model is live: ops apply and recalculate immediately.
        let outcome = crate::spreadsheet::apply_operations(
            &created.model_id,
            "agent",
            vec![
                SpreadsheetModelOperation::SetCell {
                    sheet: "Sheet1".to_string(),
                    cell: "A1".to_string(),
                    value: Some(json!(21)),
                    formula: None,
                },
                SpreadsheetModelOperation::SetCell {
                    sheet: "Sheet1".to_string(),
                    cell: "B1".to_string(),
                    value: None,
                    formula: Some("=A1*2".to_string()),
                },
            ],
        )
        .unwrap();
        let b1 = outcome.sheets[0]
            .cells
            .iter()
            .find(|cell| (cell.r, cell.c) == (1, 2))
            .expect("B1 in the outcome");
        assert_eq!(b1.v, "42");

        // Binding fields: stage 2's export-to-bound-path reads these.
        let record =
            crate::storage::spreadsheet_model::get_model_record(&created.model_id).unwrap();
        assert_eq!(
            record.source_path.as_deref(),
            Some(target.to_string_lossy().as_ref())
        );
        assert!(!record.truncated);
        assert!(
            !target.exists(),
            "create mode must not touch the target file itself"
        );
        let sequence = spreadsheet_model::latest_event_sequence(&created.model_id).unwrap();
        let error =
            create_empty_bound_model(dir.path(), &target, "Duplicate", None, None).unwrap_err();
        assert!(error.contains("already bound"), "{error}");
        assert_eq!(
            spreadsheet_model::find_bound_created_model(target.to_string_lossy().as_ref())
                .unwrap()
                .unwrap()
                .model_id,
            created.model_id
        );

        // An existing file must be imported, never shadowed by create.
        std::fs::write(&target, b"user data").unwrap();
        let error =
            create_empty_bound_model(dir.path(), &target, "Forecast", None, None).unwrap_err();
        assert!(
            error.contains("already exists"),
            "create over an existing file must refuse: {error}"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"user data");
        assert_eq!(
            spreadsheet_model::latest_event_sequence(&created.model_id).unwrap(),
            sequence
        );

        crate::spreadsheet::evict_session(&created.model_id);
    }

    /// Regression: naming the bound path before the first export used to hit
    /// the importer and fail on a file that does not exist yet, stranding a
    /// model the run had already built.
    #[test]
    fn reopening_a_created_targets_path_resolves_to_the_bound_model() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("Mortgage Model.xlsx");
        let created =
            create_empty_bound_model(dir.path(), &target, "Mortgage Model", None, None).unwrap();

        let crate::agent::resources::SpreadsheetResolution::BoundCreated(bound) =
            crate::agent::resources::resolve_spreadsheet_source(&target)
        else {
            panic!("the bound target must resolve to the model created against it");
        };
        assert_eq!(bound.model_id, created.model_id);

        // Once a real file sits at the path, import affinity owns it again.
        std::fs::write(&target, b"exported bytes").unwrap();
        assert!(matches!(
            crate::agent::resources::resolve_spreadsheet_source(&target),
            crate::agent::resources::SpreadsheetResolution::Fresh
        ));

        crate::spreadsheet::evict_session(&created.model_id);
    }

    #[test]
    fn import_row_cap_sets_the_truncated_flag_only_when_hit() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("rows.csv");
        std::fs::write(&source, "a,1\nb,2\nc,3\n").unwrap();

        let capped = read_model_sheets(&source, 2).unwrap();
        assert!(capped.truncated, "3 rows through a 2-row cap truncates");
        assert_eq!(capped.sheets[0].rows.len(), 2);

        let uncapped = read_model_sheets(&source, 3).unwrap();
        assert!(
            !uncapped.truncated,
            "a cap exactly matching the row count is not truncation"
        );
        assert_eq!(uncapped.sheets[0].rows.len(), 3);
    }

    #[test]
    fn warm_after_import_makes_the_first_query_return_computed_values() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        // Imported formula cells carry the FILE's cached display ("999")
        // until an engine evaluates them.
        let created = spreadsheet_model::create_model(
            dir.path(),
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Warm model".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![vec!["2".to_string(), "999".to_string()]],
                    formulas: BTreeMap::from([("B1".to_string(), "=A1*2".to_string())]),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();

        let stale = spreadsheet_model::query_model(
            &created.model_id,
            "SELECT display_value FROM cells WHERE cell_ref = 'B1'",
            10,
        )
        .unwrap();
        assert_eq!(
            stale.rows[0][0],
            json!("999"),
            "pre-warm display is the file's cache"
        );

        // The domain body of `glass_sheet::warm_session_and_emit`, which
        // the import tool calls after create_model.
        crate::spreadsheet::warm_session(&created.model_id).unwrap();

        let fresh = spreadsheet_model::query_model(
            &created.model_id,
            "SELECT display_value FROM cells WHERE cell_ref = 'B1'",
            10,
        )
        .unwrap();
        assert_eq!(
            fresh.rows[0][0],
            json!("4"),
            "warming reconciles the projection so the first query is computed"
        );

        crate::spreadsheet::evict_session(&created.model_id);
    }
}
