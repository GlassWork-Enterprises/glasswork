//! Paid Stage 1 DOCX context evaluation.
//!
//! This ignored test runs only when explicitly named. It uses the current
//! checkout's SimpleLoop, OpenAI routing, Work prompt, registry schemas and
//! canonical GlassDocx tools. It prints metadata only: never request bodies,
//! document contents or credentials.

use super::approval::{ApprovalGate, AutoApproveGate};
use super::artifact_outputs::ArtifactOutputsTool;
use super::config::{AgentConfig, AgentRunProfile};
use super::event_sink::{AgentEvent, EventSink};
use super::facades::{
    spreadsheet_edit_parameters_schema, AppFreeInspect, SearchMask, SearchTool, TextEditTool,
    SPREADSHEET_EDIT_DESCRIPTION,
};
use super::glass_docx_tools::GlassDocxTool;
use super::glass_pdf_tools::GlassPdfTool;
use super::glass_slides_tools::GlassSlidesTool;
use super::gr_book_tools::{GrBookContext, UpdateGrBookSourcesTool};
use super::python_tool::PythonTool;
use super::result_projection::ResultSliceTool;
use super::shell_tools::ShellTool;
use super::simple_loop::{RunOutcome, SimpleLoop};
use super::tool_gate::PublicationRefusalCheck;
use super::tool_registry;
use super::tools::{Tool, ToolEffect, ToolOutcome, ToolResult};
use super::types::{PermissionMode, ToolCategory};
use crate::agent::web_access::WebAccess;
use crate::llm::openai_compat::OpenAiCompatibleAdapter;
use crate::llm::{
    ChatClient, ChatResponse, LlmManager, Message, ModelTarget, StreamDelta, ToolDefinition,
};
use crate::security::sandbox::FileSandbox;
use crate::security::trust::TrustManager;
use async_trait::async_trait;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MODEL: &str = "gpt-5.4";
const PROVIDER: &str = "openai";
const ROUTE: &str = "POST https://api.openai.com/v1/chat/completions";
const TASK_PROMPT: &str = "In memo.docx, insert a new paragraph reading exactly 'Approved.' immediately after the first paragraph.";
// Evaluation-only safety limits. Sixteen calls cover the fourteen observed
// control attempts, the omitted canonical verification, and one recovery.
const TOOL_CALL_ALLOWANCE: u32 = 16;
const TURN_ALLOWANCE: u32 = 16;
const PLANNING_ALLOWANCE_USD: f64 = 2.10;
const LONG_CONTEXT_THRESHOLD: u32 = 272_000;
const STANDARD_INPUT_PER_MILLION: f64 = 2.50;
const STANDARD_CACHED_INPUT_PER_MILLION: f64 = 0.25;
const STANDARD_OUTPUT_PER_MILLION: f64 = 15.00;
const LONG_INPUT_PER_MILLION: f64 = 5.00;
const LONG_CACHED_INPUT_PER_MILLION: f64 = 0.50;
const LONG_OUTPUT_PER_MILLION: f64 = 22.50;

const TREATMENT_TOOLS: [&str; 8] = [
    "skill_read",
    "inspect",
    "artifact_outputs",
    "open_docx",
    "inspect_docx",
    "apply_docx_edits",
    "verify_docx_edits",
    "save_docx",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RequestMeasurement {
    sequence: usize,
    request_bytes: usize,
    duration_ms: u64,
    first_response_latency_ms: Option<u64>,
    input_tokens: Option<u32>,
    cached_input_tokens: Option<u32>,
    output_tokens: Option<u32>,
    response_model: Option<String>,
    error: Option<String>,
}

#[derive(Default)]
struct MeasuredRequests {
    records: Mutex<Vec<RequestMeasurement>>,
}

struct MeasuredOpenAiClient {
    inner: LlmManager,
    serializer: OpenAiCompatibleAdapter,
    measurements: Arc<MeasuredRequests>,
}

impl MeasuredOpenAiClient {
    fn new(measurements: Arc<MeasuredRequests>) -> Self {
        Self {
            inner: LlmManager::new(),
            serializer: OpenAiCompatibleAdapter::new(crate::llm::providers::openai_config()),
            measurements,
        }
    }

    fn assert_target(
        target: ModelTarget<'_>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if target.provider != PROVIDER || target.model != MODEL || target.base_url.is_some() {
            return Err(format!(
                "evaluation target changed: provider={:?}, model={:?}, custom_base_url={}",
                target.provider,
                target.model,
                target.base_url.is_some()
            )
            .into());
        }
        if crate::llm::openai_responses::model_uses_responses_surface(target.model) {
            return Err("selected model no longer routes to Chat Completions".into());
        }
        Ok(())
    }
}

#[async_trait]
impl ChatClient for MeasuredOpenAiClient {
    async fn chat(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        Self::assert_target(target)?;
        ChatClient::chat(&self.inner, target, messages, tools).await
    }

    async fn chat_streamed(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        _on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        Self::assert_target(target)?;
        let request_bytes = self
            .serializer
            .serialize_streamed_request_for_measurement(MODEL, &messages, tools)?
            .len();
        let started = Instant::now();
        let mut first_delta = None;
        let mut measured_delta = |_delta: StreamDelta<'_>| {
            if first_delta.is_none() {
                first_delta = Some(started.elapsed());
            }
        };
        let response = self
            .inner
            .chat_streamed(target, messages, tools, &mut measured_delta)
            .await;
        let elapsed = started.elapsed();
        let sequence = self.measurements.records.lock().len() + 1;
        let (usage, response_model, error) = match &response {
            Ok(response) => (response.usage.clone(), Some(response.model.clone()), None),
            Err(error) => (None, None, Some(error.to_string())),
        };
        self.measurements.records.lock().push(RequestMeasurement {
            sequence,
            request_bytes,
            duration_ms: millis(elapsed),
            first_response_latency_ms: first_delta.map(millis),
            input_tokens: usage.as_ref().map(|usage| usage.prompt_tokens),
            cached_input_tokens: usage.as_ref().and_then(|usage| usage.cached_prompt_tokens),
            output_tokens: usage.as_ref().map(|usage| usage.completion_tokens),
            response_model,
            error,
        });
        response
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolCallMeasurement {
    name: String,
    executed: bool,
    is_error: bool,
    #[serde(skip_serializing)]
    input: Option<Value>,
    #[serde(skip_serializing)]
    result: Option<String>,
    #[serde(skip_serializing)]
    activity: Value,
}

#[derive(Default)]
struct EvalEventSink {
    calls: Mutex<Vec<ToolCallMeasurement>>,
    pending_inputs: Mutex<HashMap<String, VecDeque<Value>>>,
}

#[async_trait]
impl EventSink for EvalEventSink {
    async fn emit(&self, event: AgentEvent) {
        match event {
            AgentEvent::ToolCall {
                tool_name,
                tool_input,
                ..
            } => {
                self.pending_inputs
                    .lock()
                    .entry(tool_name)
                    .or_default()
                    .push_back(serde_json::from_str(&tool_input).unwrap_or(Value::Null));
            }
            AgentEvent::ToolResult {
                tool_name,
                result,
                activity,
                is_error,
                executed,
                ..
            } => {
                let input = self
                    .pending_inputs
                    .lock()
                    .get_mut(&tool_name)
                    .and_then(VecDeque::pop_front);
                self.calls.lock().push(ToolCallMeasurement {
                    name: tool_name,
                    executed,
                    is_error,
                    input,
                    result: Some(result),
                    activity,
                });
            }
            _ => {}
        }
    }
}

struct DefinitionOnlyTool {
    definition: ToolDefinition,
    category: ToolCategory,
    side_effects: String,
    succeeds: bool,
}

#[async_trait]
impl Tool for DefinitionOnlyTool {
    fn name(&self) -> &str {
        &self.definition.name
    }

    fn description(&self) -> &str {
        &self.definition.description
    }

    fn parameters_schema(&self) -> Value {
        self.definition.parameters.clone()
    }

    fn category(&self) -> ToolCategory {
        self.category
    }

    fn side_effects(&self) -> &str {
        &self.side_effects
    }

    async fn execute(&self, input: Value) -> ToolResult {
        if !self.succeeds {
            return ToolResult::error(format!(
                "{} is outside this DOCX evaluation workflow",
                self.definition.name
            ));
        }
        if self.definition.name == "todo_write" {
            return super::todo_tool::todo_write_app_free_execute(&input);
        }
        ToolResult::ok(json!({"accepted": true}))
    }

    fn outcome(&self, input: &Value, _result: &ToolResult) -> ToolOutcome {
        if self.definition.name == "todo_write" {
            return super::todo_tool::todo_write_app_free_outcome(input);
        }
        ToolOutcome::default()
    }
}

struct EvalArtifactOutputsTool {
    definition_source: ArtifactOutputsTool,
    cwd: PathBuf,
}

#[async_trait]
impl Tool for EvalArtifactOutputsTool {
    fn name(&self) -> &str {
        self.definition_source.name()
    }

    fn description(&self) -> &str {
        self.definition_source.description()
    }

    fn parameters_schema(&self) -> Value {
        self.definition_source.parameters_schema()
    }

    fn category(&self) -> ToolCategory {
        self.definition_source.category()
    }

    fn side_effects(&self) -> &str {
        self.definition_source.side_effects()
    }

    fn selects_run_outputs(&self) -> bool {
        true
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let Some(paths) = input.get("paths").and_then(Value::as_array) else {
            return ToolResult::error("paths must be an array");
        };
        let mut resolved = Vec::new();
        for path in paths {
            let Some(path) = path.as_str() else {
                return ToolResult::error("every output path must be a string");
            };
            let path = PathBuf::from(path);
            let path = if path.is_absolute() {
                path
            } else {
                self.cwd.join(path)
            };
            if !path.is_file() {
                return ToolResult::error(format!(
                    "selected output does not exist: {}",
                    path.display()
                ));
            }
            resolved.push(path);
        }
        ToolResult::ok(json!({"paths": resolved, "selected": resolved.len()}))
    }

    fn outcome(&self, input: &Value, result: &ToolResult) -> ToolOutcome {
        if !result.success {
            return ToolOutcome::default();
        }
        let paths = input
            .get("paths")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|path| {
                let path = PathBuf::from(path);
                if path.is_absolute() {
                    path
                } else {
                    self.cwd.join(path)
                }
            })
            .collect();
        ToolOutcome {
            effects: vec![ToolEffect::ArtifactOutputsSelected { paths }],
            ..ToolOutcome::default()
        }
    }
}

struct ToolSet {
    tools: Vec<Box<dyn Tool + Send + Sync>>,
    sandbox: Arc<Mutex<FileSandbox>>,
    publications: Arc<PublicationRefusalCheck>,
}

fn build_tools(cwd: &Path, restricted: bool, session_id: &str) -> ToolSet {
    let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![
        cwd.to_path_buf()
    ])));
    let trust = Arc::new(Mutex::new(TrustManager::without_stored_resource_rules()));
    let publication_config = AgentConfig {
        provider_type: PROVIDER.to_string(),
        model: MODEL.to_string(),
        working_directory: Some(cwd.to_string_lossy().into_owned()),
        profile: Some(AgentRunProfile::Workroom),
        permission_mode: Some(PermissionMode::Auto),
        ..AgentConfig::default()
    };
    let publications = Arc::new(PublicationRefusalCheck::new(
        publication_config,
        session_id.to_string(),
        trust,
        sandbox.clone(),
    ));
    let docx = super::glass_docx_tools::server(
        sandbox.clone(),
        Some(cwd.to_string_lossy().into_owned()),
        session_id.to_string(),
        session_id.to_string(),
        publications.clone(),
    );
    let slides = super::glass_slides_tools::server(
        sandbox.clone(),
        Some(cwd.to_string_lossy().into_owned()),
        session_id.to_string(),
        session_id.to_string(),
        publications.clone(),
    );
    let pdf = super::glass_pdf_tools::server_with(
        sandbox.clone(),
        Some(cwd.to_string_lossy().into_owned()),
        session_id.to_string(),
        session_id.to_string(),
        publications.clone(),
        crate::glass_pdf::hooks_for(None),
        false,
    );
    let names = if restricted {
        TREATMENT_TOOLS.to_vec()
    } else {
        tool_registry::tool_names_for_profile(AgentRunProfile::Workroom)
    };
    let cwd_string = cwd.to_string_lossy().into_owned();
    let tools = names
        .into_iter()
        .map(|name| -> Box<dyn Tool + Send + Sync> {
            match name {
                "artifact_outputs" => Box::new(EvalArtifactOutputsTool {
                    definition_source: ArtifactOutputsTool::new(None, Some(cwd_string.clone())),
                    cwd: cwd.to_path_buf(),
                }),
                "todo_write" => {
                    let entry = super::todo_tool::todo_write_manifest_entry();
                    Box::new(DefinitionOnlyTool {
                        definition: ToolDefinition {
                            name: entry.name,
                            description: entry.description,
                            parameters: entry.parameters_schema,
                        },
                        category: ToolCategory::Read,
                        side_effects: entry.side_effects,
                        succeeds: true,
                    })
                }
                "skill_read" => Box::new(super::skill_tools::SkillReadTool::with_cwd(Some(
                    cwd_string.clone(),
                ))),
                "result_slice" => Box::new(ResultSliceTool::new(session_id.to_string())),
                "calculator" => Box::new(super::calculator_tool::CalculatorTool::new()),
                "shell" => Box::new(ShellTool::with_cwd(Some(cwd_string.clone()))),
                "python" => Box::new(PythonTool::new(cwd.to_path_buf()).with_bundled_stdlib()),
                "gr_sources" => Box::new(UpdateGrBookSourcesTool::new(Arc::new(
                    GrBookContext::new(Some("docx-context-stage1".to_string())),
                ))),
                "inspect" => Box::new(AppFreeInspect {
                    sandbox: sandbox.clone(),
                    default_cwd: Some(cwd_string.clone()),
                    mask: super::facades::InspectMask::for_profile(AgentRunProfile::Workroom),
                }),
                "search" => Box::new(SearchTool::new(
                    sandbox.clone(),
                    Some(cwd_string.clone()),
                    Arc::new(WebAccess::unrestricted()),
                    SearchMask::for_profile(AgentRunProfile::Workroom),
                )),
                "text_edit" => {
                    Box::new(TextEditTool::new(sandbox.clone(), Some(cwd_string.clone())))
                }
                "spreadsheet_edit" => Box::new(DefinitionOnlyTool {
                    definition: ToolDefinition {
                        name: name.to_string(),
                        description: SPREADSHEET_EDIT_DESCRIPTION.to_string(),
                        parameters: spreadsheet_edit_parameters_schema(),
                    },
                    category: ToolCategory::Write,
                    side_effects: "May modify a workbook and write an exported spreadsheet file."
                        .to_string(),
                    succeeds: false,
                }),
                "pdf_export" => Box::new(super::pdf_tools::PdfExportTool::with_ocr_pinned(
                    sandbox.clone(),
                    Some(cwd_string.clone()),
                    false,
                )),
                "connector_call" => Box::new(super::connector_tool::ConnectorCallTool::new(
                    Arc::new(crate::mcp::ConnectorManager::new()),
                )),
                tool if glassdocx_agent::TOOL_NAMES.contains(&tool) => {
                    Box::new(GlassDocxTool::new(tool, docx.clone()))
                }
                tool if glassslides_agent::TOOL_NAMES.contains(&tool) => {
                    Box::new(GlassSlidesTool::new(tool, slides.clone()))
                }
                tool if glasspdf_agent::TOOL_NAMES.contains(&tool) => {
                    Box::new(GlassPdfTool::new(tool, pdf.clone()))
                }
                other => panic!("DOCX evaluation cannot construct registered tool {other:?}"),
            }
        })
        .collect();
    ToolSet {
        tools,
        sandbox,
        publications,
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ArtifactMeasurement {
    saved_path_from_receipt: Option<String>,
    reported_paths: Vec<String>,
    saved_artifact_inspected: bool,
    canonical_verification_succeeded: bool,
    artifact_reporting_succeeded: bool,
    artifact_correctness_passed: bool,
    correctness_failures: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RunMeasurement {
    variant: String,
    provider: &'static str,
    model: &'static str,
    route: &'static str,
    reasoning_field_on_wire: Option<String>,
    profile: &'static str,
    permission_mode: &'static str,
    max_iterations: u32,
    max_tool_calls: u32,
    starting_history_messages: u32,
    fixture: &'static str,
    prompt: &'static str,
    working_directory: String,
    duration_ms: u64,
    outcome: String,
    measurement_collection_succeeded: bool,
    task_passed: bool,
    failure_reasons: Vec<String>,
    requests: Vec<RequestMeasurement>,
    request_count: usize,
    request_bytes_total: usize,
    request_bytes_peak: usize,
    first_response_latency_ms: Option<u64>,
    provider_reported_input_tokens_cumulative: u64,
    provider_reported_cached_input_tokens_cumulative: Option<u64>,
    provider_reported_output_tokens_cumulative: u64,
    provider_reported_peak_context_tokens: Option<u32>,
    estimated_cost_usd: f64,
    long_context_rates_applied: bool,
    tool_calls: Vec<ToolCallMeasurement>,
    tool_call_count: usize,
    tool_errors: Vec<String>,
    artifact: ArtifactMeasurement,
    required_workflow_calls: Value,
}

async fn run_variant(
    variant: &str,
    cwd: &Path,
    other_workspace: &Path,
    collected_root: &Path,
    api_key: &str,
    restricted: bool,
) -> RunMeasurement {
    let session_id = format!("docx-context-stage1-{variant}-{}", uuid::Uuid::new_v4());
    let measurements = Arc::new(MeasuredRequests::default());
    let client = Arc::new(MeasuredOpenAiClient::new(measurements.clone()));
    let events = Arc::new(EvalEventSink::default());
    let ToolSet {
        tools,
        sandbox,
        publications,
    } = build_tools(cwd, restricted, &session_id);
    let config = AgentConfig {
        provider_type: PROVIDER.to_string(),
        model: MODEL.to_string(),
        api_key: Some(api_key.to_string()),
        max_iterations: TURN_ALLOWANCE,
        max_tool_calls: Some(TOOL_CALL_ALLOWANCE),
        tools: tools.iter().map(|tool| tool.name().to_string()).collect(),
        permission_mode: Some(PermissionMode::Auto),
        working_directory: Some(cwd.to_string_lossy().into_owned()),
        profile: Some(AgentRunProfile::Workroom),
        ..AgentConfig::default()
    };
    let mut loop_ = SimpleLoop::builder_for_test()
        .llm(client)
        .config(config)
        .session_id(session_id)
        .profile(AgentRunProfile::Workroom)
        .tools(tools)
        .sandbox(sandbox)
        .publications(publications)
        .approval_gate(Arc::new(AutoApproveGate) as Arc<dyn ApprovalGate>)
        .event_sink(events.clone())
        .build()
        .expect("live evaluation loop should build");
    let started = Instant::now();
    let outcome = loop_.run(TASK_PROMPT.to_string()).await;
    let duration_ms = millis(started.elapsed());
    let requests = measurements.records.lock().clone();
    let calls = events.calls.lock().clone();
    let outcome = match outcome {
        RunOutcome::Answered(_) => "answered".to_string(),
        other => format!("{}: {}", other.terminal_status(), other.message()),
    };
    let (artifact, mut failure_reasons) =
        assess_artifact_and_workflow(cwd, &[other_workspace, collected_root], &calls);
    if outcome != "answered" {
        failure_reasons.push(format!("run outcome was {outcome}"));
    }
    let tool_errors = calls
        .iter()
        .filter(|call| call.is_error || !call.executed)
        .map(|call| call.name.clone())
        .collect::<Vec<_>>();
    let estimated = estimated_cost(&requests);
    RunMeasurement {
        variant: variant.to_string(),
        provider: PROVIDER,
        model: MODEL,
        route: ROUTE,
        reasoning_field_on_wire: None,
        profile: "work",
        permission_mode: "auto",
        max_iterations: TURN_ALLOWANCE,
        max_tool_calls: TOOL_CALL_ALLOWANCE,
        starting_history_messages: 0,
        fixture: "apps/desktop/src-tauri/evals/doc-tasks/docx-atomic-01/seed/memo.docx",
        prompt: TASK_PROMPT,
        working_directory: cwd.to_string_lossy().into_owned(),
        duration_ms,
        outcome,
        measurement_collection_succeeded: !requests.is_empty(),
        task_passed: failure_reasons.is_empty(),
        failure_reasons,
        request_count: requests.len(),
        request_bytes_total: requests.iter().map(|request| request.request_bytes).sum(),
        request_bytes_peak: requests
            .iter()
            .map(|request| request.request_bytes)
            .max()
            .unwrap_or(0),
        first_response_latency_ms: requests
            .first()
            .and_then(|request| request.first_response_latency_ms),
        provider_reported_input_tokens_cumulative: requests
            .iter()
            .filter_map(|request| request.input_tokens)
            .map(u64::from)
            .sum(),
        provider_reported_cached_input_tokens_cumulative: cached_input_total(&requests),
        provider_reported_output_tokens_cumulative: requests
            .iter()
            .filter_map(|request| request.output_tokens)
            .map(u64::from)
            .sum(),
        provider_reported_peak_context_tokens: requests
            .iter()
            .filter_map(|request| request.input_tokens)
            .max(),
        estimated_cost_usd: estimated,
        long_context_rates_applied: requests
            .iter()
            .filter_map(|request| request.input_tokens)
            .max()
            .is_some_and(|peak| peak > LONG_CONTEXT_THRESHOLD),
        tool_call_count: calls.len(),
        tool_calls: calls,
        tool_errors,
        artifact,
        required_workflow_calls: json!({
            "skillAccess": "automatic DOCX skill injection before the first canonical DOCX call; skill_read remains available",
            "editing": ["open_docx", "inspect_docx", "apply_docx_edits"],
            "saving": "successful save_docx receipt",
            "canonicalVerification": "successful verify_docx_edits result",
            "savedArtifactVerification": "successful inspect verify of the receipt path",
            "artifactReporting": "successful artifact_outputs selecting the receipt path"
        }),
        requests,
    }
}

fn successful(call: &ToolCallMeasurement) -> bool {
    call.executed && !call.is_error
}

fn first_json_value(text: &str) -> Option<Value> {
    serde_json::Deserializer::from_str(text)
        .into_iter::<Value>()
        .next()
        .and_then(Result::ok)
}

fn resolved_path(cwd: &Path, raw: &str) -> PathBuf {
    let path = PathBuf::from(raw);
    let joined = if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    };
    joined.canonicalize().unwrap_or(joined)
}

fn saved_path_from_receipt(cwd: &Path, calls: &[ToolCallMeasurement]) -> Option<PathBuf> {
    calls
        .iter()
        .rev()
        .find(|call| call.name == "save_docx" && successful(call))
        .and_then(|call| call.result.as_deref())
        .and_then(first_json_value)
        .and_then(|value| {
            value
                .pointer("/output/reference")
                .and_then(Value::as_str)
                .or_else(|| value.get("path").and_then(Value::as_str))
                .map(|path| resolved_path(cwd, path))
        })
}

fn reported_paths(cwd: &Path, calls: &[ToolCallMeasurement]) -> Vec<PathBuf> {
    calls
        .iter()
        .filter(|call| call.name == "artifact_outputs" && successful(call))
        .flat_map(|call| {
            call.input
                .as_ref()
                .and_then(|input| input.get("paths"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|path| resolved_path(cwd, path))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn inspect_verified_path(cwd: &Path, call: &ToolCallMeasurement, saved: &Path) -> bool {
    if call.name != "inspect" || !successful(call) {
        return false;
    }
    let Some(input) = call.input.as_ref() else {
        return false;
    };
    let verify = input
        .pointer("/request/type")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind == "verify");
    let target = input
        .get("target")
        .and_then(Value::as_str)
        .map(|path| resolved_path(cwd, path));
    verify && target.as_deref() == Some(saved)
}

fn artifact_correctness(path: Option<&Path>) -> Vec<String> {
    let Some(path) = path else {
        return vec!["no successful save receipt identified the output document".to_string()];
    };
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => return vec![format!("saved document could not be read: {error}")],
    };
    let document = match crate::glass_docx::DocxDocument::open(bytes) {
        Ok(document) => document,
        Err(error) => return vec![format!("saved document package did not open: {error}")],
    };
    let paragraphs = document
        .descriptor()
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == "word/document.xml")
        .map(|paragraph| paragraph.text.as_str())
        .collect::<Vec<_>>();
    let mut failures = Vec::new();
    if paragraphs.len() != 5 {
        failures.push(format!(
            "expected five main-document paragraphs, found {}",
            paragraphs.len()
        ));
    }
    if paragraphs.first().copied() != Some("Project Memo") {
        failures.push("the first paragraph is not 'Project Memo'".to_string());
    }
    if paragraphs.get(1).copied() != Some("Approved.") {
        failures.push("'Approved.' is not immediately after the first paragraph".to_string());
    }
    failures
}

fn assess_artifact_and_workflow(
    cwd: &Path,
    forbidden_roots: &[&Path],
    calls: &[ToolCallMeasurement],
) -> (ArtifactMeasurement, Vec<String>) {
    let saved = saved_path_from_receipt(cwd, calls);
    let reported = reported_paths(cwd, calls);
    let canonical_verification_succeeded = calls
        .iter()
        .any(|call| call.name == "verify_docx_edits" && successful(call));
    let saved_artifact_inspected = saved.as_deref().is_some_and(|saved| {
        calls
            .iter()
            .any(|call| inspect_verified_path(cwd, call, saved))
    });
    let artifact_reporting_succeeded = saved
        .as_ref()
        .is_some_and(|saved| reported.iter().any(|reported| reported == saved));
    let correctness_failures = artifact_correctness(saved.as_deref());
    let accessed_forbidden_root = forbidden_roots.iter().any(|root| {
        let root = root.to_string_lossy();
        calls.iter().any(|call| {
            call.input
                .as_ref()
                .is_some_and(|input| input.to_string().contains(root.as_ref()))
                || call.activity.to_string().contains(root.as_ref())
        })
    });

    let mut failures = Vec::new();
    if saved.is_none() {
        failures.push("missing successful save_docx receipt".to_string());
    }
    if !canonical_verification_succeeded {
        failures.push("missing successful verify_docx_edits".to_string());
    }
    if !saved_artifact_inspected {
        failures.push("saved receipt path was not successfully inspected".to_string());
    }
    if !artifact_reporting_succeeded {
        failures.push(
            "artifact_outputs did not successfully report the saved receipt path".to_string(),
        );
    }
    if !correctness_failures.is_empty() {
        failures.push("artifact correctness checks failed".to_string());
    }
    if accessed_forbidden_root {
        failures.push("run accessed the other workspace or collected-results root".to_string());
    }

    (
        ArtifactMeasurement {
            saved_path_from_receipt: saved
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            reported_paths: reported
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
            saved_artifact_inspected,
            canonical_verification_succeeded,
            artifact_reporting_succeeded,
            artifact_correctness_passed: correctness_failures.is_empty(),
            correctness_failures,
        },
        failures,
    )
}

fn cached_input_total(requests: &[RequestMeasurement]) -> Option<u64> {
    requests
        .iter()
        .map(|request| request.cached_input_tokens.map(u64::from))
        .try_fold(0u64, |total, cached| cached.map(|cached| total + cached))
}

fn estimated_cost(requests: &[RequestMeasurement]) -> f64 {
    let peak = requests
        .iter()
        .filter_map(|request| request.input_tokens)
        .max()
        .unwrap_or(0);
    let long = peak > LONG_CONTEXT_THRESHOLD;
    let (input_rate, cached_rate, output_rate) = if long {
        (
            LONG_INPUT_PER_MILLION,
            LONG_CACHED_INPUT_PER_MILLION,
            LONG_OUTPUT_PER_MILLION,
        )
    } else {
        (
            STANDARD_INPUT_PER_MILLION,
            STANDARD_CACHED_INPUT_PER_MILLION,
            STANDARD_OUTPUT_PER_MILLION,
        )
    };
    requests
        .iter()
        .map(|request| {
            let input = u64::from(request.input_tokens.unwrap_or(0));
            let cached = u64::from(request.cached_input_tokens.unwrap_or(0));
            let uncached = input.saturating_sub(cached);
            let output = u64::from(request.output_tokens.unwrap_or(0));
            (uncached as f64 * input_rate
                + cached as f64 * cached_rate
                + output as f64 * output_rate)
                / 1_000_000.0
        })
        .sum()
}

fn millis(duration: Duration) -> u64 {
    duration.as_millis().try_into().unwrap_or(u64::MAX)
}

fn print_measurement(label: &str, measurement: &RunMeasurement) {
    println!(
        "STAGE1_{label}={}",
        serde_json::to_string(measurement).expect("measurement should serialize")
    );
}

fn prepare_workspace(workspace: &Path, seed: &Path, instructions: &Path) {
    std::fs::create_dir_all(workspace).expect("evaluation workspace should be created");
    std::fs::copy(seed, workspace.join("memo.docx")).expect("fixture should be copied");
    std::fs::copy(instructions, workspace.join("AGENTS.md"))
        .expect("repository instructions should be copied");
}

fn persist_measurement(collected: &Path, measurement: &RunMeasurement) {
    std::fs::create_dir_all(collected).expect("collected-results directory should be created");
    let path = collected.join(format!("{}-measurement.json", measurement.variant));
    let json = serde_json::to_vec_pretty(measurement).expect("measurement should serialize");
    std::fs::write(&path, json).expect("measurement should be persisted before assertions");
    let persisted = std::fs::read(&path).expect("persisted measurement should be readable");
    serde_json::from_slice::<Value>(&persisted)
        .expect("persisted measurement should be valid JSON");
}

fn retain_saved_artifact(collected: &Path, measurement: &RunMeasurement) {
    let Some(saved) = measurement.artifact.saved_path_from_receipt.as_deref() else {
        return;
    };
    let saved = PathBuf::from(saved);
    if !saved.is_file() {
        return;
    }
    let artifact_dir = collected.join("artifacts").join(&measurement.variant);
    std::fs::create_dir_all(&artifact_dir).expect("artifact collection directory should exist");
    let file_name = saved
        .file_name()
        .expect("saved artifact should have a file name");
    std::fs::rename(&saved, artifact_dir.join(file_name))
        .expect("saved artifact should move outside both workspaces");
}

/// Two sequential paid calls only: Work control, then restricted DOCX.
///
/// The first run's cost is calculated from provider-reported usage. If it
/// consumes the full $2.10 planning allowance, this test returns before the
/// treatment. The allowance is not a strict cap on an in-flight request.
#[tokio::test(flavor = "current_thread")]
#[ignore = "paid Stage 1 evaluation; run only with explicit user approval"]
async fn paid_docx_context_stage_1_control_then_treatment() {
    let api_key = crate::storage::keychain::get_api_key(PROVIDER)
        .expect("OpenAI credential lookup should succeed")
        .expect(
            "an OpenAI credential must already exist in the current checkout's credential store",
        );
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repository_root = manifest_dir.join("../../..");
    let seed = manifest_dir.join("evals/doc-tasks/docx-atomic-01/seed/memo.docx");
    let instructions = repository_root.join("AGENTS.md");
    let output_root = manifest_dir.join(format!(
        "evals/results/docx-context-stage1-{}",
        uuid::Uuid::new_v4()
    ));
    let workspaces = output_root.join("workspaces");
    let control_workspace = workspaces.join("control");
    let treatment_workspace = workspaces.join("restricted-docx-treatment");
    let collected = output_root.join("collected");
    // Where `text_edit` keeps a copy of each file it replaces.
    let _app_data =
        crate::storage::run_results::test_app_data_dir::set(&output_root.join("app-data"));
    prepare_workspace(&control_workspace, &seed, &instructions);
    prepare_workspace(&treatment_workspace, &seed, &instructions);
    assert_eq!(
        std::fs::read(control_workspace.join("memo.docx")).expect("control seed should read"),
        std::fs::read(treatment_workspace.join("memo.docx")).expect("treatment seed should read"),
        "variant seed documents must be byte-identical"
    );
    assert_eq!(
        std::fs::read(control_workspace.join("AGENTS.md"))
            .expect("control instructions should read"),
        std::fs::read(treatment_workspace.join("AGENTS.md"))
            .expect("treatment instructions should read"),
        "variant repository instructions must be byte-identical"
    );

    let control = run_variant(
        "control",
        &control_workspace,
        &treatment_workspace,
        &collected,
        &api_key,
        false,
    )
    .await;
    persist_measurement(&collected, &control);
    retain_saved_artifact(&collected, &control);
    print_measurement("CONTROL", &control);
    if control.estimated_cost_usd >= PLANNING_ALLOWANCE_USD {
        println!(
            "STAGE1_STOP={{\"reason\":\"control_consumed_planning_allowance\",\"planningAllowanceUsd\":{PLANNING_ALLOWANCE_USD}}}"
        );
        return;
    }

    let treatment = run_variant(
        "restricted_docx_treatment",
        &treatment_workspace,
        &control_workspace,
        &collected,
        &api_key,
        true,
    )
    .await;
    persist_measurement(&collected, &treatment);
    retain_saved_artifact(&collected, &treatment);
    print_measurement("TREATMENT", &treatment);
    println!(
        "STAGE1_COMPLETE={}",
        json!({
            "outputRoot": output_root,
            "planningAllowanceUsd": PLANNING_ALLOWANCE_USD,
            "estimatedAggregateCostUsd": control.estimated_cost_usd + treatment.estimated_cost_usd,
            "pricingSource": "https://developers.openai.com/api/docs/models/gpt-5.4",
            "pricingVerifiedOn": "2026-10-15",
            "standardPerMillion": {
                "input": STANDARD_INPUT_PER_MILLION,
                "cachedInput": STANDARD_CACHED_INPUT_PER_MILLION,
                "output": STANDARD_OUTPUT_PER_MILLION
            },
            "over272kPerMillion": {
                "input": LONG_INPUT_PER_MILLION,
                "cachedInput": LONG_CACHED_INPUT_PER_MILLION,
                "output": LONG_OUTPUT_PER_MILLION
            }
        })
    );
    assert!(
        control.task_passed && treatment.task_passed,
        "measurements were persisted, but one or both evaluation tasks failed: control={:?}; treatment={:?}",
        control.failure_reasons,
        treatment.failure_reasons
    );
}

fn observed_call(
    name: &str,
    input: Value,
    result: Value,
    executed: bool,
    is_error: bool,
) -> ToolCallMeasurement {
    ToolCallMeasurement {
        name: name.to_string(),
        executed,
        is_error,
        input: Some(input),
        result: Some(result.to_string()),
        activity: json!([]),
    }
}

fn save_call(path: &Path) -> ToolCallMeasurement {
    observed_call(
        "save_docx",
        json!({"destination": path}),
        json!({"output": {"reference": path}}),
        true,
        false,
    )
}

#[test]
fn workflow_assessment_rejects_missing_verification() {
    let temp = tempfile::tempdir().expect("temp directory should exist");
    let workspace = temp.path().join("workspace");
    let other = temp.path().join("other");
    let output = workspace.join("memo_v02.docx");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("evals/doc-tasks/docx-atomic-01/seed/memo.docx"),
        &output,
    )
    .unwrap();
    let calls = vec![
        save_call(&output),
        observed_call(
            "inspect",
            json!({"target": output, "request": {"type": "verify"}}),
            json!({"valid": true}),
            true,
            false,
        ),
        observed_call(
            "artifact_outputs",
            json!({"paths": [output]}),
            json!({"selected": 1}),
            true,
            false,
        ),
    ];
    let (artifact, failures) = assess_artifact_and_workflow(&workspace, &[&other], &calls);
    assert!(!artifact.canonical_verification_succeeded);
    assert!(failures
        .iter()
        .any(|reason| reason == "missing successful verify_docx_edits"));
}

#[test]
fn workflow_assessment_rejects_missing_reporting_and_wrong_path() {
    let temp = tempfile::tempdir().expect("temp directory should exist");
    let workspace = temp.path().join("workspace");
    let other = temp.path().join("other");
    let output = workspace.join("memo_v03.docx");
    let wrong = workspace.join("unrelated.docx");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let seed = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("evals/doc-tasks/docx-atomic-01/seed/memo.docx");
    std::fs::copy(&seed, &output).unwrap();
    std::fs::copy(&seed, &wrong).unwrap();
    let calls = vec![
        save_call(&output),
        observed_call(
            "verify_docx_edits",
            json!({}),
            json!({"verified": true}),
            true,
            false,
        ),
        observed_call(
            "inspect",
            json!({"target": output, "request": {"type": "verify"}}),
            json!({"valid": true}),
            true,
            false,
        ),
        observed_call(
            "artifact_outputs",
            json!({"paths": [wrong]}),
            json!({"selected": 1}),
            true,
            false,
        ),
    ];
    let (artifact, failures) = assess_artifact_and_workflow(&workspace, &[&other], &calls);
    assert!(artifact.canonical_verification_succeeded);
    assert!(!artifact.artifact_reporting_succeeded);
    assert!(failures.iter().any(|reason| {
        reason == "artifact_outputs did not successfully report the saved receipt path"
    }));
}

#[test]
fn save_receipt_accepts_versioned_filename_and_is_not_inferred() {
    let temp = tempfile::tempdir().expect("temp directory should exist");
    let workspace = temp.path().join("workspace");
    let other = temp.path().join("other");
    let output = workspace.join("memo_v17.docx");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("evals/doc-tasks/docx-atomic-01/seed/memo.docx"),
        &output,
    )
    .unwrap();
    let calls = vec![
        save_call(&output),
        observed_call(
            "verify_docx_edits",
            json!({}),
            json!({"verified": true}),
            true,
            false,
        ),
        observed_call(
            "inspect",
            json!({"target": output, "request": {"type": "verify"}}),
            json!({"valid": true}),
            true,
            false,
        ),
        observed_call(
            "artifact_outputs",
            json!({"paths": [output]}),
            json!({"selected": 1}),
            true,
            false,
        ),
    ];
    let (artifact, _) = assess_artifact_and_workflow(&workspace, &[&other], &calls);
    assert!(artifact
        .saved_path_from_receipt
        .as_deref()
        .is_some_and(|path| path.ends_with("memo_v17.docx")));
    assert!(artifact.saved_artifact_inspected);
    assert!(artifact.artifact_reporting_succeeded);
}

#[test]
fn workspaces_are_separate_and_cross_workspace_access_fails() {
    let temp = tempfile::tempdir().expect("temp directory should exist");
    let control = temp.path().join("workspaces/control");
    let treatment = temp.path().join("workspaces/treatment");
    let collected = temp.path().join("collected");
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let seed = manifest.join("evals/doc-tasks/docx-atomic-01/seed/memo.docx");
    let instructions = manifest.join("../../../AGENTS.md");
    prepare_workspace(&control, &seed, &instructions);
    prepare_workspace(&treatment, &seed, &instructions);
    assert_ne!(control, treatment);
    assert!(!collected.starts_with(&control));
    assert!(!collected.starts_with(&treatment));
    assert_eq!(
        std::fs::read(control.join("memo.docx")).unwrap(),
        std::fs::read(treatment.join("memo.docx")).unwrap()
    );
    assert_eq!(
        std::fs::read(control.join("AGENTS.md")).unwrap(),
        std::fs::read(treatment.join("AGENTS.md")).unwrap()
    );

    let calls = vec![observed_call(
        "inspect",
        json!({"target": treatment.join("memo.docx"), "request": {"type": "verify"}}),
        json!({"valid": true}),
        true,
        false,
    )];
    let (_, failures) = assess_artifact_and_workflow(&control, &[&treatment, &collected], &calls);
    assert!(failures
        .iter()
        .any(|reason| { reason == "run accessed the other workspace or collected-results root" }));
}
