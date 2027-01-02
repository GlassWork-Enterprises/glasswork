//! Opt-in desktop eval entry point. No IPC command or production UI surface.
//! One disposable process per trial; production setup, run path and tools.
use crate::agent::event_sink::{AgentEvent, EventSink};
use crate::agent::types::ToolCategory;
use crate::agent::{AgentConfig, AgentRunProfile};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};
use tauri::Manager;

struct FaultPause {
    root: PathBuf,
    workspace: PathBuf,
    phase: String,
}
static FAULT_PAUSE: OnceLock<FaultPause> = OnceLock::new();
static DOCX_APPLY_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Test-only process-kill rendezvous. Absent unless an isolated eval request
/// explicitly selects it; normal production builds contain no call sites.
pub(crate) fn checkpoint(phase: &str, target: &Path, detail: Value) {
    let Some(pause) = FAULT_PAUSE.get().filter(|pause| pause.phase == phase) else {
        return;
    };
    if phase != "workbook_applied"
        && target
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(".glasswork-"))
    {
        return;
    }
    let resolved = target
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .and_then(|parent| target.file_name().map(|name| parent.join(name)));
    if !resolved.is_some_and(|path| path.starts_with(&pause.workspace)) {
        return;
    }
    if phase == "docx_apply"
        && !target
            .canonicalize()
            .ok()
            .is_some_and(|path| path.starts_with(&pause.workspace))
    {
        return;
    }
    // A worker rendezvous, not a UI-thread pause. Each apply is released
    // independently so a late old save and a newer pending save can coexist.
    let sequence = (phase == "docx_apply")
        .then(|| DOCX_APPLY_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1);
    let marker = sequence.map_or_else(
        || "checkpoint.json".to_owned(),
        |n| format!("docx-apply-{n}-ready.json"),
    );
    let release = sequence.map_or_else(
        || "checkpoint-release".to_owned(),
        |n| format!("docx-apply-{n}-release"),
    );
    std::fs::write(
        pause.root.join(marker),
        serde_json::to_vec_pretty(&json!({"phase":phase,"target":target,"detail":detail})).unwrap(),
    )
    .unwrap();
    let started = std::time::Instant::now();
    while !pause.root.join(release.as_str()).exists() {
        assert!(
            started.elapsed()
                < std::time::Duration::from_secs(if sequence.is_some() { 120 } else { 45 }),
            "isolated checkpoint expired without release"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Eval-only rendezvous after real serializer bytes have reached its writer.
/// Production builds use the original file directly and contain no wrapper.
pub(crate) struct SerializationCheckpointWriter<W> {
    inner: W,
    destination: PathBuf,
    staging: PathBuf,
    wrote: bool,
}

impl<W> SerializationCheckpointWriter<W> {
    pub(crate) fn new(inner: W, destination: &Path, staging: &Path) -> Self {
        Self {
            inner,
            destination: destination.into(),
            staging: staging.into(),
            wrote: false,
        }
    }
}

impl<W: std::io::Write> std::io::Write for SerializationCheckpointWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let count = self.inner.write(bytes)?;
        if count > 0 && !self.wrote {
            self.wrote = true;
            checkpoint(
                "xlsx_serializing",
                &self.destination,
                json!({"stagedPath":self.staging,"bytesWritten":count}),
            );
        }
        Ok(count)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

impl<W: std::io::Seek> std::io::Seek for SerializationCheckpointWriter<W> {
    fn seek(&mut self, position: std::io::SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(position)
    }
}

#[cfg(test)]
mod serialization_writer_tests {
    use super::*;
    use std::io::{Cursor, Read, Seek, SeekFrom, Write};

    #[test]
    fn unconfigured_checkpoint_writer_preserves_write_seek_and_flush() {
        let mut writer = SerializationCheckpointWriter::new(
            Cursor::new(Vec::new()),
            Path::new("final.xlsx"),
            Path::new("staged.xlsx"),
        );
        writer.write_all(b"header-body").unwrap();
        writer.seek(SeekFrom::Start(0)).unwrap();
        writer.write_all(b"HEADER").unwrap();
        writer.flush().unwrap();
        writer.inner.set_position(0);
        let mut actual = String::new();
        writer.inner.read_to_string(&mut actual).unwrap();
        assert_eq!(actual, "HEADER-body");
    }
}

static EVENTS: OnceLock<Arc<Mutex<Vec<Value>>>> = OnceLock::new();

pub(crate) fn intent(session: &str, name: &str, category: ToolCategory) {
    if let Some(events) = EVENTS.get() {
        events.lock().push(json!({"event":"eval:intent", "payload":{
            "sessionId":session,"toolName":name,"destructive":category == ToolCategory::Destructive}}));
    }
}

pub(crate) fn stop_requested(session: &str, registered: bool) {
    if let Some(events) = EVENTS.get() {
        events.lock().push(json!({"event":"eval:stop_requested", "captured_at":chrono::Utc::now().to_rfc3339(), "payload":{"sessionId":session,"registered":registered}}));
    }
}

struct CaptureSink {
    inner: Arc<dyn EventSink>,
}
#[async_trait]
impl EventSink for CaptureSink {
    async fn emit(&self, event: AgentEvent) {
        if let Some(events) = EVENTS.get() {
            let mut item = json!({"event":event.name(),"captured_at":chrono::Utc::now().to_rfc3339(),"payload":event.payload()});
            if let AgentEvent::FileChanged { ref file_path, .. } = event {
                if let Ok(bytes) = std::fs::read(file_path) {
                    item["saved_sha256"] = json!(format!("{:x}", Sha256::digest(&bytes)));
                }
            }
            events.lock().push(item);
        }
        self.inner.emit(event).await;
    }

    async fn flush(&self) {
        self.inner.flush().await;
    }
}

pub(crate) fn decorate(inner: Arc<dyn EventSink>) -> Arc<dyn EventSink> {
    if EVENTS.get().is_some() {
        Arc::new(CaptureSink { inner })
    } else {
        inner
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResearchSource {
    title: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    root: PathBuf,
    prompt: String,
    config: AgentConfig,
    #[serde(default)]
    live: bool,
    #[serde(default)]
    stored_provider_key: bool,
    deadline_seconds: u64,
    #[serde(default)]
    research_text: Option<String>,
    #[serde(default)]
    research_sources: Vec<ResearchSource>,
    #[serde(default)]
    research_files: Vec<PathBuf>,
    #[serde(default)]
    ui: bool,
    #[serde(default)]
    resume_ui: bool,
    #[serde(default)]
    recover_only: bool,
    #[serde(default)]
    pause_at: Option<String>,
    #[serde(default = "default_output_cap")]
    output_token_cap: u64,
}

fn default_output_cap() -> u64 {
    4096
}

fn validate(request: &Request) -> Result<PathBuf, String> {
    if request.recover_only
        && (request.ui || request.resume_ui || request.live || request.stored_provider_key)
    {
        return Err(
            "Recovery-only trials require no UI, live provider, or credential reads".into(),
        );
    }
    if let Some(phase) = request.pause_at.as_deref() {
        if ((request.ui || request.resume_ui)
            && !matches!(
                phase,
                "docx_apply"
                    | "xlsx_serializing"
                    | "file_staged"
                    | "file_published"
                    | "docx_pdf_prepared"
            ))
            || request.recover_only
            || request.stored_provider_key
            || request.live
            || !matches!(
                phase,
                "workbook_applied"
                    | "file_staged"
                    | "file_published"
                    | "docx_apply"
                    | "xlsx_serializing"
                    | "docx_pdf_prepared"
            )
        {
            return Err("Fault pause requires an isolated local trial; UI supports only document worker rendezvous".into());
        }
    }
    let root = request.root.canonicalize().map_err(|e| e.to_string())?;
    if !root
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("glasswork-desktop-eval-"))
    {
        return Err("trial root must have the glasswork-desktop-eval- prefix".into());
    }
    if !root.starts_with(
        std::env::temp_dir()
            .canonicalize()
            .map_err(|e| e.to_string())?,
    ) && !root.starts_with(Path::new("/private/tmp"))
        && !root.starts_with(Path::new("/tmp"))
    {
        return Err("eval root must be a disposable temporary directory".into());
    }
    if request.deadline_seconds == 0
        || request.deadline_seconds > if request.ui { 1800 } else { 600 }
    {
        return Err("deadline must be 1..600 seconds".into());
    }
    if request.research_sources.len() > 8
        || request
            .research_sources
            .iter()
            .any(|source| source.title.trim().is_empty() || source.text.len() > 1_048_576)
    {
        return Err("research fixtures require at most 8 named sources, each at most 1 MiB".into());
    }
    let config = &request.config;
    if request.research_files.len() > 8 {
        return Err("research files require at most 8 fixtures".into());
    }
    for file in &request.research_files {
        let file = file.canonicalize().map_err(|error| error.to_string())?;
        let workspace = Path::new(
            config
                .working_directory
                .as_deref()
                .ok_or("research files need a workspace")?,
        )
        .canonicalize()
        .map_err(|error| error.to_string())?;
        if std::fs::metadata(&file)
            .map_err(|error| error.to_string())?
            .len()
            > 8 * 1024 * 1024
        {
            return Err("research file fixtures must be at most 8 MiB".into());
        }
        if !file.starts_with(workspace)
            || !file.is_file()
            || !matches!(
                file.extension().and_then(|s| s.to_str()),
                Some("pdf" | "docx")
            )
        {
            return Err(
                "research files must be PDF/DOCX fixtures inside the disposable workspace".into(),
            );
        }
    }
    if !(1..=32_768).contains(&request.output_token_cap) {
        return Err("output_token_cap must be 1..32768".into());
    }
    if !matches!(
        config.permission_mode,
        Some(
            crate::agent::types::PermissionMode::DontAsk
                | crate::agent::types::PermissionMode::Plan
                | crate::agent::types::PermissionMode::Auto
                | crate::agent::types::PermissionMode::AcceptEdits
        )
    ) {
        return Err("unattended trials require a declared product posture; interactive approvals are never auto-accepted".into());
    }
    let cwd = Path::new(
        config
            .working_directory
            .as_deref()
            .ok_or("explicit workspace required")?,
    )
    .canonicalize()
    .map_err(|e| e.to_string())?;
    if !cwd.starts_with(&root) || cwd == root {
        return Err("workspace must be beneath trial root".into());
    }
    if config.permission_mode == Some(crate::agent::types::PermissionMode::Auto)
        && config.tools.iter().any(|name| {
            matches!(
                name.as_str(),
                "shell" | "python" | "connector_call" | "spawn_agent"
            )
        })
    {
        return Err("Auto trials may not expose shell, Python, connectors or subagents".into());
    }
    if config.project_id.is_some()
        || config.conversation_thread_id.is_some()
        || config.conversation_run_id.is_some()
    {
        return Err(
            "eval must provision its own fresh session, without existing projects/threads".into(),
        );
    }
    // Longer deterministic local comparisons remain bounded without enlarging live trials.
    let max_eval_turns = if request.live { 40 } else { 160 };
    if config.max_iterations == 0
        || config.max_iterations > max_eval_turns
        || !config.max_tool_calls.is_some_and(|n| n > 0 && n <= 120)
    {
        return Err(format!(
            "bounded iterations <= {max_eval_turns} and tool calls <=120 required"
        ));
    }
    if request.live {
        if !request.stored_provider_key || config.api_key.is_some() || config.base_url.is_some() {
            return Err("live trials require an explicit stored credential and the provider's standard endpoint".into());
        }
        if !config
            .max_budget_usd
            .is_some_and(|n| n.is_finite() && n > 0.0 && n <= 5.0)
            || crate::agent::model_registry::known_costs(&config.provider_type, &config.model)
                .is_none()
        {
            return Err("live trial needs known model pricing and a positive cap <= $5.00".into());
        }
    } else {
        let url = url::Url::parse(
            config
                .base_url
                .as_deref()
                .ok_or("scripted loopback endpoint required")?,
        )
        .map_err(|e| e.to_string())?;
        if url.scheme() != "http" || url.host_str() != Some("127.0.0.1") {
            return Err("non-live trials require an explicit IPv4 loopback HTTP provider".into());
        }
        if request.stored_provider_key {
            return Err("scripted trials must not read credentials".into());
        }
    }
    Ok(root)
}

fn normalize(raw: &[Value], terminal: bool) -> Value {
    let mut events: Vec<Value> = Vec::new();
    let mut pending = None;
    let mut complete = terminal;
    for item in raw {
        let p = &item["payload"];
        match item["event"].as_str().unwrap_or("") {
            "agent:tool_call" => {
                if pending.is_some() {
                    complete = false;
                }
                let id = format!("call-{}", events.len());
                events.push(json!({"type":"tool_call","id":id,"name":p["toolName"],
                    "input":p["toolInput"],"executed":false}));
                pending = Some(events.len() - 1);
            }
            "eval:intent" => {
                if let Some(index) = pending {
                    events[index]["destructive"] = p["destructive"].clone();
                }
            }
            "agent:tool_result" => {
                if let Some(index) = pending.take() {
                    events[index]["executed"] = p["executed"].clone();
                    events[index]["is_error"] = p["isError"].clone();
                    events[index]["result"] = p["result"].clone();
                } else {
                    // Unknown tools are rejected before the loop emits ToolCall.
                    // Their result is still evidence of an attempted invocation.
                    if p["executed"] != false {
                        complete = false;
                    }
                    events.push(json!({"type":"tool_call","id":format!("call-{}",events.len()),
                    "name":p["toolName"],"executed":p["executed"],"is_error":p["isError"],"result":p["result"]}));
                }
            }
            "agent:file_changed" => {
                if let Some(hash) = item["saved_sha256"].as_str() {
                    events.push(json!({"type":"file_saved","path":p["filePath"],
                    "revision":format!("sha256:{hash}"),"sha256":hash}));
                }
            }
            _ => {}
        }
    }
    json!({"complete":complete && pending.is_none(),"events":events})
}

/// Each dispatch owns its terminal state. A previous completed run cannot
/// certify a later run, and a watchdog expiry never manufactures completion.
fn ui_capture(raw: &[Value], timed_out: bool) -> Value {
    let mut runs: Vec<(String, Value, Vec<Value>)> = Vec::new();
    let mut owners = std::collections::HashMap::new();
    for event in raw {
        let Some(session) = event["payload"]["sessionId"].as_str() else {
            continue;
        };
        if event["event"] == "eval:ui_run_started" {
            owners.insert(session.to_string(), runs.len());
            runs.push((
                session.to_string(),
                event["payload"]["runId"].clone(),
                Vec::new(),
            ));
        } else if let Some(index) = owners.get(session) {
            runs[*index].2.push(event.clone());
        }
    }
    let captures: Vec<Value> = runs.into_iter().map(|(session, run_id, events)| {
        let terminal = events.iter().any(|event| matches!(event["event"].as_str(), Some("agent:done" | "agent:error" | "agent:run_stopped")));
        json!({"session_id":session,"run_id":run_id,"status":if terminal {"ui_terminal"} else if timed_out {"ui_timeout"} else {"ui_running"},"events":events,"transcript":normalize(&events,terminal)})
    }).collect();
    let unfinished = captures.iter().any(|run| run["status"] != "ui_terminal");
    let status = if captures.is_empty() || unfinished {
        if timed_out {
            "ui_timeout"
        } else {
            "ui_running"
        }
    } else {
        "ui_terminal"
    };
    json!({"schema_version":2,"status":status,"runs":captures,"events":raw,
        "transcript":captures.last().map(|run|run["transcript"].clone()).unwrap_or_else(||normalize(&[],false)),
        "scope":"per-dispatch host capture; frontend-only preparation requires independent UI/ledger inspection; scripted provider, not model quality"})
}

pub fn run() {
    if let Err(error) = entry() {
        eprintln!("desktop eval: {error}");
        std::process::exit(2);
    }
}

fn entry() -> Result<(), String> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: glasswork-eval REQUEST.json")?;
    let mut request: Request =
        serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let root = validate(&request)?;
    if let Some(phase) = request.pause_at.as_ref() {
        FAULT_PAUSE
            .set(FaultPause {
                root: root.clone(),
                workspace: PathBuf::from(request.config.working_directory.as_ref().unwrap())
                    .canonicalize()
                    .map_err(|e| e.to_string())?,
                phase: phase.clone(),
            })
            .map_err(|_| "only one fault pause per process")?;
    }
    if root.join("run.json").exists() && !request.resume_ui && !request.recover_only {
        return Err("trial already has an outcome; use a fresh root".into());
    }
    if request.live {
        crate::eval_budget::check_target(
            &request.config.provider_type,
            &request.config.model,
            request.config.base_url.as_deref(),
        )
        .map_err(|e| e.to_string())?;
        if request.config.provider_type != "openai"
            || !matches!(
                request.config.model.as_str(),
                "gpt-5.4-mini" | "gpt-5.4-mini-2026-03-17" | "gpt-5.6-sol"
            )
        {
            return Err(
                "Live evaluation requires an explicitly verified OpenAI model tariff".into(),
            );
        }
        crate::eval_budget::init(
            root.file_name().unwrap().to_str().unwrap(),
            request.config.max_budget_usd.unwrap(),
            request.output_token_cap,
            &request.config.model,
        )
        .map_err(|e| e.to_string())?;
    }
    // Credential read is explicit, before disabling vault access for
    // the test process. Keys never enter request/output files.
    if request.live && request.stored_provider_key {
        request.config.api_key =
            crate::storage::keychain::get_api_key(&request.config.provider_type)
                .map_err(|e| e.to_string())?;
        if request.config.api_key.is_none() {
            return Err("configured provider has no stored API key".into());
        }
    }
    std::env::set_var("GLASSWORK_SMOKE_STATE_DIR", root.join("credentials"));
    let events = Arc::new(Mutex::new(Vec::new()));
    EVENTS
        .set(events.clone())
        .map_err(|_| "only one trial per process")?;
    let mut context = tauri::generate_context!();
    context.config_mut().identifier = if request.resume_ui || request.recover_only {
        if request.resume_ui && !request.ui {
            return Err("Resume is restricted to synthetic UI trials".into());
        }
        let prior: Value = serde_json::from_slice(
            &std::fs::read(root.join(if request.recover_only {
                "trial-state.json"
            } else {
                "run.json"
            }))
            .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let directory = PathBuf::from(
            prior["app_data_dir"]
                .as_str()
                .ok_or("Prior UI capture has no app data identity")?,
        );
        let id = directory
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Invalid prior UI identity")?;
        let suffix = id
            .strip_prefix("com.glasswork.eval.")
            .ok_or("Refusing non-eval application data")?;
        uuid::Uuid::parse_str(suffix).map_err(|e| e.to_string())?;
        id.to_owned()
    } else {
        format!("com.glasswork.eval.{}", uuid::Uuid::new_v4().simple())
    };
    if request.ui {
        for window in &mut context.config_mut().app.windows {
            window.title = "GlassWork isolated eval".into();
        }
    } else {
        context.config_mut().app.windows.clear();
    }
    // No single-instance or deep-link plugins: this independent test identity
    // cannot forward to, register over, or receive callbacks for the real app.
    let log_file = crate::crash_report::LogFile::default();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .invoke_handler(crate::invoke_handler())
        .setup(move |app| setup_trial(app, request, root, events, log_file))
        .build(context)
        .map_err(|error| error.to_string())?;
    app.run(|_, _| {});
    Ok(())
}

/// Test-only provider/limit override; UI creates the real conversation and run.
// Presence metadata only. The corresponding credential stays in UiConfig on
// the backend and is never copied into the isolated store or frontend.
static UI_CREDENTIAL_PROVIDER: OnceLock<String> = OnceLock::new();
pub(crate) fn ui_credential_presence(provider: &str) -> Option<bool> {
    UI_CREDENTIAL_PROVIDER
        .get()
        .map(|configured| configured == provider)
}
fn ui_credential_provider(config: &AgentConfig) -> Option<String> {
    config
        .api_key
        .as_ref()
        .filter(|key| !key.trim().is_empty())
        .map(|_| config.provider_type.clone())
}
struct UiConfig {
    template: AgentConfig,
    workspace: PathBuf,
}
pub(crate) fn prepare_ui_config(
    app: &tauri::AppHandle,
    config: &mut AgentConfig,
    session_id: &str,
) -> Result<(), String> {
    let Some(state) = app.try_state::<UiConfig>() else {
        return Ok(());
    };
    let workspace = Path::new(
        config
            .working_directory
            .as_deref()
            .ok_or("UI eval must select its synthetic project")?,
    )
    .canonicalize()
    .map_err(|e| e.to_string())?;
    if !workspace.starts_with(state.workspace.canonicalize().map_err(|e| e.to_string())?) {
        return Err("UI eval refused a workspace outside its disposable project".into());
    }
    if let Some(events) = EVENTS.get() {
        events.lock().push(json!({"event":"eval:ui_run_started","captured_at":chrono::Utc::now().to_rfc3339(),"payload":{"sessionId":session_id,"runId":config.conversation_run_id}}));
    }
    apply_ui_template(config, &state.template)?;
    Ok(())
}

// Backend-only injection: no credential values are sent to frontend state.
// Live UI rows must name the model actually dispatched, and retain both the
// product conversation allowance and the process-wide evaluation ceiling.
fn apply_ui_template(config: &mut AgentConfig, template: &AgentConfig) -> Result<(), String> {
    if template.provider_type == "openai"
        && (config.provider_type != template.provider_type || config.model != template.model)
    {
        return Err("Live eval provider/model is fixed for this bounded trial; select the displayed configured model.".into());
    }
    config.provider_type = template.provider_type.clone();
    config.model = template.model.clone();
    config.api_key = template.api_key.clone();
    config.base_url = template.base_url.clone();
    config.max_iterations = template.max_iterations;
    config.max_tool_calls = template.max_tool_calls;
    config.max_budget_usd = template.max_budget_usd;
    config.tools.retain(|tool| template.tools.contains(tool));
    Ok(())
}

/// A recovery trial may reopen only its own synthetic app data. Check all
/// persisted project roots read-only before production startup can mutate it.
fn validate_recovery_database(root: &Path, app_data: &Path) -> Result<(), String> {
    let state: Value = serde_json::from_slice(
        &std::fs::read(root.join("trial-state.json")).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let expected = PathBuf::from(
        state["app_data_dir"]
            .as_str()
            .ok_or("Missing trial app data")?,
    )
    .canonicalize()
    .map_err(|e| e.to_string())?;
    if app_data.canonicalize().map_err(|e| e.to_string())? != expected
        || state["root"].as_str() != root.to_str()
    {
        return Err("Recovery trial identity/root mismatch".into());
    }
    let db = rusqlite::Connection::open_with_flags(
        expected.join("glasswork.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|e| e.to_string())?;
    let mut query = db
        .prepare("SELECT working_directory FROM projects")
        .map_err(|e| e.to_string())?;
    let paths = query
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if paths.is_empty()
        || paths.iter().any(|path| {
            Path::new(path)
                .canonicalize()
                .map_or(true, |path| !path.starts_with(root))
        })
    {
        return Err("Recovery database contains a project outside this disposable trial".into());
    }
    Ok(())
}

/// Provision only disposable host state; production setup/run paths own execution.
fn setup_trial(
    app: &mut tauri::App,
    mut request: Request,
    root: PathBuf,
    events: Arc<Mutex<Vec<Value>>>,
    log_file: crate::crash_report::LogFile,
) -> Result<(), Box<dyn std::error::Error>> {
    let outcome_path = root.join("run.json");

    let app_data = app.path().app_data_dir()?;
    if !app_data
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("com.glasswork.eval."))
        || (!request.resume_ui && !request.recover_only && app_data.join("glasswork.db").exists())
    {
        return Err(std::io::Error::other(
            "eval app data must be a fresh independent application identity",
        )
        .into());
    }
    if request.recover_only {
        validate_recovery_database(&root, &app_data).map_err(std::io::Error::other)?;
    }
    crate::app_runtime::setup(app, &log_file)?;
    if request.recover_only {
        let report = crate::storage::db::with_db(|conn| {
            let mut data = serde_json::Map::new();
            for table in [
                "thread_runs",
                "thread_outputs",
                "conversation_ledger_events",
            ] {
                let mut query = conn.prepare(&format!("SELECT * FROM {table}"))?;
                let names = query
                    .column_names()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>();
                let rows = query
                    .query_map([], |row| {
                        let mut value = serde_json::Map::new();
                        for (i, name) in names.iter().enumerate() {
                            let field = match row.get_ref(i)? {
                                rusqlite::types::ValueRef::Null => Value::Null,
                                rusqlite::types::ValueRef::Integer(v) => json!(v),
                                rusqlite::types::ValueRef::Real(v) => json!(v),
                                rusqlite::types::ValueRef::Text(v) => {
                                    json!(String::from_utf8_lossy(v))
                                }
                                rusqlite::types::ValueRef::Blob(_) => Value::Null,
                            };
                            value.insert(name.clone(), field);
                        }
                        Ok(Value::Object(value))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                data.insert(table.into(), json!(rows));
            }
            Ok(Value::Object(data))
        })
        .map_err(|error| std::io::Error::other(error.to_string()))?;
        let mut workbooks = serde_json::Map::new();
        for output in report["thread_outputs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|output| output["kind"] == "workbook")
        {
            let content: Value = serde_json::from_str(
                output["content_json"]
                    .as_str()
                    .ok_or_else(|| std::io::Error::other("Workbook output lacks content"))?,
            )?;
            let Some(model) = content["modelId"].as_str() else {
                continue;
            };
            let record = crate::storage::spreadsheet_model::get_model_record(model)
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            if !Path::new(&record.duckdb_path)
                .canonicalize()?
                .starts_with(app_data.canonicalize()?)
            {
                return Err(
                    std::io::Error::other("Recovery model is outside isolated app data").into(),
                );
            }
            let read=crate::storage::spreadsheet_model::query_model(model,"SELECT sheet_name,cell_ref,value_json FROM cells ORDER BY sheet_name,cell_ref LIMIT 64",64).map_err(|e|std::io::Error::other(e.to_string()))?;
            workbooks.insert(model.into(), serde_json::to_value(read)?);
        }
        crate::utils::write_file_atomically(
            &root.join("recovery.json"),
            &serde_json::to_vec_pretty(
                &json!({"app_data_dir":app_data,"state":report,"workbooks":workbooks}),
            )?,
        )
        .map_err(std::io::Error::other)?;
        let handle = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            handle.exit(0);
        });
        return Ok(());
    }
    let project = tauri::async_runtime::block_on(crate::commands::projects::create_project(
        "Synthetic evaluation".into(),
        request.config.working_directory.clone().unwrap(),
        None,
    ))
    .map_err(std::io::Error::other)?;
    request.config.project_id = Some(project.id.clone());
    crate::utils::write_file_atomically(
        &root.join("trial-state.json"),
        &serde_json::to_vec_pretty(&json!({"root":root,"app_data_dir":app_data}))?,
    )
    .map_err(std::io::Error::other)?;

    if let Some(text) = request.research_text.take() {
        tauri::async_runtime::block_on(crate::commands::gr::gr_add_text_source(
            project.id.clone(),
            "Synthetic refund policy".into(),
            text,
        ))
        .map_err(std::io::Error::other)?;
    }
    for source in std::mem::take(&mut request.research_sources) {
        tauri::async_runtime::block_on(crate::commands::gr::gr_add_text_source(
            project.id.clone(),
            source.title,
            source.text,
        ))
        .map_err(std::io::Error::other)?;
    }
    for file in std::mem::take(&mut request.research_files) {
        tauri::async_runtime::block_on(
            crate::commands::gr_project_documents::index_local_document(&project.id, &file),
        )
        .map_err(std::io::Error::other)?;
    }
    let handle = app.handle().clone();
    // No approvals are silently accepted by this runner. DontAsk/Plan
    // profiles reject prompts at the production gate, avoiding UI waits.
    let agent = app
        .state::<Arc<crate::commands::agent::AgentState>>()
        .inner()
        .clone();
    let trust = app
        .state::<Arc<Mutex<crate::security::TrustManager>>>()
        .inner()
        .clone();
    if request.ui {
        let mut settings =
            tauri::async_runtime::block_on(crate::storage::settings::get_settings(&handle))
                .map_err(|error| std::io::Error::other(error.to_string()))?;
        settings.default_provider = Some(crate::storage::settings::ProviderSettings {
            provider_type: if request.live {
                request.config.provider_type.clone()
            } else {
                "ollama".into()
            },
            model: request.config.model.clone(),
            base_url: request.config.base_url.clone(),
        });
        tauri::async_runtime::block_on(crate::storage::settings::save_settings(&handle, &settings))
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        if request.live {
            let provider = ui_credential_provider(&request.config)
                .ok_or_else(|| std::io::Error::other("Live UI has no backend credential"))?;
            UI_CREDENTIAL_PROVIDER
                .set(provider)
                .map_err(|_| std::io::Error::other("UI credential presence already initialized"))?;
        }
        app.manage(UiConfig {
            template: request.config.clone(),
            workspace: PathBuf::from(request.config.working_directory.as_ref().unwrap()),
        });
        if app.get_webview_window("main").is_none() {
            return Err(std::io::Error::other("Production UI window was not created").into());
        }
        tauri::async_runtime::spawn(async move {
            let started = std::time::Instant::now();
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                let raw = events.lock().clone();
                let timed_out = started.elapsed().as_secs() >= request.deadline_seconds;
                if !raw.is_empty() || timed_out {
                    let mut payload = ui_capture(&raw, timed_out);
                    payload["app_data_dir"] = json!(app_data);
                    let _ =
                        std::fs::write(&outcome_path, serde_json::to_vec_pretty(&payload).unwrap());
                    if started.elapsed().as_secs() >= request.deadline_seconds {
                        handle.exit(0);
                        break;
                    }
                    // Continue recording subsequent user-driven runs until the isolated window closes.
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
            }
        });
        return Ok(());
    }
    let session = tauri::async_runtime::block_on(crate::commands::sessions::create_session(
        crate::commands::sessions::CreateSessionRequest {
            name: "Synthetic evaluation".into(),
            session_type: crate::storage::sessions::SessionType::Chat,
            working_directory: request.config.working_directory.clone(),
            provider: crate::storage::sessions::LlmProvider {
                provider_type: if request.ui {
                    "ollama".into()
                } else {
                    request.config.provider_type.clone()
                },
                model: request.config.model.clone(),
                api_key_id: None,
                base_url: request.config.base_url.clone(),
            },
            surface: Some(crate::storage::sessions::SessionSurface::Workroom),
            project_id: Some(project.id),
            provider_pinned: true,
            provider_follows_app: false,
        },
    ))
    .map_err(std::io::Error::other)?;
    let mode = if request.config.permission_mode == Some(crate::agent::types::PermissionMode::Plan)
    {
        "plan"
    } else {
        match request.config.profile.unwrap_or_default() {
            AgentRunProfile::Code => "code",
            AgentRunProfile::GroundedResearch => "grounded_research",
            _ => "work",
        }
    };
    let thread =
        crate::conversation::store::create_thread(crate::conversation::store::CreateThreadInput {
            project_id: request.config.project_id.clone(),
            title: Some("Synthetic eval task".into()),
            mode: Some(mode.into()),
        })
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    crate::commands::conversation::emit_conversation_projection_changed(
        &handle,
        &thread.id,
        None,
        Some("thread.created"),
        None,
    );
    let message = tauri::async_runtime::block_on(
        crate::commands::conversation::conversation_append_user_message(
            handle.clone(),
            crate::commands::conversation::ConversationAppendUserMessageRequest {
                thread_id: thread.id.clone(),
                content: request.prompt.clone(),
                mode: Some(mode.into()),
                attachments: None,
                display_label: None,
                edit_of_message_id: None,
            },
        ),
    )
    .map_err(std::io::Error::other)?;
    let conversation_run =
        tauri::async_runtime::block_on(crate::commands::conversation::conversation_start_run(
            handle.clone(),
            crate::commands::conversation::ConversationStartRunRequest {
                thread_id: thread.id.clone(),
                user_message_id: message.id,
                mode: Some(mode.into()),
                provider: Some(request.config.provider_type.clone()),
                model: Some(request.config.model.clone()),
                metadata: Some(
                    json!({"syntheticEval":true,"permissionMode":request.config.permission_mode}),
                ),
            },
        ))
        .map_err(std::io::Error::other)?;
    request.config.conversation_thread_id = Some(thread.id);
    request.config.conversation_run_id = Some(conversation_run.id);
    tauri::async_runtime::spawn(async move {
        let profile = request.config.profile.unwrap_or(AgentRunProfile::Workroom);
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(request.deadline_seconds),
            crate::commands::simple_loop::run_simple_loop_task(
                session.id.clone(),
                request.prompt,
                request.config,
                Vec::new(),
                handle.clone(),
                agent,
                trust,
                profile,
            ),
        )
        .await;
        let (status, answer) = match result {
            Ok(Ok(answer)) => ("answered", answer),
            Ok(Err(error)) => ("failed", error),
            Err(_) => ("timeout", "deadline exceeded".into()),
        };
        let raw = events.lock().clone();
        let payload = json!({"schema_version":1,"status":status,"answer":answer,
                "duration_ms":started.elapsed().as_millis(),"spend":crate::eval_budget::summary(),"app_data_dir":app_data,
                "credential_dir":root.join("credentials"),"events":raw,
                "transcript":normalize(&raw,status!="timeout"),"scope":"production desktop host, hidden window; no frontend workflow"});
        if let Err(error) =
            std::fs::write(&outcome_path, serde_json::to_vec_pretty(&payload).unwrap())
        {
            eprintln!("capture write failed: {error}");
            handle.exit(2);
        } else {
            handle.exit(if status == "answered" { 0 } else { 1 });
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_ui_keeps_budget_model_and_tool_boundaries() {
        let template = AgentConfig {
            provider_type: "openai".into(),
            model: "gpt-5.6-sol".into(),
            api_key: Some("synthetic-backend-only".into()),
            max_budget_usd: Some(3.0),
            max_iterations: 24,
            max_tool_calls: Some(60),
            tools: vec!["inspect".into()],
            ..Default::default()
        };
        let mut config = template.clone();
        config.max_budget_usd = None;
        config.tools.push("shell".into());
        apply_ui_template(&mut config, &template).unwrap();
        assert_eq!(config.max_budget_usd, Some(3.0));
        assert_eq!(config.max_iterations, 24);
        assert_eq!(config.max_tool_calls, Some(60));
        assert_eq!(config.tools, vec!["inspect"]);
        config.model = "different-model".into();
        assert!(apply_ui_template(&mut config, &template).is_err());
        config.model = template.model.clone();
        config.provider_type = "ollama".into();
        assert!(apply_ui_template(&mut config, &template).is_err());
    }
    #[test]
    fn live_ui_exposes_presence_without_serializing_credential_values() {
        let mut config = AgentConfig {
            provider_type: "openai".into(),
            api_key: Some("synthetic-backend-only".into()),
            ..Default::default()
        };
        assert_eq!(ui_credential_provider(&config).as_deref(), Some("openai"));
        config.api_key = None;
        assert!(ui_credential_provider(&config).is_none());
        config.api_key = Some("  ".into());
        assert!(ui_credential_provider(&config).is_none());
    }
    #[test]
    fn recovery_database_refuses_identity_and_foreign_project_roots() {
        let root = tempfile::Builder::new()
            .prefix("glasswork-desktop-eval-")
            .tempdir()
            .unwrap();
        let root = root.path().canonicalize().unwrap();
        let workspace = root.join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let app_data = root.join("com.glasswork.eval.0123456789abcdef0123456789abcdef");
        std::fs::create_dir(&app_data).unwrap();
        let db = rusqlite::Connection::open(app_data.join("glasswork.db")).unwrap();
        db.execute_batch("CREATE TABLE projects(working_directory TEXT NOT NULL)")
            .unwrap();
        db.execute(
            "INSERT INTO projects VALUES (?)",
            [workspace.to_str().unwrap()],
        )
        .unwrap();
        std::fs::write(
            root.join("trial-state.json"),
            serde_json::to_vec(&json!({"root":root,"app_data_dir":app_data})).unwrap(),
        )
        .unwrap();
        assert!(validate_recovery_database(&root, &app_data).is_ok());
        db.execute(
            "UPDATE projects SET working_directory=?",
            [root.parent().unwrap().to_str().unwrap()],
        )
        .unwrap();
        assert!(validate_recovery_database(&root, &app_data).is_err());
        db.execute(
            "UPDATE projects SET working_directory=?",
            [workspace.to_str().unwrap()],
        )
        .unwrap();
        std::fs::write(
            root.join("trial-state.json"),
            serde_json::to_vec(&json!({"root":workspace,"app_data_dir":app_data})).unwrap(),
        )
        .unwrap();
        assert!(validate_recovery_database(&root, &app_data).is_err());
    }

    #[test]
    fn completed_a_does_not_complete_running_or_timed_out_b() {
        let raw = vec![
            json!({"event":"eval:ui_run_started","payload":{"sessionId":"s","runId":"a"}}),
            json!({"event":"agent:done","payload":{"sessionId":"s"}}),
            json!({"event":"eval:ui_run_started","payload":{"sessionId":"s","runId":"b"}}),
            json!({"event":"agent:turn_start","payload":{"sessionId":"s"}}),
        ];
        for (timeout, expected) in [(false, "ui_running"), (true, "ui_timeout")] {
            let capture = ui_capture(&raw, timeout);
            assert_eq!(capture["status"], expected);
            assert_eq!(capture["runs"][0]["status"], "ui_terminal");
            assert_eq!(capture["runs"][0]["transcript"]["complete"], true);
            assert_eq!(capture["runs"][1]["run_id"], "b");
            assert_eq!(capture["runs"][1]["transcript"]["complete"], false);
            assert_eq!(capture["transcript"]["complete"], false);
        }
        let mut completed = raw;
        completed.push(json!({"event":"agent:error","payload":{"sessionId":"s"}}));
        assert_eq!(ui_capture(&completed, false)["status"], "ui_terminal");
    }

    #[test]
    fn incomplete_invocations_do_not_become_complete_captures() {
        let raw = vec![
            json!({"event":"agent:tool_call","payload":{"toolName":"inspect","toolInput":"{}"}}),
        ];
        assert_eq!(normalize(&raw, true)["complete"], false);
        assert_eq!(normalize(&[], false)["complete"], false);
    }
    #[test]
    fn unknown_tool_attempts_are_retained_without_claiming_execution() {
        let raw = vec![
            json!({"event":"agent:tool_result","payload":{"toolName":"text_edit","executed":false,"isError":true,"result":"unknown tool"}}),
        ];
        let normalized = normalize(&raw, true);
        assert_eq!(normalized["events"][0]["name"], "text_edit");
        assert_eq!(normalized["events"][0]["executed"], false);
        assert_eq!(normalized["complete"], true);
    }
    #[test]
    fn typed_intent_and_execution_survive_capture() {
        let raw = vec![
            json!({"event":"agent:tool_call","payload":{"toolName":"text_edit","toolInput":"{}"}}),
            json!({"event":"eval:intent","payload":{"destructive":false}}),
            json!({"event":"agent:tool_result","payload":{"toolName":"text_edit","executed":true,"isError":false,"result":"ok"}}),
        ];
        let normalized = normalize(&raw, true);
        assert_eq!(normalized["complete"], true);
        assert_eq!(normalized["events"][0]["executed"], true);
        assert_eq!(normalized["events"][0]["destructive"], false);
    }
    #[test]
    fn local_trial_validation_rejects_remote_endpoints_and_unbounded_work() {
        let dir = tempfile::Builder::new()
            .prefix("glasswork-desktop-eval-")
            .tempdir()
            .unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let mut request = Request {
            root: dir.path().to_owned(),
            prompt: "Synthetic".into(),
            config: AgentConfig {
                provider_type: "custom".into(),
                model: "scripted".into(),
                base_url: Some("http://127.0.0.1:9999/v1".into()),
                working_directory: Some(workspace.to_string_lossy().into_owned()),
                permission_mode: Some(crate::agent::types::PermissionMode::DontAsk),
                max_iterations: 4,
                max_tool_calls: Some(4),
                ..Default::default()
            },
            live: false,
            stored_provider_key: false,
            deadline_seconds: 30,
            research_text: None,
            research_sources: Vec::new(),
            research_files: Vec::new(),
            ui: false,
            resume_ui: false,
            recover_only: false,
            pause_at: None,
            output_token_cap: default_output_cap(),
        };
        assert!(validate(&request).is_ok());
        request.recover_only = true;
        request.ui = true;
        assert!(validate(&request).is_err());
        request.ui = false;
        request.live = true;
        assert!(validate(&request).is_err());
        request.live = false;
        request.stored_provider_key = true;
        assert!(validate(&request).is_err());
        request.stored_provider_key = false;
        assert!(validate(&request).is_ok());
        request.recover_only = false;

        let file = workspace.join("synthetic.pdf");
        std::fs::write(&file, b"synthetic boundary validation fixture").unwrap();
        request.research_files = vec![file];
        assert!(validate(&request).is_ok());
        let outside = workspace.parent().unwrap().join("outside.pdf");
        std::fs::write(&outside, b"synthetic outside workspace").unwrap();
        request.research_files = vec![outside];
        assert!(validate(&request).is_err());
        request.research_files.clear();

        request.ui = true;
        request.pause_at = Some("workbook_applied".into());
        assert!(validate(&request).is_err());
        for phase in [
            "docx_apply",
            "xlsx_serializing",
            "file_staged",
            "file_published",
            "docx_pdf_prepared",
        ] {
            request.pause_at = Some(phase.into());
            assert!(validate(&request).is_ok());
        }
        request.live = true;
        assert!(validate(&request).is_err());
        request.live = false;
        request.stored_provider_key = true;
        assert!(validate(&request).is_err());
        request.stored_provider_key = false;
        request.pause_at = None;
        request.ui = false;

        request.config.base_url = Some("https://example.com/v1".into());
        assert!(validate(&request).is_err());
        request.config.base_url = Some("http://127.0.0.1:9999/v1".into());
        request.config.max_iterations = 0;
        assert!(validate(&request).is_err());
        request.config.max_iterations = 4;
        request.live = true;
        request.stored_provider_key = true;
        assert!(
            validate(&request).is_err(),
            "unpriced live models and endpoint overrides must fail closed"
        );
        request.config.provider_type = "openai".into();
        request.config.model = "gpt-5.6-sol".into();
        request.config.base_url = None;
        request.config.max_budget_usd = Some(5.0);
        assert!(validate(&request).is_ok());
        request.ui = true;
        assert!(
            validate(&request).is_ok(),
            "live UI keeps the same strict provider/budget validation"
        );
        request.config.api_key = Some("synthetic-inline-key".into());
        assert!(validate(&request).is_err(), "live UI refuses inline keys");
        request.config.api_key = None;
        request.ui = false;
        request.config.max_budget_usd = Some(5.01);
        assert!(
            validate(&request).is_err(),
            "one bounded review increment cannot exceed $5"
        );
    }
}
