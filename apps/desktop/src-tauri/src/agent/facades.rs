//! The simplified agent tool facades: `inspect`, `search`, `spreadsheet_edit`,
//! and `text_edit`.
//!
//! Facades translate a target-direct surface onto the substrate tools —
//! every teaching error, alias table, evidence capture, and safety rail of
//! the delegates is reused, not forked. Opening is automatic: resolution
//! (agent::resources) picks the live-family model, a byte-identical prior
//! import, or imports fresh; the consent boundary stays the sandbox check
//! plus gate approval on unconsented targets outside the run's working
//! directory (`ToolGate::resource_scope_violation`).
//!
//! Per-profile capability masks keep narrow profiles narrow: Chat's inspect
//! reads URLs only, Workbench's reads documents/spreadsheets/verify only.
//! The mask is derived from the profile in the registry build closure.

use super::artifact_verify_tool::ArtifactVerifyTool;
use super::config::AgentRunProfile;
use super::document_tools::DocumentReadTool;
use super::evidence::EvidenceRecord;
use super::grounding::GroundingLedger;
use super::path_util::resolve_path;
use super::spreadsheet_model_tools::{
    self, SpreadsheetModelApplyTool, SpreadsheetModelCheckTool, SpreadsheetModelExportTool,
    SpreadsheetModelInspectTool, SpreadsheetModelMapTool, SpreadsheetModelQueryTool,
    SpreadsheetModelRenderTool, SpreadsheetModelRestoreTool,
};
use super::tools::{
    FileReadTool, GrepTool, ListDirectoryTool, Tool, ToolEffect, ToolIntent, ToolOutcome,
    ToolResourceIntent, ToolResult, ToolValidationContract, UrlFetchTool, WebResearchTool,
};
use super::types::ToolCategory;
use super::web_access::WebAccess;
use crate::llm::redact::REDACTED;
use crate::security::sandbox::{AccessDecision, FileOperation, FileSandbox};
use crate::storage::spreadsheet_model;
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::AppHandle;

/// What one profile's `inspect` may reach. The registry derives this from
/// the run profile; rejections teach the profile's actual surface.
#[derive(Clone, Copy, Debug)]
pub struct InspectMask {
    /// Raw filesystem reads of ordinary text/code files.
    pub files: bool,
    /// Directory discovery is separate from raw file reads. Workbench is
    /// restricted to its active project tree; broader profiles still rely
    /// on the normal sandbox policy.
    directories: DirectoryScope,
    /// Document extraction (PDF/DOCX/PPTX/images/plain text; no audio).
    pub documents: bool,
    /// Spreadsheet targets (live-model routing, query/render/check).
    pub spreadsheets: bool,
    /// Office/PDF artifact verification.
    pub verify: bool,
    /// URL fetches.
    pub urls: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirectoryScope {
    None,
    Sandbox,
    Project,
}

impl InspectMask {
    pub fn for_profile(profile: AgentRunProfile) -> Self {
        match profile {
            AgentRunProfile::Workroom | AgentRunProfile::GroundedResearch => Self {
                files: true,
                directories: DirectoryScope::Sandbox,
                documents: true,
                spreadsheets: true,
                verify: true,
                urls: true,
            },
            // Workbench is artifact-scoped: documents, spreadsheets, and
            // verification — no raw filesystem or web reach.
            AgentRunProfile::Workbench => Self {
                files: false,
                directories: DirectoryScope::Project,
                documents: true,
                spreadsheets: true,
                verify: true,
                urls: false,
            },
            // Chat is project-independent: URLs only.
            AgentRunProfile::Chat => Self {
                files: false,
                directories: DirectoryScope::None,
                documents: false,
                spreadsheets: false,
                verify: false,
                urls: true,
            },
            // Code reads code: files, the sandbox tree, and URLs (docs and
            // error messages a fix depends on). Document extraction,
            // spreadsheet routing, and artifact verification belong to
            // profiles that ship the writers those reads serve — Code ships
            // none of them, so offering the reads would only teach the model
            // a path it cannot finish.
            AgentRunProfile::Code => Self {
                files: true,
                directories: DirectoryScope::Sandbox,
                documents: false,
                spreadsheets: false,
                verify: false,
                urls: true,
            },
        }
    }
}

/// Which `search` scopes a profile may use. Web availability ultimately
/// rests on the profile/project WebAccess policy the delegate enforces;
/// `files` is the project grep (`file_search`). The tool's description,
/// schema and refusals are derived from this mask.
#[derive(Clone, Copy, Debug)]
pub struct SearchMask {
    pub files: bool,
    pub web: bool,
    /// The project's ingested Grounded Research sources.
    pub corpus: bool,
    /// Whether the same profile's `inspect` lists folders, so a refused
    /// file search can send the model there. Read from `InspectMask`, never
    /// restated.
    pub folders_via_inspect: bool,
    /// Whether that `inspect` opens documents, so a file search can say how
    /// to read what it skipped. Read from `InspectMask` too.
    pub documents_via_inspect: bool,
}

impl SearchMask {
    pub fn for_profile(profile: AgentRunProfile) -> Self {
        let inspect = InspectMask::for_profile(profile);
        let folders_via_inspect = inspect.directories != DirectoryScope::None;
        let documents_via_inspect = inspect.documents;
        match profile {
            AgentRunProfile::Workroom => Self {
                files: true,
                web: true,
                corpus: true,
                folders_via_inspect,
                documents_via_inspect,
            },
            AgentRunProfile::GroundedResearch => Self {
                files: false,
                web: true,
                corpus: true,
                folders_via_inspect,
                documents_via_inspect,
            },
            AgentRunProfile::Workbench | AgentRunProfile::Chat => Self {
                files: false,
                web: true,
                corpus: false,
                folders_via_inspect,
                documents_via_inspect,
            },
            // Code greps the repository and reads the web for docs; the GR
            // corpus is a research surface it has no source tools for.
            AgentRunProfile::Code => Self {
                files: true,
                web: true,
                corpus: false,
                folders_via_inspect,
                documents_via_inspect,
            },
        }
    }

    /// The scopes this mask allows, in the order the schema lists them.
    fn scopes(self) -> Vec<&'static str> {
        [
            ("web", self.web),
            ("corpus", self.corpus),
            ("files", self.files),
        ]
        .into_iter()
        .filter_map(|(scope, allowed)| allowed.then_some(scope))
        .collect()
    }
}

/// A `target` naming an already-open live model (`sheet_model_…`) refers to
/// app-storage state, not a path on disk, so it carries no file intent.
pub(crate) fn target_is_resource_id(input: &Value) -> bool {
    input
        .get("target")
        .and_then(|value| value.as_str())
        .is_some_and(|value| value.trim().starts_with("sheet_model_"))
}

/// Extensions this substrate owns. Other formats get a redirect until the
/// generic reads land (Stage B).
pub(crate) fn is_spreadsheet_extension(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("xlsx" | "xlsm" | "xls" | "xlsb" | "ods" | "csv" | "tsv")
    )
}

/// How the agent named the target.
#[derive(Debug)]
enum FacadeTarget {
    /// A resource id echoed by an earlier inspect/spreadsheet_edit result.
    ModelId(String),
    /// A file path (resolved against the working directory, canonicalized
    /// when the file exists so affinity compares stable paths).
    Path(PathBuf),
    /// A web URL.
    Url(String),
}

#[derive(Debug, Default, PartialEq, Eq)]
struct SpreadsheetTargetHint {
    target: String,
    sheet: Option<String>,
    range: Option<String>,
}

/// Accept the compact workbook-address forms models and SDK callers
/// naturally produce while keeping one canonical target at the security
/// boundary: `sheet_model_…/Sheet`, `sheet_model_…:Sheet!A1:C20`,
/// `sheet_model_…!Sheet!A1:C20`, and `book.xlsx#Sheet!A1:C20`.
fn spreadsheet_target_hint(raw: &str) -> SpreadsheetTargetHint {
    let raw = raw.trim();
    let split = if raw.starts_with("sheet_model_") {
        raw.find(['/', ':', '!'])
            .map(|index| (&raw[..index], &raw[index + 1..]))
    } else {
        raw.rsplit_once('#').and_then(|(target, suffix)| {
            is_spreadsheet_extension(Path::new(target)).then_some((target, suffix))
        })
    };
    let Some((target, suffix)) = split else {
        return SpreadsheetTargetHint {
            target: raw.to_string(),
            ..SpreadsheetTargetHint::default()
        };
    };
    let (sheet, range) = suffix
        .split_once('!')
        .map(|(sheet, range)| (sheet, Some(range)))
        .unwrap_or((suffix, None));
    SpreadsheetTargetHint {
        target: target.to_string(),
        sheet: (!sheet.trim().is_empty()).then(|| sheet.trim().to_string()),
        range: range
            .map(str::trim)
            .filter(|range| !range.is_empty())
            .map(ToOwned::to_owned),
    }
}

pub(crate) fn canonical_spreadsheet_target(raw: &str) -> String {
    spreadsheet_target_hint(raw).target
}

fn parse_facade_target(input: &Value, cwd: Option<&str>) -> Result<FacadeTarget, String> {
    let raw = input
        .get("target")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            "Missing 'target' parameter — pass a file path, URL, or the resourceId \
             echoed by an earlier result."
                .to_string()
        })?;
    let normalized = spreadsheet_target_hint(raw);
    let raw = normalized.target.as_str();
    if raw.starts_with("sheet_model_") {
        return Ok(FacadeTarget::ModelId(raw.to_string()));
    }
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return Ok(FacadeTarget::Url(raw.to_string()));
    }
    let resolved = resolve_path(raw, cwd);
    Ok(FacadeTarget::Path(
        std::fs::canonicalize(&resolved).unwrap_or(resolved),
    ))
}

/// Extensions the document extractor owns (PDF/Office/media). Text and
/// code fall to the raw file reader; spreadsheets have their own arm.
fn is_document_extension(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some(
            "pdf"
                | "docx"
                | "doc"
                | "docm"
                | "pptx"
                | "ppt"
                | "pptm"
                | "potx"
                | "html"
                | "htm"
                | "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "webp"
                | "bmp"
                | "tiff"
                | "mp3"
                | "m4a"
                | "wav"
                | "ogg"
                | "flac"
                | "webm"
                | "aac"
                | "amr"
        )
    )
}

/// The document_read call for a document target: `focus` for any, plus a
/// slides deck's page cursor (`page`, `shapeOffset`, `revision`), which the
/// reader binds to the deck's revision. A PDF's pages are inspect_pdf
/// reads, so a PDF's extraction gets only its focus.
fn document_read_delegate(path: &Path, args: &serde_json::Map<String, Value>) -> Value {
    let mut delegate = json!({ "path": path.to_string_lossy() });
    let slides = matches!(extension_of(path).as_str(), "pptx" | "pptm" | "potx");
    for key in ["focus", "page", "shapeOffset", "revision"] {
        if let Some(value) = args.get(key).filter(|_| key == "focus" || slides) {
            delegate[key] = value.clone();
        }
    }
    delegate
}

fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

/// A target resolved to a live model, with the identity fields facade
/// results echo so the loop can earn run scope from them.
struct FacadeModel {
    model_id: String,
    source_path: Option<String>,
    open_status: Option<String>,
}

fn open_existing_facade_model(model_id: &str, create: bool) -> Result<FacadeModel, ToolResult> {
    if create {
        return Err(ToolResult::error(
            "mode:\"create\" requires a new file path, not an existing model/resourceId. \
             Use mode:\"update\" to edit the current workbook, or set target to a new \
             output file path to create a separate workbook. No edits were applied.",
        ));
    }
    let source_path = spreadsheet_model::get_model_record(model_id)
        .ok()
        .and_then(|record| record.source_path);
    Ok(FacadeModel {
        model_id: model_id.to_string(),
        source_path,
        open_status: None,
    })
}

/// Resolve/open the target as a model. Path targets go through
/// `run_model_open` — the same body the open tool used, so live-family
/// affinity, byte-identical reuse, sandbox checks, import caps, truncation
/// flags, and session warming all apply unchanged. Errors come back as the
/// delegate's own ToolResult so its teaching text survives verbatim.
///
/// Parsing, hashing, materializing, and warming a workbook are CPU-and-
/// disk-bound for seconds on real files, so the open runs on a blocking
/// thread — exactly like the retired open tool and every spreadsheet
/// delegate. Running it on the async executor starves the runtime (the
/// regression behind the 2026-08-01 crash-on-first-import report).
async fn open_facade_model(
    app: &AppHandle,
    sandbox: &Arc<Mutex<FileSandbox>>,
    cwd: Option<&str>,
    project_id: Option<String>,
    target: &FacadeTarget,
    create: bool,
    title: Option<&str>,
) -> Result<FacadeModel, ToolResult> {
    match target {
        FacadeTarget::ModelId(model_id) => open_existing_facade_model(model_id, create),
        FacadeTarget::Url(url) => Err(ToolResult::error(format!(
            "'{url}' is a URL, not a spreadsheet; URLs are read-only inspect targets."
        ))),
        FacadeTarget::Path(path) => {
            let mut open_input = json!({ "path": path.to_string_lossy() });
            if create {
                open_input["create"] = json!(true);
            }
            if let Some(title) = title {
                open_input["title"] = json!(title);
            }
            let worker_app = app.clone();
            let worker_sandbox = sandbox.clone();
            let worker_cwd = cwd.map(str::to_string);
            let worker_input = open_input.clone();
            let opened = tauri::async_runtime::spawn_blocking(move || {
                spreadsheet_model_tools::run_model_open(
                    &worker_app,
                    &worker_sandbox,
                    worker_cwd.as_deref(),
                    project_id,
                    &worker_input,
                )
            })
            .await
            .unwrap_or_else(|error| {
                ToolResult::error(format!("Spreadsheet open worker failed: {error}"))
            });
            if !opened.success {
                return Err(opened);
            }
            let payload = opened
                .output
                .as_deref()
                .and_then(|output| serde_json::from_str::<Value>(output).ok())
                .unwrap_or(Value::Null);
            let model_id = payload
                .get("modelId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .ok_or_else(|| {
                    ToolResult::error("Opening the target succeeded but returned no model id")
                })?;
            let source_path = payload
                .get("sourcePath")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| Some(path.to_string_lossy().into_owned()));
            let open_status = payload
                .get("status")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Ok(FacadeModel {
                model_id,
                source_path,
                open_status,
            })
        }
    }
}

/// Merge facade identity into a delegate's success result as compact JSON,
/// preserving attached images (render PNGs) and passing delegate errors
/// through untouched so their teaching text stays intact.
fn facade_result(result: ToolResult, model: &FacadeModel) -> ToolResult {
    if !result.success {
        return result;
    }
    let mut value = result
        .output
        .as_deref()
        .and_then(|output| serde_json::from_str::<Value>(output).ok())
        .unwrap_or(Value::Null);
    if !value.is_object() {
        value = json!({ "result": value });
    }
    if let Some(object) = value.as_object_mut() {
        object.insert("resourceId".to_string(), json!(model.model_id));
        if let Some(source_path) = &model.source_path {
            object.insert("sourcePath".to_string(), json!(source_path));
        }
        if let Some(status) = &model.open_status {
            object.insert("openStatus".to_string(), json!(status));
        }
    }
    ToolResult {
        success: true,
        output: Some(serde_json::to_string(&value).unwrap_or_default()),
        error: None,
        images: result.images,
        service_usage: result.service_usage,
        progress: result.progress,
        found_nothing: result.found_nothing,
    }
}

/// The advertised form is a typed object. Retain legacy operation strings
/// and recover one JSON-encoded object layer emitted by some providers.
/// Normalize here so execution, evidence, and permission intent agree.
/// Unknown fields still reach the delegate's validation; no command text is run.
pub(crate) fn parse_inspect_request(
    input: &Value,
) -> Result<(String, serde_json::Map<String, Value>), String> {
    let mut request = input.get("request").cloned().unwrap_or(json!("summary"));
    if let Some(encoded) = request
        .as_str()
        .filter(|value| value.trim().starts_with('{'))
    {
        request = serde_json::from_str::<Value>(encoded).map_err(|error| {
            format!("Invalid JSON in 'request': {error}. Pass a JSON object, not encoded text")
        })?;
    }
    match request {
        Value::String(kind) => Ok((inspect_request_kind(&kind)?, serde_json::Map::new())),
        Value::Object(mut map) => {
            if let Some(value) = map.remove("type").or_else(|| map.remove("kind")) {
                let kind = value
                    .as_str()
                    .ok_or_else(|| "The request 'type' must be a string".to_string())?;
                return Ok((inspect_request_kind(kind)?, map));
            }
            // Nested single-key form: {"request": {"query": {...}}}.
            if map.len() == 1 {
                let key = map.keys().next().cloned().unwrap_or_default();
                let kind = key.trim().to_ascii_lowercase();
                if matches!(
                    kind.as_str(),
                    "summary"
                        | "query"
                        | "render"
                        | "check"
                        | "map"
                        | "verify"
                        | "forms"
                        | "annotations"
                        | "images"
                        | "geometry"
                        | "ocr"
                        | "text"
                ) {
                    let inner = map.remove(&key).unwrap_or(Value::Null);
                    let args = inner.as_object().cloned().ok_or_else(|| {
                        format!("The nested '{key}' request must contain a JSON object")
                    })?;
                    return Ok((kind, args));
                }
            }
            // No type given: infer from distinctive fields — real runs sent
            // {"request":{"sql":...}} and burned a round on the teaching
            // error. Conservative rules only; true ambiguity still teaches.
            let has = |key: &str| map.contains_key(key);
            let inferred = if has("sql") || has("template") || has("params") {
                Some("query")
            } else if has("expectedText") || has("expected_text") {
                Some("verify")
            } else if has("rules") || has("cursor") || has("maxFindings") {
                Some("check")
            } else if has("highlight") || has("scale") {
                Some("render")
            } else if has("maxCells") || has("include") {
                Some("summary")
            } else if has("focus") {
                Some("text")
            } else if has("runId") || has("run_id") {
                // Target "runs" takes {"runId": ...} with no type field.
                Some("summary")
            } else if has("page") || has("shapeOffset") {
                // A slides inspection page (a PDF's falls back to its text):
                // the default read.
                // Never `cursor`, which a spreadsheet check owns above.
                Some("summary")
            } else {
                None
            };
            let kind = inferred.ok_or_else(|| {
                "The 'request' object needs a 'type' field: summary, query, render, check, \
                 or verify"
                    .to_string()
            })?;
            Ok((kind.to_string(), map))
        }
        other => Err(format!(
            "Unsupported 'request' value {other}; pass a string (\"summary\") or an object \
             like {{\"type\":\"query\",\"sql\":\"SELECT ...\"}}"
        )),
    }
}

/// Starts the unknown-type error, so `validate_inspect_input`, which knows
/// the profile, can add the profile's valid types.
const UNKNOWN_INSPECT_TYPE: &str = "Unknown inspect request type";

fn inspect_request_kind(kind: &str) -> Result<String, String> {
    let kind = kind.trim().to_ascii_lowercase();
    if matches!(
        kind.as_str(),
        "summary"
            | "inspect"
            | "text"
            | "tables"
            | "table"
            | "query"
            | "sql"
            | "render"
            | "check"
            | "audit"
            | "map"
            | "verify"
            | "forms"
            | "geometry"
            | "annotations"
            | "images"
            | "ocr"
            | "status"
    ) {
        Ok(kind)
    } else {
        Err(format!("{UNKNOWN_INSPECT_TYPE} '{kind}'"))
    }
}

/// CSV, TSV and HTML are text. A profile with raw file reads but no
/// spreadsheet substrate (Code) reads CSV and TSV as plain files instead of
/// refusing them, and one without document extraction reads HTML the same
/// way. Profiles with those substrates keep routing to them, and a profile
/// without raw file reads (Chat) keeps refusing.
fn reads_as_plain_file(mask: InspectMask, path: &Path) -> bool {
    let extension = extension_of(path);
    mask.files
        && ((!mask.spreadsheets && matches!(extension.as_str(), "csv" | "tsv"))
            || (!mask.documents && matches!(extension.as_str(), "html" | "htm")))
}

/// Where `inspect` sends a file (not a directory) path.
#[derive(Debug, PartialEq, Eq)]
enum InspectFileRoute {
    /// The spreadsheet substrate.
    Workbook,
    /// Document extraction (and the DOCX redirect).
    Document,
    /// A raw file read where the profile has one, extraction otherwise.
    Raw,
}

/// Route a file path by extension and profile: a file the profile reads as
/// plain text ([`reads_as_plain_file`]) skips the substrate its extension
/// names, and a PDF is always a document.
fn inspect_file_route(mask: InspectMask, path: &Path) -> InspectFileRoute {
    let plain = reads_as_plain_file(mask, path);
    if is_spreadsheet_extension(path) && !plain {
        InspectFileRoute::Workbook
    } else if (is_document_extension(path) && !plain) || extension_of(path) == "pdf" {
        InspectFileRoute::Document
    } else {
        InspectFileRoute::Raw
    }
}

fn check_inspect_spreadsheet_target(
    mask: InspectMask,
    target: &FacadeTarget,
) -> Result<(), &'static str> {
    let spreadsheet = match target {
        FacadeTarget::ModelId(_) => true,
        FacadeTarget::Path(path) => {
            is_spreadsheet_extension(path) && !reads_as_plain_file(mask, path)
        }
        FacadeTarget::Url(_) => false,
    };
    if !spreadsheet || mask.spreadsheets {
        Ok(())
    } else if mask.files {
        // Raw file reads without the spreadsheet substrate is Code's mask,
        // and Code ships shell: name the route that completes there.
        Err(CODE_WORKBOOK_REFUSAL)
    } else {
        Err("This profile's inspect does not read spreadsheets. Use Work or Workbench for native spreadsheet operations.")
    }
}

/// Code's answer to a workbook read: the in-mode route, and the mode that
/// owns native spreadsheet reads. openpyxl is claimed only conditionally:
/// no probe shows it is importable from the app's interpreter. Code's
/// inspect description carries the same route sentence (a test holds them
/// together).
const CODE_WORKBOOK_REFUSAL: &str = "This profile's inspect does not read spreadsheets. In \
     Code, read workbooks with shell (python3 and openpyxl, if installed) or ask the user to \
     rerun this task in Work.";

fn validate_inspect_check_request(
    kind: &str,
    args: &serde_json::Map<String, Value>,
) -> Result<(), String> {
    if !matches!(kind, "check" | "audit") {
        return Ok(());
    }
    if args.contains_key("include") {
        return Err(
            "Invalid request field 'include' for check. For a bounded outlier view, use \
             request:{\"type\":\"summary\",\"include\":[\"outliers\"],\"sheet\":\"Sheet1\"}. \
             For a structural audit, use request:{\"type\":\"check\",\"rules\":[\"error_value\",\"circular_reference\"]}; \
             omit rules only to run all audit rules."
                .into(),
        );
    }
    let schema = SpreadsheetModelCheckTool.parameters_schema();
    let properties = schema["properties"].as_object().expect("check properties");
    if let Some(field) = args.keys().find(|field| !properties.contains_key(*field)) {
        return Err(format!(
            "Invalid request field '{field}' for check. Supported fields: sheet, rules, cursor, maxFindings. \
             Check audits the whole workbook or one sheet; use summary/query for a bounded cell range."
        ));
    }
    Ok(())
}

/// The `inspect` input schema a profile with `mask` sees. Public so the
/// pptx skill lock can check the verify call the skill teaches.
pub fn inspect_parameters_schema(mask: InspectMask) -> Value {
    let mut kinds = vec!["summary", "text"];
    let mut request_properties = json!({
        "focus": { "type": "string", "description": "Topic or question for selecting a relevant file, document, or URL passage. A fetched passage is an excerpt: missing text does not mean missing source data. Refetch with a focused topic when needed." },
        "runId": { "type": "string", "description": "For target runs, the run whose trace to read." },
        "limit": { "type": "integer", "description": "For target sources, maximum sources to list." }
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    if mask.files {
        request_properties.insert(
            "startLine".into(),
            json!({ "type": "integer", "minimum": 1, "description": "text only: first 1-based line of a plain-text/source file slice; give with endLine." }),
        );
        request_properties.insert(
            "endLine".into(),
            json!({ "type": "integer", "minimum": 1, "description": "text only: last 1-based line of a plain-text/source file slice; give with startLine." }),
        );
    }
    if mask.urls {
        kinds.extend(["tables", "table"]);
        let schema = crate::document_extract::html_tables::request_schema();
        for (name, value) in schema["properties"]
            .as_object()
            .expect("HTML table request properties")
        {
            if name != "mode" {
                request_properties.insert(name.clone(), value.clone());
            }
        }
    }
    if mask.spreadsheets {
        kinds.extend(["map", "query", "render", "check"]);
        // Reuse the substrate contracts, including SQL tables/columns,
        // named templates and paging. Do not maintain a second SQL dialect.
        for schema in [
            SpreadsheetModelQueryTool.parameters_schema(),
            SpreadsheetModelInspectTool.parameters_schema(),
            SpreadsheetModelCheckTool.parameters_schema(),
        ] {
            if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
                for (name, value) in properties {
                    if name != "modelId" {
                        request_properties.insert(name.clone(), value.clone());
                    }
                }
            }
        }
        request_properties.insert(
            "scale".into(),
            json!({ "type": "number", "minimum": 0.75, "maximum": 3 }),
        );
        request_properties.insert("highlight".into(), json!({ "type": "array", "items": { "type": "string" }, "description": "A1 ranges to outline in a spreadsheet render." }));
        request_properties.get_mut("include").unwrap()["description"] = json!(
            "summary only: sections cells, charts, outliers; defaults to all. Use type:summary with include:[outliers] for a bounded problems-only view. check uses rules, not include."
        );
        request_properties.get_mut("rules").unwrap()["description"] = json!(
            "check only: subset of structural audit rules; omit to run them all. include:[outliers] belongs to summary and is not an audit filter."
        );
        request_properties.get_mut("range").unwrap()["description"] = json!(
            "A1 range such as 'A1:H40' or 'Model!A1:H40'; a bare cell ('B4') reads one cell. Omitted: summary reads the occupied extents clamped to maxCells; render draws at most 50 rows x 15 columns. Without scale, a render region past about 15 default-width columns and 57 default-height rows is refused; draw it in bands. An explicit scale clamps the region to 200 rows x 40 columns and reports the rest; its image can exceed the 1568px cap."
        );
        // The merged sheet is check's ("Restrict the audit ..."), but
        // summary, render and the bare-query rewrite read it too. A summary
        // of a file with no live model is `inspect_workbook`, which takes no
        // sheet or range.
        request_properties.get_mut("sheet").unwrap()["description"] = json!(
            "Sheet name for summary, render, check and a query with no sql or template. On a live model, summary and render default to the sheet named in range, else the first sheet; check without sheet audits every sheet. Until query, render, check or map opens a file as a live model, summary lists every sheet and ignores sheet and range."
        );
    }
    if mask.documents {
        // PDF forms, text boxes, annotations and images are inspect_pdf
        // queries; a call that still names one is redirected there.
        kinds.push("ocr");
        request_properties.insert(
            "page".into(),
            json!({ "type": "integer", "description": "Slides: the 1-based slide an inspection page starts at (nextPage). PDF pages are read with inspect_pdf." }),
        );
        request_properties.insert(
            "shapeOffset".into(),
            json!({ "type": "integer", "description": "Slides: the zero-based object a page starts at on that slide (nextShapeOffset)." }),
        );
        request_properties.insert(
            "revision".into(),
            json!({ "type": "object", "description": "Slides: the slides.revision of the first page; required on every later page.", "properties": {"byte_size":{"type":"integer"}, "content_hash":{"type":"string"}}, "required":["byte_size","content_hash"] }),
        );
    }
    if mask.verify {
        kinds.push("verify");
        let schema = super::artifact_verify_tool::artifact_verify_parameters_schema();
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            for (name, value) in properties {
                if name != "path" {
                    request_properties.insert(name.clone(), value.clone());
                }
            }
        }
    }
    request_properties.insert("type".into(), json!({ "type": "string", "enum": kinds, "description": "Operation to perform. Omit request entirely for the default read." }));
    let target_description = if mask.spreadsheets && mask.urls {
        "File path or resourceId from an earlier result. Spreadsheet resources accept resourceId!Sheet!Range. URLs are accepted only when this profile permits web access."
    } else if mask.spreadsheets {
        "File path or resourceId from an earlier result. Spreadsheet resources accept resourceId!Sheet!Range."
    } else if mask.files {
        "Text/code file path, directory, URL, or runs. This profile does not expose spreadsheet, document, or artifact-verification operations."
    } else {
        "URL to fetch, or runs for this conversation's run trace. This profile does not read local files."
    };
    let base_request_description = if mask.spreadsheets {
        "JSON object, not a string. Start with {\"type\":\"map\"}; cells: {\"type\":\"query\",\"template\":\"cell_range\",\"params\":{\"sheet\":\"Sheet1\",\"range\":\"A1:H40\"}}. summary is bounded, check audits structure, render draws a region, verify reads a saved file. Page/narrow truncated results; summaries are partial."
    } else {
        "Optional JSON object, never a JSON-encoded string. Omit for the default read; use {\"type\":\"text\",\"focus\":\"topic\"} to focus a passage, or {\"type\":\"summary\",\"runId\":\"run_...\"} for target runs."
    };
    let request_description = if mask.urls {
        format!("{base_request_description} For known HTML URLs, {{\"type\":\"tables\"}} lists source tables; {{\"type\":\"table\",\"tableIndex\":0,\"rowOffset\":0,\"rowLimit\":40}} reads structured cells, spans and headers beyond prose-excerpt limits. All table indices/offsets are zero-based. Follow next offsets and pass expectedSourceHash because each page fetches again. Preserve useful results explicitly with text_edit when available; inspection writes no files.")
    } else {
        base_request_description.to_string()
    };
    let mut properties = json!({
        "target": { "type": "string", "description": target_description },
        "request": {
            "type": "object",
            "description": request_description,
            "properties": request_properties,
            "required": ["type"]
        }
    });
    if mask.urls {
        properties["documentation"] = super::web_access::DocumentationRequest::schema();
    }
    json!({ "type": "object", "properties": properties, "required": ["target"] })
}

/// The request types this profile's schema advertises. Document query kinds
/// (describe, forms, structure, ...) are a common wrong guess here: they
/// belong to the retained-document inspectors.
fn inspect_type_hint(mask: InspectMask) -> String {
    let schema = inspect_parameters_schema(mask);
    let kinds: Vec<&str> = schema["properties"]["request"]["properties"]["type"]["enum"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut hint = format!("Valid types for this profile: {}.", kinds.join(", "));
    if mask.documents {
        hint.push_str(
            " PDF, DOCX and PPTX query kinds (describe, forms, structure and the rest) belong to \
             inspect_pdf, inspect_docx and inspect_pptx query.kind, after open_pdf, open_docx or \
             open_pptx.",
        );
    }
    hint
}

/// The refusal for `documentation` on a non-URL target: it names the fix,
/// because the misuse was on files (run_0fdb13d3).
const INSPECT_DOCUMENTATION_REFUSAL: &str =
    "documentation applies to URL targets only; omit it to inspect a file.";

const INSPECT_FACADE_EXAMPLE: &str = r#"{"target":"/path/to/model.xlsx","request":{"type":"query","sql":"SELECT sheet_name, cell_ref, display_value FROM cells WHERE sheet_name='Sheet1' LIMIT 50"}}"#;

/// The same side-effect-free shape check runs before authorization and direct
/// execution. A misplaced target is not an outside-scope resource: no valid
/// resource has been named yet, so teach the canonical shape without prompting.
pub(crate) fn validate_inspect_input(input: &Value, mask: InspectMask) -> Result<(), String> {
    let example = if mask.spreadsheets {
        INSPECT_FACADE_EXAMPLE
    } else {
        r#"{"target":"https://example.com","request":{"type":"text","focus":"topic"}}"#
    };
    let received_type = match input {
        Value::Object(_) => None,
        Value::String(_) => Some("string"),
        Value::Array(_) => Some("array"),
        Value::Number(_) => Some("number"),
        Value::Bool(_) => Some("boolean"),
        Value::Null => Some("null"),
    };
    if let Some(received_type) = received_type {
        return Err(format!(
            "Inspect arguments must be a JSON object; received {received_type}. Pass a complete object, not encoded text or malformed JSON. Example call: {example}"
        ));
    }
    if input
        .get("target")
        .and_then(Value::as_str)
        .map(str::trim)
        .is_none_or(str::is_empty)
    {
        return Err(format!(
            "Missing 'target' parameter at the top level. Put target beside request, not inside it. Example call: {example}"
        ));
    }
    let (kind, args) = parse_inspect_request(input).map_err(|error| {
        if error.starts_with(UNKNOWN_INSPECT_TYPE) {
            format!(
                "{error}. {} Example call: {example}",
                inspect_type_hint(mask)
            )
        } else {
            format!("{error}. Example call: {example}")
        }
    })?;
    if args.contains_key("target") {
        return Err(format!(
            "Invalid request.target field. Put target only at the top level, beside request. Example call: {example}"
        ));
    }
    validate_plain_text_line_range(
        &kind,
        &args,
        input["target"].as_str().unwrap_or_default(),
        mask,
    )?;
    if let Some(table_request) = inspect_html_table_request(&kind, &args) {
        let target = input["target"].as_str().unwrap_or_default().trim();
        if !mask.urls || !(target.starts_with("https://") || target.starts_with("http://")) {
            return Err("HTML table inspection requires a known http(s) URL and a profile with URL access; it does not read local files or spreadsheet models".into());
        }
        crate::document_extract::html_tables::TableRequest::parse(table_request)
            .map_err(|error| format!("{error}. Example call: {{\"target\":\"https://issuer.example/results\",\"request\":{{\"type\":\"table\",\"tableIndex\":0,\"rowOffset\":0,\"rowLimit\":40}}}}"))?;
    }
    // Refuse a type the workbook route cannot serve before the gate
    // authorizes an import and execution opens a live model for nothing.
    let target = input["target"].as_str().unwrap_or_default();
    if names_live_workbook(mask, target)
        && !matches!(
            kind.as_str(),
            "summary"
                | "inspect"
                | "map"
                | "query"
                | "sql"
                | "render"
                | "check"
                | "audit"
                | "verify"
        )
    {
        return Err(workbook_type_refusal(&kind, example));
    }
    Ok(())
}

fn validate_plain_text_line_range(
    kind: &str,
    args: &serde_json::Map<String, Value>,
    target: &str,
    mask: InspectMask,
) -> Result<(), String> {
    let start = args.get("startLine");
    let end = args.get("endLine");
    if start.is_none() && end.is_none() {
        return Ok(());
    }
    if kind != "text" {
        return Err("startLine/endLine apply only to request type 'text'".into());
    }
    let lowercase_target = target.to_ascii_lowercase();
    if !mask.files
        || lowercase_target.starts_with("http://")
        || lowercase_target.starts_with("https://")
        || inspect_file_route(mask, Path::new(target)) != InspectFileRoute::Raw
    {
        return Err("startLine/endLine apply only to plain-text and source file paths".into());
    }
    super::text_read::LineRange::parse(start, end).map(|_| ())
}

/// Whether a raw `target` names a workbook this profile's live-model route
/// serves: a resource id or a spreadsheet path, when the profile has the
/// spreadsheet substrate. A profile without it names none: its inspect
/// refuses workbooks (`check_inspect_spreadsheet_target`), and Code reads
/// CSV and TSV as plain files. A string check, like
/// `inspect_is_model_backed`; URLs fetch.
fn names_live_workbook(mask: InspectMask, target: &str) -> bool {
    if !mask.spreadsheets {
        return false;
    }
    let target = canonical_spreadsheet_target(target.trim());
    if target.starts_with("http://") || target.starts_with("https://") {
        return false;
    }
    target.starts_with("sheet_model_") || is_spreadsheet_extension(Path::new(&target))
}

/// Scoped to the target: the profile's type hint also lists text and ocr,
/// which a workbook does not serve. It names every type the pre-check in
/// `validate_inspect_input` admits, verify included.
fn workbook_type_refusal(kind: &str, example: &str) -> String {
    format!(
        "Request type '{kind}' does not apply to a workbook target. For a workbook target, use \
         summary, map, query, render or check, or verify for a saved file. Example call: \
         {example}"
    )
}

fn inspect_html_table_request(kind: &str, args: &serde_json::Map<String, Value>) -> Option<Value> {
    let mode = match kind {
        "tables" => "list",
        "table" => "read",
        _ => return None,
    };
    let mut request = args.clone();
    request.insert("mode".into(), json!(mode));
    Some(Value::Object(request))
}

/// Whether an inspect call reaches the live spreadsheet model rather than
/// performing a pure file-level read. This belongs to InspectTool's input
/// contract; consumers receive the answer through `Tool::intent`.
pub(crate) fn inspect_request_is_model_backed(input: &Value) -> bool {
    let target = input
        .get("target")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let request_kind = parse_inspect_request(input)
        .map(|(kind, _)| kind)
        .unwrap_or_default();
    let canonical_target = target.map(canonical_spreadsheet_target);
    if canonical_target
        .as_deref()
        .is_some_and(|value| value.starts_with("sheet_model_"))
    {
        return true;
    }
    if request_kind == "summary" {
        return false;
    }
    match canonical_target.as_deref() {
        Some(path) => is_spreadsheet_extension(Path::new(path)),
        None => true,
    }
}

/// Whether this profile's inspect reaches the live spreadsheet model for
/// `input`. A CSV or TSV the profile reads as a plain file never does, so
/// the gate's workbook scope guard never treats a Code text read as an
/// import.
fn inspect_is_model_backed(input: &Value, mask: InspectMask) -> bool {
    inspect_request_is_model_backed(input)
        && !input
            .get("target")
            .and_then(Value::as_str)
            .is_some_and(|target| {
                reads_as_plain_file(mask, Path::new(&canonical_spreadsheet_target(target)))
            })
}

fn inspect_intent(input: &Value, mask: InspectMask) -> ToolIntent {
    let mut intent =
        ToolIntent::new(ToolCategory::Read).with_resource(ToolResourceIntent::Spreadsheet {
            target: input
                .get("target")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(canonical_spreadsheet_target),
            model_backed: inspect_is_model_backed(input, mask),
        });
    // A resource id names app-storage state, not a file on disk. Otherwise
    // declare the file `parse_facade_target` opens, without a sheet suffix.
    if !target_is_resource_id(input) {
        if let Some(target) = super::tools::path_argument(input, "target") {
            intent = intent.touching(canonical_spreadsheet_target(target), FileOperation::Read);
        }
    }
    // The same normalized request must drive execution and approval,
    // including legacy JSON-encoded objects and inferred verify requests.
    if let Ok((kind, args)) = parse_inspect_request(input) {
        if kind == "verify" {
            let mut delegate = Value::Object(args);
            delegate["path"] = input.get("target").cloned().unwrap_or(json!(""));
            if let Ok(parsed) = super::artifact_verify_tool::parse_artifact_verify_input(&delegate)
            {
                if let Some(baseline) = parsed.baseline_path {
                    intent = intent.touching(baseline, FileOperation::Read);
                }
                if parsed.render {
                    if let Some(output_dir) = parsed.output_dir {
                        intent = intent.touching(output_dir, FileOperation::Write);
                    }
                }
            }
        } else if kind == "render" {
            intent = intent.touching_any(
                &Value::Object(args),
                &["outputDir", "output_dir"],
                FileOperation::Write,
            );
        }
    }
    intent
}

/// `inspect` — known-resource reads for spreadsheet targets (Stage A).
/// Live-model-first: a path whose version family has a live Workbench model
/// reads that model, never the stale file. `summary` on a never-imported
/// file is a pure file-level read; `query`/`render`/`check` open the target
/// as a model first (import-on-demand — the zero-choreography contract).
pub struct InspectTool {
    app: Option<AppHandle>,
    sandbox: Arc<Mutex<FileSandbox>>,
    default_cwd: Option<String>,
    project_id: Option<String>,
    conversation_thread_id: Option<String>,
    web_access: Arc<WebAccess>,
    mask: InspectMask,
    /// The run's cancel flag, for GlassPDF's page walks: a Stop ends a long
    /// PDF read at the next page. `None` outside a run.
    run_stop: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl InspectTool {
    pub fn new(
        app: Option<AppHandle>,
        sandbox: Arc<Mutex<FileSandbox>>,
        default_cwd: Option<String>,
        project_id: Option<String>,
        conversation_thread_id: Option<String>,
        web_access: Arc<WebAccess>,
        mask: InspectMask,
    ) -> Self {
        Self {
            app,
            sandbox,
            default_cwd,
            project_id,
            conversation_thread_id,
            web_access,
            mask,
            run_stop: None,
        }
    }

    /// Stop long PDF reads when the run's cancel flag is raised.
    pub fn stopped_by(mut self, run_stop: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.run_stop = Some(run_stop);
        self
    }
}

fn validate_inspect_run_scope<'a>(
    requested: Option<&str>,
    mut thread_run_ids: impl Iterator<Item = &'a str>,
) -> Result<(), &'static str> {
    if requested.is_some_and(|requested| !thread_run_ids.any(|id| id == requested)) {
        Err("The requested run does not belong to this conversation.")
    } else {
        Ok(())
    }
}

/// How many of a run's tool calls a trace shows. The tail is where a run
/// that ended without an answer stopped, which is what a follow-up run
/// needs; the head is the user's request, already in the transcript.
const RUN_TRACE_CALLS: usize = 40;

fn clip_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// A run's last [`RUN_TRACE_CALLS`] tool calls, oldest first, each with
/// its trimmed input and result, plus how many earlier calls are omitted.
/// A failed call and the last five keep a longer result.
fn condense_run_trace(calls: &[crate::conversation::store::ToolCallRecord]) -> (Vec<Value>, usize) {
    const INPUT_CHARS: usize = 160;
    const RESULT_CHARS: usize = 80;
    const RECENT_OR_FAILED_RESULT_CHARS: usize = 240;
    let omitted = calls.len().saturating_sub(RUN_TRACE_CALLS);
    let tail = &calls[omitted..];
    let rows = tail
        .iter()
        .enumerate()
        .map(|(index, call)| {
            let result_chars = if call.status == "failed" || tail.len() - index <= 5 {
                RECENT_OR_FAILED_RESULT_CHARS
            } else {
                RESULT_CHARS
            };
            json!({
                "tool": call.tool_name,
                "status": call.status,
                "startedAt": call.started_at.to_rfc3339(),
                "input": clip_chars(&call.input_summary, INPUT_CHARS),
                "result": call
                    .output_summary
                    .as_deref()
                    .map(|text| clip_chars(text, result_chars)),
            })
        })
        .collect();
    (rows, omitted)
}

/// Compact trace of this conversation's recent runs for target "runs":
/// per-run status/duration/error plus the tail of the tool calls of the
/// newest finished run (or `runId` from the request args). Read-only over
/// the same durable ledger the UI renders — the agent sees exactly what the
/// user sees, never more.
fn inspect_thread_runs(thread_id: &str, args: &serde_json::Map<String, Value>) -> ToolResult {
    let runs = match crate::conversation::store::list_thread_runs(thread_id) {
        Ok(runs) => runs,
        Err(error) => return ToolResult::error(format!("Could not list runs: {error}")),
    };
    if runs.is_empty() {
        return ToolResult::ok("No runs recorded for this conversation yet.".to_string());
    }
    const MAX_RUNS: usize = 10;
    let listed: Vec<Value> = runs
        .iter()
        .take(MAX_RUNS)
        .map(|run| {
            json!({
                "runId": run.id,
                "status": run.status,
                "mode": run.mode,
                "model": run.model,
                "startedAt": run.started_at.to_rfc3339(),
                "durationMs": run.duration_ms,
                "errorCode": run.error_code,
                "errorMessage": run.error_message,
            })
        })
        .collect();
    let requested_run = args
        .get("runId")
        .or_else(|| args.get("run_id"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            runs.iter()
                .find(|run| run.finished_at.is_some())
                .map(|run| run.id.clone())
        });
    if let Err(error) = validate_inspect_run_scope(
        requested_run.as_deref(),
        runs.iter().map(|run| run.id.as_str()),
    ) {
        return ToolResult::error(error);
    }
    let trace = requested_run.as_deref().map(|run_id| {
        match crate::conversation::store::list_tool_calls(run_id) {
            Ok(calls) => {
                let (tool_calls, omitted) = condense_run_trace(&calls);
                json!({
                    "runId": run_id,
                    "truncated": omitted > 0,
                    "omitted": omitted,
                    "toolCalls": tool_calls,
                })
            }
            Err(error) => json!({ "runId": run_id, "error": error.to_string() }),
        }
    });
    let payload = json!({
        "runs": listed,
        "trace": trace,
        "hint": "trace.toolCalls are the run's last tool calls, oldest first; omitted counts \
                 earlier ones. Pass request {\"runId\": \"run_...\"} to read a specific run's trace.",
    });
    ToolResult::ok(payload.to_string())
}

/// `inspect`'s description for one profile's mask. A free function so the
/// manifest a transcript cassette records needs no app handle.
fn inspect_description(mask: InspectMask) -> &'static str {
    if !mask.spreadsheets {
        return if mask.files {
            "Read text and code files (CSV, TSV and HTML included), list directories, fetch URLs, or read this conversation's run ledger (target runs). Omit request for the default read; text supports startLine/endLine file slices. This Code profile does not expose spreadsheet map/query/check, document extraction, or artifact verification; Work and Workbench do. In Code, read workbooks with shell (python3 and openpyxl, if installed) or ask the user to rerun this task in Work. URL text may be a selected excerpt: refetch with focus before concluding a fact is absent. For structured HTML tables use request type tables to list, then table with tableIndex and bounded row/column offsets."
        } else {
            "Fetch a known URL, or read this conversation's run ledger (target runs). Omit request for the default read, or pass a JSON object with type and optional focus. Local files, documents, spreadsheets, and artifact verification are unavailable in this profile. URL text may be a selected excerpt: refetch with focus before concluding a fact is absent. For structured HTML tables use request type tables to list, then table with tableIndex and bounded row/column offsets."
        };
    }
    if !mask.urls {
        return "Inspect project directories, documents or spreadsheets; verify saved artifacts; target runs reads this conversation's trace. Workbench cannot read raw files or fetch URLs. Pass target plus JSON request: start workbooks with {\"type\":\"map\"}, then bounded query; page/narrow partial results. DOCX: open_docx/inspect_docx; PPTX: open_pptx/inspect_pptx; PDF: open_pdf/inspect_pdf. Spreadsheet opening/live routing is automatic; verify reads the saved file.";
    }
    "Inspect a known resource: files, directories, URLs, documents (PDF/PPTX/\
     images; audio files are not supported), and spreadsheets. Pass the target (path, URL, or the resourceId \
     echoed by an earlier result) plus an optional request. Default reads the target \
     (file text, extracted document text, directory listing, fetched URL, spreadsheet \
     summary). DOCX reads through open_docx and inspect_docx. URL tables: request type tables lists static HTML tables; type table plus \
     tableIndex reads bounded structured rows/columns with headers and sourceHash. \
     Spreadsheet requests: {\"type\":\"query\",\"sql\"|\"template\",...} for cell \
     values and audits over the live model, {\"type\":\"render\",\"range\":...} for a PNG \
     (~3,000 tokens — assert first, look second), {\"type\":\"check\"} for the structural \
     audit. Artifact verify (workbooks, DOCX, PPTX, PDF): {\"type\":\"verify\",\"expectedText\":...} verifies a \
     written artifact's extracted text, not image pixels or DOCX image alt text. \
     Inspect DOCX alt text with inspect_docx query:image_placements; review images visually. \
     PDF forms, text boxes, annotations, images and OCR use open_pdf/inspect_pdf. Opening, version selection, \
     and live-model routing are automatic: if a file's version family has a live \
     model, requests read that model, never a stale file copy. Special targets: \
     \"sources\" lists this project's research sources; \"runs\" reads this \
     conversation's run ledger (statuses, errors, per-run tool-call trace) for \
     debugging what a previous run actually did."
}

/// Only native job receipts and a live producer authorize polling semantics.
fn pending_source_poll(
    input: &Value,
    result: &ToolResult,
    is_active: impl Fn(&str) -> bool,
) -> bool {
    if !result.success
        || !input
            .get("target")
            .and_then(Value::as_str)
            .is_some_and(|target| {
                matches!(
                    target.trim().to_ascii_lowercase().as_str(),
                    "sources" | "gr_sources" | "gr"
                )
            })
        || !parse_inspect_request(input).is_ok_and(|(kind, _)| kind == "status")
    {
        return false;
    }
    let Some(payload) = result
        .output
        .as_deref()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
    else {
        return false;
    };
    payload["jobs"].as_array().is_some_and(|jobs| {
        jobs.iter().any(|job| {
            matches!(job["status"].as_str(), Some("queued" | "running"))
                && job["jobId"].as_str().is_some_and(&is_active)
        })
    })
}

const INSPECT_SIDE_EFFECTS: &str =
    "Reads are read-only (files, directories, URLs, documents, spreadsheet summaries). \
     Spreadsheet query/render/check open the target as a live model first, importing it \
     on first touch (model DuckDB file plus SQLite metadata); check additionally \
     records check_* diagnostics rows.";

#[async_trait]
impl Tool for InspectTool {
    fn name(&self) -> &str {
        "inspect"
    }

    fn description(&self) -> &str {
        inspect_description(self.mask)
    }

    fn parameters_schema(&self) -> Value {
        inspect_parameters_schema(self.mask)
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn intent(&self, input: &Value) -> ToolIntent {
        inspect_intent(input, self.mask)
    }

    fn validate_input(&self, input: &Value) -> Result<(), String> {
        validate_inspect_input(input, self.mask)
    }

    fn side_effects(&self) -> &str {
        INSPECT_SIDE_EFFECTS
    }

    fn progress_semantics(
        &self,
        input: &Value,
        result: &ToolResult,
    ) -> super::run_control::ToolProgress {
        if pending_source_poll(input, result, crate::gr::ingestion::is_active) {
            super::run_control::ToolProgress::Waiting
        } else {
            super::run_control::ToolProgress::Evidence
        }
    }

    fn validation_contract(&self) -> Option<ToolValidationContract> {
        Some(ToolValidationContract {
            kind: "missing or invalid parameters",
            markers: &[
                "Missing '",
                "example call:",
                "Example call:",
                "Recovery: Send exactly one",
                "Recovery: display_value",
            ],
            recovery_hint: if self.mask.spreadsheets {
                "Call inspect with an object like {\"target\":\"/path/to/model.xlsx\",\"request\":{\"type\":\"query\",\"template\":\"cell_range\",\"params\":{\"sheet\":\"Sheet1\",\"range\":\"A1:H40\"}}}. request must be a JSON object, not an encoded string. For SQL failures follow the specific Recovery guidance above; change the query before retrying."
            } else {
                "Call inspect with {\"target\":\"https://example.com\",\"request\":{\"type\":\"text\",\"focus\":\"topic\"}}. This profile does not expose native spreadsheet/document operations."
            },
            preserve_original: true,
        })
    }

    async fn execute(&self, input: Value) -> ToolResult {
        if let Err(error) = self.validate_input(&input) {
            return ToolResult::error(error);
        }
        let example = if self.mask.spreadsheets {
            INSPECT_FACADE_EXAMPLE
        } else {
            r#"{"target":"https://example.com","request":{"type":"text","focus":"topic"}}"#
        };
        let target_hint = input
            .get("target")
            .and_then(Value::as_str)
            .map(spreadsheet_target_hint)
            .unwrap_or_default();
        let target = match parse_facade_target(&input, self.default_cwd.as_deref()) {
            Ok(target) => target,
            Err(error) => return ToolResult::error(format!("{error} Example call: {example}")),
        };
        if let Err(error) = check_inspect_spreadsheet_target(self.mask, &target) {
            return ToolResult::error(error);
        }
        if input.get("documentation").is_some() && !matches!(&target, FacadeTarget::Url(_)) {
            return ToolResult::error(INSPECT_DOCUMENTATION_REFUSAL);
        }
        let (mut kind, mut args) = match parse_inspect_request(&input) {
            Ok(parsed) => parsed,
            Err(error) => return ToolResult::error(format!("{error}. Example call: {example}")),
        };
        if let Some(sheet) = target_hint.sheet.clone() {
            args.entry("sheet".to_string())
                .or_insert_with(|| json!(sheet));
        }
        if let Some(range) = target_hint.range.clone() {
            args.entry("range".to_string())
                .or_insert_with(|| json!(range));
        }
        // A bare query is a request to inspect workbook data, not a useful
        // reason to burn a model turn. A precise target hint becomes the
        // safe cell_range template; otherwise fall back to the bounded live
        // summary rather than guessing SQL.
        let bare_query = matches!(kind.as_str(), "query" | "sql")
            && !args.contains_key("sql")
            && !args.contains_key("template");
        let requested_sheet = args
            .get("sheet")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let requested_range = args
            .get("range")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let force_live_summary = bare_query && requested_range.is_none();
        if bare_query {
            if let (Some(sheet), Some(range)) =
                (requested_sheet.as_deref(), requested_range.as_deref())
            {
                kind = "query".to_string();
                args.insert("template".to_string(), json!("cell_range"));
                args.insert(
                    "params".to_string(),
                    json!({ "sheet": sheet, "range": range }),
                );
            } else {
                kind = "summary".to_string();
            }
        }

        // GR source list/status: a project-level read, not a file.
        if let FacadeTarget::Path(path) = &target {
            let raw_target = input
                .get("target")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_ascii_lowercase();
            let _ = path;
            // Run-trace self-debugging: the durable ledger of this
            // conversation's runs, so an agent can answer "what happened
            // on the last run" without shell access to the app database.
            if matches!(raw_target.as_str(), "runs" | "run_log" | "run_trace") {
                let Some(thread_id) = self.conversation_thread_id.clone() else {
                    return ToolResult::error(
                        "Run traces need a conversation-bound run (no thread id).",
                    );
                };
                return inspect_thread_runs(&thread_id, &args);
            }
            if matches!(raw_target.as_str(), "sources" | "gr_sources" | "gr") {
                let Some(project_id) = self.project_id.clone() else {
                    return ToolResult::error("Source list/status needs an active project.");
                };
                let ctx = Arc::new(
                    super::gr_book_tools::GrBookContext::new(Some(project_id))
                        .with_app(self.app.clone().expect("headless inspect has no app")),
                );
                let action = if kind == "status" { "status" } else { "list" };
                let mut delegate = json!({ "action": action });
                if let Some(limit) = args.get("limit").cloned() {
                    delegate["limit"] = limit;
                }
                return super::gr_book_tools::UpdateGrBookSourcesTool::for_facade_reads(ctx)
                    .execute(delegate)
                    .await;
            }
        }

        // URL targets: read-only fetch.
        if let FacadeTarget::Url(url) = &target {
            if !self.mask.urls {
                return ToolResult::error(
                    "This profile's inspect does not fetch URLs. Ask the user to attach \
                     the content instead.",
                );
            }
            let mut delegate = json!({ "url": url });
            if let Some(documentation) = input.get("documentation").cloned() {
                delegate["documentation"] = documentation;
            }
            if let Some(focus) = args.get("focus").cloned() {
                delegate["focus"] = focus;
            }
            if let Some(table_request) = inspect_html_table_request(&kind, &args) {
                delegate["table"] = table_request;
            }
            return UrlFetchTool::with_web_access(self.web_access.clone())
                .execute(delegate)
                .await;
        }

        // Non-spreadsheet path targets: route by extension and request.
        if let FacadeTarget::Path(path) = &target {
            if path.is_dir() {
                if args.get("startLine").is_some() || args.get("endLine").is_some() {
                    return ToolResult::error(
                        "startLine/endLine apply only to plain-text and source file paths",
                    );
                }
                match self.mask.directories {
                    DirectoryScope::None => {
                        return ToolResult::error(
                            "This profile's inspect does not list directories.",
                        )
                    }
                    DirectoryScope::Project => {
                        let Some(root) = self.default_cwd.as_deref().map(Path::new) else {
                            return ToolResult::error(
                                "Workbench directory discovery needs an active project folder.",
                            );
                        };
                        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
                        let candidate = path.canonicalize().unwrap_or_else(|_| path.clone());
                        if !candidate.starts_with(&root) {
                            return ToolResult::error(format!(
                                "Workbench can list only its active project folder '{}'.",
                                root.display()
                            ));
                        }
                    }
                    DirectoryScope::Sandbox => {}
                }
                return ListDirectoryTool::with_cwd(self.default_cwd.clone())
                    .execute(json!({ "path": path.to_string_lossy() }))
                    .await;
            }
            let route = inspect_file_route(self.mask, path);
            if route != InspectFileRoute::Workbook {
                let extension = extension_of(path);
                if let Some(result) = inspect_verify_or_pdf_redirect(
                    &self.sandbox,
                    self.default_cwd.as_deref(),
                    self.mask,
                    &kind,
                    &args,
                    path,
                )
                .await
                {
                    return result;
                }
                if route == InspectFileRoute::Document {
                    if !self.mask.documents {
                        return ToolResult::error(
                            "This profile's inspect does not read documents.",
                        );
                    }
                    if matches!(extension.as_str(), "docx" | "docm") {
                        return ToolResult::error("Use open_docx with {source:path}, then inspect_docx with its docx_id and revision. DOCX semantics use the canonical GlassDocx tools.");
                    }
                    return DocumentReadTool::with_cwd(
                        self.sandbox.clone(),
                        self.default_cwd.clone(),
                    )
                    .stopped_by(self.run_stop.as_ref())
                    .execute(document_read_delegate(path, &args))
                    .await;
                }
                // Text/code/unknown: raw file read where the profile has
                // filesystem reach, document extraction otherwise (it
                // handles plain text too).
                if self.mask.files {
                    let mut delegate = json!({ "path": path.to_string_lossy() });
                    for field in ["focus", "startLine", "endLine"] {
                        if let Some(value) = args.get(field).cloned() {
                            delegate[field] = value;
                        }
                    }
                    return FileReadTool::with_cwd(self.sandbox.clone(), self.default_cwd.clone())
                        .execute(delegate)
                        .await;
                }
                if self.mask.documents {
                    return DocumentReadTool::with_cwd(
                        self.sandbox.clone(),
                        self.default_cwd.clone(),
                    )
                    .stopped_by(self.run_stop.as_ref())
                    .execute(json!({ "path": path.to_string_lossy() }))
                    .await;
                }
                return ToolResult::error(
                    "This profile's inspect does not read files. Ask the user to attach \
                     the content instead.",
                );
            }
            // Verifying a WORKBOOK means verifying the exported file on
            // disk (package integrity + extracted-text probes), exactly
            // like DOCX/PPTX — a real run asked for this and was told the
            // request type was unknown.
            if kind == "verify" {
                if !self.mask.verify {
                    return ToolResult::error("This profile's inspect does not verify artifacts.");
                }
                return verify_saved_artifact(
                    &self.sandbox,
                    self.default_cwd.as_deref(),
                    args,
                    &path.to_string_lossy(),
                )
                .await;
            }
        }

        // Verify against a resource-id target: the artifact on disk is the
        // model's bound source path.
        if kind == "verify" {
            if !self.mask.verify {
                return ToolResult::error("This profile's inspect does not verify artifacts.");
            }
            if let FacadeTarget::ModelId(model_id) = &target {
                let source_path = spreadsheet_model::get_model_record(model_id)
                    .ok()
                    .and_then(|record| record.source_path)
                    .filter(|path| Path::new(path).exists());
                let Some(source_path) = source_path else {
                    return ToolResult::error(
                        "This model has no exported file to verify yet — export it first \
                         (spreadsheet_edit with {\"export\":{}}), then verify the written \
                         file.",
                    );
                };
                return verify_saved_artifact(
                    &self.sandbox,
                    self.default_cwd.as_deref(),
                    args,
                    &source_path,
                )
                .await;
            }
        }

        // A summary of a never-imported file is a pure file-level read —
        // no import, no side effects, mirrors the old spreadsheet_read /
        // workbook_inspect behavior (live-model routing included).
        if kind == "summary" && !force_live_summary {
            if let FacadeTarget::Path(path) = &target {
                if matches!(
                    crate::agent::resources::resolve_spreadsheet_source(path),
                    crate::agent::resources::SpreadsheetResolution::Fresh
                ) {
                    if self.sandbox.lock().check_path(path, FileOperation::Read)
                        == AccessDecision::Denied
                    {
                        return ToolResult::error(format!(
                            "Access denied: reading '{}' is blocked by security policy",
                            path.display()
                        ));
                    }
                    // Clamped like the retired workbook_inspect tool always
                    // was (1..=50): this is a structure probe, not a data
                    // read — query/render open the live model for that.
                    let max_rows = args
                        .get("maxRows")
                        .and_then(Value::as_u64)
                        .unwrap_or(5)
                        .clamp(1, 50) as usize;
                    return match crate::agent::workbook_tools::inspect_workbook(path, max_rows) {
                        Ok(mut value) => {
                            if let Some(object) = value.as_object_mut() {
                                object.insert("live".to_string(), json!(false));
                                object.insert(
                                    "note".to_string(),
                                    json!(
                                        "File-level read (no live model exists yet). \
                                         query/render/check requests open it as a live model."
                                    ),
                                );
                            }
                            ToolResult::ok(value)
                        }
                        Err(error) => ToolResult::error(error),
                    };
                }
            }
        }

        if let Err(error) = validate_inspect_check_request(&kind, &args) {
            return ToolResult::error(error);
        }
        let model = match open_facade_model(
            self.app.as_ref().expect("headless inspect has no app"),
            &self.sandbox,
            self.default_cwd.as_deref(),
            self.project_id.clone(),
            &target,
            false,
            None,
        )
        .await
        {
            Ok(model) => model,
            Err(error) => return error,
        };
        args.insert("modelId".to_string(), json!(model.model_id));
        let delegate_input = Value::Object(args);
        let result = match kind.as_str() {
            "summary" | "inspect" => SpreadsheetModelInspectTool.execute(delegate_input).await,
            "query" | "sql" => SpreadsheetModelQueryTool.execute(delegate_input).await,
            "render" => {
                SpreadsheetModelRenderTool::new(self.sandbox.clone(), self.default_cwd.clone())
                    .execute(delegate_input)
                    .await
            }
            "check" | "audit" => SpreadsheetModelCheckTool.execute(delegate_input).await,
            "map" => SpreadsheetModelMapTool.execute(delegate_input).await,
            other => return ToolResult::error(workbook_type_refusal(other, example)),
        };
        facade_result(result, &model)
    }

    fn evidence_from_result(&self, input: &Value, result: &ToolResult) -> Vec<EvidenceRecord> {
        // Delegate evidence capture to whichever reader served the target:
        // URL fetches and document reads keep their citation records, and
        // spreadsheet query requests keep the live-cell evidence — exactly
        // as the standalone tools did.
        let target = input
            .get("target")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let Ok((kind, args)) = parse_inspect_request(input) else {
            return Vec::new();
        };
        if target.starts_with("http://") || target.starts_with("https://") {
            let mut delegate = json!({ "url": target });
            if let Some(documentation) = input.get("documentation").cloned() {
                delegate["documentation"] = documentation;
            }
            if let Some(focus) = args.get("focus").cloned() {
                delegate["focus"] = focus;
            }
            return UrlFetchTool::with_web_access(self.web_access.clone())
                .evidence_from_result(&delegate, result);
        }
        if matches!(kind.as_str(), "query" | "sql") {
            return SpreadsheetModelQueryTool.evidence_from_result(&Value::Object(args), result);
        }
        if !target.starts_with("sheet_model_") {
            let path = resolve_path(target, self.default_cwd.as_deref());
            if !is_spreadsheet_extension(&path)
                && (is_document_extension(&path) || extension_of(&path) == "pdf")
                && kind != "verify"
            {
                return DocumentReadTool::with_cwd(self.sandbox.clone(), self.default_cwd.clone())
                    .evidence_from_result(&json!({ "path": path.to_string_lossy() }), result);
            }
        }
        Vec::new()
    }

    fn outcome(&self, input: &Value, result: &ToolResult) -> ToolOutcome {
        let mut outcome = ToolOutcome {
            evidence: self.evidence_from_result(input, result),
            activity: result
                .output
                .as_deref()
                .map(|output| super::tool_activity::inspect(input, output))
                .unwrap_or(Value::Null),
            ..ToolOutcome::default()
        };
        if inspect_is_model_backed(input, self.mask) {
            outcome.effects = spreadsheet_result_effects(input, result, false);
        }
        outcome.effects.extend(inspect_text_checks(
            input,
            result,
            self.default_cwd.as_deref(),
        ));
        outcome.effects.extend(inspect_verified_artifact(
            input,
            result,
            self.default_cwd.as_deref(),
        ));
        outcome
    }
}

/// Every inspect verify request runs this one delegate: `path` is the saved
/// file to check, `args` the request's own verify fields.
pub(crate) async fn verify_saved_artifact(
    sandbox: &Arc<Mutex<FileSandbox>>,
    default_cwd: Option<&str>,
    args: serde_json::Map<String, Value>,
    path: &str,
) -> ToolResult {
    let mut delegate = Value::Object(args);
    delegate["path"] = json!(path);
    ArtifactVerifyTool::with_cwd(sandbox.clone(), default_cwd.map(str::to_string))
        .execute(delegate)
        .await
}

/// The two branches `inspect` takes for a non-spreadsheet file before it
/// falls back to plain extraction: artifact verification (Office + PDF:
/// package integrity, extracted-text probes, structure, optional render
/// PNG), and a PDF-specific read kind, which the canonical GlassPDF tools
/// serve: it is refused with the `inspect_pdf` query that replaces it, so
/// no second PDF read path sits beside the canonical one. `None` when the
/// request is neither; a PDF's default read (`summary`) and `text` fall
/// through to document extraction, which cites its passages. It needs no app handle, which is what lets the PDF
/// transcript cassettes record real inspect results.
async fn inspect_verify_or_pdf_redirect(
    sandbox: &Arc<Mutex<FileSandbox>>,
    default_cwd: Option<&str>,
    mask: InspectMask,
    kind: &str,
    args: &serde_json::Map<String, Value>,
    path: &Path,
) -> Option<ToolResult> {
    if kind == "verify" {
        if !mask.verify {
            return Some(ToolResult::error(
                "This profile's inspect does not verify artifacts.",
            ));
        }
        return Some(
            verify_saved_artifact(sandbox, default_cwd, args.clone(), &path.to_string_lossy())
                .await,
        );
    }
    let query = pdf_read_redirect(kind)?;
    if extension_of(path) != "pdf" {
        return None;
    }
    if !mask.documents {
        return Some(ToolResult::error(
            "This profile's inspect does not read documents.",
        ));
    }
    Some(ToolResult::error(format!(
        "PDF '{kind}' reads use the canonical GlassPDF tools: open_pdf {{\"source\":\"{}\"}}, \
         then inspect_pdf with its pdf_id and revision and query {query}. inspect's default \
         read (no request) still extracts a PDF's text with citations.",
        path.display()
    )))
}

/// The `inspect_pdf` query each retired `inspect` PDF read kind became.
fn pdf_read_redirect(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "render" => r#"{"kind":"render","page":1,"width_px":1200}"#,
        "forms" => "{kind:'forms'}",
        "geometry" => "{kind:'content', page} (text spans with boxes in PDF points)",
        "annotations" => "{kind:'annotations', page?}",
        "images" => "{kind:'images', page}",
        "ocr" => "{kind:'ocr', pages:[...]} (when open_pdf reports capabilities.ocr)",
        _ => return None,
    })
}

/// The saved artifact a successful inspect verify request proved, read from
/// the receipt `verify_saved_artifact` returns. Only a receipt whose
/// required checks passed (ok:true) counts, and only for the file it names —
/// never a renderer's derived PDF or image path.
pub(crate) fn inspect_verified_artifact(
    input: &Value,
    result: &ToolResult,
    cwd: Option<&str>,
) -> Option<ToolEffect> {
    if !parse_inspect_request(input).is_ok_and(|(kind, _)| kind == "verify") {
        return None;
    }
    let receipt: Value = serde_json::from_str(result.output.as_deref()?).ok()?;
    if receipt.get("ok") != Some(&Value::Bool(true)) {
        return None;
    }
    receipt
        .get("path")
        .or_else(|| input.get("target"))
        .and_then(Value::as_str)
        .filter(|path| !path.trim().is_empty())
        .map(|path| ToolEffect::ArtifactVerified {
            path: resolve_path(path, cwd),
        })
}

fn inspect_text_checks(
    input: &Value,
    result: &ToolResult,
    cwd: Option<&str>,
) -> Option<ToolEffect> {
    if !parse_inspect_request(input).is_ok_and(|(kind, _)| kind == "verify") {
        return None;
    }
    let receipt: Value = serde_json::from_str(result.output.as_deref()?).ok()?;
    let path = receipt.get("path")?.as_str()?;
    super::artifact_verify_tool::artifact_text_checks(&receipt, resolve_path(path, cwd))
}

/// The apply path's teaching example is already a facade call; one source.
const SPREADSHEET_EDIT_EXAMPLE: &str = spreadsheet_model_tools::APPLY_EXAMPLE;

/// `spreadsheet_edit`'s description: the tool presents it, and the Workbench
/// tool size lock measures it without an app handle.
pub(crate) const SPREADSHEET_EDIT_DESCRIPTION: &str = "Edit target (file path/resourceId). For existing-state operations, undo/redo or restore, \
    inspect current cells/structure and pass that read's snapshotId/ledgerSeq as expectedSnapshotId/expectedLedgerSeq. \
    Conflict applies nothing: re-read, review coordinates, then retry; never just replace tokens. \
    Own receipts supply snapshotId/sequence for later edits. \
    operations recalculate as one undoable ledger batch; trailing autofit_columns adds a second. \
    restore:{snapshotId} replays a historical snapshot. export:{path?,format?,confirmRebuild?} writes a file \
    only when requested, optionally after operations. Uses live-family models; reuses unchanged imports, otherwise imports. mode:create starts an empty workbook at a NEW path and supplies its initial revision. \
    Receipts: resourceId, sequence, snapshotId, changed-cell counts/ranges, sheets and failing/stale assertions. \
    Read values back with inspect.";

pub(crate) fn spreadsheet_edit_parameters_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "expectedLedgerSeq": { "type": "integer", "description": "ledgerSeq from the same inspect read; required with expectedSnapshotId." },
            "expectedSnapshotId": { "type": "string", "description": "snapshotId from that inspect read; the current state, not restore.snapshotId. Required for existing-state mutations." },
            "target": {
                "type": "string",
                "description": "Spreadsheet file path, or a resourceId echoed by an earlier result. A resource may be addressed as resourceId!Sheet!Range. With mode:\"create\", the not-yet-existing file the new model is bound to."
            },
            "mode": {
                "type": "string",
                "enum": ["update", "create"],
                "default": "update",
                "description": "\"create\" starts an empty one-sheet model bound to a NEW target path (fails if the file exists)."
            },
            "title": { "type": "string", "description": "Optional title for a created model." },
            "operations": {
                "type": "array",
                "items": spreadsheet_model_tools::operation_items_schema(),
                "minItems": 1,
                "description": spreadsheet_model_tools::OPERATIONS_GUIDANCE
            },
            "restore": {
                "type": "object",
                "description": "{\"snapshotId\": \"...\"} — rebuild the model from its ledger at that snapshot. Omit snapshotId to rebuild at the latest state."
            },
            "export": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "format": {"type": "string", "enum": ["xlsx", "csv", "pdf"]},
                    "selections": spreadsheet_model_tools::pdf_selection_schema(),
                    "confirmRebuild": {"type": "boolean"},
                    "allowFormulaErrors": {"type": "boolean"}
                },
                "additionalProperties": false,
                "description": "Write a requested file. PDF requires selections:[{sheet,range?}] and installed LibreOffice; source-derived printing retains dependencies, uses workbook order and reports layout/cache limits. Export refuses formula errors not proven inherited from the source unless explicitly preserved with allowFormulaErrors; inherited source errors and retained calculation limits are allowed and disclosed. A lossy rebuild is refused until confirmRebuild requests consent. Default: a versioned sibling for imports/PDF, bound path for created XLSX/CSV, Downloads otherwise."
            },
            "saveAs": {
                "type": "string",
                "description": "Shorthand for export with an explicit output path."
            }
        },
        "required": ["target"]
    })
}

/// An export carrying `confirmRebuild` agrees to lose parts of the user's
/// workbook. That consent is the user's, so the call is Destructive and the
/// gate asks for it exactly as it would for any destructive action in the
/// run's permission mode.
fn spreadsheet_edit_intent(input: &Value) -> ToolIntent {
    let category = if input
        .get("export")
        .is_some_and(spreadsheet_model_tools::export_confirms_rebuild)
    {
        ToolCategory::Destructive
    } else {
        ToolCategory::Write
    };
    let mut intent = ToolIntent::new(category).with_resource(ToolResourceIntent::Spreadsheet {
        target: input
            .get("target")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(canonical_spreadsheet_target),
        model_backed: true,
    });
    if !target_is_resource_id(input) {
        // Create mode binds a FUTURE export target rather than reading one.
        let creates = matches!(
            input.get("mode").and_then(Value::as_str).map(str::trim),
            Some("create" | "new")
        );
        if let Some(target) = super::tools::path_argument(input, "target") {
            intent = intent.touching(
                canonical_spreadsheet_target(target),
                if creates {
                    FileOperation::Write
                } else {
                    FileOperation::Read
                },
            );
        }
    }
    intent = intent.touching_any(input, &["saveAs", "save_as"], FileOperation::Write);
    if let Some(export) = input.get("export") {
        intent = intent.touching_arg(export, "path", FileOperation::Write);
    }
    intent
}

/// `spreadsheet_edit` — the one spreadsheet mutation tool (Stage A).
/// Operations may include an explicit export; restore remains exclusive.
pub struct SpreadsheetEditTool {
    app: AppHandle,
    sandbox: Arc<Mutex<FileSandbox>>,
    default_cwd: Option<String>,
    project_id: Option<String>,
    actor: String,
    grounding: Arc<Mutex<GroundingLedger>>,
    model_scope: Option<String>,
    publications: Arc<super::tool_gate::PublicationRefusalCheck>,
    run_stop: Option<Arc<std::sync::atomic::AtomicBool>>,
    output_owner: Option<super::salvage::WorkbookOutputOwner>,
}

impl SpreadsheetEditTool {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app: AppHandle,
        sandbox: Arc<Mutex<FileSandbox>>,
        default_cwd: Option<String>,
        project_id: Option<String>,
        actor: String,
        grounding: Arc<Mutex<GroundingLedger>>,
        model_scope: Option<String>,
        publications: Arc<super::tool_gate::PublicationRefusalCheck>,
    ) -> Self {
        Self {
            app,
            sandbox,
            default_cwd,
            project_id,
            actor,
            grounding,
            model_scope,
            publications,
            run_stop: None,
            output_owner: None,
        }
    }

    pub(crate) fn retaining_outputs(
        mut self,
        owner: Option<super::salvage::WorkbookOutputOwner>,
    ) -> Self {
        self.output_owner = owner;
        self
    }

    pub fn stopped_by(mut self, run_stop: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.run_stop = Some(run_stop);
        self
    }
}

#[async_trait]
impl Tool for SpreadsheetEditTool {
    fn name(&self) -> &str {
        "spreadsheet_edit"
    }

    fn description(&self) -> &str {
        SPREADSHEET_EDIT_DESCRIPTION
    }

    fn parameters_schema(&self) -> Value {
        spreadsheet_edit_parameters_schema()
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Write
    }

    fn intent(&self, input: &Value) -> ToolIntent {
        spreadsheet_edit_intent(input)
    }

    fn side_effects(&self) -> &str {
        "operations/restore mutate the live model (ledger event, live recalculation, undo \
         entry) but write no user files. export writes the workbook to disk with versioned \
         defaults, backups, and rebuild consent rails. A path target with no existing model \
         is imported first (model DuckDB file plus SQLite metadata)."
    }

    fn validation_contract(&self) -> Option<ToolValidationContract> {
        Some(ToolValidationContract {
            kind: "missing or invalid parameters",
            markers: &["Missing '", "example call:", "Example call:"],
            recovery_hint: "Call spreadsheet_edit with an object like {\"target\":\"/path/to/model.xlsx\",\"operations\":[{\"type\":\"set_cells\",\"sheet_name\":\"Sheet1\",\"cells\":[{\"cell_ref\":\"B2\",\"value\":123}]}]} — or {\"target\":...,\"export\":{}} to write the file.",
            preserve_original: true,
        })
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let target = match parse_facade_target(&input, self.default_cwd.as_deref()) {
            Ok(target) => target,
            Err(error) => {
                return ToolResult::error(format!(
                    "{error} Example call: {SPREADSHEET_EDIT_EXAMPLE}"
                ))
            }
        };
        let create = spreadsheet_edit_is_create(&input);
        let action = match parse_spreadsheet_edit_action(&input, create) {
            Ok(action) => action,
            Err(error) => return ToolResult::error(error),
        };

        let model = match open_facade_model(
            &self.app,
            &self.sandbox,
            self.default_cwd.as_deref(),
            self.project_id.clone(),
            &target,
            create,
            input.get("title").and_then(Value::as_str),
        )
        .await
        {
            Ok(model) => model,
            Err(error) => return error,
        };

        // Existing-state mutations must be based on an explicit read. Only a
        // newly created empty workbook can supply its initial state here.
        let expected_sequence = if create {
            spreadsheet_model::query_model(&model.model_id, "SELECT 1", 1)
                .ok()
                .and_then(|read| read.ledger_seq)
        } else {
            input.get("expectedLedgerSeq").and_then(Value::as_i64)
        };
        let expected_snapshot = if create {
            spreadsheet_model::get_model_record(&model.model_id)
                .ok()
                .and_then(|record| record.active_snapshot_id)
        } else {
            input
                .get("expectedSnapshotId")
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let (action, export_after) = match action {
            SpreadsheetEditAction::OperationsAndExport(operations, export) => {
                (SpreadsheetEditAction::Operations(operations), Some(export))
            }
            action => (action, None),
        };
        let result = match action {
            SpreadsheetEditAction::Operations(operations) => {
                let mut delegate = SpreadsheetModelApplyTool::new(
                    self.app.clone(),
                    self.actor.clone(),
                    self.grounding.clone(),
                );
                if let Some(run_stop) = &self.run_stop {
                    delegate = delegate.stopped_by(run_stop.clone());
                }
                delegate
                    .execute(json!({
                        "modelId": model.model_id,
                        "expectedSnapshotId": expected_snapshot,
                        "expectedLedgerSeq": expected_sequence,
                        "operations": operations,
                    }))
                    .await
            }
            SpreadsheetEditAction::Restore(restore) => {
                let mut delegate = json!({ "modelId": model.model_id, "expectedSnapshotId": expected_snapshot, "expectedLedgerSeq": expected_sequence });
                if let Some(snapshot_id) = restore
                    .get("snapshotId")
                    .or_else(|| restore.get("snapshot_id"))
                    .and_then(Value::as_str)
                {
                    delegate["snapshotId"] = json!(snapshot_id);
                }
                SpreadsheetModelRestoreTool::new(self.app.clone())
                    .execute(delegate)
                    .await
            }
            SpreadsheetEditAction::Export(export) => {
                let mut delegate = export;
                if let Some(object) = delegate.as_object_mut() {
                    object.insert("modelId".to_string(), json!(model.model_id));
                }
                SpreadsheetModelExportTool::new(
                    self.app.clone(),
                    self.sandbox.clone(),
                    self.default_cwd.clone(),
                    self.model_scope.clone(),
                    self.publications.clone(),
                    super::tool_gate::AdmittedCall::of(self, &input),
                )
                .execute(delegate)
                .await
            }
            SpreadsheetEditAction::OperationsAndExport(_, _) => unreachable!("split above"),
            // mode:"create" with no action group: the open itself is the
            // work — report the created model.
            SpreadsheetEditAction::CreateOnly => ToolResult::ok(json!({ "created": true })),
        };
        if export_after.is_some() && result.success {
            if let Some(owner) = &self.output_owner {
                owner.before_export(
                    &model.model_id,
                    export_after
                        .as_ref()
                        .and_then(|export| export.get("path"))
                        .and_then(Value::as_str),
                );
            }
        }
        #[cfg(feature = "eval-runner")]
        if let Some(source_path) = model
            .source_path
            .as_deref()
            .filter(|_| export_after.is_some() && result.success)
        {
            crate::desktop_eval::checkpoint(
                "workbook_applied",
                Path::new(source_path),
                json!({"modelId":model.model_id}),
            );
        }
        if let Some(mut export) = export_after.filter(|_| result.success) {
            export
                .as_object_mut()
                .expect("validated export")
                .insert("modelId".into(), json!(model.model_id));
            let exported = SpreadsheetModelExportTool::new(
                self.app.clone(),
                self.sandbox.clone(),
                self.default_cwd.clone(),
                self.model_scope.clone(),
                self.publications.clone(),
                super::tool_gate::AdmittedCall::of(self, &input),
            )
            .execute(export)
            .await;
            return combined_spreadsheet_edit_export(result, exported, &model);
        }
        facade_result(result, &model)
    }

    fn effects_after_failure(&self, input: &Value, result: &ToolResult) -> Vec<ToolEffect> {
        let committed = result
            .output
            .as_deref()
            .and_then(leading_result_json)
            .is_some_and(|receipt| receipt.get("editApplied") == Some(&json!(true)));
        if committed {
            spreadsheet_result_effects(input, result, true)
        } else {
            Vec::new()
        }
    }

    fn outcome(&self, input: &Value, result: &ToolResult) -> ToolOutcome {
        ToolOutcome {
            effects: spreadsheet_result_effects(input, result, true),
            activity: result
                .output
                .as_deref()
                .map(|output| super::tool_activity::spreadsheet_edit(input, output))
                .unwrap_or(Value::Null),
            ..ToolOutcome::default()
        }
    }
}

fn combined_spreadsheet_edit_export(
    edit: ToolResult,
    export: ToolResult,
    model: &FacadeModel,
) -> ToolResult {
    let edit_receipt = edit
        .output
        .as_deref()
        .and_then(leading_result_json)
        .unwrap_or(Value::Null);
    let mut receipt = export
        .output
        .as_deref()
        .and_then(leading_result_json)
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    receipt["edit"] = edit_receipt;
    receipt["editApplied"] = json!(true);
    receipt["exported"] = json!(export.success);
    let mut result = facade_result(ToolResult::ok(receipt), model);
    if !export.success {
        result.success = false;
        result.error = Some(format!("Edits applied to the live model, but no requested export completed. Retry export only; do not reapply operations. {}", export.error.unwrap_or_default()));
    }
    result
}

fn spreadsheet_result_effects(
    input: &Value,
    result: &ToolResult,
    include_mutations: bool,
) -> Vec<ToolEffect> {
    let Some(root) = result.output.as_deref().and_then(leading_result_json) else {
        return Vec::new();
    };
    let Some(resource_id) = root.get("resourceId").and_then(Value::as_str) else {
        return Vec::new();
    };
    let resource_id = resource_id.to_string();
    let mut effects = vec![ToolEffect::SpreadsheetOpened {
        resource_id: resource_id.clone(),
        source_path: root
            .get("sourcePath")
            .and_then(Value::as_str)
            .map(str::to_string),
    }];
    if !include_mutations {
        return effects;
    }
    if (result.success || root.get("editApplied") == Some(&json!(true)))
        && input
            .get("operations")
            .is_some_and(|value| !value.is_null())
    {
        effects.push(ToolEffect::SpreadsheetEdited {
            resource_id: resource_id.clone(),
        });
    }
    if result.success
        && root.get("exported") != Some(&json!(false))
        && ["export", "saveAs", "save_as"]
            .iter()
            .any(|key| input.get(*key).is_some_and(|value| !value.is_null()))
    {
        if let Some(path) = root
            .get("path")
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty())
        {
            effects.push(ToolEffect::SpreadsheetExported {
                resource_id,
                path: path.into(),
            });
        }
    }
    effects
}

fn leading_result_json(output: &str) -> Option<Value> {
    let json = output
        .split_once("\n\nCiteable evidence (numbers are stable for this entire run):")
        .map_or(output, |(json, _)| json)
        .trim();
    serde_json::from_str(json).ok()
}

fn spreadsheet_edit_is_create(input: &Value) -> bool {
    matches!(
        input.get("mode").and_then(Value::as_str).map(str::trim),
        Some("create" | "new")
    )
}

/// The one action group a spreadsheet_edit call performs.
pub(super) enum SpreadsheetEditAction {
    Operations(Value),
    OperationsAndExport(Value, Value),
    Restore(Value),
    Export(Value),
    CreateOnly,
}

/// Validate all options before opening or editing. Operations plus export is
/// sequential, with explicit partial-success evidence if publication fails.
pub(super) fn parse_spreadsheet_edit_action(
    input: &Value,
    create: bool,
) -> Result<SpreadsheetEditAction, String> {
    let object = input
        .as_object()
        .ok_or("spreadsheet_edit expects an object")?;
    // The discoverable schema owns field names. Only the saved snake-case
    // save_as alias is accepted outside it; do not maintain another allowlist.
    let schema = spreadsheet_edit_parameters_schema();
    let fields = schema["properties"]
        .as_object()
        .expect("spreadsheet edit properties");
    for key in object.keys() {
        if !fields.contains_key(key) && key != "save_as" {
            let hint = if matches!(
                key.as_str(),
                "path"
                    | "format"
                    | "confirmRebuild"
                    | "confirm_rebuild"
                    | "allowFormulaErrors"
                    | "allow_formula_errors"
            ) {
                format!(" Put it inside 'export.{key}'.")
            } else {
                " Use target, mode, title and one of operations, restore or export.".into()
            };
            return Err(format!("Unknown spreadsheet_edit field '{key}'.{hint} Example call: {{\"target\":\"model.xlsx\",\"export\":{{\"path\":\"updated.xlsx\"}}}}"));
        }
    }
    let operations = input.get("operations").filter(|value| !value.is_null());
    let restore = input.get("restore").filter(|value| !value.is_null());
    let save_as = input
        .get("saveAs")
        .or_else(|| input.get("save_as"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let export = input
        .get("export")
        .filter(|value| !value.is_null())
        .cloned()
        .or_else(|| save_as.map(|path| json!({ "path": path })));
    if restore.is_some() && (operations.is_some() || export.is_some()) {
        return Err(
            "restore must be the only action; operations may be combined with export.".into(),
        );
    }
    if let Some(export) = &export {
        spreadsheet_model_tools::validate_export_options(export)?;
    }
    if let (Some(operations), Some(export)) = (operations, export.as_ref()) {
        return Ok(SpreadsheetEditAction::OperationsAndExport(
            operations.clone(),
            export.clone(),
        ));
    }
    if let Some(operations) = operations {
        return Ok(SpreadsheetEditAction::Operations(operations.clone()));
    }
    if let Some(restore) = restore {
        return Ok(SpreadsheetEditAction::Restore(restore.clone()));
    }
    if let Some(export) = export {
        // Validate before opening/importing the workbook; the real model id
        // binds after resolution, so only the options are checked here.
        // Malformed options must never be ignored.
        spreadsheet_model_tools::validate_export_options(&export)?;
        return Ok(SpreadsheetEditAction::Export(export));
    }
    if create {
        return Ok(SpreadsheetEditAction::CreateOnly);
    }
    Err(format!(
        "Nothing to do: pass 'operations' (edits), 'restore' (ledger replay), or 'export' \
         (file write) — or mode:\"create\" to start an empty model. Example call: \
         {SPREADSHEET_EDIT_EXAMPLE}"
    ))
}

const SEARCH_EXAMPLE: &str = r#"{"query":"revenue guidance","scope":"web"}"#;

/// `search` — locate information: `files` (pattern search over the project,
/// Workroom only) and `web` (cited web research). Corpus (Grounded Research
/// book) scope arrives with Stage C.
pub struct SearchTool {
    default_cwd: Option<String>,
    /// File-scope search reads file contents, so it needs the same policy
    /// object `inspect` uses. Without it this tool was the one read surface
    /// with no sandbox at all.
    sandbox: Arc<Mutex<FileSandbox>>,
    web_access: Arc<WebAccess>,
    mask: SearchMask,
    /// Corpus-scope dependencies (GR book retrieval). None outside app
    /// contexts (unit tests) — corpus scope then reports unavailable.
    gr_context: Option<Arc<super::gr_book_tools::GrBookContext>>,
    search_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    description: String,
}

/// What one profile's `search` says it does: only the scopes its mask
/// allows, and citation markers only for the scopes that carry them.
fn search_description(mask: SearchMask) -> String {
    let mut text = String::from("Search for information.");
    if mask.web {
        text.push_str(
            " scope:\"web\" (default) searches the web and returns compact cited excerpts \
             (query, plus optional count/freshness).",
        );
    }
    if mask.corpus {
        text.push_str(
            " scope:\"corpus\" searches the project's ingested Grounded Research sources and \
             returns cited passages (optional maxResults, sourceFilters).",
        );
    }
    if mask.files {
        text.push_str(
            " scope:\"files\" searches file contents in the project (query is a Rust regex; \
             escape literal metacharacters, e.g. foo\\( to find foo(; \
             optional path and include glob). It covers plain text and .docx, .xlsx, .xlsm, \
             .pptx and .pdf text, with the page, slide, sheet row or paragraph of each match. \
             Not covered: scanned PDFs, speaker notes, formulas, and number formats (search \
             1250, not 1,250). The result lists what was skipped; the text may be there.",
        );
    }
    text.push_str(match (mask.web, mask.corpus) {
        (true, true) => {
            " Web and corpus results carry stable citation markers; reuse them as shown."
        }
        (true, false) => " Web results carry stable citation markers; reuse them as shown.",
        (false, true) => " Corpus results carry stable citation markers; reuse them as shown.",
        (false, false) => "",
    });
    text
}

/// The `search` schema for one mask: scopes, and scope-specific fields, the
/// profile cannot use are not advertised.
fn search_parameters_schema(mask: SearchMask) -> Value {
    let query = if mask.files {
        "What to find: a web query, or a Rust regex for file contents in scope files. Escape literal metacharacters, e.g. foo\\( to find foo(."
    } else {
        "What to find."
    };
    let mut properties = json!({
        "query": { "type": "string", "description": query },
        "scope": { "type": "string", "enum": mask.scopes(), "default": "web" },
    });
    if mask.corpus {
        properties["maxResults"] =
            json!({ "type": "integer", "description": "corpus scope: passages to return." });
        properties["sourceFilters"] = json!({ "type": "array", "items": { "type": "string" }, "description": "corpus scope: restrict to these source ids." });
    }
    if mask.files {
        properties["path"] = json!({ "type": "string", "description": "files scope: directory to search (defaults to the project folder)." });
        properties["include"] =
            json!({ "type": "string", "description": "files scope: filename glob such as *.ts." });
    }
    if mask.web {
        properties["count"] =
            json!({ "type": "integer", "description": "web scope: result count." });
        properties["freshness"] = json!({ "type": "string", "description": "web scope: recency filter passed to the search provider." });
        properties["documentation"] = super::web_access::DocumentationRequest::schema();
    }
    json!({ "type": "object", "properties": properties, "required": ["query"] })
}

/// The refusal for a file search the mask does not allow: what this
/// profile's search does cover, and where a local file can be found
/// instead when the profile's inspect lists folders.
fn files_scope_refusal(mask: SearchMask) -> String {
    let covered: Vec<&str> = [
        ("the web", mask.web),
        ("the project's ingested sources", mask.corpus),
    ]
    .into_iter()
    .filter_map(|(scope, allowed)| allowed.then_some(scope))
    .collect();
    let mut refusal = format!(
        "This profile's search covers {} only; file search is not available here.",
        covered.join(" and ")
    );
    if mask.folders_via_inspect {
        refusal.push_str(" To find a local file, call inspect with the folder path.");
    }
    refusal
}

impl SearchTool {
    pub fn new(
        sandbox: Arc<Mutex<FileSandbox>>,
        default_cwd: Option<String>,
        web_access: Arc<WebAccess>,
        mask: SearchMask,
    ) -> Self {
        Self {
            default_cwd,
            sandbox,
            web_access,
            mask,
            gr_context: None,
            search_cancel: None,
            description: search_description(mask),
        }
    }

    pub fn with_gr_context(mut self, ctx: Arc<super::gr_book_tools::GrBookContext>) -> Self {
        self.gr_context = Some(ctx);
        self
    }

    pub fn stopped_by(mut self, run_stop: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.search_cancel = Some(run_stop);
        self
    }

    fn scope_of(&self, input: &Value) -> String {
        input
            .get("scope")
            .and_then(Value::as_str)
            .map(|scope| scope.trim().to_ascii_lowercase())
            .filter(|scope| !scope.is_empty())
            // Web is the default: every profile that ships search may use
            // it, and discovery questions are the common case.
            .unwrap_or_else(|| "web".to_string())
    }
}

/// The `search` scopes that read files in the project.
fn is_files_scope(scope: &str) -> bool {
    matches!(scope, "files" | "file" | "code")
}

#[async_trait]
impl Tool for SearchTool {
    fn name(&self) -> &str {
        "search"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters_schema(&self) -> Value {
        search_parameters_schema(self.mask)
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn intent(&self, input: &Value) -> ToolIntent {
        // `search` with scope:"files" greps a directory tree. It was absent
        // from the gate's tool-name table and its GrepTool delegate never
        // consulted the sandbox, so it read files `inspect` refused.
        // It reads the scope as `execute` does, so every spelling that
        // reads files declares the folder it reads.
        let intent = ToolIntent::new(ToolCategory::Read);
        if is_files_scope(&self.scope_of(input)) {
            intent.touching_arg(input, "path", FileOperation::List)
        } else {
            intent
        }
    }

    fn side_effects(&self) -> &str {
        "Read-only. Web scope fetches result pages within the project's web access policy."
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let Some(query) = input
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return ToolResult::error(format!(
                "Missing 'query' parameter. Example call: {SEARCH_EXAMPLE}"
            ));
        };
        let scope = self.scope_of(&input);
        if input.get("documentation").is_some() && scope != "web" {
            return ToolResult::error("documentation context is only supported for web search.");
        }
        match scope.as_str() {
            scope if is_files_scope(scope) => {
                if !self.mask.files {
                    return ToolResult::error(files_scope_refusal(self.mask));
                }
                let path = super::tools::path_argument(&input, "path")
                    .map(str::to_owned)
                    .or_else(|| self.default_cwd.clone())
                    .unwrap_or_else(|| ".".to_string());
                let mut delegate = json!({ "pattern": query, "path": path });
                if let Some(include) = input.get("include").cloned() {
                    delegate["include"] = include;
                }
                GrepTool::with_sandbox(self.sandbox.clone(), self.default_cwd.clone())
                    .documents_via_inspect(self.mask.documents_via_inspect)
                    .stopped_by(self.search_cancel.clone())
                    .execute(delegate)
                    .await
            }
            "corpus" | "sources" | "book" => {
                if !self.mask.corpus {
                    return ToolResult::error(
                        "This profile's search does not cover the project's ingested \
                         sources.",
                    );
                }
                let Some(ctx) = &self.gr_context else {
                    return ToolResult::error(
                        "Corpus search needs an active project with ingested sources.",
                    );
                };
                let mut delegate = json!({ "query": query });
                for (key, alias) in [
                    ("max_results", "maxResults"),
                    ("source_filters", "sourceFilters"),
                ] {
                    if let Some(value) = input.get(key).or_else(|| input.get(alias)).cloned() {
                        delegate[key] = value;
                    }
                }
                super::gr_book_tools::QueryGrBookTool::new(ctx.clone())
                    .execute(delegate)
                    .await
            }
            "web" => {
                if !self.mask.web {
                    return ToolResult::error("This profile's search does not reach the web.");
                }
                let mut delegate = json!({ "query": query });
                for key in ["count", "fetchCount", "freshness", "documentation"] {
                    if let Some(value) = input.get(key).cloned() {
                        delegate[key] = value;
                    }
                }
                WebResearchTool::with_web_access(self.web_access.clone())
                    .stopped_by(self.search_cancel.clone())
                    .execute(delegate)
                    .await
            }
            other => {
                let valid: Vec<&str> = self
                    .mask
                    .scopes()
                    .into_iter()
                    .map(|scope| {
                        if scope == "web" {
                            "web (default)"
                        } else {
                            scope
                        }
                    })
                    .collect();
                ToolResult::error(format!(
                    "Unknown scope '{other}'. Valid scopes: {}. Example call: {SEARCH_EXAMPLE}",
                    valid.join(", ")
                ))
            }
        }
    }

    fn evidence_from_result(&self, input: &Value, result: &ToolResult) -> Vec<EvidenceRecord> {
        // Corpus-scope evidence is registered inside the delegate (which
        // also records the grounded retrieval); only web scope surfaces
        // records for the loop to register.
        if self.scope_of(input) != "web" {
            return Vec::new();
        }
        let delegate = json!({ "query": input.get("query").cloned().unwrap_or(Value::Null) });
        WebResearchTool::with_web_access(self.web_access.clone())
            .evidence_from_result(&delegate, result)
    }
}

const TEXT_EDIT_EXAMPLE: &str =
    r#"{"path":"src/main.ts","replace":{"old_text":"const a = 1","new_text":"const a = 2"}}"#;

/// `text_edit` — create or atomically modify plain-text and code files.
/// Exactly one action group per call: `content` (create/overwrite), `replace`
/// (surgical find-and-replace), or `source_url` (save one complete HTTP
/// response body as a new local file). Office formats are rejected with a
/// redirect to the substrate editor that owns them.
///
/// A former `hunks` arm (line-anchored edits) remains rejected with a
/// teaching error naming the supported actions, never a silent no-op.
pub struct TextEditTool {
    sandbox: Arc<Mutex<FileSandbox>>,
    default_cwd: Option<String>,
    web_access: Arc<WebAccess>,
    run_stop: Option<Arc<AtomicBool>>,
    download_limit_bytes: u64,
}

const RAW_DATA_DOWNLOAD_LIMIT_BYTES: u64 = 64 * 1024 * 1024;

impl TextEditTool {
    pub fn new(sandbox: Arc<Mutex<FileSandbox>>, default_cwd: Option<String>) -> Self {
        Self {
            sandbox,
            default_cwd,
            web_access: Arc::new(WebAccess::unrestricted()),
            run_stop: None,
            download_limit_bytes: RAW_DATA_DOWNLOAD_LIMIT_BYTES,
        }
    }

    pub fn with_web_access(mut self, web_access: Arc<WebAccess>) -> Self {
        self.web_access = web_access;
        self
    }

    pub fn stopped_by(mut self, run_stop: Arc<AtomicBool>) -> Self {
        self.run_stop = Some(run_stop);
        self
    }

    #[cfg(test)]
    fn with_download_limit(mut self, limit: u64) -> Self {
        self.download_limit_bytes = limit;
        self
    }
}

/// What text_edit teaches instead of a raw write to an Office/PDF path: the
/// substrate tool that edits it, or the conversion a legacy format needs.
fn substrate_editor_for(extension: &str) -> Option<&'static str> {
    use super::office_support::{LEGACY_DOC_HINT, LEGACY_PPT_HINT};
    match extension {
        "xlsx" | "xlsm" | "xls" | "xlsb" | "ods" => Some("edit it with spreadsheet_edit"),
        "docx" | "docm" => Some("edit it with apply_docx_edits"),
        "doc" => Some(LEGACY_DOC_HINT),
        "pptx" | "pptm" | "potx" => Some("edit it with apply_pptx_edits"),
        "ppt" => Some(LEGACY_PPT_HINT),
        "pdf" => Some("edit it with apply_pdf_edits"),
        _ => None,
    }
}

fn safe_url_for_receipt(url: &reqwest::Url) -> (String, bool) {
    let mut safe = url.clone();
    let query_omitted = safe.query().is_some();
    let _ = safe.set_password(None);
    let _ = safe.set_username("");
    safe.set_query(None);
    safe.set_fragment(None);
    (safe.to_string(), query_omitted)
}

fn data_target_rejects_html(path: &Path) -> bool {
    matches!(
        extension_of(path).as_str(),
        "csv" | "tsv" | "json" | "jsonl" | "ndjson" | "parquet" | "feather" | "arrow"
    )
}

fn html_content_type(content_type: Option<&str>) -> bool {
    content_type.is_some_and(|value| {
        let essence = value
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        essence == "text/html" || essence == "application/xhtml+xml"
    })
}

fn body_looks_like_html(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(512)];
    let head = String::from_utf8_lossy(head)
        .trim_start()
        .to_ascii_lowercase();
    head.starts_with("<!doctype html")
        || head.starts_with("<html")
        || head.starts_with("<head")
        || head.starts_with("<body")
}

async fn wait_for_run_stop(run_stop: Option<&Arc<AtomicBool>>) {
    let Some(run_stop) = run_stop else {
        std::future::pending::<()>().await;
        return;
    };
    loop {
        if run_stop.load(Ordering::Relaxed) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

impl TextEditTool {
    async fn save_source_url(&self, path: &str, resolved: &Path, source_url: &str) -> ToolResult {
        let parsed = match reqwest::Url::parse(source_url) {
            Ok(url) if matches!(url.scheme(), "http" | "https") => url,
            Ok(_) => return ToolResult::error("source_url must use http:// or https://."),
            Err(_) => return ToolResult::error("source_url is not a valid HTTP(S) URL."),
        };
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return ToolResult::error(
                "source_url must not contain URL credentials; use a public data URL without embedded secrets.",
            );
        }
        let (safe_source_url, source_query_omitted) = safe_url_for_receipt(&parsed);

        let fs = crate::security::sandbox::SandboxedFs::new(
            self.sandbox.clone(),
            self.default_cwd.clone(),
        );
        if let Err(error) = fs.authorize(path, FileOperation::Write) {
            return ToolResult::error(error);
        }
        if resolved.exists() {
            return ToolResult::error(format!(
                "Refusing to overwrite existing file '{}'; choose a new path.",
                resolved.display()
            ));
        }
        if let Some(parent) = resolved.parent().filter(|parent| parent.exists()) {
            if !parent.is_dir() {
                return ToolResult::error(format!(
                    "Invalid output path '{}': its parent is not a directory.",
                    resolved.display()
                ));
            }
        }
        if let Err(error) = self
            .web_access
            .ensure_url_allowed(source_url, "Data URL fetch")
        {
            return ToolResult::error(error);
        }
        if self
            .run_stop
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return ToolResult::error("Download cancelled before the request; no file was saved.");
        }

        let client = match self.web_access.http_client() {
            Ok(client) => client,
            Err(error) => return ToolResult::error(error),
        };
        let request = client.get(parsed.clone()).header(
            reqwest::header::USER_AGENT,
            "Mozilla/5.0 GlassWork text_edit/source_url",
        );
        let response = tokio::select! {
            _ = wait_for_run_stop(self.run_stop.as_ref()) => {
                return ToolResult::error("Download cancelled while requesting data; no file was saved.");
            }
            response = request.send() => response,
        };
        let mut response = match response {
            Ok(response) => response,
            Err(error) => {
                if let Some(refusal) = super::web_access::private_address_refusal(&error) {
                    return ToolResult::error(format!(
                        "Data URL fetch blocked: {refusal} No file was saved."
                    ));
                }
                let kind = if error.is_timeout() {
                    "timed out"
                } else if error.is_connect() {
                    "could not connect"
                } else {
                    "failed"
                };
                return ToolResult::error(format!(
                    "HTTP request {kind} for {safe_source_url}; no file was saved."
                ));
            }
        };
        let status = response.status();
        let final_url = response.url().clone();
        if let Err(error) = self
            .web_access
            .ensure_url_allowed(final_url.as_str(), "URL redirect")
        {
            return ToolResult::error(error);
        }
        let (safe_final_url, final_query_omitted) = safe_url_for_receipt(&final_url);
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        if !status.is_success() {
            return ToolResult::error(format!(
                "HTTP {} from {safe_final_url}; no file was saved.",
                status.as_u16()
            ));
        }
        if data_target_rejects_html(resolved) && html_content_type(content_type.as_deref()) {
            return ToolResult::error(format!(
                "Refusing to save HTML returned for data file '{}'; no file was saved.",
                resolved.display()
            ));
        }
        if response
            .content_length()
            .is_some_and(|length| length > self.download_limit_bytes)
        {
            return ToolResult::error(format!(
                "Response exceeds the {} byte download limit; no file was saved.",
                self.download_limit_bytes
            ));
        }

        let mut bytes = Vec::new();
        loop {
            let chunk = tokio::select! {
                _ = wait_for_run_stop(self.run_stop.as_ref()) => {
                    return ToolResult::error("Download cancelled while reading data; no file was saved.");
                }
                chunk = response.chunk() => chunk,
            };
            let chunk = match chunk {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(_) => {
                    return ToolResult::error(format!(
                        "Failed to read the HTTP response from {safe_final_url}; no file was saved."
                    ));
                }
            };
            if bytes.len().saturating_add(chunk.len()) > self.download_limit_bytes as usize {
                return ToolResult::error(format!(
                    "Response exceeds the {} byte download limit; no file was saved.",
                    self.download_limit_bytes
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        if data_target_rejects_html(resolved) && body_looks_like_html(&bytes) {
            return ToolResult::error(format!(
                "Refusing to save an HTML response as data file '{}'; no file was saved.",
                resolved.display()
            ));
        }
        if let Err(error) = crate::utils::atomic_file::write_new_file_atomically(resolved, &bytes) {
            return ToolResult::error(error);
        }

        ToolResult::ok(
            serde_json::to_string(&json!({
                "savedPath": resolved,
                "sourceUrl": safe_source_url,
                "finalUrl": safe_final_url,
                "httpStatus": status.as_u16(),
                "contentType": content_type,
                "byteCount": bytes.len(),
                "dataCompleteness": "complete_response_bytes",
                "previewTruncated": false,
                "provenance": {
                    "kind": "http_get_response",
                    "savedBy": "text_edit.source_url",
                    "retrievedAt": chrono::Utc::now().to_rfc3339(),
                    "sourceUrlQueryOmitted": source_query_omitted,
                    "finalUrlQueryOmitted": final_query_omitted
                }
            }))
            .unwrap_or_default(),
        )
    }
}

#[async_trait]
impl Tool for TextEditTool {
    fn name(&self) -> &str {
        "text_edit"
    }

    fn description(&self) -> &str {
        "Create or modify a plain-text/code/data file. Pass 'path' plus exactly one of: \
         'content' (create or overwrite), 'replace' ({old_text,new_text,replace_all?}), or \
         'source_url' (explicitly fetch one known HTTP(S) URL and atomically save the complete \
         response bytes as a new file; never overwrites). URL receipts distinguish complete \
         saved data from bounded inspect previews. Office and PDF files use their substrate tools."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File to create or modify. Relative paths resolve against the project folder." },
                "content": { "type": "string", "description": "Full file content to write (creates or overwrites)." },
                "source_url": { "type": "string", "description": "Known public HTTP(S) data URL. Saves the complete response bytes atomically to a new path; never overwrites. Ordinary inspect URL reads remain read-only and preview-bounded." },
                "replace": {
                    "type": "object",
                    "description": "{\"old_text\": ..., \"new_text\": ..., \"replace_all\"?: bool} — old_text must match exactly.",
                    "properties": {
                        "old_text": { "type": "string" },
                        "new_text": { "type": "string" },
                        "replace_all": { "type": "boolean" }
                    }
                }
            },
            "required": ["path"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Write
    }

    fn intent(&self, input: &Value) -> ToolIntent {
        ToolIntent::new(ToolCategory::Write).touching_arg(input, "path", FileOperation::Write)
    }

    fn side_effects(&self) -> &str {
        "Creates or modifies the named local file. source_url sends one read-only HTTP GET, \
         then creates a new file only after the complete bounded response is available. \
         Failed edits, fetches, cancellation and size-limit refusals leave no partial final file."
    }

    fn input_for_record(&self, input: &Value) -> Value {
        let mut recorded = input.clone();
        if let Some(source_url) = input.get("source_url").and_then(Value::as_str) {
            recorded["source_url"] = match reqwest::Url::parse(source_url) {
                Ok(url) => Value::String(safe_url_for_receipt(&url).0),
                Err(_) => Value::String("[invalid URL omitted]".to_string()),
            };
        }
        recorded
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let Some(path) = super::tools::path_argument(&input, "path") else {
            return ToolResult::error(format!(
                "Missing 'path' parameter. Example call: {TEXT_EDIT_EXAMPLE}"
            ));
        };
        let resolved = resolve_path(path, self.default_cwd.as_deref());
        if let Some(guidance) = substrate_editor_for(&extension_of(&resolved)) {
            return ToolResult::error(format!(
                "'{path}' is an Office/PDF artifact — {guidance}, never as raw text (raw \
                 writes corrupt the package)."
            ));
        }

        let content = input.get("content").filter(|value| !value.is_null());
        let replace = input
            .get("replace")
            .or_else(|| input.get("replacement"))
            .filter(|value| !value.is_null());
        let source_url = input.get("source_url").filter(|value| !value.is_null());
        // A model that learned `hunks` from an older schema must be re-aimed
        // at an action that exists, not answered with an ignored field and
        // an unchanged file.
        if input.get("hunks").is_some_and(|value| !value.is_null()) {
            return ToolResult::error(format!(
                "'hunks' is no longer supported. text_edit takes exactly one of: 'replace' \
                 ({{\"old_text\":...,\"new_text\":...,\"replace_all\"?:bool}}), 'content', or \
                 'source_url' to save complete response bytes. Example call: {TEXT_EDIT_EXAMPLE}"
            ));
        }

        // The host scrubs secret-shaped values from what the model is shown
        // and keeps no mapping back, so writing the marker would replace the
        // real secret. Counting rather than refusing any marker keeps a file
        // that already holds the literal text editable by `replace`.
        let markers = |value: &Value| {
            value
                .as_str()
                .map_or(0, super::tools::redaction_marker_count)
        };
        match (content, replace, source_url) {
            (Some(content), None, None) => {
                if markers(content) > 0 {
                    return ToolResult::error(format!(
                        "text_edit will not write {REDACTED} into '{path}' with content. {}",
                        super::tools::REDACTION_MARKER_HINT
                    ));
                }
                super::tools::FileWriteTool::with_cwd(
                    self.sandbox.clone(),
                    self.default_cwd.clone(),
                )
                .execute(json!({ "path": path, "content": content }))
                .await
            }
            (None, Some(replace), None) => {
                let old_text = replace
                    .get("old_text")
                    .or_else(|| replace.get("find"))
                    .cloned()
                    .unwrap_or(Value::Null);
                let new_text = replace
                    .get("new_text")
                    .or_else(|| replace.get("replace"))
                    .cloned()
                    .unwrap_or(Value::Null);
                if markers(&new_text) > markers(&old_text) {
                    return ToolResult::error(format!(
                        "replace.new_text adds {REDACTED} to '{path}'. {}",
                        super::tools::REDACTION_MARKER_HINT
                    ));
                }
                let mut delegate = json!({
                    "path": path,
                    "old_text": old_text,
                    "new_text": new_text,
                });
                if let Some(replace_all) = replace
                    .get("replace_all")
                    .or_else(|| replace.get("replaceAll"))
                    .cloned()
                    .filter(|value| !value.is_null())
                {
                    delegate["replace_all"] = replace_all;
                }
                super::tools::FileEditTool::with_cwd(self.sandbox.clone(), self.default_cwd.clone())
                    .execute(delegate)
                    .await
            }
            (None, None, Some(source_url)) => {
                let Some(source_url) = source_url.as_str() else {
                    return ToolResult::error("source_url must be a string.");
                };
                self.save_source_url(path, &resolved, source_url).await
            }
            (content, replace, source_url) => {
                let action_count = usize::from(content.is_some())
                    + usize::from(replace.is_some())
                    + usize::from(source_url.is_some());
                ToolResult::error(format!(
                    "Pass exactly one of 'content', 'replace', or 'source_url' (got \
                     {action_count}). Example call: {TEXT_EDIT_EXAMPLE}"
                ))
            }
        }
    }
}

/// `inspect` without the app handle a test cannot build, for recording the
/// PDF baseline cassette (`agent/pdf_transcript_baseline.rs`). Its name,
/// description, schema, category, side effects, intent and input
/// validation are [`InspectTool`]'s own functions, so its manifest is the
/// registered tool's. Every other target is refused rather than
/// approximated.
///
/// `execute` covers `InspectTool::execute` only from the verify-or-PDF
/// branch onward. It skips the routing before that branch: the
/// spreadsheet-target check, target hints, the bare-query rewrite, special
/// targets, the `documentation` check, and the `Example call:` suffixes on
/// target and request errors. Its `outcome` carries only the verified
/// artifact; it does not report `InspectTool::validation_contract`,
/// `evidence_from_result` or the outcome's evidence and activity. A
/// regression in any of those cannot move the cassette.
#[cfg(test)]
pub(crate) struct AppFreeInspect {
    pub sandbox: Arc<Mutex<FileSandbox>>,
    pub default_cwd: Option<String>,
    pub mask: InspectMask,
}

#[cfg(test)]
#[async_trait]
impl Tool for AppFreeInspect {
    fn name(&self) -> &str {
        "inspect"
    }

    fn description(&self) -> &str {
        inspect_description(self.mask)
    }

    fn parameters_schema(&self) -> Value {
        inspect_parameters_schema(self.mask)
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }

    fn side_effects(&self) -> &str {
        INSPECT_SIDE_EFFECTS
    }

    fn intent(&self, input: &Value) -> ToolIntent {
        inspect_intent(input, self.mask)
    }

    fn validate_input(&self, input: &Value) -> Result<(), String> {
        validate_inspect_input(input, self.mask)
    }

    async fn execute(&self, input: Value) -> ToolResult {
        if let Err(error) = self.validate_input(&input) {
            return ToolResult::error(error);
        }
        let target = match parse_facade_target(&input, self.default_cwd.as_deref()) {
            Ok(target) => target,
            Err(error) => return ToolResult::error(error),
        };
        let (kind, args) = match parse_inspect_request(&input) {
            Ok(parsed) => parsed,
            Err(error) => return ToolResult::error(error),
        };
        let FacadeTarget::Path(path) = target else {
            return ToolResult::error("AppFreeInspect serves file paths only.");
        };
        if kind != "verify" && matches!(extension_of(&path).as_str(), "docx" | "docm") {
            return ToolResult::error("Use open_docx with {source:path}, then inspect_docx with its docx_id and revision. DOCX semantics use the canonical GlassDocx tools.");
        }
        inspect_verify_or_pdf_redirect(
            &self.sandbox,
            self.default_cwd.as_deref(),
            self.mask,
            &kind,
            &args,
            &path,
        )
        .await
        .unwrap_or_else(|| {
            ToolResult::error(format!(
                "AppFreeInspect serves verify and PDF redirects only, not '{kind}' on {}.",
                path.display()
            ))
        })
    }

    /// The verified artifact a passing verify proves, as `InspectTool`'s
    /// outcome reports it, so a recording's loop credits the verification
    /// the production loop would.
    fn outcome(&self, input: &Value, result: &ToolResult) -> ToolOutcome {
        ToolOutcome {
            effects: inspect_text_checks(input, result, self.default_cwd.as_deref())
                .into_iter()
                .chain(inspect_verified_artifact(
                    input,
                    result,
                    self.default_cwd.as_deref(),
                ))
                .collect(),
            ..ToolOutcome::default()
        }
    }
}

#[cfg(test)]
mod facade_tests {
    #[test]
    fn polling_requires_a_live_pending_producer_not_a_label_or_completed_job() {
        let input = serde_json::json!({"target":"sources","request":{"type":"status"}});
        let pending = super::ToolResult::ok(
            serde_json::json!({"jobs":[{"jobId":"active","status":"running"}]}),
        );
        assert!(super::pending_source_poll(&input, &pending, |id| id == "active"));
        assert!(!super::pending_source_poll(&input, &pending, |_| false));
        let done = super::ToolResult::ok(
            serde_json::json!({"jobs":[{"jobId":"active","status":"completed"}]}),
        );
        assert!(!super::pending_source_poll(&input, &done, |_| true));
        assert!(!super::pending_source_poll(
            &serde_json::json!({"target":"file.txt","request":{"type":"status"}}),
            &pending,
            |_| true
        ));
        assert!(!super::pending_source_poll(
            &input,
            &super::ToolResult::error("pending"),
            |_| true
        ));
    }

    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;
    use std::time::Duration;

    fn write_http_response(
        stream: &mut TcpStream,
        status: &str,
        content_type: &str,
        body: &[u8],
        extra_headers: &str,
    ) {
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(body).unwrap();
        stream.flush().unwrap();
    }

    /// The web policy a fixture on 127.0.0.1 needs: the private-address
    /// guard refuses loopback unless the project approves the host, so these
    /// tests approve it rather than weaken the guard.
    fn loopback_fixture_access() -> Arc<WebAccess> {
        Arc::new(WebAccess::approved_for_eval(&["127.0.0.1"], &[]))
    }

    /// A loopback HTTP fixture that serves `request_count` requests. It
    /// panics, failing the join, when they have not all arrived within ten
    /// seconds: a client that never connects (the private-address guard
    /// refusing an unapproved fixture, say) fails the test instead of
    /// hanging it at `join`.
    fn spawn_http_fixture<F>(request_count: usize, responder: F) -> (String, thread::JoinHandle<()>)
    where
        F: Fn(&str, &mut TcpStream) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let responder = Arc::new(responder);
        let handle = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            for served in 0..request_count {
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(
                                std::time::Instant::now() < deadline,
                                "fixture served {served} of {request_count} requests in 10 s"
                            );
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("fixture accept failed: {error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = [0_u8; 4096];
                let read = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..read]);
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                responder(path, &mut stream);
            }
        });
        (format!("http://{address}"), handle)
    }

    #[test]
    fn verification_receipts_preserve_failed_expectations_for_every_file_format() {
        for extension in ["xlsx", "docx", "pptx", "pdf"] {
            let path = format!("report.{extension}");
            let input = json!({"target": path, "request": "verify"});
            let result = ToolResult::ok(
                json!({
                    "path": path, "ok": false,
                    "expectedText": [{"text": "1.47x", "found": false}]
                })
                .to_string(),
            );
            assert_eq!(
                inspect_text_checks(&input, &result, Some("/work")),
                Some(ToolEffect::ArtifactTextChecks {
                    path: PathBuf::from(format!("/work/report.{extension}")),
                    checks: vec![("1.47x".into(), false)],
                })
            );
            assert!(inspect_verified_artifact(&input, &result, Some("/work")).is_none());
        }
    }

    #[test]
    fn verification_credits_the_saved_path_not_a_render_output_or_failed_receipt() {
        let input = json!({"target": "report.docx", "request": "verify"});
        let receipt = |output: &str| ToolResult::ok(output.to_string());
        assert_eq!(
            inspect_verified_artifact(
                &input,
                &receipt(r#"{"ok":true,"path":"report.docx","render":{"path":"preview.pdf"}}"#),
                Some("/work"),
            ),
            Some(ToolEffect::ArtifactVerified {
                path: PathBuf::from("/work/report.docx")
            })
        );
        for output in [r#"{"ok":false}"#, r#"{"status":"complete"}"#, "invalid"] {
            assert!(inspect_verified_artifact(&input, &receipt(output), None).is_none());
        }
        let read = json!({"target": "report.docx", "request": "summary"});
        assert!(inspect_verified_artifact(&read, &receipt(r#"{"ok":true}"#), None).is_none());
    }

    #[test]
    fn html_table_requests_share_schema_and_keep_url_only_read_permissions() {
        let work = InspectMask::for_profile(AgentRunProfile::Workroom);
        let input = json!({"target":"https://issuer.example/results", "request":{"type":"table","tableIndex":2,"rowOffset":40,"rowLimit":20,"expectedSourceHash":"hash"}});
        validate_inspect_input(&input, work).unwrap();
        let (kind, args) = parse_inspect_request(&input).unwrap();
        assert_eq!(
            inspect_html_table_request(&kind, &args).unwrap(),
            json!({"mode":"read","tableIndex":2,"rowOffset":40,"rowLimit":20,"expectedSourceHash":"hash"})
        );
        assert!(!inspect_request_is_model_backed(&input));
        assert_eq!(inspect_intent(&input, work).category, ToolCategory::Read);
        let schema = inspect_parameters_schema(work);
        let canonical = crate::document_extract::html_tables::request_schema();
        for (name, property) in canonical["properties"].as_object().unwrap() {
            if name != "mode" {
                assert_eq!(
                    schema["properties"]["request"]["properties"][name],
                    *property
                );
            }
        }
        for invalid in [
            json!({"target":"https://issuer.example/results","request":{"type":"table"}}),
            json!({"target":"https://issuer.example/results","request":{"type":"tables","rowOffset":2}}),
            json!({"target":"https://issuer.example/results","request":{"type":"table","tableIndex":0,"rowLimit":1000}}),
            json!({"target":"/tmp/page.html","request":{"type":"tables"}}),
            json!({"target":"sheet_model_foreign","request":{"type":"table","tableIndex":0}}),
        ] {
            assert!(validate_inspect_input(&invalid, work).is_err(), "{invalid}");
        }
        let workbench = InspectMask::for_profile(AgentRunProfile::Workbench);
        assert!(validate_inspect_input(&input, workbench).is_err());
        let kinds = inspect_parameters_schema(workbench)["properties"]["request"]["properties"]
            ["type"]["enum"]
            .clone();
        assert!(!kinds.as_array().unwrap().contains(&json!("table")));
        assert!(
            validate_inspect_input(&input, InspectMask::for_profile(AgentRunProfile::Chat)).is_ok()
        );
    }

    #[test]
    fn facade_target_distinguishes_resource_ids_from_paths() {
        let id = parse_facade_target(&json!({ "target": "sheet_model_abc123" }), None).unwrap();
        assert!(matches!(id, FacadeTarget::ModelId(id) if id == "sheet_model_abc123"));

        let path = parse_facade_target(&json!({ "target": "book.xlsx" }), Some("/tmp")).unwrap();
        assert!(matches!(path, FacadeTarget::Path(p) if p == Path::new("/tmp/book.xlsx")));

        let missing = parse_facade_target(&json!({}), None).unwrap_err();
        assert!(
            missing.contains("target"),
            "teaches the parameter: {missing}"
        );
    }

    #[test]
    fn spreadsheet_targets_normalize_sheet_and_range_suffixes() {
        assert_eq!(
            spreadsheet_target_hint("sheet_model_abc/IS"),
            SpreadsheetTargetHint {
                target: "sheet_model_abc".to_string(),
                sheet: Some("IS".to_string()),
                range: None,
            }
        );
        assert_eq!(
            spreadsheet_target_hint("sheet_model_abc:IS!B2:E20"),
            SpreadsheetTargetHint {
                target: "sheet_model_abc".to_string(),
                sheet: Some("IS".to_string()),
                range: Some("B2:E20".to_string()),
            }
        );
        assert_eq!(
            spreadsheet_target_hint("sheet_model_abc!Depr_Schedule!B2:E20"),
            SpreadsheetTargetHint {
                target: "sheet_model_abc".to_string(),
                sheet: Some("Depr_Schedule".to_string()),
                range: Some("B2:E20".to_string()),
            }
        );
        assert_eq!(
            spreadsheet_target_hint("C:\\Models\\book.xlsx#BS!A1:C9"),
            SpreadsheetTargetHint {
                target: "C:\\Models\\book.xlsx".to_string(),
                sheet: Some("BS".to_string()),
                range: Some("A1:C9".to_string()),
            }
        );
    }

    #[test]
    fn inspect_request_accepts_string_and_object_forms() {
        let (kind, args) = parse_inspect_request(&json!({ "request": "check" })).unwrap();
        assert_eq!(kind, "check");
        assert!(args.is_empty());

        let (kind, args) = parse_inspect_request(&json!({
            "request": { "type": "query", "sql": "SELECT 1", "maxRows": 10 }
        }))
        .unwrap();
        assert_eq!(kind, "query");
        assert_eq!(args.get("sql"), Some(&json!("SELECT 1")));
        assert_eq!(args.get("maxRows"), Some(&json!(10)));

        // Default is summary; 'kind' aliases 'type'.
        let (kind, _) = parse_inspect_request(&json!({})).unwrap();
        assert_eq!(kind, "summary");
        let (kind, _) = parse_inspect_request(&json!({ "request": { "kind": "render" } })).unwrap();
        assert_eq!(kind, "render");

        let typeless = parse_inspect_request(&json!({ "request": {} })).unwrap_err();
        assert!(typeless.contains("type"), "teaches the field: {typeless}");
    }

    /// `inspect` target runs shows the tail of the run's tool calls with
    /// their inputs and results. It showed the first 120 ledger events,
    /// 112-116 of them lifecycle labels with no input or result, so a run
    /// that read a 478-event failure saw only its opening turns.
    #[test]
    fn a_run_trace_is_the_tail_of_its_tool_calls() {
        use crate::conversation::store::ToolCallRecord;
        let started = chrono::Utc::now();
        let call = |index: usize, status: &str| ToolCallRecord {
            id: format!("call_{index}"),
            run_id: "run_x".into(),
            event_id: format!("event_{index}"),
            tool_name: "shell".into(),
            status: status.into(),
            input_summary: format!("input {index} {}", "i".repeat(300)),
            input_json: json!({}),
            output_summary: Some(format!("result {index} {}", "r".repeat(300))),
            output_json: None,
            started_at: started,
            finished_at: None,
        };
        let mut calls: Vec<ToolCallRecord> = (0..45).map(|index| call(index, "complete")).collect();
        calls[10].status = "failed".into();

        let (rows, omitted) = condense_run_trace(&calls);
        assert_eq!(omitted, 5);
        assert_eq!(rows.len(), RUN_TRACE_CALLS);
        let text = |row: &Value, field: &str| row[field].as_str().unwrap_or_default().to_string();
        assert!(
            text(&rows[0], "input").starts_with("input 5 "),
            "oldest shown first"
        );
        assert!(
            text(&rows[39], "input").starts_with("input 44 "),
            "newest last"
        );
        let chars = |row: &Value, field: &str| text(row, field).chars().count();
        assert_eq!(
            chars(&rows[0], "input"),
            161,
            "input trims to 160 plus the marker"
        );
        assert_eq!(
            chars(&rows[0], "result"),
            81,
            "an early success keeps a short result"
        );
        assert_eq!(text(&rows[5], "status"), "failed");
        assert_eq!(
            chars(&rows[5], "result"),
            241,
            "a failure keeps a longer result"
        );
        assert_eq!(chars(&rows[34], "result"), 81);
        assert_eq!(
            chars(&rows[35], "result"),
            241,
            "the last five keep a longer result"
        );

        let (short, none_omitted) = condense_run_trace(&calls[..3]);
        assert_eq!((short.len(), none_omitted), (3, 0));
    }

    #[test]
    fn inspect_run_trace_stays_in_the_current_conversation() {
        assert!(validate_inspect_run_scope(Some("run_ours"), ["run_ours"].into_iter()).is_ok());
        assert!(validate_inspect_run_scope(Some("run_other"), ["run_ours"].into_iter()).is_err());
        assert!(validate_inspect_run_scope(Some("run_other"), [].into_iter()).is_err());
        assert!(validate_inspect_run_scope(None, ["run_ours"].into_iter()).is_ok());
    }

    #[test]
    fn inspect_input_validation_keeps_the_target_canonical_and_legacy_requests_usable() {
        let mask = InspectMask::for_profile(AgentRunProfile::Workroom);
        for input in [
            json!({"request":{"target":"sheet_model_known", "sql":"SELECT 1"}}),
            json!({"target":" ", "request":{"type":"query"}}),
            json!({"target":7}),
        ] {
            let error = validate_inspect_input(&input, mask).unwrap_err();
            assert!(error.contains("top level") && error.contains("Example call:"));
            assert!(error.contains("\"target\":") && error.contains("\"type\":\"query\""));
        }
        for request in [
            json!({"type":"query", "target":"sheet_model_other", "sql":"SELECT 1"}),
            json!({"query":{"target":"sheet_model_other", "sql":"SELECT 1"}}),
            json!(r#"{"type":"query","target":"sheet_model_other","sql":"SELECT 1"}"#),
        ] {
            let error = validate_inspect_input(
                &json!({"target":"sheet_model_known", "request":request}),
                mask,
            )
            .unwrap_err();
            assert!(error.contains("request.target"));
        }
        for request in [
            json!("query"),
            json!({"sql":"SELECT 1"}),
            json!({"query":{"sql":"SELECT 1"}}),
            json!(r#"{"type":"query","sql":"SELECT 1"}"#),
        ] {
            let input = json!({"target":"sheet_model_known", "request":request});
            assert!(validate_inspect_input(&input, mask).is_ok());
            assert!(inspect_request_is_model_backed(&input));
            assert_eq!(parse_inspect_request(&input).unwrap().0, "query");
        }
        assert!(validate_inspect_input(&json!({"target":"/tmp/readme.txt"}), mask).is_ok());
        // An unknown type names this profile's types, and where document
        // query kinds live when the profile reads documents.
        let invented = validate_inspect_input(
            &json!({"target":"sheet_model_known", "request":{"type":"invented"}}),
            mask,
        )
        .unwrap_err();
        assert!(
            invented.contains("Unknown inspect request type"),
            "{invented}"
        );
        assert!(
            invented.contains("Valid types for this profile: summary, text"),
            "{invented}"
        );
        assert!(invented.contains("inspect_pdf"), "{invented}");
        let code_invented = validate_inspect_input(
            &json!({"target":"https://example.com", "request":{"type":"invented"}}),
            InspectMask::for_profile(AgentRunProfile::Code),
        )
        .unwrap_err();
        assert!(code_invented.contains("tables"), "{code_invented}");
        assert!(!code_invented.contains("inspect_pdf"), "{code_invented}");
        let code_error =
            validate_inspect_input(&json!({}), InspectMask::for_profile(AgentRunProfile::Code))
                .unwrap_err();
        assert!(code_error.contains("https://example.com"));
        assert!(!code_error.contains("model.xlsx"));
    }

    #[test]
    fn inspect_input_validation_identifies_non_object_arguments_without_repairing_them() {
        let mask = InspectMask::for_profile(AgentRunProfile::Workroom);
        // Exact malformed arguments retained from the GLM META run. They are
        // parser string fallbacks, not objects with a missing target field.
        let malformed = [
            r#"{"request":{"maxCells": 500, "maxRows": 400, "sql": "SELECT row_index, cell_ref, display_value FROM cells WHERE sheet_name='GAAP_Financials' AND column_index = 2 AND row_index >= 489 AND display_value IS NOT NULL ORDER BY row_index LIMIT 360", "target": "META_Financials_2022.10.25_v34.xlsx}"#,
            r#"{"request":{"},"target":"META_Financials_2022.10.25_v34.xlsx"}"#,
        ];
        for raw in malformed {
            assert!(serde_json::from_str::<Value>(raw).is_err());
            let error = validate_inspect_input(&json!(raw), mask).unwrap_err();
            assert!(error.contains("JSON object; received string"));
            assert!(error.contains("Example call:"));
            assert!(!error.contains("Missing 'target'"));
            assert!(!error.contains("META_Financials"));
        }
        for (input, kind) in [
            (json!([]), "array"),
            (json!(7), "number"),
            (json!(true), "boolean"),
            (Value::Null, "null"),
        ] {
            let error = validate_inspect_input(&input, mask).unwrap_err();
            assert!(error.contains(&format!("received {kind}")));
            assert!(error.contains(INSPECT_FACADE_EXAMPLE));
        }
        let code_error = validate_inspect_input(
            &Value::Null,
            InspectMask::for_profile(AgentRunProfile::Code),
        )
        .unwrap_err();
        assert!(code_error.contains("https://example.com"));
        assert!(!code_error.contains("model.xlsx"));
        assert!(validate_inspect_input(
            &json!({"target":"/tmp/model.xlsx", "request":{"type":"query", "sql":"SELECT 1"}}),
            mask,
        )
        .is_ok());
    }

    #[test]
    fn inspect_check_refuses_ignored_options_before_running_a_full_audit() {
        let (_, args) = parse_inspect_request(&json!({"request": {
            "type": "check", "include": ["outliers"], "maxFindings": 200
        }}))
        .unwrap();
        let error = validate_inspect_check_request("check", &args).unwrap_err();
        assert!(error.contains("\"type\":\"summary\""));
        assert!(error.contains("\"rules\":[\"error_value\",\"circular_reference\"]"));
        assert!(validate_inspect_check_request("audit", &args).is_err());
        assert!(validate_inspect_check_request("summary", &args).is_ok());

        for field in ["range", "maxRows", "sql", "rule"] {
            let args = json!({field: "ignored"}).as_object().unwrap().clone();
            assert!(validate_inspect_check_request("check", &args)
                .unwrap_err()
                .contains(field));
        }
        let args = json!({"sheet":"Data", "rules":["error_value"], "cursor":"1@0:0:0:0", "maxFindings":20})
            .as_object().unwrap().clone();
        assert!(validate_inspect_check_request("check", &args).is_ok());
        assert!(validate_inspect_check_request("check", &serde_json::Map::new()).is_ok());
    }

    #[test]
    fn inspect_recovers_encoded_object_without_changing_arguments() {
        let request =
            json!({ "type": "query", "sql": "SELECT cell_ref FROM cells LIMIT 2", "maxRows": 2 });
        let native = json!({ "target": "/tmp/a.xlsx", "request": request });
        let encoded = json!({ "target": "/tmp/a.xlsx", "request": request.to_string() });
        assert_eq!(
            parse_inspect_request(&native).unwrap(),
            parse_inspect_request(&encoded).unwrap()
        );
        assert!(inspect_request_is_model_backed(&encoded));
        assert!(!inspect_request_is_model_backed(
            &json!({ "target": "/tmp/a.xlsx", "request": r#"{"type":"summary"}"# })
        ));
        for invalid in [
            json!("{\"type\":\"query\""),
            json!("rm -rf /tmp/example"),
            json!(serde_json::to_string(&request.to_string()).unwrap()),
            json!([request]),
            json!({ "query": "SELECT 1" }),
        ] {
            assert!(
                parse_inspect_request(&json!({ "request": invalid })).is_err(),
                "must reject {invalid}"
            );
        }
    }

    #[test]
    fn encoded_inspect_preserves_render_write_intent() {
        for request in [
            json!({ "type": "verify", "render": true, "outputDir": "/tmp/previews", "baselinePath": "/tmp/baseline.xlsx" }),
            json!({ "expectedText": ["Revenue"], "render": true, "output_dir": "/tmp/previews" }),
            json!({ "type": "render", "outputDir": "/tmp/previews" }),
            json!({ "type": "verify", "screenshot": "true", "output_directory": "/tmp/previews", "renderPage": 4 }),
        ] {
            let workroom = InspectMask::for_profile(AgentRunProfile::Workroom);
            let native = inspect_intent(
                &json!({ "target": "/tmp/a.xlsx", "request": request }),
                workroom,
            );
            let encoded = inspect_intent(
                &json!({ "target": "/tmp/a.xlsx", "request": request.to_string() }),
                workroom,
            );
            assert_eq!(native.paths, encoded.paths);
            if request.get("baselinePath").is_some() {
                assert!(encoded
                    .paths
                    .iter()
                    .any(|path| path.path == "/tmp/baseline.xlsx"
                        && path.operation == FileOperation::Read));
            }
            assert!(
                encoded
                    .paths
                    .iter()
                    .any(|path| path.path == "/tmp/previews"
                        && path.operation == FileOperation::Write)
            );
        }
    }

    /// The merged `range` comes from summary's schema; render's default
    /// extent and refusal must reach the model too. The numbers are the
    /// render constants' and the refusal's own, so a change moves both.
    #[test]
    fn inspect_range_description_states_the_render_default_extent() {
        use crate::spreadsheet::render::{
            layout::resolve_scale, DEFAULT_RENDER_COLS, DEFAULT_RENDER_ROWS,
        };
        let schema = inspect_parameters_schema(InspectMask::for_profile(AgentRunProfile::Workroom));
        let range = schema["properties"]["request"]["properties"]["range"]["description"]
            .as_str()
            .unwrap();
        assert!(
            range.contains(&format!(
                "{DEFAULT_RENDER_ROWS} rows x {DEFAULT_RENDER_COLS} columns"
            )),
            "{range}"
        );
        // Both limits hold at once: the floor caps the long edge.
        let refusal = resolve_scale(9000.0, 9000.0, None).unwrap_err();
        let fit = "15 default-width columns and 57 default-height rows";
        assert!(
            range.contains(fit) && refusal.contains(fit),
            "{range} / {refusal}"
        );
        // inspect advertises scale, and an explicit scale draws the clamped
        // region instead of refusing it.
        spreadsheet_model_tools::assert_render_range_text_is_true(range);
        assert_eq!(
            spreadsheet_model_tools::unparsable_a1_ranges(range),
            Vec::<&str>::new(),
            "{range}"
        );
    }

    /// The merged `sheet` came from check's schema ("Restrict the audit
    /// ..."), but summary, render and the bare-query rewrite read it too.
    /// The sheet-named-in-range default holds on a live model only: a
    /// summary of a file with no live model reads `inspect_workbook`, which
    /// takes no sheet and lists every one.
    #[test]
    fn inspect_sheet_description_serves_every_request_type_that_reads_it() {
        let schema = inspect_parameters_schema(InspectMask::for_profile(AgentRunProfile::Workroom));
        let sheet = schema["properties"]["request"]["properties"]["sheet"]["description"]
            .as_str()
            .unwrap();
        for kind in ["summary", "render", "check"] {
            assert!(sheet.contains(kind), "{kind}: {sheet}");
        }
        assert!(!sheet.starts_with("Restrict the audit"), "{sheet}");
        assert!(sheet.contains("sheet named in range"), "{sheet}");
        // The bare-query rewrite reads sheet.
        assert!(sheet.contains("query with no sql or template"), "{sheet}");
        // The file-level summary ignores sheet and range.
        assert!(
            sheet.contains("summary lists every sheet and ignores sheet and range"),
            "{sheet}"
        );
    }

    /// A workbook target serves summary, map, query, render, check and
    /// verify. Any other type is refused before authorization and import,
    /// in words scoped to the target: the profile-wide hint lists text and
    /// ocr, which a workbook does not serve.
    #[test]
    fn inspect_refuses_non_workbook_types_for_a_workbook_target_before_import() {
        let mask = InspectMask::for_profile(AgentRunProfile::Workroom);
        for (target, request) in [
            ("/tmp/model.xlsx", json!({"type": "text"})),
            ("/tmp/model.xlsx", json!({"focus": "revenue"})),
            ("/tmp/model.xlsx", json!({"type": "ocr"})),
            ("sheet_model_abc!Sheet1!A1:B2", json!({"type": "forms"})),
        ] {
            let error =
                validate_inspect_input(&json!({"target": target, "request": request}), mask)
                    .expect_err("a workbook does not serve this type");
            assert!(
                error.contains("For a workbook target, use summary, map, query, render or check")
                    && error.contains("Example call:"),
                "{target} {request}: {error}"
            );
            // The pre-check admits verify, so the refusal names it.
            assert!(
                error.contains("or verify for a saved file"),
                "{target} {request}: {error}"
            );
        }
        for request in [
            json!({"type": "summary"}),
            json!({"type": "map"}),
            json!({"type": "query", "sql": "SELECT 1"}),
            json!({"type": "render", "range": "A1:H40"}),
            json!({"type": "check"}),
            json!({"type": "verify", "expectedText": ["Total"]}),
        ] {
            validate_inspect_input(
                &json!({"target": "/tmp/model.xlsx", "request": request}),
                mask,
            )
            .unwrap_or_else(|error| panic!("{request}: {error}"));
        }
        // Other targets keep their types: a document reads text, and Code
        // reads a CSV as a plain file.
        validate_inspect_input(
            &json!({"target": "/tmp/report.docx", "request": {"type": "text"}}),
            mask,
        )
        .expect("a document serves text");
        validate_inspect_input(
            &json!({"target": "/tmp/data.csv", "request": {"type": "text"}}),
            InspectMask::for_profile(AgentRunProfile::Code),
        )
        .expect("Code reads a CSV as a plain file");
    }

    /// `names_live_workbook` answers on its own, not only under its
    /// caller's guard: a profile without the spreadsheet substrate names no
    /// live workbook, whatever the extension or resource id.
    #[test]
    fn only_a_spreadsheet_profile_names_a_live_workbook() {
        let targets = [
            "/tmp/model.xlsx",
            "/tmp/data.csv",
            "sheet_model_abc!Sheet1!A1:B2",
        ];
        for profile in [AgentRunProfile::Code, AgentRunProfile::Chat] {
            let mask = InspectMask::for_profile(profile);
            for target in targets {
                assert!(!names_live_workbook(mask, target), "{profile:?} {target}");
            }
        }
        for profile in [AgentRunProfile::Workroom, AgentRunProfile::Workbench] {
            let mask = InspectMask::for_profile(profile);
            for target in targets {
                assert!(names_live_workbook(mask, target), "{profile:?} {target}");
            }
            for target in ["https://example.com/data.xlsx", "/tmp/report.docx"] {
                assert!(!names_live_workbook(mask, target), "{profile:?} {target}");
            }
        }
    }

    #[test]
    fn inspect_advertises_only_profile_capabilities_and_canonical_objects() {
        for profile in [AgentRunProfile::Code, AgentRunProfile::Chat] {
            let mask = InspectMask::for_profile(profile);
            let schema = inspect_parameters_schema(mask);
            let request = &schema["properties"]["request"];
            assert_eq!(request["type"], "object");
            assert_eq!(request["required"], json!(["type"]));
            assert_eq!(
                request["properties"]["type"]["enum"],
                json!(["summary", "text", "tables", "table"])
            );
            assert!(request["properties"].get("sql").is_none());
            assert!(request["properties"].get("render").is_none());
            for target in [
                FacadeTarget::Path(PathBuf::from("/tmp/a.xlsx")),
                FacadeTarget::ModelId("sheet_model_example".into()),
            ] {
                assert!(check_inspect_spreadsheet_target(mask, &target).is_err());
            }
        }
        let work = InspectMask::for_profile(AgentRunProfile::Workroom);
        let schema = inspect_parameters_schema(work);
        crate::llm::providers::kimi_config()
            .tool_schema_format
            .prepare(&spreadsheet_edit_parameters_schema())
            .expect("Work spreadsheet_edit schema must be accepted by the Kimi adapter");
        crate::llm::providers::kimi_config()
            .tool_schema_format
            .prepare(&schema)
            .expect("Work inspect schema must be accepted by the Kimi adapter");
        let properties = &schema["properties"]["request"]["properties"];
        for (name, spec) in SpreadsheetModelQueryTool.parameters_schema()["properties"]
            .as_object()
            .unwrap()
        {
            if name != "modelId" {
                assert_eq!(
                    &properties[name], spec,
                    "query contract must remain identical: {name}"
                );
            }
        }
        assert!(check_inspect_spreadsheet_target(
            work,
            &FacadeTarget::ModelId("sheet_model_example".into())
        )
        .is_ok());
        for (name, spec) in super::super::artifact_verify_tool::artifact_verify_parameters_schema()
            ["properties"]
            .as_object()
            .unwrap()
        {
            if name != "path" {
                assert_eq!(
                    &properties[name], spec,
                    "verify contract must remain identical: {name}"
                );
            }
        }
        let workbench =
            inspect_parameters_schema(InspectMask::for_profile(AgentRunProfile::Workbench));
        assert!(workbench["properties"].get("documentation").is_none());
        // Workbench has no web access, so its target description does not
        // mention URLs; Work's keeps the sentence.
        let target = |schema: &Value| {
            schema["properties"]["target"]["description"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert!(
            !target(&workbench).contains("URLs"),
            "{}",
            target(&workbench)
        );
        assert!(target(&schema)
            .contains("URLs are accepted only when this profile permits web access."));
    }

    /// Moonshot refused an enum without a type at iteration 1 (2026-07-25,
    /// 2026-09-21). Every facade schema Kimi receives, for every profile,
    /// must type its enums after lowering.
    #[test]
    fn kimi_lowered_facade_schemas_type_every_enum() {
        let format = crate::llm::providers::kimi_config().tool_schema_format;
        let mut schemas = vec![(
            "spreadsheet_edit".to_string(),
            spreadsheet_edit_parameters_schema(),
        )];
        for profile in [
            AgentRunProfile::Workroom,
            AgentRunProfile::Workbench,
            AgentRunProfile::GroundedResearch,
            AgentRunProfile::Chat,
            AgentRunProfile::Code,
        ] {
            schemas.push((
                format!("{profile:?} inspect"),
                inspect_parameters_schema(InspectMask::for_profile(profile)),
            ));
            schemas.push((
                format!("{profile:?} search"),
                search_parameters_schema(SearchMask::for_profile(profile)),
            ));
        }
        for (name, schema) in schemas {
            let prepared = format
                .prepare(&schema)
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            let untyped = crate::llm::untyped_nodes(&prepared);
            assert!(untyped.is_empty(), "{name}: {untyped:?}");
        }
    }

    #[test]
    fn spreadsheet_results_publish_typed_run_effects() {
        let result = ToolResult::ok(json!({
            "resourceId": "sheet_model_123",
            "sourcePath": "/tmp/model.xlsx",
            "path": "/tmp/export.xlsx",
        }));
        let effects =
            spreadsheet_result_effects(&json!({ "operations": [], "export": {} }), &result, true);

        assert_eq!(
            effects,
            vec![
                ToolEffect::SpreadsheetOpened {
                    resource_id: "sheet_model_123".to_string(),
                    source_path: Some("/tmp/model.xlsx".to_string()),
                },
                ToolEffect::SpreadsheetEdited {
                    resource_id: "sheet_model_123".to_string(),
                },
                ToolEffect::SpreadsheetExported {
                    resource_id: "sheet_model_123".to_string(),
                    path: "/tmp/export.xlsx".into(),
                },
            ]
        );
    }

    #[test]
    fn success_without_an_export_path_does_not_claim_the_workbook_was_saved() {
        let result = ToolResult::ok(json!({"resourceId":"model","exported":true}));
        let effects =
            spreadsheet_result_effects(&json!({"operations":[],"export":{}}), &result, true);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, ToolEffect::SpreadsheetEdited { .. })));
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, ToolEffect::SpreadsheetExported { .. })));
    }

    #[test]
    fn a_batch_whose_trailing_autofit_failed_still_records_the_edit() {
        // The apply tool reports "batch committed, autofit failed" as a
        // success carrying autofit.error. This lower-level result already
        // acknowledges the committed batch; a later facade export failure
        // uses its explicit failure-effects contract to retain that fact.
        let delegate = ToolResult::ok(json!({
            "modelId": "sheet_model_123",
            "sequence": 4,
            "autofit": { "error": "The operations before autofit_columns WERE applied; …" },
        }));
        let model = FacadeModel {
            model_id: "sheet_model_123".to_string(),
            source_path: None,
            open_status: None,
        };
        let result = facade_result(delegate, &model);
        let input = json!({ "target": "plan.xlsx", "operations": [{ "type": "set_cell" }] });
        assert_eq!(
            spreadsheet_result_effects(&input, &result, true),
            vec![
                ToolEffect::SpreadsheetOpened {
                    resource_id: "sheet_model_123".to_string(),
                    source_path: None,
                },
                ToolEffect::SpreadsheetEdited {
                    resource_id: "sheet_model_123".to_string(),
                },
            ]
        );
    }

    #[test]
    fn a_wrapped_edit_receipt_keeps_every_field_the_run_reads() {
        // The apply tool returns a compact receipt, not the grid's cell
        // delta. Whatever it trims, these must survive the facade: the run
        // records opens/edits from resourceId + sourcePath, artifact
        // provenance and handle binding read modelId, the user-facing
        // activity reads changedCellCount, and the model is taught sequence,
        // snapshotId, sheetNames and assertions.
        let model = FacadeModel {
            model_id: "sheet_model_123".to_string(),
            source_path: Some("/tmp/plan.xlsx".to_string()),
            open_status: Some("opened_live".to_string()),
        };
        let input = json!({ "target": "/tmp/plan.xlsx", "operations": [{ "type": "set_cells" }] });
        let shapes = spreadsheet_model_tools::receipt_fixtures::result_shapes();
        assert_eq!(shapes.len(), 4);
        for (label, delegate) in shapes {
            let result = facade_result(ToolResult::ok(delegate), &model);
            let payload: Value = serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
            for (key, expected) in [
                ("resourceId", json!("sheet_model_123")),
                ("sourcePath", json!("/tmp/plan.xlsx")),
                ("openStatus", json!("opened_live")),
                ("modelId", json!("sheet_model_123")),
                ("sequence", json!(12)),
                ("snapshotId", json!("snapshot_12")),
                ("changedCellCount", json!(6)),
                ("sheetNames", json!(["Inputs"])),
                ("assertions", json!([])),
            ] {
                assert_eq!(payload[key], expected, "{label}: {key}");
            }
            assert_eq!(
                spreadsheet_result_effects(&input, &result, true),
                vec![
                    ToolEffect::SpreadsheetOpened {
                        resource_id: "sheet_model_123".to_string(),
                        source_path: Some("/tmp/plan.xlsx".to_string()),
                    },
                    ToolEffect::SpreadsheetEdited {
                        resource_id: "sheet_model_123".to_string(),
                    },
                ],
                "{label}"
            );
            // The earlier autofit fix's shapes ride along unchanged.
            match label {
                "batch" => assert!(payload.get("autofit").is_none(), "{payload}"),
                "batch + autofit" => {
                    assert_eq!(payload["autofit"]["sequence"], json!(13));
                    assert_eq!(payload["autofit"]["widthUnit"], json!("px"));
                    assert_eq!(
                        payload["autofit"]["columnWidths"],
                        json!([{ "sheetName": "Inputs", "col": 2, "width": 96.0 }])
                    );
                }
                "batch + nothing to fit" => {
                    assert_eq!(payload["autofit"]["columnWidths"], json!([]));
                    assert!(payload["autofit"]["note"].is_string(), "{payload}");
                }
                "batch + failed autofit" => {
                    let error = payload["autofit"]["error"].as_str().expect("autofit error");
                    assert!(
                        error.contains("WERE applied") && error.contains("Sheet 'Nope' not found."),
                        "{error}"
                    );
                }
                other => panic!("unpinned result shape: {other}"),
            }
        }
    }

    /// RECEIPT LOCK — the Workroom run-activity card is built in TypeScript
    /// from this tool's JSON result, and nothing types that boundary. The
    /// golden is what `spreadsheet_edit` returns for a fixed batch;
    /// `runTechnicalEvidence.test.ts` feeds the same file to the reader, so
    /// a receipt change the reader does not follow fails there instead of
    /// silently emptying the card.
    #[test]
    fn the_edit_receipt_golden_is_what_spreadsheet_edit_returns() {
        let model = FacadeModel {
            model_id: "sheet_model_123".to_string(),
            source_path: Some("/tmp/forecast.xlsx".to_string()),
            open_status: Some("opened_live".to_string()),
        };
        let delegate = spreadsheet_model_tools::receipt_fixtures::golden_result();
        let result = facade_result(ToolResult::ok(delegate), &model);
        let actual: Value = serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        let golden: Value =
            serde_json::from_str(include_str!("../../fixtures/spreadsheet/edit_result.json"))
                .unwrap();
        assert!(
            actual == golden,
            "fixtures/spreadsheet/edit_result.json no longer matches the tool result. Replace \
             it with the JSON below, then run the vitest that reads it \
             (runTechnicalEvidence.test.ts):\n{}",
            serde_json::to_string_pretty(&actual).unwrap()
        );
    }

    #[test]
    fn inspect_request_infers_types_from_distinctive_fields() {
        // Real-run failure shapes: object without 'type'.
        let (kind, args) =
            parse_inspect_request(&json!({ "request": { "sql": "SELECT 1" } })).unwrap();
        assert_eq!(kind, "query");
        assert_eq!(args.get("sql"), Some(&json!("SELECT 1")));

        let (kind, _) =
            parse_inspect_request(&json!({ "request": { "expectedText": ["Revenue"] } })).unwrap();
        assert_eq!(kind, "verify");

        // Nested single-key form.
        let (kind, args) =
            parse_inspect_request(&json!({ "request": { "query": { "template": "cell_range" } } }))
                .unwrap();
        assert_eq!(kind, "query");
        assert_eq!(args.get("template"), Some(&json!("cell_range")));

        // Truly ambiguous objects still teach.
        let err = parse_inspect_request(&json!({ "request": { "sheet": "S1" } })).unwrap_err();
        assert!(err.contains("type"), "{err}");

        // Target "runs" takes {"runId": ...} without a type field.
        let (_, args) =
            parse_inspect_request(&json!({ "request": { "runId": "run_abc" } })).unwrap();
        assert_eq!(args.get("runId"), Some(&json!("run_abc")));
    }

    #[test]
    fn create_mode_refuses_existing_model_without_changing_cells_or_ledger() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let created = spreadsheet_model::create_model(
            dir.path(),
            spreadsheet_model::SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Source workbook".into(),
                source_path: None,
                format: "xlsx".into(),
                sheets: vec![spreadsheet_model::SpreadsheetModelSheetInput {
                    name: "Income".into(),
                    rows: vec![vec!["Keep source unchanged".into(), "42".into()]],
                    formulas: Default::default(),
                    number_formats: Default::default(),
                    start_row: None,
                    start_column: None,
                }],
                sources: vec![],
                imported_metadata: Default::default(),
            },
        )
        .unwrap();
        let before = spreadsheet_model::query_model(
            &created.model_id,
            "SELECT sheet_name, cell_ref, value_json FROM cells ORDER BY cell_ref",
            10,
        )
        .unwrap();
        let sequence = spreadsheet_model::latest_event_sequence(&created.model_id).unwrap();
        for raw_target in [
            created.model_id.clone(),
            format!("{}!Income!A1:B1", created.model_id),
        ] {
            let input = json!({"target": raw_target, "mode": "create", "operations": [
                {"type": "add_sheet", "name": "Separate output"}
            ]});
            let FacadeTarget::ModelId(model_id) = parse_facade_target(&input, None).unwrap() else {
                panic!("resource targets retain their model identity");
            };
            let error = open_existing_facade_model(&model_id, spreadsheet_edit_is_create(&input))
                .err()
                .expect("create cannot reopen an existing model");
            assert!(error.error.unwrap().contains("requires a new file path"));
        }
        let after = spreadsheet_model::query_model(
            &created.model_id,
            "SELECT sheet_name, cell_ref, value_json FROM cells ORDER BY cell_ref",
            10,
        )
        .unwrap();
        assert_eq!(before.rows, after.rows);
        assert_eq!(
            sequence,
            spreadsheet_model::latest_event_sequence(&created.model_id).unwrap()
        );
        assert!(open_existing_facade_model(&created.model_id, false).is_ok());
        spreadsheet_model::delete_model(&created.model_id).unwrap();
    }

    #[test]
    fn spreadsheet_edit_allows_edit_export_but_restore_is_exclusive() {
        let none = parse_spreadsheet_edit_action(&json!({ "target": "a.xlsx" }), false)
            .err()
            .expect("no action group errors");
        assert!(none.contains("operations"), "teaches the options: {none}");

        // mode:"create" alone is the open itself.
        assert!(matches!(
            parse_spreadsheet_edit_action(&json!({}), true),
            Ok(SpreadsheetEditAction::CreateOnly)
        ));

        assert!(matches!(
            parse_spreadsheet_edit_action(&json!({ "operations": [], "export": {} }), false),
            Ok(SpreadsheetEditAction::OperationsAndExport(_, _))
        ));
        assert!(parse_spreadsheet_edit_action(&json!({"restore":{},"export":{}}), false).is_err());
        assert!(parse_spreadsheet_edit_action(
            &json!({"operations":[],"export":{"format":"bogus"}}),
            false
        )
        .is_err());

        // saveAs is shorthand for export.path.
        let Ok(SpreadsheetEditAction::Export(export)) =
            parse_spreadsheet_edit_action(&json!({ "saveAs": "/tmp/out.xlsx" }), false)
        else {
            panic!("saveAs maps to export");
        };
        assert_eq!(export.get("path"), Some(&json!("/tmp/out.xlsx")));
    }

    #[test]
    fn spreadsheet_edit_rejects_misplaced_and_malformed_export_options_before_opening() {
        let misplaced = parse_spreadsheet_edit_action(
            &json!({"target":"model.xlsx", "export":{}, "allowFormulaErrors":true}),
            false,
        )
        .err()
        .unwrap();
        assert!(
            misplaced.contains("export.allowFormulaErrors"),
            "{misplaced}"
        );
        for export in [
            json!(true),
            json!({"allowFormulaErrors":"true"}),
            json!({"allowFormulaError":true}),
        ] {
            assert!(parse_spreadsheet_edit_action(&json!({"export":export}), false).is_err());
        }
        // The error teaches spreadsheet_edit's own shape, never the
        // internal export tool's top-level modelId.
        for (export, field) in [
            (
                json!({"allowFormulaErrors":"true"}),
                "export.allowFormulaErrors",
            ),
            (json!({"format":"txt"}), "'export.format' 'txt'"),
        ] {
            let error = parse_spreadsheet_edit_action(&json!({"export":export}), false)
                .err()
                .unwrap();
            assert!(error.contains(field), "{error}");
            assert!(error.contains(r#""export":{"#), "{error}");
            assert!(error.contains("example call:"), "breaker marker: {error}");
            for internal in ["modelId", "<model-id>", "resolved-target"] {
                assert!(!error.contains(internal), "{error}");
            }
        }
        assert!(matches!(
            parse_spreadsheet_edit_action(&json!({"export":{"allowFormulaErrors":true}}), false),
            Ok(SpreadsheetEditAction::Export(_))
        ));
        let example: Value = serde_json::from_str(spreadsheet_model_tools::EXPORT_EXAMPLE).unwrap();
        assert!(matches!(
            parse_spreadsheet_edit_action(&example, false),
            Ok(SpreadsheetEditAction::Export(_))
        ));
    }

    /// Apply validation errors teach `APPLY_EXAMPLE`; the model copies it
    /// into `spreadsheet_edit`, so it must parse there as an operations call.
    #[test]
    fn declared_revision_fields_reach_the_edit_and_restore_actions() {
        for action in [
            json!({"operations":[{"type":"set_cell","sheet":"Data","cell":"A1","value":7}]}),
            json!({"restore":{"snapshotId":"historical"}}),
        ] {
            let mut input = action;
            input["target"] = json!("sheet_model_current");
            input["expectedSnapshotId"] = json!("snapshot_current");
            input["expectedLedgerSeq"] = json!(12);
            assert!(parse_spreadsheet_edit_action(&input, false).is_ok());
            input["expectedLedgerSequenceTypo"] = json!(12);
            assert!(parse_spreadsheet_edit_action(&input, false)
                .err()
                .unwrap()
                .contains("Unknown spreadsheet_edit field"));
        }
    }

    #[test]
    fn apply_teaching_example_is_a_facade_operations_call() {
        let example: Value = serde_json::from_str(spreadsheet_model_tools::APPLY_EXAMPLE).unwrap();
        assert!(matches!(
            parse_spreadsheet_edit_action(&example, false),
            Ok(SpreadsheetEditAction::Operations(_))
        ));
    }

    #[test]
    fn combined_edit_export_failure_preserves_edit_receipt_without_claiming_a_file() {
        let model = FacadeModel {
            model_id: "sheet_model_x".into(),
            source_path: None,
            open_status: None,
        };
        let result = combined_spreadsheet_edit_export(
            ToolResult::ok(json!({"changedCells":2})),
            ToolResult::error("disk full"),
            &model,
        );
        assert!(!result.success);
        assert!(result
            .error
            .as_deref()
            .unwrap()
            .contains("Retry export only"));
        let receipt: Value = serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        assert_eq!(receipt["editApplied"], true);
        assert_eq!(receipt["exported"], false);
        let effects =
            spreadsheet_result_effects(&json!({"operations":[],"export":{}}), &result, true);
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, ToolEffect::SpreadsheetEdited { .. })));
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, ToolEffect::SpreadsheetExported { .. })));
    }

    #[test]
    fn facade_result_injects_identity_and_preserves_images_and_errors() {
        let model = FacadeModel {
            model_id: "sheet_model_x".to_string(),
            source_path: Some("/tmp/plan.xlsx".to_string()),
            open_status: Some("opened_live".to_string()),
        };

        // Success: identity merged into the payload, images carried through.
        let delegate = ToolResult {
            success: true,
            output: Some(r#"{"rows": []}"#.to_string()),
            error: None,
            images: Some(Vec::new()),
            service_usage: None,
            progress: None,
            found_nothing: false,
        };
        let merged = facade_result(delegate, &model);
        assert!(merged.success);
        assert!(merged.images.is_some(), "render attachments must survive");
        let payload: Value = serde_json::from_str(merged.output.as_deref().unwrap()).unwrap();
        assert_eq!(payload["resourceId"], json!("sheet_model_x"));
        assert_eq!(payload["sourcePath"], json!("/tmp/plan.xlsx"));
        assert_eq!(payload["openStatus"], json!("opened_live"));
        assert_eq!(payload["rows"], json!([]));
        assert!(
            !merged.output.as_deref().unwrap().contains('\n'),
            "compact JSON: whitespace is tokens"
        );

        // Errors pass through untouched so delegate teaching text survives.
        let error = facade_result(
            ToolResult::error("Missing 'sql' or 'template' parameter. …schema…"),
            &model,
        );
        assert!(!error.success);
        assert!(error.error.as_deref().unwrap().contains("schema"));
    }

    #[test]
    fn inspect_evidence_flows_only_from_query_requests() {
        let tool_input = json!({
            "target": "sheet_model_x",
            "request": { "type": "query", "sql": "SELECT 1" }
        });
        // A failed result yields no evidence; a non-query request yields
        // none either. (Success-path evidence shape is covered by the
        // existing spreadsheet_query_evidence tests.)
        let failed = ToolResult::error("boom");
        let inspect_evidence = |input: &Value, result: &ToolResult| {
            let Ok((kind, args)) = parse_inspect_request(input) else {
                return Vec::new();
            };
            if !matches!(kind.as_str(), "query" | "sql") {
                return Vec::new();
            }
            SpreadsheetModelQueryTool.evidence_from_result(&Value::Object(args), result)
        };
        assert!(inspect_evidence(&tool_input, &failed).is_empty());
        assert!(
            inspect_evidence(&json!({ "target": "t", "request": "check" }), &failed).is_empty()
        );
    }

    /// The gate judges the path a call declares, so each tool must declare
    /// the path it opens, whatever spacing or suffix the model wrote.
    #[tokio::test]
    async fn file_tools_declare_the_path_they_open() {
        let project = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![project
            .path()
            .to_path_buf()])));
        let cwd = Some(project.path().to_string_lossy().into_owned());
        let declared = |intent: ToolIntent| {
            intent
                .paths
                .into_iter()
                .map(|target| (target.path, target.operation))
                .collect::<Vec<_>>()
        };

        let note = elsewhere.path().join("note.txt");
        let note_text = note.to_string_lossy().into_owned();
        let edit = TextEditTool::new(sandbox.clone(), cwd.clone());
        let input = json!({ "path": format!("  {note_text} "), "content": "revenue" });
        assert_eq!(
            declared(edit.intent(&input)),
            [(note_text, FileOperation::Write)]
        );
        assert!(edit.execute(input).await.success);
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "revenue");

        let folder = elsewhere.path().to_string_lossy().into_owned();
        let search = SearchTool::new(
            sandbox,
            cwd,
            Arc::new(WebAccess::unrestricted()),
            SearchMask::for_profile(AgentRunProfile::Workroom),
        );
        for scope in ["files", "file", "code", " Code "] {
            let input = json!({ "query": "revenue", "scope": scope, "path": format!(" {folder}") });
            assert_eq!(
                declared(search.intent(&input)),
                [(folder.clone(), FileOperation::List)],
                "{scope}"
            );
            let result = search.execute(input).await;
            assert!(
                result.output.is_some_and(|text| text.contains("note.txt")),
                "{scope}"
            );
        }

        let workroom = InspectMask::for_profile(AgentRunProfile::Workroom);
        assert_eq!(
            declared(inspect_intent(
                &json!({ "target": " /tmp/book.xlsx#Sheet1!A1:C3 ", "request": "summary" }),
                workroom
            )),
            [("/tmp/book.xlsx".to_string(), FileOperation::Read)]
        );
        assert_eq!(
            declared(spreadsheet_edit_intent(&json!({
                "target": " /tmp/book.xlsx#Sheet1 ",
                "export": { "path": " /tmp/out.xlsx " },
            }))),
            [
                ("/tmp/book.xlsx".to_string(), FileOperation::Read),
                ("/tmp/out.xlsx".to_string(), FileOperation::Write),
            ]
        );
    }

    #[tokio::test]
    async fn text_edit_rejects_office_targets_and_requires_one_action() {
        let sandbox = Arc::new(Mutex::new(FileSandbox::new()));
        let tool = TextEditTool::new(sandbox, Some("/tmp".to_string()));

        let office = tool
            .execute(json!({ "path": "report.docx", "content": "x" }))
            .await;
        assert!(!office.success);
        assert!(
            office
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("apply_docx_edits"),
            "redirects to the substrate editor: {:?}",
            office.error
        );

        let none = tool.execute(json!({ "path": "notes.txt" })).await;
        assert!(!none.success);
        assert!(none
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("exactly one of 'content', 'replace', or 'source_url'"));

        let two = tool
            .execute(json!({
                "path": "notes.txt",
                "content": "x",
                "replace": { "old_text": "a", "new_text": "b" }
            }))
            .await;
        assert!(!two.success);
    }

    #[tokio::test]
    async fn text_edit_source_url_saves_redirected_csv_byte_for_byte_with_complete_receipt() {
        let mut expected = b"id,builder,notes\r\n".to_vec();
        for row in 0..420 {
            expected.extend_from_slice(
                format!(
                    "{row},\"Builder, {row}\",\"quoted \"\"value\"\" on line one\nline two\"\r\n"
                )
                .as_bytes(),
            );
        }
        assert!(
            expected.len() > 8_000,
            "fixture must exceed the inspect URL preview"
        );
        let served = expected.clone();
        let (base_url, server) = spawn_http_fixture(2, move |path, stream| {
            if path.starts_with("/redirect") {
                write_http_response(
                    stream,
                    "302 Found",
                    "text/plain",
                    b"",
                    "Location: /data.csv?token=final-secret\r\n",
                );
            } else {
                assert!(path.starts_with("/data.csv?token="), "{path}");
                write_http_response(stream, "200 OK", "text/csv; charset=utf-8", &served, "");
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("raw.csv");
        let tool = TextEditTool::new(
            Arc::new(Mutex::new(FileSandbox::new())),
            Some(dir.path().to_string_lossy().into_owned()),
        )
        .with_web_access(loopback_fixture_access());
        let input = json!({
            "path": "raw.csv",
            "source_url": format!("{base_url}/redirect?token=source-secret")
        });
        assert_eq!(tool.intent(&input).category, ToolCategory::Write);
        let recorded = tool.input_for_record(&input);
        assert_eq!(recorded["source_url"], format!("{base_url}/redirect"));
        assert!(!recorded.to_string().contains("source-secret"));
        let credentialed = tool.input_for_record(&json!({
            "path": "raw.csv",
            "source_url": "https://user:password@example.com/data.csv?token=secret"
        }));
        assert_eq!(credentialed["source_url"], "https://example.com/data.csv");
        let result = tool.execute(input).await;
        server.join().unwrap();

        assert!(result.success, "{:?}", result.error);
        assert_eq!(std::fs::read(&destination).unwrap(), expected);
        let receipt: Value = serde_json::from_str(result.output.as_deref().unwrap()).unwrap();
        assert_eq!(receipt["savedPath"], destination.to_string_lossy().as_ref());
        assert_eq!(receipt["sourceUrl"], format!("{base_url}/redirect"));
        assert_eq!(receipt["finalUrl"], format!("{base_url}/data.csv"));
        assert_eq!(receipt["httpStatus"], 200);
        assert_eq!(receipt["contentType"], "text/csv; charset=utf-8");
        assert_eq!(receipt["byteCount"], expected.len());
        assert_eq!(receipt["dataCompleteness"], "complete_response_bytes");
        assert_eq!(receipt["previewTruncated"], false);
        assert_eq!(
            receipt["provenance"]["sourceUrlQueryOmitted"],
            Value::Bool(true)
        );
        assert_eq!(
            receipt["provenance"]["finalUrlQueryOmitted"],
            Value::Bool(true)
        );
        let rendered = result.output.as_deref().unwrap();
        assert!(!rendered.contains("source-secret"), "{rendered}");
        assert!(!rendered.contains("final-secret"), "{rendered}");
    }

    #[tokio::test]
    async fn text_edit_source_url_rejects_http_and_html_errors_without_files() {
        let (base_url, server) = spawn_http_fixture(3, |path, stream| match path {
            "/failure.csv" => {
                write_http_response(stream, "503 Service Unavailable", "text/csv", b"error", "")
            }
            "/typed-html.csv" => write_http_response(
                stream,
                "200 OK",
                "text/html; charset=utf-8",
                b"<html>upstream error</html>",
                "",
            ),
            "/sniffed-html.csv" => write_http_response(
                stream,
                "200 OK",
                "application/octet-stream",
                b"<!doctype html><html>upstream error</html>",
                "",
            ),
            _ => panic!("unexpected fixture path: {path}"),
        });
        let dir = tempfile::tempdir().unwrap();
        let tool = TextEditTool::new(
            Arc::new(Mutex::new(FileSandbox::new())),
            Some(dir.path().to_string_lossy().into_owned()),
        )
        .with_web_access(loopback_fixture_access());
        for (source, destination, expected_error) in [
            ("failure.csv", "failure.csv", "HTTP 503"),
            ("typed-html.csv", "typed-html.csv", "HTML returned"),
            ("sniffed-html.csv", "sniffed-html.csv", "HTML response"),
        ] {
            let result = tool
                .execute(json!({
                    "path": destination,
                    "source_url": format!("{base_url}/{source}")
                }))
                .await;
            assert!(!result.success, "{source}");
            assert!(
                result
                    .error
                    .as_deref()
                    .unwrap_or_default()
                    .contains(expected_error),
                "{:?}",
                result.error
            );
            assert!(!dir.path().join(destination).exists());
        }
        server.join().unwrap();
    }

    #[tokio::test]
    async fn text_edit_source_url_enforces_size_limit_and_never_overwrites() {
        let body = [b'x'; 160];
        let (base_url, server) = spawn_http_fixture(1, move |_, stream| {
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/csv\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            for chunk in body.chunks(80) {
                write!(stream, "{:x}\r\n", chunk.len()).unwrap();
                stream.write_all(chunk).unwrap();
                stream.write_all(b"\r\n").unwrap();
            }
            stream.write_all(b"0\r\n\r\n").unwrap();
            stream.flush().unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let tool = TextEditTool::new(
            Arc::new(Mutex::new(FileSandbox::new())),
            Some(dir.path().to_string_lossy().into_owned()),
        )
        .with_web_access(loopback_fixture_access())
        .with_download_limit(128);
        let limited = tool
            .execute(json!({
                "path": "limited.csv",
                "source_url": format!("{base_url}/limited.csv")
            }))
            .await;
        server.join().unwrap();
        assert!(!limited.success);
        assert!(limited
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("128 byte download limit"));
        assert!(!dir.path().join("limited.csv").exists());

        let existing = dir.path().join("existing.csv");
        std::fs::write(&existing, b"keep me").unwrap();
        let no_overwrite = tool
            .execute(json!({
                "path": "existing.csv",
                "source_url": "http://127.0.0.1:9/not-contacted.csv"
            }))
            .await;
        assert!(!no_overwrite.success);
        assert!(no_overwrite
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Refusing to overwrite"));
        assert_eq!(std::fs::read(existing).unwrap(), b"keep me");
    }

    #[tokio::test]
    async fn text_edit_source_url_cancellation_and_invalid_paths_leave_no_file() {
        let (base_url, server) = spawn_http_fixture(1, |_, stream| {
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/csv\r\nContent-Length: 16\r\nConnection: close\r\n\r\nfirst,"
            )
            .unwrap();
            stream.flush().unwrap();
            thread::sleep(Duration::from_millis(500));
            let _ = stream.write_all(b"second\r\n");
        });
        let dir = tempfile::tempdir().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let tool = TextEditTool::new(
            Arc::new(Mutex::new(FileSandbox::new())),
            Some(dir.path().to_string_lossy().into_owned()),
        )
        .with_web_access(loopback_fixture_access())
        .stopped_by(stop.clone());
        let request = tokio::spawn(async move {
            tool.execute(json!({
                "path": "cancelled.csv",
                "source_url": format!("{base_url}/slow.csv")
            }))
            .await
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        stop.store(true, Ordering::Relaxed);
        let cancelled = request.await.unwrap();
        server.join().unwrap();
        assert!(!cancelled.success);
        assert!(cancelled
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("cancelled while reading"));
        assert!(!dir.path().join("cancelled.csv").exists());

        let invalid_parent = dir.path().join("not-a-directory");
        std::fs::write(&invalid_parent, b"file").unwrap();
        let invalid = TextEditTool::new(
            Arc::new(Mutex::new(FileSandbox::new())),
            Some(dir.path().to_string_lossy().into_owned()),
        )
        .execute(json!({
            "path": "not-a-directory/data.csv",
            "source_url": "http://127.0.0.1:9/not-contacted.csv"
        }))
        .await;
        assert!(!invalid.success);
        assert!(invalid
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("parent is not a directory"));
        assert_eq!(std::fs::read(invalid_parent).unwrap(), b"file");
    }

    /// POL-02: `source_url` is an agent fetch, so without a project that
    /// approves the host it never reaches this machine's own services.
    #[tokio::test]
    async fn text_edit_source_url_refuses_loopback_without_approval() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = tempfile::tempdir().unwrap();
        let result = TextEditTool::new(
            Arc::new(Mutex::new(FileSandbox::new())),
            Some(dir.path().to_string_lossy().into_owned()),
        )
        .execute(json!({
            "path": "admin.csv",
            "source_url": format!("http://127.0.0.1:{port}/admin.csv")
        }))
        .await;
        assert!(!result.success);
        let error = result.error.unwrap_or_default();
        assert!(error.contains("is a loopback address"), "{error}");
        assert!(!dir.path().join("admin.csv").exists());
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    /// A slides page request without a type is the default read: it reaches
    /// document_read with its cursor for every slides extension, never check,
    /// which still owns `cursor`. A PDF's pages are inspect_pdf reads, so
    /// document_read gets only its focus.
    #[test]
    fn slides_page_requests_route_to_document_read_with_their_cursor() {
        let revision = json!({"byte_size": 1, "content_hash": "h"});
        for request in [
            json!({"page": 2}),
            json!({"shapeOffset": 3}),
            json!({"page": 2, "shapeOffset": 3, "revision": revision}),
        ] {
            let input = json!({"target": "deck.pptx", "request": request});
            assert!(validate_inspect_input(
                &input,
                InspectMask::for_profile(AgentRunProfile::Workroom)
            )
            .is_ok());
            assert_eq!(
                parse_inspect_request(&input).unwrap().0,
                "summary",
                "{input}"
            );
        }
        let check = json!({"target": "a.xlsx", "request": {"cursor": "1@0:0:0:0", "page": 2}});
        assert_eq!(parse_inspect_request(&check).unwrap().0, "check");
        let (_, args) = parse_inspect_request(&json!({"target": "deck.pptx", "request": {
            "type": "summary", "page": 2, "shapeOffset": 3, "revision": revision, "focus": "x",
        }}))
        .unwrap();
        for extension in ["pptx", "pptm", "potx"] {
            let path = PathBuf::from(format!("/tmp/deck.{extension}"));
            assert!(is_document_extension(&path) && !is_spreadsheet_extension(&path));
            assert_eq!(
                document_read_delegate(&path, &args),
                json!({"path": path, "focus": "x", "page": 2, "shapeOffset": 3, "revision": revision})
            );
        }
        assert_eq!(
            document_read_delegate(Path::new("/tmp/report.pdf"), &args),
            json!({"path": "/tmp/report.pdf", "focus": "x"})
        );
    }

    /// GlassDocx and GlassSlides cannot open a legacy binary .doc or .ppt, so
    /// text_edit must not send the model to their editors; it teaches the
    /// conversion instead.
    #[tokio::test]
    async fn legacy_doc_and_ppt_teach_conversion_instead_of_their_editors() {
        use super::super::office_support::{LEGACY_DOC_HINT, LEGACY_PPT_HINT};
        assert_eq!(substrate_editor_for("ppt"), Some(LEGACY_PPT_HINT));
        for extension in ["pptx", "pptm", "potx"] {
            assert_eq!(
                substrate_editor_for(extension),
                Some("edit it with apply_pptx_edits")
            );
        }
        assert_eq!(substrate_editor_for("doc"), Some(LEGACY_DOC_HINT));
        // The model cannot open a file in Word or PowerPoint: both twins hand
        // the conversion to the user.
        for hint in [LEGACY_DOC_HINT, LEGACY_PPT_HINT] {
            assert!(hint.contains("ask the user to open it in"), "{hint}");
        }
        for extension in ["docx", "docm"] {
            assert_eq!(
                substrate_editor_for(extension),
                Some("edit it with apply_docx_edits")
            );
        }
        let tool = TextEditTool::new(
            Arc::new(Mutex::new(FileSandbox::new())),
            Some("/tmp".to_string()),
        );
        for (path, conversion, editor) in [
            (
                "deck.ppt",
                "save it as .pptx",
                "edit it with apply_pptx_edits",
            ),
            (
                "memo.doc",
                "save it as .docx",
                "edit it with apply_docx_edits",
            ),
        ] {
            let legacy = tool.execute(json!({ "path": path, "content": "x" })).await;
            let error = legacy.error.unwrap_or_default();
            assert!(!legacy.success);
            assert!(error.contains(conversion), "{error}");
            assert!(!error.contains(editor), "{error}");
        }
    }

    #[tokio::test]
    async fn text_edit_writes_and_replaces_and_teaches_away_from_retired_hunks() {
        let dir = tempfile::tempdir().unwrap();
        let app_data = tempfile::tempdir().unwrap();
        let _app_data = crate::storage::run_results::test_app_data_dir::set(app_data.path());
        let cwd = dir.path().to_string_lossy().into_owned();
        let sandbox = Arc::new(Mutex::new(FileSandbox::new()));
        let tool = TextEditTool::new(sandbox, Some(cwd.clone()));

        let write = tool
            .execute(json!({ "path": "notes.txt", "content": "alpha beta" }))
            .await;
        assert!(write.success, "{:?}", write.error);
        let on_disk = std::fs::read_to_string(dir.path().join("notes.txt")).unwrap();
        assert_eq!(on_disk, "alpha beta");

        let replace = tool
            .execute(json!({
                "path": "notes.txt",
                "replace": { "old_text": "beta", "new_text": "gamma" }
            }))
            .await;
        assert!(replace.success, "{:?}", replace.error);
        let on_disk = std::fs::read_to_string(dir.path().join("notes.txt")).unwrap();
        assert_eq!(on_disk, "alpha gamma");
        // The result says where the replaced text is, and a new file has none.
        assert!(!write
            .output
            .unwrap_or_default()
            .contains("previous version"));
        let output = replace.output.unwrap_or_default();
        let (edited, copy) = output
            .split_once("\nThe previous version was kept at ")
            .unwrap_or_else(|| panic!("no copy named: {output}"));
        assert!(edited.ends_with("notes.txt (1 replacement)"), "{edited}");
        assert_eq!(std::fs::read_to_string(copy).unwrap(), "alpha beta");

        // The retired arm: refused with a message naming both real edits,
        // and the file is left exactly as it was.
        let hunks = tool
            .execute(json!({
                "path": "notes.txt",
                "hunks": [{ "anchor": "alpha gamma", "replace": "delta" }]
            }))
            .await;
        assert!(!hunks.success);
        let error = hunks.error.as_deref().unwrap_or_default();
        assert!(error.contains("'hunks' is no longer supported"), "{error}");
        assert!(error.contains("'replace'"), "{error}");
        assert!(error.contains("'content'"), "{error}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("notes.txt")).unwrap(),
            "alpha gamma",
            "a refused call must not touch the file"
        );

        // `hunks` is gone from the advertised surface too, so a model
        // reading the schema never learns it in the first place.
        let schema = tool.parameters_schema();
        assert!(schema["properties"].get("hunks").is_none());
        assert!(!tool.description().contains("hunks"));
    }

    /// A miss names the file and the exact-match rule (run_9cf90f5a spent
    /// two turns on a bare "old_text not found in file"); an empty old_text,
    /// which matches at every character boundary, and a no-op edit are
    /// refused rather than told to use replace_all; an ambiguous match names
    /// both fixes. Every refusal leaves the file byte-identical.
    #[tokio::test]
    async fn text_edit_replace_errors_name_the_file_and_the_fix() {
        let dir = tempfile::tempdir().unwrap();
        let app_data = tempfile::tempdir().unwrap();
        let _app_data = crate::storage::run_results::test_app_data_dir::set(app_data.path());
        let cwd = dir.path().to_string_lossy().into_owned();
        let tool = TextEditTool::new(Arc::new(Mutex::new(FileSandbox::new())), Some(cwd));
        let file = dir.path().join("notes.txt");
        let original = "alpha beta\nalpha gamma\n";
        std::fs::write(&file, original).unwrap();
        let edit = |old: &str, new: &str, all: bool| {
            json!({ "path": "notes.txt", "replace": {
                "old_text": old, "new_text": new, "replace_all": all
            } })
        };
        let refusals: [(Value, &[&str]); 5] = [
            (
                edit("alpha  beta", "x", false),
                &[
                    "Could not find old_text in ",
                    "notes.txt;",
                    "including whitespace and line endings",
                ],
            ),
            (edit("", "x", false), &["old_text is empty"]),
            (edit("", "x", true), &["old_text is empty"]),
            (edit("beta", "beta", false), &["would change nothing"]),
            (
                edit("alpha", "omega", false),
                &[
                    "Found 2 occurrences of old_text in ",
                    "notes.txt;",
                    "replace_all: true",
                ],
            ),
        ];
        for (call, needles) in refusals {
            let result = tool.execute(call.clone()).await;
            assert!(!result.success, "{call} was accepted: {:?}", result.output);
            let error = result.error.unwrap_or_default();
            for needle in needles {
                assert!(error.contains(needle), "{call}: {error}");
            }
            assert!(!error.contains("[REDACTED]"), "{call}: {error}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), original, "{call}");
        }

        let all = tool.execute(edit("alpha", "omega", true)).await;
        assert!(all.success, "{:?}", all.error);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "omega beta\nomega gamma\n"
        );
    }

    /// The host scrubs secret-shaped values out of tool results before the
    /// model sees them, and nothing maps `[REDACTED]` back. A whole-file
    /// rewrite of what the model was shown would write the marker over the
    /// real secret. `text_edit` refuses every path to that, names why, and
    /// leaves the file byte-identical; a file that already holds the literal
    /// marker stays editable by a replace that keeps its count.
    #[tokio::test]
    async fn text_edit_never_writes_the_redaction_marker_over_a_secret() {
        use crate::llm::redact::{redact_text, REDACTED};
        let dir = tempfile::tempdir().unwrap();
        let app_data = tempfile::tempdir().unwrap();
        let _app_data = crate::storage::run_results::test_app_data_dir::set(app_data.path());
        let cwd = dir.path().to_string_lossy().into_owned();
        let tool = TextEditTool::new(Arc::new(Mutex::new(FileSandbox::new())), Some(cwd));
        let config = dir.path().join("dev.toml");
        let original =
            "model = \"gpt-4\"\napi_key = \"sk-proj-abcdefghijklmnopqrstuvwxyz0123456789\"\n";
        std::fs::write(&config, original).unwrap();
        // What the model was shown when it read the file.
        let seen = redact_text(original);
        assert!(seen.contains(REDACTED), "the scrub must fire: {seen}");
        // The hint is a literal; a renamed marker must turn this red.
        assert!(
            super::super::tools::REDACTION_MARKER_HINT.contains(REDACTED),
            "the hint must name the scrub's marker"
        );
        let redacted_line = seen.lines().nth(1).unwrap().to_string();

        let refusals = [
            // The echoed whole-file rewrite that bumps the model.
            json!({ "path": "dev.toml", "content": seen.replace("gpt-4", "gpt-5") }),
            // A replace whose new_text adds the marker.
            json!({ "path": "dev.toml", "replace": {
                "old_text": "model = \"gpt-4\"",
                "new_text": format!("model = \"gpt-5\"\napi_key = {REDACTED}")
            } }),
            // A replace anchored on the line as the model saw it.
            json!({ "path": "dev.toml", "replace": {
                "old_text": redacted_line,
                "new_text": "api_key = \"rotated\""
            } }),
        ];
        for call in refusals {
            let result = tool.execute(call.clone()).await;
            assert!(!result.success, "{call} was accepted: {:?}", result.output);
            let error = result.error.unwrap_or_default();
            assert!(
                error.contains(super::super::tools::REDACTION_MARKER_HINT),
                "{call}: {error}"
            );
            assert_eq!(
                std::fs::read_to_string(&config).unwrap(),
                original,
                "{call}"
            );
        }

        // A file that already holds the literal marker (a scrubber, its
        // test) stays editable by a replace that keeps the marker count.
        let scrubber = dir.path().join("scrub.rs");
        std::fs::write(&scrubber, format!("const MARK: &str = \"{REDACTED}\";\n")).unwrap();
        let keep = tool
            .execute(json!({ "path": "scrub.rs", "replace": {
                "old_text": format!("const MARK: &str = \"{REDACTED}\";"),
                "new_text": format!("pub const MARK: &str = \"{REDACTED}\";")
            } }))
            .await;
        assert!(keep.success, "{:?}", keep.error);
        assert_eq!(
            std::fs::read_to_string(&scrubber).unwrap(),
            format!("pub const MARK: &str = \"{REDACTED}\";\n")
        );
    }

    #[tokio::test]
    async fn search_masks_scopes_per_profile_and_teaches_unknown_scopes() {
        let files = SearchMask {
            files: true,
            web: false,
            corpus: false,
            folders_via_inspect: false,
            documents_via_inspect: false,
        };
        assert!(search_description(files).contains("Rust regex"));
        assert!(
            search_parameters_schema(files)["properties"]["query"]["description"]
                .as_str()
                .unwrap()
                .contains("foo\\(")
        );
        let web_access = Arc::new(WebAccess::unrestricted());
        let masked = SearchTool::new(
            Arc::new(Mutex::new(FileSandbox::new())),
            None,
            web_access.clone(),
            SearchMask {
                files: false,
                web: true,
                corpus: false,
                folders_via_inspect: false,
                documents_via_inspect: false,
            },
        );
        let denied = masked
            .execute(json!({ "query": "totals", "scope": "files" }))
            .await;
        assert!(!denied.success);
        assert!(denied
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("web only"));

        let corpus_denied = masked
            .execute(json!({ "query": "totals", "scope": "corpus" }))
            .await;
        assert!(!corpus_denied.success);
        assert!(corpus_denied
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("ingested"));

        let unknown = masked
            .execute(json!({ "query": "totals", "scope": "everything" }))
            .await;
        assert!(!unknown.success);
        assert!(unknown
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Valid scopes"));

        let missing = masked.execute(json!({})).await;
        assert!(!missing.success);
        assert!(missing
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("query"));

        // Each profile's schema, description and refusals follow its mask:
        // six Workbench file searches failed while its schema still offered
        // "files", and Grounded Research was told it searched the web only.
        use AgentRunProfile::*;
        for (profile, scopes) in [
            (Workroom, &["web", "corpus", "files"][..]),
            (GroundedResearch, &["web", "corpus"][..]),
            (Workbench, &["web"][..]),
            (Chat, &["web"][..]),
            (Code, &["web", "files"][..]),
        ] {
            let mask = SearchMask::for_profile(profile);
            let tool = SearchTool::new(
                Arc::new(Mutex::new(FileSandbox::new())),
                None,
                web_access.clone(),
                mask,
            );
            assert_eq!(
                tool.parameters_schema()["properties"]["scope"]["enum"],
                json!(scopes),
                "{profile:?}'s schema must offer exactly its mask's scopes"
            );
            for scope in ["corpus", "files"] {
                assert_eq!(
                    tool.description().contains(&format!("scope:\"{scope}\"")),
                    scopes.contains(&scope),
                    "{profile:?}'s description and its {scope} scope disagree"
                );
            }
            let unknown = tool
                .execute(json!({ "query": "totals", "scope": "everything" }))
                .await
                .error
                .unwrap_or_default();
            let valid = unknown
                .split_once("Valid scopes: ")
                .and_then(|(_, rest)| rest.split_once(". Example call"))
                .map(|(list, _)| list.replace(" (default)", ""))
                .unwrap_or_default();
            assert_eq!(valid, scopes.join(", "), "{profile:?}: {unknown}");
            if !mask.files {
                let refusal = tool
                    .execute(json!({ "query": "totals", "scope": "files" }))
                    .await
                    .error
                    .unwrap_or_default();
                assert_eq!(
                    refusal.contains("web only"),
                    !mask.corpus,
                    "{profile:?}: {refusal}"
                );
                // Chat's inspect lists no folders, so it is not sent there.
                assert_eq!(
                    refusal.contains("call inspect with the folder path"),
                    InspectMask::for_profile(profile).directories != DirectoryScope::None,
                    "{profile:?}: {refusal}"
                );
            }
        }
    }

    /// Workroom's default inspect read refuses a .docx with a redirect to
    /// open_docx (run_9ebab0eb paid two turns for it), so the description's
    /// documents list must not name DOCX and must name the tools that read it.
    #[test]
    fn workroom_inspect_does_not_list_docx_among_its_document_reads() {
        let description = inspect_description(InspectMask::for_profile(AgentRunProfile::Workroom));
        let (_, rest) = description
            .split_once("documents (")
            .expect("a documents list");
        let (list, _) = rest.split_once(')').expect("the list's end");
        assert!(!list.contains("DOCX"), "documents list: {list}");
        assert!(description.contains("DOCX reads through open_docx and inspect_docx"));
    }

    /// `documentation` misused on files (run_0fdb13d3: domains ["x"] on an
    /// .xlsx) and on SEC pages: the schema says what it is for, and the
    /// file refusal says what to do.
    #[test]
    fn repeated_query_failures_preserve_the_specific_recovery() {
        let tool = InspectTool::new(
            None,
            Arc::new(Mutex::new(FileSandbox::new())),
            None,
            None,
            None,
            Arc::new(WebAccess::unrestricted()),
            InspectMask::for_profile(AgentRunProfile::Workroom),
        );
        let state = super::super::run_tool_state::RunToolState::default();
        let failure = "Spreadsheet model query failed: Only one read-only SQL statement is allowed. Recovery: Send exactly one read-only DuckDB statement per call.";
        assert!(state.validation_failure(&tool, failure).is_none());
        assert!(state.validation_failure(&tool, failure).is_none());
        let response = state.validation_failure(&tool, failure).unwrap();
        assert!(response.starts_with(failure) && response.contains("Stop retrying"));
        state.note_tool_success("inspect");
        assert!(state.validation_failure(&tool, failure).is_none());
        assert!(state
            .validation_failure(&tool, "Spreadsheet model query failed: disk unavailable")
            .is_none());
    }

    /// `inspect` is auto-approved and hands its queries to this tool, so no
    /// statement it accepts may write to the workbook, reach another
    /// database, or read a host file.
    #[tokio::test]
    async fn inspect_query_cannot_write_attach_or_read_host_files() {
        use crate::storage::spreadsheet_model::{
            self, SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
        };

        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret.csv");
        std::fs::write(&secret, "column\ncanary-host-file\n").unwrap();
        let secret = secret.to_string_lossy().into_owned();
        let copied = dir.path().join("copied.csv");
        let attached = dir.path().join("attached.duckdb");
        let input = SpreadsheetModelCreateInput {
            project_id: None,
            session_id: None,
            title: "Read guard".into(),
            source_path: None,
            format: "xlsx".into(),
            sheets: vec![SpreadsheetModelSheetInput {
                name: "Data".into(),
                rows: vec![vec!["1".into()], vec!["2".into()]],
                formulas: Default::default(),
                number_formats: Default::default(),
                start_row: Some(1),
                start_column: Some(1),
            }],
            sources: Vec::new(),
            imported_metadata: Default::default(),
        };
        let model_id = spreadsheet_model::create_model(dir.path(), input)
            .unwrap()
            .model_id;
        let query = |sql: String| {
            SpreadsheetModelQueryTool.execute(json!({ "modelId": model_id, "sql": sql }))
        };
        let fingerprint =
            "SELECT COUNT(*) AS n, SUM(HASH(cell_ref, display_value)) AS h FROM cells";
        let before = query(fingerprint.into()).await;
        assert!(before.success, "{:?}", before.error);

        let statements = [
            // Writes behind a CTE, split by newlines, tabs and comments.
            "WITH t AS (SELECT 1)\nDELETE\nFROM cells".to_string(),
            "WITH t AS (SELECT 1)\nUPDATE\ncells SET display_value = 'x'".into(),
            "WITH t AS (SELECT 1)\tINSERT\tINTO sheets SELECT * FROM sheets".into(),
            "WITH t AS (SELECT 1)/**/DELETE/**/FROM cells".into(),
            "WITH t AS (DELETE\nFROM cells RETURNING *) SELECT * FROM t".into(),
            "SELECT 1) x; DELETE FROM cells --".into(),
            "DELETE FROM cells".into(),
            "DROP TABLE cells".into(),
            "CREATE TABLE stolen AS SELECT 1".into(),
            // Another database, an extension, a file, a setting.
            format!("ATTACH '{}' AS other", attached.display()),
            "INSTALL httpfs".into(),
            "LOAD httpfs".into(),
            format!("COPY cells TO '{}'", copied.display()),
            format!("COPY\ncells\nTO\n'{}'", copied.display()),
            "SET enable_external_access = true".into(),
            "PRAGMA enable_external_access = true".into(),
            "PRAGMA database_list".into(),
            // Credentials.
            "CREATE SECRET s (TYPE s3, KEY_ID 'a', SECRET 'b')".into(),
            "SELECT * FROM duckdb_secrets()".into(),
            "SELECT * FROM\n\"duckdb_secrets\"()".into(),
            "SELECT * FROM which_secret('s3://b/k', 's3')".into(),
            // Host and remote files, by function, by quoted name, by path.
            format!("SELECT * FROM read_csv_auto('{secret}')"),
            format!("SELECT * FROM \"read_csv_auto\"('{secret}')"),
            format!("SELECT * FROM\n'{secret}'"),
            format!("SELECT * FROM/**/'{secret}'"),
            format!("SELECT content FROM read_text ('{secret}')"),
            "SELECT * FROM\n'https://example.com/data.csv'".into(),
            "SELECT * FROM read_parquet('s3://bucket/data.parquet')".into(),
        ];
        let mut accepted = Vec::new();
        for sql in statements {
            let result = query(sql.clone()).await;
            if result.success {
                accepted.push(sql.clone());
            }
            let after = query(fingerprint.into()).await;
            if after.output != before.output {
                accepted.push(format!("MUTATED by {sql:?}: {:?}", after.output));
                break;
            }
        }
        assert!(accepted.is_empty(), "{accepted:#?}");
        assert!(!copied.exists() && !attached.exists());
    }

    #[test]
    fn documentation_is_for_software_docs_and_refused_on_files() {
        let schema = super::super::web_access::DocumentationRequest::schema();
        assert!(schema["description"]
            .as_str()
            .unwrap()
            .starts_with("For software or API documentation pages only"));
        assert!(INSPECT_DOCUMENTATION_REFUSAL.contains("omit it to inspect a file"));
    }

    #[tokio::test]
    async fn search_enforces_documentation_context_through_the_web_facade() {
        let tool = SearchTool::new(
            Arc::new(Mutex::new(FileSandbox::new())),
            None,
            Arc::new(WebAccess::unrestricted()),
            SearchMask {
                files: true,
                web: true,
                corpus: false,
                folders_via_inspect: true,
                documents_via_inspect: true,
            },
        );
        // Empty domains must fail before any search-provider request; the
        // facade cannot silently drop the narrowing policy during delegation.
        let result = tool
            .execute(json!({
                "query": "API reference", "scope": "web",
                "documentation": { "domains": [] }
            }))
            .await;
        assert!(!result.success);
        assert!(result.error.unwrap().contains("documentation.domains"));
        let wrong_scope = tool
            .execute(json!({
                "query": "API reference", "scope": "files",
                "documentation": { "domains": ["docs.example.com"] }
            }))
            .await;
        assert!(!wrong_scope.success);
        assert!(wrong_scope
            .error
            .unwrap()
            .contains("only supported for web search"));
    }

    #[tokio::test]
    async fn search_files_scope_greps_the_project() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "needle in here\n").unwrap();
        let tool = SearchTool::new(
            Arc::new(Mutex::new(FileSandbox::new())),
            Some(dir.path().to_string_lossy().into_owned()),
            Arc::new(WebAccess::unrestricted()),
            SearchMask {
                files: true,
                web: true,
                corpus: false,
                folders_via_inspect: true,
                documents_via_inspect: true,
            },
        );
        let result = tool
            .execute(json!({ "query": "needle", "scope": "files" }))
            .await;
        assert!(result.success, "{:?}", result.error);
        assert!(result
            .output
            .as_deref()
            .unwrap_or_default()
            .contains("a.txt"));
    }

    #[tokio::test]
    async fn inspect_plain_text_line_ranges_are_numbered_and_validated() {
        let dir = tempfile::tempdir().unwrap();
        let content = "alpha\nbeta\ngamma\ndelta\n";
        std::fs::write(dir.path().join("sample.rs"), content).unwrap();
        let mask = InspectMask::for_profile(AgentRunProfile::Code);
        let schema = inspect_parameters_schema(mask);
        let properties = &schema["properties"]["request"]["properties"];
        assert_eq!(properties["startLine"]["minimum"], 1);
        assert_eq!(properties["endLine"]["minimum"], 1);

        let tool = InspectTool::new(
            None,
            Arc::new(Mutex::new(FileSandbox::new())),
            Some(dir.path().to_string_lossy().into_owned()),
            None,
            None,
            Arc::new(WebAccess::unrestricted()),
            mask,
        );
        let sliced = tool
            .execute(json!({
                "target": "sample.rs",
                "request": {"type": "text", "startLine": 2, "endLine": 3}
            }))
            .await;
        assert!(sliced.success, "{:?}", sliced.error);
        assert_eq!(
            sliced.output.as_deref(),
            Some("Lines 2-3 of 4 total lines\n2: beta\n3: gamma\n")
        );

        // The first line crosses the result cap. Split a UTF-8 scalar across
        // read buffers, normalize CRLF, and count the unterminated last line.
        let long =
            "a".repeat(8191) + "é" + &"b".repeat(super::super::text_read::READ_TEXT_CAP_BYTES);
        let large = dir.path().join("large.txt");
        std::fs::write(&large, format!("{long}\r\n\r\nlast é")).unwrap();
        let slice = |start, end| json!({"target": "large.txt", "request": {"type": "text", "startLine": start, "endLine": end}});
        let tail = tool.execute(slice(2, 3)).await;
        assert_eq!(
            tail.output.as_deref(),
            Some("Lines 2-3 of 3 total lines\n2: \n3: last é\n")
        );
        assert!(tool
            .execute(slice(1, 1))
            .await
            .error
            .unwrap()
            .contains("too large"));
        std::fs::write(&large, b"valid\ninvalid \xff").unwrap();
        assert!(tool
            .execute(slice(1, 1))
            .await
            .error
            .unwrap()
            .contains("UTF-8"));

        let whole = tool.execute(json!({"target": "sample.rs"})).await;
        assert!(whole.success, "{:?}", whole.error);
        assert_eq!(whole.output.as_deref(), Some(content));

        for (request, expected) in [
            (
                json!({"type": "text", "startLine": 4, "endLine": 2}),
                "startLine 4 is greater than endLine 2",
            ),
            (
                json!({"type": "text", "startLine": 3, "endLine": 5}),
                "out of range; file has 4 lines",
            ),
            (
                json!({"type": "text", "startLine": 2}),
                "must be positive integers provided together",
            ),
        ] {
            let result = tool
                .execute(json!({"target": "sample.rs", "request": request}))
                .await;
            assert!(!result.success, "{:?}", result.output);
            assert!(
                result
                    .error
                    .as_deref()
                    .unwrap_or_default()
                    .contains(expected),
                "{:?}",
                result.error
            );
        }
        for target in [
            "https://example.com/source.rs",
            "document.pdf",
            "document.docx",
            "deck.pptx",
            "workbook.xlsx",
        ] {
            let input = json!({
                "target": target,
                "request": {"type": "text", "startLine": 1, "endLine": 2}
            });
            let error = validate_inspect_input(&input, mask).unwrap_err();
            assert!(
                error.contains("plain-text and source file paths"),
                "{target}: {error}"
            );
        }
    }

    #[test]
    fn inspect_masks_follow_profile_surfaces() {
        let workbench = InspectMask::for_profile(AgentRunProfile::Workbench);
        assert!(!workbench.files && !workbench.urls);
        assert_eq!(workbench.directories, DirectoryScope::Project);
        assert!(workbench.documents && workbench.spreadsheets && workbench.verify);
        let chat = InspectMask::for_profile(AgentRunProfile::Chat);
        assert!(chat.urls && !chat.files && !chat.documents && !chat.spreadsheets);
        assert_eq!(chat.directories, DirectoryScope::None);
        // Code reads code and the web; it ships no writer for documents or
        // workbooks, so those reads stay off rather than teaching a path it
        // cannot finish.
        let code = InspectMask::for_profile(AgentRunProfile::Code);
        assert!(code.files && code.urls);
        assert_eq!(code.directories, DirectoryScope::Sandbox);
        assert!(!code.documents && !code.spreadsheets && !code.verify);

        assert!(SearchMask::for_profile(AgentRunProfile::Workroom).files);
        assert!(!SearchMask::for_profile(AgentRunProfile::GroundedResearch).files);
        let code_search = SearchMask::for_profile(AgentRunProfile::Code);
        assert!(code_search.files && code_search.web);
        assert!(
            !code_search.corpus,
            "Code has no GR source tools, so corpus scope would be a dead end"
        );
    }

    /// Dropping parts of the user's workbook is the user's call, never the
    /// model's: an export carrying `confirmRebuild` declares Destructive, so
    /// the gate asks where the run can ask, refuses where it cannot, and
    /// follows Auto as for any destructive action. Trust is Auto here
    /// (the user chose "always allow spreadsheet_edit") — the case where the
    /// category alone separates the two calls.
    #[test]
    fn export_confirming_a_lossy_rebuild_asks_the_user_per_permission_mode() {
        use crate::agent::config::AgentConfig;
        use crate::agent::tool_gate::{ToolGate, ToolGateDecision};
        use crate::agent::types::PermissionMode;
        use crate::security::trust::TrustPolicy;
        use crate::security::TrustManager;

        /// `SpreadsheetEditTool` needs an AppHandle; the gate reads only the
        /// name, the static category and the intent, which is the real one.
        struct SpreadsheetEditIntent;
        #[async_trait]
        impl Tool for SpreadsheetEditIntent {
            fn name(&self) -> &str {
                "spreadsheet_edit"
            }
            fn description(&self) -> &str {
                ""
            }
            fn parameters_schema(&self) -> Value {
                spreadsheet_edit_parameters_schema()
            }
            fn category(&self) -> ToolCategory {
                ToolCategory::Write
            }
            fn side_effects(&self) -> &str {
                ""
            }
            fn intent(&self, input: &Value) -> ToolIntent {
                spreadsheet_edit_intent(input)
            }
            async fn execute(&self, _input: Value) -> ToolResult {
                unreachable!("the gate never executes")
            }
        }

        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        // Resource rules are not read: another test's path allow rule in the
        // shared database would turn copy.xlsx into an approval prompt.
        let granted = Arc::new(Mutex::new(TrustManager::without_stored_resource_rules()));
        granted
            .lock()
            .set_policy("spreadsheet_edit".to_string(), TrustPolicy::Auto)
            .expect("test policy persists to the in-memory db");
        let plain = json!({"target": "sheet_model_a", "export": {"path": "copy.xlsx"}});
        let confirmed = json!({
            "target": "sheet_model_a",
            "export": {"path": "copy.xlsx", "confirmRebuild": true}
        });
        let decide = |mode: PermissionMode, trust: &Arc<Mutex<TrustManager>>, input: &Value| {
            let gate = ToolGate::for_test(
                AgentConfig {
                    permission_mode: Some(mode),
                    spreadsheet_model_scope: Some("sheet_model_a".to_string()),
                    ..AgentConfig::default()
                },
                "test-session".to_string(),
                Vec::new(),
                Some(trust.clone()),
                None,
            );
            match gate.decision(
                &SpreadsheetEditIntent,
                input,
                &spreadsheet_edit_intent(input),
            ) {
                ToolGateDecision::Allowed => "allowed",
                ToolGateDecision::NeedsApproval(_) => "asks",
                ToolGateDecision::Denied(_) => "refused",
                ToolGateDecision::InvalidInput(error) => panic!("{error}"),
            }
        };
        for (mode, expected) in [
            (PermissionMode::Default, "asks"),
            (PermissionMode::AcceptEdits, "asks"),
            (PermissionMode::DontAsk, "refused"),
            (PermissionMode::Auto, "allowed"),
        ] {
            assert_eq!(
                decide(mode, &granted, &plain),
                "allowed",
                "{mode:?}: a plain export follows the user's trust grant"
            );
            assert_eq!(decide(mode, &granted, &confirmed), expected, "{mode:?}");
        }
        // A default install (spreadsheet_edit AlwaysAsk): AcceptEdits waves
        // edits through, but not consent to lose workbook parts.
        let default_trust = Arc::new(Mutex::new(TrustManager::new()));
        assert_eq!(
            decide(PermissionMode::AcceptEdits, &default_trust, &plain),
            "allowed"
        );
        assert_eq!(
            decide(PermissionMode::AcceptEdits, &default_trust, &confirmed),
            "asks"
        );
        // The snake_case spelling the export also honours is judged alike.
        let snake = json!({"target": "sheet_model_a", "export": {"confirm_rebuild": true}});
        assert_eq!(decide(PermissionMode::DontAsk, &granted, &snake), "refused");
    }

    #[test]
    fn spreadsheet_extensions_route_to_the_substrate() {
        assert!(is_spreadsheet_extension(Path::new("/tmp/a.XLSX")));
        assert!(is_spreadsheet_extension(Path::new("/tmp/a.csv")));
        assert!(!is_spreadsheet_extension(Path::new("/tmp/a.docx")));
        assert!(!is_spreadsheet_extension(Path::new("/tmp/a")));
    }

    /// A Code workbook read was the commonest harness-caused failure in Code
    /// (10 refusals in 7 of 10 runs on 2026-09-21), and its remedy ("use Work
    /// or Workbench") was one the agent could not take. The refusal and the
    /// description now name the route that completes in Code; Chat, with no
    /// shell, keeps the old remedy.
    #[test]
    fn code_names_a_workbook_route_it_can_take() {
        let workbook = FacadeTarget::Path(PathBuf::from("/tmp/book.xlsx"));
        let code = InspectMask::for_profile(AgentRunProfile::Code);
        let refusal = check_inspect_spreadsheet_target(code, &workbook).unwrap_err();
        let (_, route) = refusal
            .split_once("does not read spreadsheets. ")
            .expect("the refusal says what it does not read");
        assert!(
            route.contains("shell") && route.contains("if installed"),
            "{route}"
        );
        assert!(
            inspect_description(code).contains(route),
            "Code's description and its refusal name different routes"
        );
        let chat = InspectMask::for_profile(AgentRunProfile::Chat);
        let chat_refusal = check_inspect_spreadsheet_target(chat, &workbook).unwrap_err();
        assert!(!chat_refusal.contains("shell"), "{chat_refusal}");
    }

    /// Code ships no spreadsheet or document substrate, so it reads CSV, TSV
    /// and HTML as plain files instead of refusing them (two live CSV
    /// refusals: run_c1ae8422, run_11bde5a1). Workroom and Workbench keep
    /// routing them to their substrates; Chat, with no raw file reads, keeps
    /// refusing them.
    #[test]
    fn csv_tsv_and_html_read_as_plain_files_only_where_no_substrate_owns_them() {
        let target = |file: &str| FacadeTarget::Path(PathBuf::from(format!("/tmp/{file}")));
        let plain = |mask, file: &str| reads_as_plain_file(mask, Path::new(file));
        let csv_text = json!({ "target": "/tmp/a.csv", "request": { "type": "text" } });
        assert!(inspect_request_is_model_backed(&csv_text));

        let code = InspectMask::for_profile(AgentRunProfile::Code);
        for file in ["a.csv", "a.TSV", "a.html", "a.htm"] {
            assert!(plain(code, file), "Code reads {file} as a plain file");
            assert!(check_inspect_spreadsheet_target(code, &target(file)).is_ok());
        }
        for file in ["a.rs", "a.xlsx", "a.pdf", "a.docx", "a.png"] {
            assert!(!plain(code, file), "{file} is not one of the three");
        }
        let route = |mask, file: &str| inspect_file_route(mask, Path::new(file));
        for (file, expected) in [
            ("a.csv", InspectFileRoute::Raw),
            ("a.TSV", InspectFileRoute::Raw),
            ("a.html", InspectFileRoute::Raw),
            ("a.htm", InspectFileRoute::Raw),
            ("a.rs", InspectFileRoute::Raw),
            ("a.xlsx", InspectFileRoute::Workbook),
            ("a.pdf", InspectFileRoute::Document),
            ("a.docx", InspectFileRoute::Document),
        ] {
            assert_eq!(route(code, file), expected, "Code inspects {file}");
        }
        assert!(check_inspect_spreadsheet_target(code, &target("a.xlsx")).is_err());
        // A Code text read of a CSV is not a workbook import.
        assert!(!inspect_is_model_backed(&csv_text, code));

        for profile in [AgentRunProfile::Workroom, AgentRunProfile::Workbench] {
            let mask = InspectMask::for_profile(profile);
            for file in ["a.csv", "a.tsv", "a.html", "a.htm"] {
                assert!(
                    !plain(mask, file),
                    "{profile:?} routes {file} to a substrate"
                );
            }
            assert!(check_inspect_spreadsheet_target(mask, &target("a.csv")).is_ok());
            assert!(inspect_is_model_backed(&csv_text, mask));
            for (file, expected) in [
                ("a.csv", InspectFileRoute::Workbook),
                ("a.tsv", InspectFileRoute::Workbook),
                ("a.html", InspectFileRoute::Document),
                ("a.htm", InspectFileRoute::Document),
                ("a.pdf", InspectFileRoute::Document),
            ] {
                assert_eq!(route(mask, file), expected, "{profile:?} inspects {file}");
            }
        }

        let chat = InspectMask::for_profile(AgentRunProfile::Chat);
        for file in ["a.csv", "a.tsv", "a.html", "a.htm"] {
            assert!(!plain(chat, file), "Chat reads no files");
        }
        assert!(check_inspect_spreadsheet_target(chat, &target("a.csv")).is_err());
    }

    /// The PDF read kinds `inspect` used to serve are the canonical
    /// tools' now: each is refused, touching no file, with the
    /// `inspect_pdf` query that replaces it. `render` remains a spreadsheet
    /// request but must never silently return extracted text for a PDF.
    /// The default read and `text` still reach document extraction, and the
    /// same kinds on another format are not PDF reads at all.
    #[tokio::test]
    async fn inspect_redirects_pdf_read_kinds_to_the_canonical_tools() {
        let sandbox = Arc::new(Mutex::new(FileSandbox::new()));
        let mask = InspectMask::for_profile(AgentRunProfile::Workroom);
        // No such file: a redirect must not read it.
        let pdf = Path::new("/nonexistent/glasswork/form.pdf");
        for (kind, query) in [
            ("render", r#"{"kind":"render","page":1,"width_px":1200}"#),
            ("forms", "{kind:'forms'}"),
            ("geometry", "{kind:'content', page}"),
            ("annotations", "{kind:'annotations', page?}"),
            ("images", "{kind:'images', page}"),
            ("ocr", "{kind:'ocr', pages:[...]}"),
        ] {
            let result = inspect_verify_or_pdf_redirect(
                &sandbox,
                None,
                mask,
                kind,
                &serde_json::Map::new(),
                pdf,
            )
            .await
            .unwrap_or_else(|| panic!("{kind} on a PDF was not redirected"));
            let error = result.error.unwrap_or_default();
            assert!(
                !result.success
                    && error.contains("open_pdf {\"source\":\"/nonexistent/glasswork/form.pdf\"}")
                    && error.contains(query),
                "{kind}: {error}"
            );
            // Another format's same kind is not a PDF read.
            assert!(inspect_verify_or_pdf_redirect(
                &sandbox,
                None,
                mask,
                kind,
                &serde_json::Map::new(),
                Path::new("/nonexistent/glasswork/scan.png"),
            )
            .await
            .is_none());
        }
        let render_query: Value =
            serde_json::from_str(pdf_read_redirect("render").unwrap()).unwrap();
        serde_json::from_value::<glasspdf_agent::InspectPdfRequest>(json!({
            "pdf_id": "pdf-opened-handle",
            "revision": {"byte_size": 1, "content_hash": "a".repeat(64)},
            "query": render_query,
        }))
        .expect("the redirect's concrete render example must match the canonical request");
        for kind in ["summary", "text"] {
            assert!(
                inspect_verify_or_pdf_redirect(
                    &sandbox,
                    None,
                    mask,
                    kind,
                    &serde_json::Map::new(),
                    pdf
                )
                .await
                .is_none(),
                "{kind} must fall through to document extraction"
            );
        }
        // A profile without document reads is never pointed at PDF tools
        // outside its ceiling.
        for profile in [AgentRunProfile::Code, AgentRunProfile::Chat] {
            let result = inspect_verify_or_pdf_redirect(
                &sandbox,
                None,
                InspectMask::for_profile(profile),
                "forms",
                &serde_json::Map::new(),
                pdf,
            )
            .await
            .expect("a document-less profile's PDF read kind is refused");
            assert_eq!(
                result.error.as_deref(),
                Some("This profile's inspect does not read documents."),
                "{profile:?}"
            );
        }
        let kinds = inspect_parameters_schema(mask)["properties"]["request"]["properties"]["type"]
            ["enum"]
            .clone();
        for retired in ["forms", "geometry", "annotations", "images"] {
            assert!(
                !kinds.as_array().unwrap().contains(&json!(retired)),
                "inspect's schema still offers {retired}: {kinds}"
            );
        }
    }
}
