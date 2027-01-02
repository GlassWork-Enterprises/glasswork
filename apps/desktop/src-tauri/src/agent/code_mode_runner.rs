//! Headless Code-mode runner — a dogfood harness, never shipped.
//!
//! Drives the production `SimpleLoop` with `AgentRunProfile::Code`, its exact
//! five-tool ceiling built the way the registry builds them, the repo-rule
//! system prompt, ledger-backed conversation context between runs, and the
//! production compaction strategy. The model is reached through a file
//! bridge: each model turn writes `bridge/req-N.json` and waits for
//! `bridge/resp-N.json`, so any driver (a person, a script, another agent,
//! or a real provider adapter) can play the model.
//!
//! Run one Workroom "send" per invocation:
//!
//! ```text
//! GW_RUNNER_DIR=/path/session GW_RUNNER_WORKSPACE=/path/project \
//! GW_RUNNER_PROMPT_FILE=/path/prompt.md GW_RUNNER_MODEL=claude-opus-5 \
//! cargo test --lib code_mode_runner::run_once -- --ignored --nocapture
//! ```

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};

use super::approval::{ApprovalDecision, ApprovalGate, ApprovalRequest};
use super::config::{AgentConfig, AgentRunProfile};
use super::event_sink::{AgentEvent, EventSink, LedgerEventSink};
use super::facades::{InspectMask, InspectTool, SearchMask, SearchTool, TextEditTool};
use super::grounding::GroundingLedger;
use super::hooks::HookRegistry;
use super::pinned_constraints::PinnedConstraints;
use super::simple_loop::SimpleLoop;
use super::simple_loop_context::SimpleLoopExtensionContext;
use super::struggle;
use super::tool_gate::PublicationRefusalCheck;
use super::tool_registry;
use super::tools::Tool;
use super::types::PermissionMode;
use super::web_access::WebAccess;
use crate::conversation::context::{build_context, BuildContextInput};
use crate::conversation::store::{self, AppendMessageInput, CreateThreadInput, StartRunInput};
use crate::llm::{
    ChatClient, ChatResponse, Message, ModelTarget, StreamDelta, ToolCall, ToolCallFunction,
    ToolDefinition,
};
use crate::security::sandbox::FileSandbox;
use crate::security::TrustManager;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

fn env_path(name: &str) -> PathBuf {
    PathBuf::from(std::env::var(name).unwrap_or_else(|_| panic!("{name} is required")))
}

// ── Model bridge ──────────────────────────────────────────────────────

/// A `ChatClient` whose model is whatever answers the bridge files.
struct BridgeChatClient {
    dir: PathBuf,
    counter: AtomicU64,
    model: String,
}

impl BridgeChatClient {
    fn new(dir: PathBuf, model: String) -> Self {
        std::fs::create_dir_all(&dir).expect("bridge dir");
        // Turn numbers continue across runs so a driver never confuses them.
        let existing = std::fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        name.starts_with("req-") && name.ends_with(".json")
                    })
                    .count() as u64
            })
            .unwrap_or(0);
        Self {
            dir,
            counter: AtomicU64::new(existing),
            model,
        }
    }

    /// Publish the turn's request; returns its response path.
    fn publish(
        &self,
        kind: &str,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<(u64, PathBuf), BoxError> {
        let turn = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
        let request = json!({
            "turn": turn,
            "kind": kind,
            "model": self.model,
            "messages": messages,
            "tools": tools,
        });
        let request_path = self.dir.join(format!("req-{turn:04}.json"));
        let tmp = self.dir.join(format!(".req-{turn:04}.tmp"));
        std::fs::write(&tmp, serde_json::to_vec_pretty(&request)?)?;
        std::fs::rename(&tmp, &request_path)?;
        Ok((turn, self.dir.join(format!("resp-{turn:04}.json"))))
    }

    /// `None` while the driver is still composing.
    fn poll(&self, turn: u64, response_path: &PathBuf) -> Option<Result<ChatResponse, BoxError>> {
        if self.dir.join("ABORT").is_file() {
            return Some(Err("the bridge driver aborted the run".into()));
        }
        if !response_path.is_file() {
            return None;
        }
        Some(self.read_response(turn, response_path))
    }

    fn read_response(&self, turn: u64, response_path: &PathBuf) -> Result<ChatResponse, BoxError> {
        let raw: Value = serde_json::from_slice(&std::fs::read(response_path)?)?;
        if let Some(error) = raw.get("provider_error").and_then(Value::as_str) {
            return Err(error.to_string().into());
        }
        let content = raw
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let calls: Vec<ToolCall> = raw
            .get("tool_calls")
            .and_then(Value::as_array)
            .map(|calls| {
                calls
                    .iter()
                    .enumerate()
                    .map(|(index, call)| {
                        let arguments = match call.get("arguments") {
                            Some(Value::String(text)) => text.clone(),
                            Some(other) => other.to_string(),
                            None => "{}".to_string(),
                        };
                        ToolCall {
                            id: format!("toolu_{turn:04}_{index}"),
                            function: ToolCallFunction {
                                name: call
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_string(),
                                arguments,
                            },
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(ChatResponse {
            output_limit_reached: false,
            content,
            model: self.model.clone(),
            usage: None,
            tool_calls: (!calls.is_empty()).then_some(calls),
            fallback: None,
            reasoning_details: None,
        })
    }

    async fn exchange(
        &self,
        kind: &str,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, BoxError> {
        let (turn, response_path) = self.publish(kind, messages, tools)?;
        loop {
            if let Some(result) = self.poll(turn, &response_path) {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }
}

#[async_trait]
impl ChatClient for BridgeChatClient {
    async fn chat(
        &self,
        _target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, BoxError> {
        self.exchange("chat", messages, tools).await
    }

    async fn chat_streamed(
        &self,
        _target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<ChatResponse, BoxError> {
        // A streaming provider emits thinking deltas while the model works;
        // the bridge driver composes offline, so a keepalive stands in for
        // them and the loop's stall watchdog measures the same thing.
        let (turn, response_path) = self.publish("chat", messages, tools)?;
        let mut last_keepalive = std::time::Instant::now();
        let response = loop {
            if let Some(result) = self.poll(turn, &response_path) {
                break result?;
            }
            if last_keepalive.elapsed() >= Duration::from_secs(30) {
                on_delta(StreamDelta::Reasoning("…"));
                last_keepalive = std::time::Instant::now();
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        };
        if !response.content.is_empty() {
            on_delta(StreamDelta::Answer(&response.content));
        }
        for call in response.tool_calls.iter().flatten() {
            on_delta(StreamDelta::ToolCallPending(&call.function.name));
        }
        Ok(response)
    }

    async fn chat_one_shot(
        &self,
        _target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, BoxError> {
        self.exchange("one_shot", messages, tools).await
    }
}

// ── Host stand-ins ────────────────────────────────────────────────────

/// Plays the person at the approval prompt: approves, except commands the
/// harness must never let through (publishing or destroying history). Every
/// request is logged, because how often a user is interrupted is a finding.
struct PolicyGate {
    log: PathBuf,
}

const DENIED_SHELL_PATTERNS: &[&str] = &[
    "git push",
    "git reset --hard",
    "git clean",
    "git checkout --",
    "git restore",
    "git stash",
    "git rebase",
    "git commit --amend",
    "rm -rf /",
    "rm -rf ~",
    "rm -rf $HOME",
];

#[async_trait]
impl ApprovalGate for PolicyGate {
    async fn request_approval(&self, request: ApprovalRequest) -> ApprovalDecision {
        let input = request.tool_input.to_string();
        let denied = DENIED_SHELL_PATTERNS
            .iter()
            .find(|pattern| input.contains(*pattern));
        let decision = match denied {
            Some(pattern) => ApprovalDecision::Denied {
                reason: format!(
                    "The user declined: this session does not allow `{pattern}`. Leave history \
                     and publishing to the user."
                ),
            },
            None => ApprovalDecision::Approved { edited_input: None },
        };
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)
        {
            let _ = writeln!(
                file,
                "{}",
                json!({
                    "tool": request.tool_name,
                    "category": format!("{:?}", request.category),
                    "input": request.tool_input,
                    "decision": decision,
                })
            );
        }
        decision
    }
}

/// Keeps every event for the struggle classifier and appends a readable line
/// per event to `events.log`.
struct CaptureSink {
    events: Mutex<Vec<AgentEvent>>,
    log: PathBuf,
}

#[async_trait]
impl EventSink for CaptureSink {
    async fn emit(&self, event: AgentEvent) {
        let line = match &event {
            AgentEvent::AnswerDelta { .. } | AgentEvent::ReasoningDelta { .. } => None,
            AgentEvent::ToolExecutionStart {
                tool_name,
                tool_input,
                ..
            } => Some(format!("START {tool_name} {}", truncate(tool_input, 600))),
            AgentEvent::ToolExecutionEnd {
                tool_name,
                result,
                is_error,
                duration_ms,
                ..
            } => Some(format!(
                "END {tool_name} error={is_error} {duration_ms}ms {}",
                truncate(result, 400)
            )),
            other => Some(truncate(&format!("{other:?}"), 800)),
        };
        if let Some(line) = line {
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.log)
            {
                let _ = writeln!(file, "{}", line.replace('\n', "\\n"));
            }
        }
        self.events.lock().push(event);
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max).collect();
    format!("{head}…")
}

// ── The run ───────────────────────────────────────────────────────────

/// The five Code tools in registry order, each built as the registry's
/// `build` closure builds it (inspect without an AppHandle: the Code mask
/// never reaches the app-backed branches).
fn code_tools(
    names: &[String],
    session_id: &str,
    cwd: &str,
    sandbox: &Arc<Mutex<FileSandbox>>,
    web_access: &Arc<WebAccess>,
    thread_id: &str,
    cancel: &Arc<AtomicBool>,
) -> Vec<Box<dyn Tool + Send + Sync>> {
    let profile = AgentRunProfile::Code;
    names
        .iter()
        .map(|name| -> Box<dyn Tool + Send + Sync> {
            match name.as_str() {
                "result_slice" => Box::new(super::result_projection::ResultSliceTool::new(
                    session_id.to_string(),
                )),
                "shell" => Box::new(
                    super::tools::ShellTool::with_cwd(Some(cwd.to_string()))
                        .with_secret_env_scrub(true),
                ),
                "inspect" => Box::new(
                    InspectTool::new(
                        None,
                        sandbox.clone(),
                        Some(cwd.to_string()),
                        None,
                        Some(thread_id.to_string()),
                        web_access.clone(),
                        InspectMask::for_profile(profile),
                    )
                    .stopped_by(cancel.clone()),
                ),
                "search" => Box::new(
                    SearchTool::new(
                        sandbox.clone(),
                        Some(cwd.to_string()),
                        web_access.clone(),
                        SearchMask::for_profile(profile),
                    )
                    .stopped_by(cancel.clone()),
                ),
                "text_edit" => Box::new(TextEditTool::new(sandbox.clone(), Some(cwd.to_string()))),
                other => panic!("Code's ceiling gained '{other}'; the runner cannot build it"),
            }
        })
        .collect()
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct RunnerState {
    thread_id: Option<String>,
    runs: Vec<Value>,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "dogfood harness: needs GW_RUNNER_* and a bridge driver"]
async fn run_once() {
    let dir = env_path("GW_RUNNER_DIR");
    let workspace = env_path("GW_RUNNER_WORKSPACE")
        .canonicalize()
        .expect("workspace exists");
    let prompt = std::fs::read_to_string(env_path("GW_RUNNER_PROMPT_FILE")).expect("prompt");
    let model = std::env::var("GW_RUNNER_MODEL").unwrap_or_else(|_| "claude-opus-5".into());
    let context_window: u32 = std::env::var("GW_RUNNER_CONTEXT_WINDOW")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(200_000);
    std::fs::create_dir_all(&dir).unwrap();
    // Where `text_edit` keeps a copy of each file it replaces.
    let _app_data = crate::storage::run_results::test_app_data_dir::set(&dir);

    // One durable app database per session directory: the conversation
    // ledger, tool-result handles, and audit rows live here as in the app.
    crate::storage::db::init_with_connection(
        rusqlite::Connection::open(dir.join("glasswork.db")).unwrap(),
    )
    .unwrap();

    let state_path = dir.join("state.json");
    let mut state: RunnerState = std::fs::read(&state_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let mode = "code".to_string();
    let thread_id = match state.thread_id.clone() {
        Some(id) => id,
        None => {
            let thread = store::create_thread(CreateThreadInput {
                project_id: None,
                title: Some(truncate(prompt.lines().next().unwrap_or("Code run"), 60)),
                mode: Some(mode.clone()),
            })
            .unwrap();
            state.thread_id = Some(thread.id.clone());
            thread.id
        }
    };
    let user_message = store::append_message(AppendMessageInput {
        id: None,
        thread_id: thread_id.clone(),
        project_id: None,
        parent_message_id: None,
        use_active_leaf_parent: true,
        role: "user".into(),
        mode: mode.clone(),
        content: prompt.trim().to_string(),
        content_format: None,
        status: None,
        source: "user".into(),
        created_at: None,
        run_id: None,
        retry_of_message_id: None,
        metadata: json!({}),
    })
    .unwrap();
    // The frontend sends the profile's registry tool list
    // (`ensureWorkroomToolsLoaded`); `AgentConfig::default()` carries a
    // legacy list, so resolve from an empty one as the registry does.
    let tool_names = tool_registry::tool_names_for_run(
        &AgentConfig {
            profile: Some(AgentRunProfile::Code),
            permission_mode: Some(PermissionMode::AcceptEdits),
            tools: Vec::new(),
            ..AgentConfig::default()
        },
        AgentRunProfile::Code,
    );
    assert_eq!(
        tool_names.len(),
        5,
        "Code's ceiling is five tools: {tool_names:?}"
    );
    let run = store::start_run(StartRunInput {
        id: None,
        thread_id: thread_id.clone(),
        project_id: None,
        user_message_id: user_message.id.clone(),
        mode: mode.clone(),
        provider: Some("anthropic".into()),
        model: Some(model.clone()),
        retry_of_run_id: None,
        metadata: json!({
            "permissionMode": "accept_edits",
            "runOnCopy": false,
            "profile": "code",
            "tools": tool_names,
        }),
    })
    .unwrap();
    // The frontend's budget: a twentieth of the window, clamped 2k..32k.
    let token_budget = (context_window as i64 / 20).clamp(2_000, 32_000);
    let built = build_context(BuildContextInput {
        thread_id: thread_id.clone(),
        run_id: run.id.clone(),
        user_message_id: user_message.id.clone(),
        mode: Some(mode.clone()),
        token_budget: Some(token_budget),
        current_prompt: Some(prompt.trim().to_string()),
    })
    .unwrap();

    let session_id = format!("code-runner-{}", &thread_id[..thread_id.len().min(8)]);
    let cwd = workspace.to_string_lossy().into_owned();
    let config = AgentConfig {
        provider_type: "anthropic".into(),
        model: model.clone(),
        context_window_tokens: Some(context_window),
        max_iterations: 100,
        tools: tool_names.clone(),
        permission_mode: Some(PermissionMode::AcceptEdits),
        working_directory: Some(cwd.clone()),
        profile: Some(AgentRunProfile::Code),
        conversation_thread_id: Some(thread_id.clone()),
        conversation_run_id: Some(run.id.clone()),
        ..AgentConfig::default()
    };

    // Repo rules into the system prompt, the rest onto the task message,
    // exactly as the run command splits them.
    let mut repo_context =
        super::repo_context::load_repo_context_for_task(Some(&cwd), &built.prompt);
    let rules = super::repo_context::rules_only_prompt(&repo_context);
    repo_context.prompt = super::repo_context::render_context_without_instructions(&repo_context);
    let run_prompt = super::repo_context::attach_context_to_task(&built.prompt, &repo_context);
    let repo_rules = (!rules.is_empty()).then_some(rules);

    let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![
        workspace.clone()
    ])));
    let trust = Arc::new(Mutex::new(TrustManager::new()));
    let cancel = Arc::new(AtomicBool::new(false));
    let web_access = Arc::new(WebAccess::resolve(AgentRunProfile::Code, None));
    let tools = code_tools(
        &tool_names,
        &session_id,
        &cwd,
        &sandbox,
        &web_access,
        &thread_id,
        &cancel,
    );
    let publications = Arc::new(PublicationRefusalCheck::new(
        config.clone(),
        session_id.clone(),
        trust.clone(),
        sandbox.clone(),
    ));
    let chat: Arc<dyn ChatClient> =
        Arc::new(BridgeChatClient::new(dir.join("bridge"), model.clone()));
    let capture = Arc::new(CaptureSink {
        events: Mutex::new(Vec::new()),
        log: dir.join("events.log"),
    });
    let sink: Arc<dyn EventSink> = Arc::new(LedgerEventSink::new(
        capture.clone() as Arc<dyn EventSink>,
        thread_id.clone(),
        run.id.clone(),
    ));
    let extension =
        SimpleLoopExtensionContext::load(session_id.clone(), None, AgentRunProfile::Code, true);
    let mut builder = SimpleLoop::builder_for_test()
        .llm(chat.clone())
        .config(config.clone())
        .session_id(session_id.clone())
        .tools(tools)
        .constraints(PinnedConstraints::new())
        .hooks(HookRegistry::new())
        .approval_gate(Arc::new(PolicyGate {
            log: dir.join("approvals.jsonl"),
        }))
        .event_sink(sink.clone())
        .trust_manager(trust)
        .sandbox(sandbox)
        .publications(publications)
        .bash_rules(config.active_bash_allowlist())
        .profile(AgentRunProfile::Code)
        .grounding(Arc::new(Mutex::new(GroundingLedger::default())))
        .work_tree_enabled(extension.work_tree_enabled())
        .repo_rules(repo_rules)
        .run_results_root(dir.join("run-results"))
        .cancel_flag(cancel);
    if let Some(strategy) = extension.compaction_strategy(chat.clone(), config.clone()) {
        builder = builder.compaction(strategy);
    }
    let mut loop_ = builder.build().expect("loop builds");

    let started = std::time::Instant::now();
    let outcome = loop_.run(run_prompt.clone()).await;
    sink.flush().await;
    let terminal_status = outcome.terminal_status();
    let error_code = outcome.error_code();
    let result = outcome.into_result();
    match &result {
        Ok(content) => {
            let _ = store::persist_final_answer(&thread_id, &run.id, content, &[]);
            sink.emit(super::simple_loop::completion_event(
                session_id.clone(),
                content.clone(),
                true,
                None,
                None,
            ))
            .await;
        }
        Err(error) => {
            let _ = store::finish_run(store::FinishRunInput {
                run_id: run.id.clone(),
                status: terminal_status.into(),
                assistant_message_id: None,
                error_code: error_code.map(str::to_string),
                error_message: Some(error.clone()),
                finished_at: None,
            });
            sink.emit(super::simple_loop::completion_event(
                session_id.clone(),
                error.clone(),
                false,
                None,
                error_code,
            ))
            .await;
        }
    }

    let events = capture.events.lock().clone();
    let report = struggle::classify(
        &events,
        &struggle::TaskContext {
            task_id: format!("code-run-{}", state.runs.len() + 1),
            lane: 'C',
            category: "code".into(),
            has_structured_doc_ops: false,
        },
    );
    let run_number = state.runs.len() + 1;
    let summary = json!({
        "run": run_number,
        "run_id": run.id,
        "terminal_status": terminal_status,
        "error_code": error_code,
        "elapsed_secs": started.elapsed().as_secs(),
        "answer": result.as_ref().ok(),
        "error": result.as_ref().err(),
        "struggle": report,
        "run_prompt": run_prompt,
    });
    std::fs::write(
        dir.join(format!("run-{run_number:02}-summary.json")),
        serde_json::to_vec_pretty(&summary).unwrap(),
    )
    .unwrap();
    state.runs.push(json!({
        "run": run_number,
        "run_id": run.id,
        "terminal_status": terminal_status,
    }));
    std::fs::write(&state_path, serde_json::to_vec_pretty(&state).unwrap()).unwrap();
    std::fs::write(
        dir.join("bridge").join("DONE"),
        format!("run {run_number} finished: {terminal_status}\n"),
    )
    .unwrap();
    println!("RUN {run_number} {terminal_status}");
}
