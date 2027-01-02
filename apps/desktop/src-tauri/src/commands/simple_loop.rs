//! # Tauri commands for SimpleLoop
//!
//! Production entry point that wires `SimpleLoop` into the desktop app.
//! Reuses the existing per-session run registry (`AgentState`) so the
//! existing `agent_approve` commands work unchanged against SimpleLoop — the
//! frontend approval UI doesn't need any changes.
//!
//! ## Commands
//!
//!   `SimpleLoop` with the host's `LlmManager` + the registered tools +
//!   a `TauriApprovalGate`, runs it to completion, returns the final
//!   assistant message.
//!
//! Existing commands that continue to work:
//! - `agent_approve(session_id, approved, edited_input)`
//! - `agent_stop(session_id)`
//!
use crate::agent::approval::ApprovalGate;
use crate::agent::event_sink::{AgentEvent, EventSink, LedgerEventSink, TauriEventSink};
use crate::agent::evidence::{stable_digest, EvidenceRecord};
use crate::agent::grounding::GroundingLedger;
use crate::agent::live_runs::{LiveRun, LiveRunHandle};
use crate::agent::pinned_constraints::{ConstraintSource, PinnedConstraints};
use crate::agent::run_queue::AgentRunQueue;
use crate::agent::simple_loop::{completion_event, RunOutcome, SimpleLoop};
use crate::agent::simple_loop_context::SimpleLoopExtensionContext;
use crate::agent::tauri_approval::{AppHandleEmitter, TauriApprovalGate};
use crate::agent::tool_gate::PublicationRefusalCheck;
use crate::agent::tool_registry::{self, ToolBuildContext};
use crate::agent::tools::Tool;
use crate::agent::transcript::{RecordingChatClient, RecordingTool, RunRecorder};
use crate::agent::web_access::WebAccess;
use crate::agent::{AgentConfig, AgentRunProfile};
use crate::commands::agent::{AgentState, RunMessageQueue};
use crate::llm::{ChatClient, LlmManager};
use crate::security::sandbox::FileSandbox;
use crate::security::TrustManager;
use parking_lot::Mutex;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tauri::Manager;

/// Run a `SimpleLoop` task to completion, returning the final assistant
/// message text. Approval prompts for destructive tools are emitted as
/// Tauri events (`agent:approval_needed`) — the frontend's approval modal
/// handles these the same way it does for AgentExecutor.
///
/// `pinned_constraints` is an optional list of natural-language
/// instructions that re-inject into the system prompt every turn so they
/// survive compaction. Pass an empty Vec when none are needed.
///
/// Synchronous eval-host entry point. Production IPC uses
/// `spawn_simple_loop_task` so registration finishes before returning to IPC;
/// both paths execute the same registered run body.
#[cfg(feature = "eval-runner")]
#[allow(clippy::too_many_arguments)]
pub async fn run_simple_loop_task(
    session_id: String,
    prompt: String,
    config: AgentConfig,
    pinned_constraints: Vec<String>,
    app: tauri::AppHandle,
    agent_state: Arc<AgentState>,
    trust_manager: Arc<Mutex<TrustManager>>,
    profile: AgentRunProfile,
) -> Result<String, String> {
    // One identity for everything this run owns: the canonical document
    // servers namespace their handles by it and oversized tool results are
    // stored under it, so a newer run on the same session shares neither.
    let run_id = config
        .conversation_run_id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let run = RunRegistration::register(&agent_state, &session_id, run_id, &config, profile);
    run_registered_task(
        session_id,
        prompt,
        config,
        pinned_constraints,
        app,
        agent_state,
        trust_manager,
        profile,
        run,
    )
    .await
}

/// Register before returning to IPC; Stop can never miss a spawned run.
#[allow(clippy::too_many_arguments)]
pub fn spawn_simple_loop_task(
    session_id: String,
    prompt: String,
    config: AgentConfig,
    pinned_constraints: Vec<String>,
    app: tauri::AppHandle,
    agent_state: Arc<AgentState>,
    trust_manager: Arc<Mutex<TrustManager>>,
    profile: AgentRunProfile,
) {
    let run_id = config
        .conversation_run_id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let run = RunRegistration::register(&agent_state, &session_id, run_id, &config, profile);
    tokio::spawn(async move {
        let _ = run_registered_task(
            session_id,
            prompt,
            config,
            pinned_constraints,
            app,
            agent_state,
            trust_manager,
            profile,
            run,
        )
        .await;
    });
}

#[allow(clippy::too_many_arguments)]
async fn run_registered_task(
    session_id: String,
    prompt: String,
    config: AgentConfig,
    pinned_constraints: Vec<String>,
    app: tauri::AppHandle,
    agent_state: Arc<AgentState>,
    trust_manager: Arc<Mutex<TrustManager>>,
    profile: AgentRunProfile,
    run: RunRegistration,
) -> Result<String, String> {
    // Keep warm provider connections across runs. Capability discoveries stay
    // run-local so changed gateways or account settings are probed afresh.
    let llm = Arc::new(app.state::<Arc<Mutex<LlmManager>>>().lock().clone_for_run());

    // Built here, not in the run body, so a run that fails before its loop
    // exists still reaches the frontend through the same sink.
    let event_sink = run_event_sink(&app, &config);

    let body = run_body(
        prompt,
        config.clone(),
        pinned_constraints,
        app.clone(),
        llm,
        trust_manager,
        &run,
        event_sink.clone(),
        profile,
    );
    let result = end_run(
        body,
        |completed| super::run_copy::settle(&app, &config, completed),
        &config,
        &session_id,
        event_sink.as_ref(),
        &|thread_id, run_id| {
            crate::commands::conversation::emit_conversation_projection_changed(
                &app,
                thread_id,
                Some(run_id),
                Some("run.finished"),
                None,
            )
        },
    )
    .await;

    run.release(&agent_state);
    result
}

/// The run body's end, or a failure when it panicked. Called only by
/// [`end_run`], the run's one exit, so every run ends through it.
///
/// Builds that unwind (debug, `cargo test`) used to lose a panicking run
/// whole: tokio caught the panic and dropped the task, so no terminal event
/// reached the frontend, the ledger row stayed 'running' and the run's
/// registration was never released, which left the UI waiting forever and
/// the quit dialog counting a ghost. Release builds abort on a panic instead
/// (Cargo.toml), after the crash reporter's hook writes a report.
async fn unless_panicked(
    body: impl std::future::Future<Output = Result<RunAnswer, RunFailure>>,
) -> Result<RunAnswer, RunFailure> {
    use futures::FutureExt;
    std::panic::AssertUnwindSafe(body)
        .catch_unwind()
        .await
        .unwrap_or_else(|payload| {
            let detail = payload
                .downcast_ref::<&str>()
                .map(|text| text.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "no message".to_string());
            Err(RunFailure::from(format!(
                "GlassWork hit an internal error and ended this run: {detail}. To report it, \
                 attach its crash report from Settings > Feedback > Crash reports."
            )))
        })
}

/// What one run registers under its session id, kept so the run's end
/// removes exactly its own entries.
///
/// Every surface reuses one session id across runs (a Workroom thread id,
/// `workmate-run:<id>`, `general-chat:<id>`), and a stopped run can outlive
/// its stop signal by a whole model round-trip (the cancel flag is polled at
/// iteration boundaries), so a newer run may already have registered fresh
/// entries under the same key. Blindly removing by key once severed the NEW
/// run's approval channel, and every later Approve click failed.
struct RunRegistration {
    session_id: String,
    run_id: String,
    cancel_flag: Arc<AtomicBool>,
    queue: Arc<RunMessageQueue>,
    /// The run's record, which holds its approval card.
    live: LiveRunHandle,
}

impl RunRegistration {
    /// Register a starting run's cancel flag, message queue and live record,
    /// so `agent_stop`, the queue commands and `agent_approve` reach it by
    /// session id.
    fn register(
        state: &AgentState,
        session_id: &str,
        run_id: String,
        config: &AgentConfig,
        profile: AgentRunProfile,
    ) -> Self {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        state
            .cancel_flags
            .lock()
            .insert(session_id.to_string(), cancel_flag.clone());
        let queue = state.register_run_queue(session_id);
        // Last: the page may act on a run as soon as the record names it.
        let live = state.live_runs.start(
            LiveRun::starting(session_id, &run_id, config, profile),
            cancel_flag.clone(),
        );
        Self {
            session_id: session_id.to_string(),
            run_id,
            cancel_flag,
            queue,
            live,
        }
    }

    /// The run is over, on whichever path: remove the entries it registered,
    /// leaving any newer run's alone, and delete the oversized results it
    /// stored. Messages still in its queue never reached the loop and go
    /// with it: the frontend's queue chips hold their text and return it
    /// to the composer.
    fn release(self, state: &AgentState) {
        // First: whoever waits for the flag to go finds the record gone too.
        self.live.end();
        {
            let mut flags = state.cancel_flags.lock();
            if flags
                .get(&self.session_id)
                .is_some_and(|flag| Arc::ptr_eq(flag, &self.cancel_flag))
            {
                flags.remove(&self.session_id);
            }
        }
        state.remove_owned_run_queue(&self.session_id, &self.queue);

        // Nothing can read a finished run's handles. Best-effort; the
        // startup sweep is the backstop for crashed runs.
        let Some(root) = crate::storage::tool_result_handles::payload_root() else {
            return;
        };
        match crate::storage::tool_result_handles::delete_for_run(&root, &self.run_id) {
            Ok(deleted) if deleted > 0 => {
                tracing::info!(
                    "Cleaned {deleted} tool-result handle(s) for finished run {}",
                    self.run_id
                );
            }
            Ok(_) => {}
            Err(error) => {
                tracing::debug!(
                    "Tool-result handle cleanup skipped for run {}: {error}",
                    self.run_id
                );
            }
        }
    }
}

/// The sink every event of one run goes through: Tauri, plus the run's
/// ledger trace when the run is ledger-backed.
fn run_event_sink(app: &tauri::AppHandle, config: &AgentConfig) -> Arc<dyn EventSink> {
    use crate::agent::tauri_approval::EventEmitter;
    let emitter: Arc<dyn EventEmitter> = Arc::new(AppHandleEmitter::new(app.clone()));
    let tauri_sink = Arc::new(TauriEventSink::new(emitter)) as Arc<dyn EventSink>;
    #[cfg(feature = "eval-runner")]
    let tauri_sink = crate::desktop_eval::decorate(tauri_sink);
    match (
        config.conversation_thread_id.clone(),
        config.conversation_run_id.clone(),
    ) {
        (Some(thread_id), Some(run_id)) => {
            Arc::new(LedgerEventSink::new(tauri_sink, thread_id, run_id)) as Arc<dyn EventSink>
        }
        _ => tauri_sink,
    }
}

/// A run's answer, persisted before `agent:done` announces it.
struct RunAnswer {
    content: String,
    assistant_message_id: Option<String>,
}

/// How a run ended without an answer.
///
/// `status` and `error_code` come from the `RunOutcome` variant, not from
/// the message: the loop knows whether it was stopped, capped, or broken.
struct RunFailure {
    message: String,
    status: &'static str,
    error_code: Option<&'static str>,
}

impl From<String> for RunFailure {
    /// A failure setting the run up, before its loop ran, is a failed run —
    /// classified exactly as the loop's own `Failed` outcome is.
    fn from(message: String) -> Self {
        let failed = RunOutcome::Failed {
            message: String::new(),
        };
        Self {
            message,
            status: failed.terminal_status(),
            error_code: failed.error_code(),
        }
    }
}

/// The one place a run ends on the host. It drives the run's `body` and
/// every exit of the run path comes through here exactly once — an answer,
/// a failure inside the loop, a failure setting the run up before
/// SimpleLoop existed, or a panic — so the frontend always gets its single
/// terminal event and an unanswered ledger run is always finished. The
/// caller releases the run's registration once this returns.
///
/// `settle` runs first, told whether the run completed: the page reads what
/// it recorded when the terminal event arrives.
///
/// A setup failure used to return early, before this was reached: its ledger
/// row stayed 'running', no terminal event left the backend, and the thread
/// refused every new send as `run_in_flight` until the app restarted.
async fn end_run<S: std::future::Future<Output = ()>>(
    body: impl std::future::Future<Output = Result<RunAnswer, RunFailure>>,
    settle: impl FnOnce(bool) -> S,
    config: &AgentConfig,
    session_id: &str,
    event_sink: &dyn EventSink,
    announce_ledger_finished: &(dyn Fn(&str, &str) + Sync),
) -> Result<String, String> {
    let ended = unless_panicked(body).await;
    settle(ended.is_ok()).await;
    match ended {
        Ok(answer) => {
            event_sink
                .emit(completion_event(
                    session_id.to_string(),
                    answer.content.clone(),
                    true,
                    answer.assistant_message_id,
                    None,
                ))
                .await;
            Ok(answer.content)
        }
        Err(failure) => {
            event_sink.flush().await;
            // Not left to the frontend: its agent:error listener is mounted
            // only while the Workroom panel is, and a missed event strands
            // the run row 'running', which pins a zombie "Working" lane
            // whose Stop button no longer does anything. finish_run is
            // idempotent, so the frontend finishing it too is safe.
            if let Some((thread_id, run_id)) = finish_ledger_run_after_failure(config, &failure) {
                announce_ledger_finished(thread_id, run_id);
            }
            event_sink
                .emit(completion_event(
                    session_id.to_string(),
                    failure.message.clone(),
                    false,
                    None,
                    failure.error_code,
                ))
                .await;
            Err(failure.message)
        }
    }
}

/// The run body: set the run up, run SimpleLoop, persist what it produced.
/// It announces nothing itself — every return, the `?` exits included, goes
/// to `end_run`.
#[allow(clippy::too_many_arguments)]
async fn run_body(
    prompt: String,
    mut config: AgentConfig,
    pinned_constraints: Vec<String>,
    app: tauri::AppHandle,
    llm: Arc<LlmManager>,
    trust_manager: Arc<Mutex<TrustManager>>,
    run: &RunRegistration,
    event_sink: Arc<dyn EventSink>,
    profile: AgentRunProfile,
) -> Result<RunAnswer, RunFailure> {
    let session_id = run.session_id.clone();
    let cancel_flag = run.cancel_flag.clone();
    let run_id = run.run_id.clone();
    let original_prompt = prompt.clone();
    // Read the same persisted default for every surface, including Workbench.
    // Unknown settings must not silently start a run without an allowance.
    let agent_settings = crate::storage::settings::get_settings(&app)
        .await
        .map_err(|error| RunFailure {
            message: format!(
                "Cannot start the run because saved agent settings could not be read: {error}"
            ),
            status: "failed",
            error_code: Some("agent_settings_unavailable"),
        })?
        .agent;
    let project_full_access = config
        .project_id
        .as_deref()
        .and_then(|id| crate::storage::projects::get_project(id).ok().flatten())
        .is_some_and(|project| project.permission_level == "full_access");
    config.apply_ask_before_acting(agent_settings.ask_before_acting, project_full_access);
    config.reasoning_effort = agent_settings.reasoning_effort(&config.provider_type, &config.model);
    // One allowance survives followups, compaction and concurrent requests.
    // This sidecar belongs to the disposable app identity in host evaluations.
    let prior_task_activity = if let Some(thread) = config.conversation_thread_id.as_deref() {
        crate::conversation::store::list_thread_runs(thread)
            .map_err(|error| error.to_string())?
            .iter()
            .any(|previous| Some(previous.id.as_str()) != config.conversation_run_id.as_deref())
    } else {
        !crate::storage::agent_session_history::load_history(&session_id)
            .map_err(|error| error.to_string())?
            .is_empty()
    };
    let budget_scope = crate::spending::SpendingScope::for_task(
        app.path()
            .app_data_dir()
            .map_err(|error| error.to_string())?
            .join("run-spending.sqlite3"),
        crate::spending::SpendingScope::identity(
            config.conversation_thread_id.as_deref(),
            &session_id,
        ),
        config.max_budget_usd,
        agent_settings.max_budget_usd,
        !prior_task_activity,
    )
    .map_err(|error| RunFailure {
        message: error.to_string(),
        status: "failed",
        error_code: Some("budget_admission_denied"),
    })?;

    // Downstream tool/background work inherits an existing allowance even
    // when a continuation omitted the original configuration field.
    if let Some(scope) = budget_scope.as_ref() {
        config.max_budget_usd = Some(
            scope
                .snapshot()
                .map_err(|error| error.to_string())?
                .limit_nano as f64
                / 1e9,
        );
    }

    // Reject unsupported bounded routes before credentials, tools or model
    // work are prepared. The same contract is rechecked at every request.
    if let Some(scope) = budget_scope.as_ref() {
        if let Err(error) =
            crate::llm::budgeted::BudgetedChatClient::new(llm.as_ref(), scope.clone())
                .validate_target(crate::llm::ModelTarget::new(
                    &config.provider_type,
                    &config.model,
                    None,
                    config.base_url.as_deref(),
                ))
        {
            let message = format!("Run incomplete: bounded task was not started. {error}");
            let snapshot = scope.snapshot().map_err(|error| error.to_string())?;
            event_sink.emit(AgentEvent::Progress {
                session_id: session_id.clone(), phase: "spending_allowance".into(), iteration: 0,
                content: format!("Conversation allowance ${:.9}; available ${:.9}. No model or tool request was sent. Continuation retains this allowance.", snapshot.limit_nano as f64 / 1e9, snapshot.remaining_nano() as f64 / 1e9),
            }).await;
            persist_interrupted_response(
                &app,
                &config,
                &message,
                "failed",
                Some("budget_admission_denied"),
                serde_json::json!({"incomplete":true,"reason":"budget_admission_denied","spending":snapshot}),
                Vec::new(),
            );
            return Err(RunFailure {
                message,
                status: "failed",
                error_code: Some("budget_admission_denied"),
            });
        }
    }

    // The webview never holds a stored key (`has_api_key`), so the run reads
    // its own credential.
    if config.api_key.is_none() {
        config.api_key = crate::commands::settings::stored_provider_key(&config.provider_type)
            .map_err(|error| {
                format!(
                    "Could not read the {} API key: {error}",
                    config.provider_type
                )
            })?;
    }

    // Pinned constraints. Anything the user pinned at session start is
    // re-injected every turn so it survives compaction.
    let mut pc = PinnedConstraints::new();
    for body in pinned_constraints {
        pc.pin(ConstraintSource::User, body);
    }

    // Workspace: use the configured working directory if set, otherwise a
    // session-scoped subdirectory under the user's data dir. Per-task
    // isolation prevents one run's edits from polluting another.
    let workspace = resolve_workspace(&config, &session_id)?;
    let workspace_cwd = workspace.to_string_lossy().into_owned();
    config.working_directory = Some(workspace_cwd.clone());

    // One sandbox per RUN, not per process.
    //
    // The shared `Arc<Mutex<FileSandbox>>` used to be app-managed state and
    // this line was `add_allowed_dir`, which only ever pushed. Every project
    // opened since launch therefore stayed writable for every later run, so
    // a run scoped to project B could still write anywhere under project A —
    // the exact opposite of the isolation the comment above promises.
    let sandbox = Arc::new(Mutex::new(run_sandbox(
        &workspace,
        &config,
        app.path().resource_dir().ok(),
    )));

    let gr_book_project_id = config.project_id.clone();
    // Context compaction follows the same settings snapshot as admission.
    let context_compaction_enabled = agent_settings.context_compaction;
    let extension_context = SimpleLoopExtensionContext::load(
        session_id.clone(),
        gr_book_project_id.clone(),
        profile,
        context_compaction_enabled,
    );

    extension_context.add_memory_context(&mut pc);

    extension_context.record_started(&original_prompt, &config);

    // Resolve the profile boundary before initializing optional integrations.
    let tool_names = tool_registry::tool_names_for_run(&config, profile);
    if tool_names.iter().any(|name| name == "connector_call") {
        let connectors = app
            .state::<Arc<crate::mcp::ConnectorManager>>()
            .inner()
            .clone();
        connectors.ensure_enabled_connected().await;
    }

    // Tools are built exclusively through the registry so frontend product
    // lists, prompts, and SimpleLoop stay in sync.
    let web_access = Arc::new(WebAccess::resolve(profile, gr_book_project_id.clone()));
    // Created unconditionally: recording retrieval is harmless bookkeeping
    // on every profile; the loop only enforces it for Grounded Research.
    let grounding = Arc::new(Mutex::new(GroundingLedger::default()));
    // Agent publishers re-judge every version name they allocate with the
    // same policy the loop's gate applies, built from the same run inputs.
    let publications = Arc::new(PublicationRefusalCheck::new(
        config.clone(),
        session_id.clone(),
        trust_manager.clone(),
        sandbox.clone(),
    ));
    // One run id for every canonical document server: their handles are
    // namespaced by it and their audit rows agree.
    let docx_server = crate::agent::glass_docx_tools::server(
        sandbox.clone(),
        Some(workspace_cwd.clone()),
        session_id.clone(),
        run_id.clone(),
        publications.clone(),
    );
    let slides_server = crate::agent::glass_slides_tools::server(
        sandbox.clone(),
        Some(workspace_cwd.clone()),
        session_id.clone(),
        run_id.clone(),
        publications.clone(),
    );
    let pdf_server = crate::agent::glass_pdf_tools::server(
        sandbox.clone(),
        Some(workspace_cwd.clone()),
        session_id.clone(),
        run_id.clone(),
        publications.clone(),
        &cancel_flag,
    );
    let ctx = ToolBuildContext {
        docx_server: &docx_server,
        slides_server: &slides_server,
        pdf_server: &pdf_server,
        publications: &publications,
        sandbox: &sandbox,
        working_directory: Some(workspace_cwd.clone()),
        available_tool_names: &tool_names,
        app: &app,
        session_id: &session_id,
        run_id: &run_id,
        project_id: gr_book_project_id.clone(),
        profile,
        context_window_tokens: config.context_window_tokens.or_else(|| {
            crate::agent::context_window::context_window_tokens(
                &config.provider_type,
                &config.model,
            )
        }),
        web_access: &web_access,
        cancel_flag: &cancel_flag,
        grounding: &grounding,
        parent_config: Some(&config),
        depth: config.subagent_depth.unwrap_or(0),
    };
    let tools = build_tools(&tool_names, &ctx);

    // The gate emits approval requests to the same Tauri channel the run's
    // event sink uses.
    let gate: Arc<dyn ApprovalGate> = Arc::new(TauriApprovalGate::new(
        Arc::new(AppHandleEmitter::new(app.clone())),
        run.live.clone(),
    ));

    // Repo context splits in two: instruction-file rules go into the
    // system prompt (re-injected every turn so they survive compaction),
    // while the workspace context stays on the user task message.
    // Profiles opt in explicitly. Grounded Research uses its GR book, while
    // project-independent Chat must not inherit local repository context.
    let (run_prompt, repo_rules) = if profile.uses_repo_context() {
        let mut repo_context = crate::agent::repo_context::load_repo_context_for_task(
            Some(&workspace_cwd),
            &original_prompt,
        );
        let rules = crate::agent::repo_context::rules_only_prompt(&repo_context);
        repo_context.prompt =
            crate::agent::repo_context::render_context_without_instructions(&repo_context);
        (
            crate::agent::repo_context::attach_context_to_task(&prompt, &repo_context),
            (!rules.is_empty()).then_some(rules),
        )
    } else {
        (prompt, None)
    };

    // Transcript recording (agent/transcript.rs) — off unless a developer
    // set GLASSWORK_RECORD_TRANSCRIPT to a scenario directory. When it is
    // on, decorators ride the run: one over the chat client for the model's
    // replies, one over each tool for the result and permission contract it
    // produced. Everything else about the run is unchanged, which is the
    // point — a cassette must record the run the app really performs.
    let recorder = RunRecorder::from_env(
        profile,
        session_id.as_str(),
        run_prompt.as_str(),
        config.clone(),
        pc.clone(),
        repo_rules.clone(),
        // Taken from the BUILT tools rather than the registry's specs, so a
        // cassette carries the categories and parameter schemas the run
        // really used — what a replayed permission decision depends on.
        tools.iter().map(|tool| tool.manifest_entry()).collect(),
    );
    let tools = match recorder.as_ref() {
        Some(recorder) => RecordingTool::wrap_all(tools, recorder.clone()),
        None => tools,
    };
    // One wrap, before BOTH consumers: the loop and the compaction
    // summariser share this client, and wrapping only the loop would leave
    // the summariser's traffic out of the recording.
    let base_chat: Arc<dyn ChatClient> = match budget_scope.as_ref() {
        Some(scope) => Arc::new(crate::llm::budgeted::BudgetedChatClient::new(
            llm.as_ref(),
            scope.clone(),
        )),
        None => llm.clone() as Arc<dyn ChatClient>,
    };
    let chat: Arc<dyn ChatClient> = match recorder.as_ref() {
        Some(recorder) => Arc::new(RecordingChatClient::new(base_chat, recorder.clone())),
        None => base_chat,
    };

    // Build the loop.
    let mut builder = SimpleLoop::builder()
        .llm(chat.clone())
        .config(config.clone())
        .session_id(session_id.clone())
        .tools(tools)
        .constraints(pc)
        .approval_gate(gate)
        .event_sink(event_sink.clone())
        .run_queue(run.queue.clone() as Arc<dyn AgentRunQueue>)
        .run_id(run_id)
        .trust_manager(trust_manager)
        .sandbox(sandbox.clone())
        .publications(publications.clone())
        .bash_rules(config.active_bash_allowlist())
        .profile(profile)
        .grounding(grounding.clone())
        .work_tree_enabled(extension_context.work_tree_enabled())
        .repo_rules(repo_rules)
        .cancel_flag(cancel_flag);
    if let Some(strategy) = extension_context.compaction_strategy(chat.clone(), config.clone()) {
        builder = builder.compaction(strategy);
    }
    let mut loop_ = builder
        .build()
        .map_err(|e| format!("failed to build SimpleLoop: {e}"))?;

    // Ledger-backed Workroom runs receive canonical context snapshots in the
    // prompt. Older entry points still resume SimpleLoop's legacy transcript.
    let ledger_backed_run =
        config.conversation_thread_id.is_some() && config.conversation_run_id.is_some();
    if !ledger_backed_run {
        if let Ok(prior) = crate::storage::agent_session_history::load_history(&session_id) {
            if !prior.is_empty() {
                let resumable_history: Vec<_> = prior
                    .into_iter()
                    .filter(|m| {
                        !matches!(m.role, crate::llm::MessageRole::System)
                            || crate::agent::compactor::is_compaction_summary(m)
                    })
                    .collect();
                loop_.set_history(resumable_history);
            }
        }
    }

    let outcome = loop_.run(run_prompt).await;
    if let Some(scope) = budget_scope.as_ref() {
        if let Ok(snapshot) = scope.snapshot() {
            event_sink.emit(AgentEvent::Progress {session_id:session_id.clone(),phase:"spending_allowance".into(),iteration:0,content:format!("Conversation allowance ${:.9}: conservative settled usage ${:.9}, uncertain reservations ${:.9}, available ${:.9}. Continuation shares this allowance.",snapshot.limit_nano as f64/1e9,snapshot.settled_nano as f64/1e9,snapshot.reserved_nano as f64/1e9,snapshot.remaining_nano() as f64/1e9)}).await;
        }
    }

    event_sink.flush().await;

    // Read the classification off the VARIANT before splitting into the
    // host's two paths. This used to be recovered by grepping the error text
    // for "Run stopped by user" — a sentence produced in one module and
    // pattern-matched in three others, so rewording it silently reclassified
    // every user stop as a failure.
    let mut handoff_metadata = outcome.handoff_metadata();
    if let (Some(metadata), Some(scope)) = (&mut handoff_metadata, budget_scope.as_ref()) {
        if let Ok(snapshot) = scope.snapshot() {
            metadata["spending"] = serde_json::json!(snapshot);
        }
    }
    let terminal_status = outcome.terminal_status();
    let terminal_error_code = outcome.error_code();
    let result = outcome
        .into_result()
        .map_err(|e| format!("SimpleLoop run failed: {e}"));

    // Write the cassette on every exit, success or failure: a run that
    // ended badly is exactly the one worth replaying.
    if let Some(recorder) = recorder.as_ref() {
        match recorder.finish() {
            Ok(path) => tracing::info!("recorded run transcript to {}", path.display()),
            Err(error) => tracing::warn!("could not record run transcript: {error}"),
        }
    }

    // Legacy entry points still resume through SimpleLoop's transcript.
    // Ledger-backed Workroom runs persist through the conversation service.
    if !ledger_backed_run {
        if let Err(e) =
            crate::storage::agent_session_history::save_history(&session_id, loop_.history())
        {
            tracing::warn!(
                target: "simple_loop",
                "failed to persist session history for {session_id}: {e}"
            );
        }
    }

    match result {
        Ok(content) => {
            extension_context.record_completed(&content);
            extension_context.remember_completed_task(&original_prompt, &content);
            let assistant_message_id = if ledger_backed_run {
                let mut resolved_citations = loop_.resolved_citations();
                resolved_citations.extend(anchor_evidence_records(&loop_.resolved_anchors()));
                let id = persist_final_answer(&app, &config, &content, &resolved_citations);
                persist_run_file_outputs(&app, &config, &session_id, &sandbox, None).await;
                id
            } else {
                None
            };
            Ok(RunAnswer {
                content,
                assistant_message_id,
            })
        }
        Err(error) => {
            // Retain real side effects before persisting the terminal response.
            // A failed export can leave a valuable working workbook, including
            // edits to an imported source whose original bytes still exist.
            let mut content = error
                .strip_prefix("SimpleLoop run failed: ")
                .unwrap_or(&error)
                .to_string();
            if !content.starts_with("Run incomplete:") {
                content = format!("Run incomplete: execution stopped before a final response could be completed.\n\nReason: {content}\n\nRequested work is not confirmed complete. Review the retained outputs and run trace before continuing.");
            }
            if let Some(notice) = salvage_run_workbooks(&app, &config, &loop_) {
                content.push_str("\n\n");
                content.push_str(&notice);
            }
            let error = if ledger_backed_run {
                persist_run_file_outputs(
                    &app,
                    &config,
                    &session_id,
                    &sandbox,
                    handoff_metadata.as_ref(),
                )
                .await;
                let mut citations = loop_.resolved_citations();
                citations.extend(anchor_evidence_records(&loop_.resolved_anchors()));
                persist_interrupted_response(
                    &app,
                    &config,
                    &content,
                    terminal_status,
                    terminal_error_code,
                    handoff_metadata.clone().unwrap_or_default(),
                    citations,
                );
                // Live failures and restored transcript messages must retain the
                // same actionable handoff, including the reason and safe continuation.
                crate::llm::redact::redact_text(&content)
            } else {
                content
            };
            extension_context.record_failed(&error);
            Err(RunFailure {
                message: error,
                status: terminal_status,
                error_code: terminal_error_code,
            })
        }
    }
}

/// Store a partial response and its explicit failure reason atomically.
fn persist_interrupted_response(
    app: &tauri::AppHandle,
    config: &AgentConfig,
    content: &str,
    status: &str,
    code: Option<&str>,
    metadata: serde_json::Value,
    citations: Vec<EvidenceRecord>,
) -> bool {
    use crate::conversation::store;
    let (Some(thread_id), Some(run_id)) = (
        config.conversation_thread_id.as_deref(),
        config.conversation_run_id.as_deref(),
    ) else {
        return false;
    };
    let content = crate::llm::redact::redact_text(content);
    match store::persist_run_terminal(store::PersistRunTerminalInput {
        run_id: run_id.to_string(),
        status: status.into(),
        message: Some(store::TerminalAssistantMessage {
            content: content.clone(),
            metadata,
        }),
        citations,
        error_code: code.map(str::to_string),
        error_message: Some(content.split("\n\n---").next().unwrap_or(&content).into()),
    }) {
        Ok(_) => {
            crate::commands::conversation::emit_conversation_projection_changed(
                app,
                thread_id,
                Some(run_id),
                Some("run.finished"),
                None,
            );
            true
        }
        Err(error) => {
            tracing::warn!(target: "simple_loop", "failed to persist limit handoff for {run_id}: {error}");
            false
        }
    }
}

/// Record every workbook this failed run built but never exported as a run
/// output, and return the sentence naming it for the failure message.
///
/// Deliberately writes no workbook file: the user decides whether a run that
/// died mid-flight should land on disk. This only makes the handle findable
/// — the output row carries the model id an export needs.
fn salvage_run_workbooks(
    app: &tauri::AppHandle,
    config: &AgentConfig,
    loop_: &SimpleLoop,
) -> Option<String> {
    let pending = loop_.unexported_workbook_ids();
    let salvaged = crate::agent::salvage::unexported_workbooks(&pending);
    if salvaged.is_empty() {
        return None;
    }
    crate::agent::salvage::persist_workbook_outputs(
        config,
        &pending,
        &std::collections::HashMap::new(),
    );
    if let Some(thread) = config.conversation_thread_id.as_deref() {
        crate::commands::conversation::emit_conversation_projection_changed(
            app,
            thread,
            config.conversation_run_id.as_deref(),
            Some("output.changed"),
            None,
        );
    }
    crate::agent::salvage::salvage_notice(&salvaged)
}

fn anchor_evidence_records(anchors: &[serde_json::Value]) -> Vec<EvidenceRecord> {
    let mut seen = HashSet::new();
    anchors
        .iter()
        .filter_map(|anchor| {
            // Null when the reference fits no single workbook. Saving that dead
            // chip too keeps a reopened chat from resolving it another way.
            let model_id = anchor.get("modelId").and_then(serde_json::Value::as_str);
            let reference = anchor.get("reference")?.as_str()?;
            let kind = anchor.get("kind")?.as_str()?;
            if !seen.insert((
                kind.to_ascii_lowercase(),
                reference.to_ascii_uppercase(),
            )) {
                return None;
            }
            let metadata = serde_json::json!({
                "anchorSurface": true,
                "anchorKind": kind,
                "anchorRef": reference,
                "role": anchor.get("role").cloned().unwrap_or(serde_json::Value::String("ghost".into())),
                "liveValueSnapshot": anchor.get("displayValue").cloned().unwrap_or(serde_json::Value::Null),
                "formula": anchor.get("formula").cloned().unwrap_or(serde_json::Value::Null),
                "modelId": model_id,
                "sourcePath": anchor.get("sourcePath").cloned().unwrap_or(serde_json::Value::Null),
                "sheetName": anchor.get("sheetName").cloned().unwrap_or(serde_json::Value::Null),
                "cellRef": anchor.get("cellRef").cloned().unwrap_or(serde_json::Value::Null),
                "rangeRef": anchor.get("rangeRef").cloned().unwrap_or(serde_json::Value::Null),
                "alive": anchor.get("alive").cloned().unwrap_or(serde_json::Value::Bool(false)),
                "sourceId": anchor.get("sourceId").cloned().unwrap_or(serde_json::Value::Null),
                "assumption": anchor.get("assumption").cloned().unwrap_or(serde_json::Value::Null),
            });
            let mut evidence = EvidenceRecord::captured(
                "spreadsheet",
                format!("Workbook reference {reference}"),
                format!(
                    "glasswork://spreadsheet/{}",
                    model_id.unwrap_or("unresolved")
                ),
                reference,
                Some(reference),
                metadata,
            )?;
            // A cell chip and a value chip intentionally share one workbook
            // reference, but they are distinct answer controls. EvidenceRecord's
            // base identity is passage-derived, so include the anchor kind in
            // the persistence identity or the second citation collides and
            // rolls the atomic final-answer save back.
            evidence.id = format!(
                "{}_{}",
                evidence.id,
                stable_digest(&format!("{kind}:{}", reference.to_ascii_uppercase()))
            );
            evidence.anchor_kind = Some("spreadsheet_cell".to_string());
            evidence.anchor_label = Some(reference.to_string());
            Some(evidence)
        })
        .collect()
}

/// Finish the ledger run of a run that ended without an answer, returning
/// its thread and run ids for the caller to announce. `None` for a run with
/// no ledger row, or when the store refused (logged).
///
/// `status` and `error_code` come from the `RunOutcome` variant, not from the
/// message: the host used to throw that away and rebuild it by reading
/// prose, and `error_code` was always `None`, so nothing downstream could
/// tell a stop from a crash without parsing the text either.
fn finish_ledger_run_after_failure<'a>(
    config: &'a AgentConfig,
    failure: &RunFailure,
) -> Option<(&'a str, &'a str)> {
    use crate::conversation::store;

    let (Some(thread_id), Some(run_id)) = (
        config.conversation_thread_id.as_deref(),
        config.conversation_run_id.as_deref(),
    ) else {
        return None;
    };
    match store::finish_run(store::FinishRunInput {
        run_id: run_id.to_string(),
        status: failure.status.to_string(),
        assistant_message_id: None,
        error_code: failure.error_code.map(str::to_string),
        error_message: (failure.status == "failed").then(|| failure.message.clone()),
        finished_at: None,
    }) {
        Ok(_) => Some((thread_id, run_id)),
        Err(store_error) => {
            tracing::warn!(
                target: "simple_loop",
                "failed to finish ledger run {run_id} after error: {store_error}"
            );
            None
        }
    }
}

/// Persist the final assistant message and finish the conversation run for
/// ledger-backed runs. Runs before the `Done` event is emitted so the
/// frontend can rely on the answer surviving a missed event or a reload.
/// Failures are logged, never fatal — the run result still returns.
fn persist_final_answer(
    app: &tauri::AppHandle,
    config: &AgentConfig,
    content: &str,
    citations: &[EvidenceRecord],
) -> Option<String> {
    use crate::conversation::store;

    let thread_id = config.conversation_thread_id.as_deref()?;
    let run_id = config.conversation_run_id.as_deref()?;
    let persisted = match store::persist_final_answer(thread_id, run_id, content, citations) {
        Ok(persisted) => persisted,
        Err(error) => {
            tracing::warn!(
                target: "simple_loop",
                "failed to persist final assistant message for run {run_id}: {error}"
            );
            return None;
        }
    };
    crate::commands::conversation::emit_conversation_projection_changed(
        app,
        &persisted.thread_id,
        Some(run_id),
        Some("message.appended"),
        None,
    );
    if persisted.citations_persisted {
        crate::commands::conversation::emit_conversation_projection_changed(
            app,
            &persisted.thread_id,
            Some(run_id),
            Some("citation.added"),
            None,
        );
    }
    crate::commands::conversation::emit_conversation_projection_changed(
        app,
        &persisted.thread_id,
        Some(&persisted.run_id),
        Some("run.finished"),
        None,
    );
    Some(persisted.message_id)
}

/// Authored prose formats surfaced as document outputs when a run changes them.
/// Source, config, data, and log files remain available through run evidence and diffs.
const RUN_FILE_OUTPUT_MAX_FILES: usize = crate::conversation::file_outputs::MAX_FILES;

fn is_run_file_document_output(path: &Path) -> bool {
    crate::conversation::file_outputs::is_document(path)
}
const RUN_FILE_OUTPUT_MAX_BYTES: usize = crate::conversation::file_outputs::MAX_BYTES;

/// Surface the text files a ledger-backed run created or modified
/// as `document` thread outputs. Finalizes the same run/path snapshots
/// committed with side effects, without a workspace rescan. Explicitly
/// presented outputs retain their own contents and identity.
/// Failures are logged, never fatal — same contract as `persist_final_answer`.
async fn persist_run_file_outputs(
    app: &tauri::AppHandle,
    config: &AgentConfig,
    session_id: &str,
    sandbox: &Arc<Mutex<FileSandbox>>,
    incomplete: Option<&serde_json::Value>,
) {
    use crate::agent::text_read::read_text_capped;
    use crate::conversation::store;
    use crate::security::sandbox::{AccessDecision, FileOperation};

    let (Some(thread_id), Some(run_id)) = (
        config.conversation_thread_id.as_deref(),
        config.conversation_run_id.as_deref(),
    ) else {
        return;
    };
    let changes = match crate::storage::file_changes::get_changes_for_session(session_id) {
        Ok(changes) => changes,
        Err(error) => {
            tracing::warn!(
                target: "simple_loop",
                "failed to load file changes for run {run_id}: {error}"
            );
            return;
        }
    };
    let run_started_at = store::get_run(run_id)
        .ok()
        .flatten()
        .map(|run| run.started_at.timestamp());
    let existing_paths = match store::list_thread_outputs(thread_id) {
        Ok(outputs) => outputs
            .into_iter()
            .filter(|output| output.kind == "document" && output.run_id.as_deref() == Some(run_id))
            .filter_map(|output| output.path.clone().map(|path| (path, output)))
            .collect::<std::collections::HashMap<_, _>>(),
        Err(error) => {
            tracing::warn!(
                target: "simple_loop",
                "failed to list thread outputs for run {run_id}: {error}"
            );
            return;
        }
    };

    let mut seen = std::collections::HashSet::new();
    let mut created = 0_usize;
    // Newest change first; one output per path.
    for change in changes {
        if created >= RUN_FILE_OUTPUT_MAX_FILES {
            break;
        }
        if run_started_at.is_some_and(|started| change.recorded_at < started) {
            continue;
        }
        if !seen.insert(change.file_path.clone())
            || existing_paths
                .get(&change.file_path)
                .is_some_and(|output| output.content["metadata"]["source"] != "run_files")
        {
            continue;
        }
        let path = PathBuf::from(&change.file_path);
        if !is_run_file_document_output(&path) {
            continue;
        }
        // A write receipt does not grant read access: use the same current
        // sandbox decision as incremental publication, including its grants.
        if sandbox.lock().check_path(&path, FileOperation::Read) != AccessDecision::Allowed {
            continue;
        }
        let (body, truncated) = match read_text_capped(&path, RUN_FILE_OUTPUT_MAX_BYTES).await {
            Ok(read) => read,
            Err(error) => {
                tracing::debug!(
                    target: "simple_loop",
                    "skipping run file output {}: {error}",
                    path.display()
                );
                continue;
            }
        };
        let mut output = crate::conversation::file_outputs::snapshot(
            thread_id,
            run_id,
            &path,
            &body,
            incomplete.is_some(),
            incomplete,
        );
        if let Some(existing) = existing_paths.get(&change.file_path) {
            output.id = Some(existing.id.clone());
        }
        if truncated {
            output.content["metadata"]["truncated"] = serde_json::Value::Bool(true);
        }
        match store::create_thread_output(output) {
            Ok(output) => {
                crate::commands::conversation::emit_conversation_projection_changed(
                    app,
                    &output.thread_id,
                    output.run_id.as_deref(),
                    Some("output.changed"),
                    None,
                );
                created += 1;
            }
            Err(error) => {
                tracing::warn!(
                    target: "simple_loop",
                    "failed to persist run file output for {}: {error}",
                    change.file_path
                );
            }
        }
    }
}

/// Scratch workspace for runs without a configured working directory.
/// Shared with `workroom_read_text_file` so relative paths in answers from
/// no-project runs resolve to the same place the run wrote them.
pub(crate) fn session_workspace_path(session_id: &str) -> Option<PathBuf> {
    let base = dirs::data_dir().or_else(dirs::home_dir)?;
    Some(
        base.join(crate::identity::NAME)
            .join("sessions")
            .join(session_id),
    )
}

/// The run's file policy: the workspace is its one root, and what the user
/// gave it or the app owns stays readable without the outside-the-workspace
/// prompt (`run_read_grants`).
fn run_sandbox(
    workspace: &Path,
    config: &AgentConfig,
    resource_dir: Option<PathBuf>,
) -> FileSandbox {
    let mut sandbox = FileSandbox::for_workspace(vec![workspace.to_path_buf()]);
    for path in run_read_grants(config, resource_dir) {
        sandbox.grant_read(&path);
    }
    sandbox
}

/// What a run reads outside its workspace without asking: the files the
/// user gave it (composer attachments, this send's and every earlier one's
/// in the thread, and the files open in the Workbench session), the
/// project's own folders (its folder when the run works on a
/// copy, the folders added to it, and its Grounded Research sources folder,
/// which lives in app data for a project without a folder), what the app
/// ships (`resource_dir`)
/// and the tools' own temporary outputs (`utils::tool_temp_dir`). Any
/// other read outside the workspace asks first; writes outside it always
/// ask. The workspace itself, the Scratchpad project's dated folder
/// included, is the run's root and needs no grant.
fn run_read_grants(config: &AgentConfig, resource_dir: Option<PathBuf>) -> Vec<PathBuf> {
    let cwd = config.working_directory.as_deref();
    // A file attached on an earlier turn rides this run's prompt by path
    // (`conversation::context`), so it reads as freely as it did then. An
    // unreadable ledger grants nothing: those reads ask instead.
    let earlier_attachments = config
        .conversation_thread_id
        .as_deref()
        .and_then(|thread| crate::conversation::context::thread_attachment_paths(thread).ok())
        .unwrap_or_default();
    let mut grants: Vec<PathBuf> = config
        .attachments
        .iter()
        .filter_map(|attachment| attachment.path.as_deref())
        .chain(config.workbench_files.iter().map(String::as_str))
        .chain(earlier_attachments.iter().map(String::as_str))
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(|path| crate::agent::path_util::resolve_path(path, cwd))
        .collect();
    let project = config
        .project_id
        .as_deref()
        .and_then(|id| crate::storage::projects::get_project(id).ok().flatten());
    if let Some(project) = project {
        grants.extend(crate::storage::gr_files::resolve_sources_dir(&project.id).ok());
        grants.extend(
            std::iter::once(project.working_directory)
                .chain(project.additional_directories)
                .filter(|path| !path.trim().is_empty())
                .map(PathBuf::from),
        );
    }
    grants.extend(resource_dir);
    grants.push(crate::utils::tool_temp_dir());
    grants
}

/// Resolve the workspace directory for this run. Uses
/// `config.working_directory` if set; otherwise creates a session-scoped
/// workspace under the user's platform data directory.
fn resolve_workspace(config: &AgentConfig, session_id: &str) -> Result<PathBuf, String> {
    if let Some(wd) = config.working_directory.as_deref() {
        let p = PathBuf::from(wd);
        if !p.exists() {
            std::fs::create_dir_all(&p)
                .map_err(|e| format!("failed to create workspace {}: {e}", p.display()))?;
        }
        return Ok(p);
    }
    let p = session_workspace_path(session_id)
        .ok_or_else(|| "could not locate a user data directory".to_string())?;
    std::fs::create_dir_all(&p)
        .map_err(|e| format!("failed to create session workspace {}: {e}", p.display()))?;
    Ok(p)
}

fn build_tools(names: &[String], ctx: &ToolBuildContext<'_>) -> Vec<Box<dyn Tool + Send + Sync>> {
    let specs = tool_registry::all_tools();
    names
        .iter()
        .filter_map(|name| {
            specs
                .iter()
                .find(|spec| spec.name == name)
                .map(|spec| (spec.build)(ctx))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    /// POL-01 in production shape: a read outside the workspace asks first
    /// (owner decision 2026-10-16), yet what the user gave the run and what
    /// the app owns stays readable without a prompt, and writes there still
    /// ask. An arbitrary outside file, and a workspace symlink pointing at
    /// it, need approval.
    #[test]
    fn the_run_sandbox_reads_what_the_user_gave_it_and_asks_for_the_rest() {
        use crate::security::sandbox::{AccessDecision, FileOperation};
        let _ = crate::storage::db::init_with_connection(Connection::open_in_memory().unwrap());
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = |name: &str| {
            let path = root.join(name);
            std::fs::create_dir_all(&path).unwrap();
            path
        };
        // The Scratchpad project's dated folder is the workspace of a run
        // composed without a project, like any project folder.
        let workspace = dir("Desktop/GlassWork/Scratchpad/2026-10-17");
        let (project_folder, added_folder) = (dir("project"), dir("reference"));
        let (downloads, resources, elsewhere) =
            (dir("Downloads"), dir("App/Resources"), dir("elsewhere"));
        let attachment = downloads.join("brief.pdf");
        let workbench_file = downloads.join("model.xlsx");
        let saved_version = downloads.join("model_v02.xlsx");
        let secret = elsewhere.join("payroll.csv");
        for file in [&attachment, &workbench_file, &saved_version, &secret] {
            std::fs::write(file, "x").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&elsewhere, workspace.join("link_out")).unwrap();

        let project_id = format!("run-sandbox-{}", uuid::Uuid::new_v4());
        let now = chrono::Utc::now();
        crate::storage::projects::save_project(&crate::storage::projects::Project {
            id: project_id.clone(),
            name: "Run sandbox".to_string(),
            working_directory: project_folder.to_string_lossy().into_owned(),
            additional_directories: vec![added_folder.to_string_lossy().into_owned()],
            git_remote_url: None,
            pinned: false,
            sort_order: 0,
            collapsed: false,
            permission_level: "standard".to_string(),
            project_type: "workroom".to_string(),
            created_at: now,
            last_activity_at: now,
        })
        .unwrap();
        let config = AgentConfig {
            // A run on a copy works in a folder of its own, so the project's
            // folder is outside the workspace and still readable.
            working_directory: Some(workspace.to_string_lossy().into_owned()),
            project_id: Some(project_id),
            attachments: vec![crate::agent::config::ChatAttachmentPayload {
                kind: "file".to_string(),
                label: "brief.pdf".to_string(),
                mime: None,
                path: Some(attachment.to_string_lossy().into_owned()),
                data_base64: None,
            }],
            workbench_files: vec![
                workbench_file.to_string_lossy().into_owned(),
                saved_version.to_string_lossy().into_owned(),
            ],
            ..AgentConfig::default()
        };
        let sandbox = run_sandbox(&workspace, &config, Some(resources.clone()));
        let tool_preview = crate::utils::tool_temp_dir().join("glasswork-pdf-preview.png");

        for readable in [
            workspace.join("notes.md"),
            attachment.clone(),
            workbench_file.clone(),
            saved_version.clone(),
            project_folder.join("plan.md"),
            added_folder.join("rates.xlsx"),
            resources.join("pdfium/libpdfium.dylib"),
            tool_preview,
        ] {
            assert_eq!(
                sandbox.check_path(&readable, FileOperation::Read),
                AccessDecision::Allowed,
                "{readable:?} should read without asking"
            );
        }
        // Granted for reading only: saving beside the open file still asks.
        assert_eq!(
            sandbox.check_path(&downloads.join("model_v03.xlsx"), FileOperation::Write),
            AccessDecision::NeedsApproval
        );
        assert_eq!(
            sandbox.check_path(&workbench_file, FileOperation::Write),
            AccessDecision::NeedsApproval
        );
        // A file grant is that file: its neighbours still ask.
        assert_eq!(
            sandbox.check_path(&downloads.join("tax-return.pdf"), FileOperation::Read),
            AccessDecision::NeedsApproval
        );
        assert_eq!(
            sandbox.check_path(&secret, FileOperation::Read),
            AccessDecision::NeedsApproval
        );
        #[cfg(unix)]
        assert_eq!(
            sandbox.check_path(&workspace.join("link_out/payroll.csv"), FileOperation::Read),
            AccessDecision::NeedsApproval
        );
    }

    /// A file attached on an earlier turn is still the user's to give: the
    /// next run in the thread reads it without asking, as the first did,
    /// while its neighbours still ask.
    #[test]
    fn a_later_run_reads_files_attached_on_earlier_turns() {
        use crate::conversation::store;
        use crate::security::sandbox::{AccessDecision, FileOperation};
        let _ = crate::storage::db::init_with_connection(Connection::open_in_memory().unwrap());
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let (workspace, downloads) = (root.join("workspace"), root.join("Downloads"));
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&downloads).unwrap();
        let brief = downloads.join("brief.pdf");
        std::fs::write(&brief, "x").unwrap();

        let thread = store::ensure_thread(store::EnsureThreadInput {
            id: format!("thread-{}", uuid::Uuid::new_v4()),
            project_id: None,
            title: None,
            mode: None,
        })
        .unwrap();
        let send = |content: &str, metadata: serde_json::Value| {
            store::append_message(store::AppendMessageInput {
                id: None,
                thread_id: thread.id.clone(),
                project_id: None,
                parent_message_id: None,
                use_active_leaf_parent: true,
                role: "user".to_string(),
                mode: "work".to_string(),
                content: content.to_string(),
                content_format: None,
                status: None,
                source: "user".to_string(),
                created_at: None,
                run_id: None,
                retry_of_message_id: None,
                metadata,
            })
            .unwrap();
        };
        send(
            "Summarise this brief",
            serde_json::json!({ "attachments": [
                { "kind": "file", "label": "brief.pdf", "locator": brief.to_string_lossy() }
            ] }),
        );
        send("Now compare it with last year's", serde_json::json!({}));

        let config = AgentConfig {
            working_directory: Some(workspace.to_string_lossy().into_owned()),
            conversation_thread_id: Some(thread.id.clone()),
            ..AgentConfig::default()
        };
        let sandbox = run_sandbox(&workspace, &config, None);
        assert_eq!(
            sandbox.check_path(&brief, FileOperation::Read),
            AccessDecision::Allowed
        );
        assert_eq!(
            sandbox.check_path(&downloads.join("tax-return.pdf"), FileOperation::Read),
            AccessDecision::NeedsApproval
        );
        assert_eq!(
            sandbox.check_path(&brief, FileOperation::Write),
            AccessDecision::NeedsApproval
        );
    }

    #[test]
    fn run_file_outputs_include_authored_text_but_exclude_implementation_evidence() {
        for path in [
            "deliverable.md",
            "README.MARKDOWN",
            "notes.txt",
            "brief.rst",
        ] {
            assert!(is_run_file_document_output(Path::new(path)), "{path}");
        }
        for path in [
            "pdf_tools.rs",
            "app.ts",
            "view.tsx",
            "Cargo.toml",
            "package.json",
            "run.log",
            "results.csv",
        ] {
            assert!(!is_run_file_document_output(Path::new(path)), "{path}");
        }
    }

    /// Register a run the way both entry points do.
    fn register(state: &AgentState, session_id: &str, run_id: &str) -> RunRegistration {
        RunRegistration::register(
            state,
            session_id,
            run_id.to_string(),
            &AgentConfig::default(),
            AgentRunProfile::Workroom,
        )
    }

    fn shell_request(session_id: &str) -> crate::agent::approval::ApprovalRequest {
        crate::agent::approval::ApprovalRequest {
            tool_name: "inspect".into(),
            tool_input: serde_json::json!({"target":"sheet_model_outside"}),
            side_effects: "read another workbook".into(),
            category: crate::agent::types::ToolCategory::Read,
            session_id: session_id.into(),
            reason: "read another workbook".into(),
        }
    }

    /// Says when a card is on screen.
    #[derive(Default)]
    struct PendingApprovalEmitter(tokio::sync::Notify);

    #[async_trait::async_trait]
    impl crate::agent::tauri_approval::EventEmitter for PendingApprovalEmitter {
        async fn emit(&self, _event: &str, _payload: serde_json::Value) {
            self.0.notify_one();
        }
    }

    #[tokio::test]
    async fn stop_wakes_a_run_that_waits_for_approval_without_approving() {
        use crate::agent::approval::{ApprovalDecision, ApprovalGate};
        use crate::commands::agent::stop_run;
        use std::sync::atomic::Ordering;

        let state = AgentState::new();
        let run = register(&state, "session", "run");
        let cancel = run.cancel_flag.clone();
        let emitter = Arc::new(PendingApprovalEmitter::default());
        let gate = TauriApprovalGate::new(emitter.clone(), run.live.clone());
        let programs = crate::managed_programs::tests::Fixture::new();
        let (decision, ()) = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            tokio::join!(
                async {
                    let decision = gate.request_approval(shell_request("session")).await;
                    run.release(&state);
                    decision
                },
                async {
                    emitter.0.notified().await;
                    assert_eq!(state.live_runs.counts().waiting, 1);
                    // What agent_stop does; it returns once the run released.
                    stop_run(&state, &programs.manager, "session").await;
                }
            )
        })
        .await
        .expect("Stop must wake the pending gate, not wait for its five-minute timeout");
        assert!(
            matches!(decision, ApprovalDecision::InvalidResponse { reason, edited: false } if reason.contains("channel closed"))
        );
        assert!(cancel.load(Ordering::Relaxed));
        assert!(state.live_runs.snapshot().runs.is_empty());
    }

    /// An ended run takes only its own card with it: the newer run on the
    /// same session keeps its card, and an answer still reaches it.
    #[tokio::test]
    async fn approval_cleanup_preserves_a_newer_run_for_the_same_session() {
        use crate::agent::approval::{ApprovalDecision, ApprovalGate};
        use crate::agent::types::AgentApprovalDecision;

        let state = AgentState::new();
        let old = register(&state, "session", "run-old");
        let new = register(&state, "session", "run-new");
        let emitter = Arc::new(PendingApprovalEmitter::default());
        let gate = TauriApprovalGate::new(emitter.clone(), new.live.clone());
        let (decision, ()) = tokio::join!(gate.request_approval(shell_request("session")), async {
            emitter.0.notified().await;
            old.release(&state);
            let runs = state.live_runs.snapshot().runs;
            assert_eq!(runs.len(), 1);
            assert_eq!(runs[0].run_id, "run-new");
            let card = runs[0].pending_approval.as_ref().expect("its card stays");
            let answer = AgentApprovalDecision {
                request_id: card.request_id.clone(),
                approved: true,
                edited_input: None,
            };
            state.live_runs.answer("session", answer).unwrap();
        });
        assert!(matches!(
            decision,
            ApprovalDecision::Approved { edited_input: None }
        ));
        new.release(&state);
        assert!(state.live_runs.snapshot().runs.is_empty());
    }

    /// The property that replaced the fabrication: a run keyed by a runtime
    /// channel id can record file changes with no `sessions` row at all.
    ///
    /// `file_changes` used to carry `session_id REFERENCES sessions(id)`, so
    /// this insert was rejected outright and every run had to fabricate a
    /// session row first — one dressed up as a user session, which the
    /// sidebar then filtered back out by id prefix. Migration 73 removed the
    /// foreign key; the fabrication went with it.
    #[test]
    fn a_run_records_file_changes_without_any_session_row() {
        let _ = crate::storage::db::init_with_connection(Connection::open_in_memory().unwrap());
        let session_id = format!("routine-run-{}", uuid::Uuid::new_v4());

        crate::storage::file_changes::record_change(
            &session_id,
            "src/main.rs",
            "modified",
            3,
            1,
            None,
        )
        .expect("a run-scoped write needs no session row");

        let changes = crate::storage::file_changes::get_changes_for_session(&session_id)
            .expect("changes load");
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].file_path, "src/main.rs");

        // And nothing was invented on the run's behalf.
        let sessions: i64 = crate::storage::db::with_db(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM sessions WHERE id = ?1",
                [&session_id],
                |row| row.get(0),
            )?)
        })
        .expect("count sessions");
        assert_eq!(sessions, 0, "a run must not fabricate a session row");
    }

    #[test]
    fn cell_and_value_anchors_have_distinct_persistence_ids() {
        let anchors = vec![
            serde_json::json!({
                "kind": "cell",
                "reference": "tlog!C4",
                "modelId": "sheet_model_test",
            }),
            serde_json::json!({
                "kind": "val",
                "reference": "tlog!C4",
                "modelId": "sheet_model_test",
            }),
            serde_json::json!({
                "kind": "cell",
                "reference": "tlog!C4",
                "modelId": "sheet_model_test",
            }),
        ];

        let records = anchor_evidence_records(&anchors);
        assert_eq!(records.len(), 2);
        assert_ne!(records[0].id, records[1].id);
    }

    /// A reopened chat resolves an answer again only when nothing was saved
    /// for it, so a chip that fitted no single workbook is saved as dead.
    #[test]
    fn an_anchor_with_no_workbook_is_saved_as_dead() {
        let records = anchor_evidence_records(&[serde_json::json!({
            "kind": "val",
            "reference": "Model!G8",
            "modelId": null,
            "alive": false,
        })]);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].metadata["anchorSurface"], true);
        assert_eq!(records[0].metadata["alive"], false);
        assert!(records[0].metadata["modelId"].is_null());
    }

    #[derive(Default)]
    struct CapturingSink(Mutex<Vec<crate::agent::event_sink::AgentEvent>>);

    #[async_trait::async_trait]
    impl EventSink for CapturingSink {
        async fn emit(&self, event: crate::agent::event_sink::AgentEvent) {
            self.0.lock().push(event);
        }
    }

    fn start_ledger_run() -> (String, String) {
        use crate::conversation::store;
        let thread_id = format!("thread-{}", uuid::Uuid::new_v4());
        store::ensure_thread(store::EnsureThreadInput {
            id: thread_id.clone(),
            project_id: None,
            title: None,
            mode: Some("work".into()),
        })
        .unwrap();
        let message = store::append_message(store::AppendMessageInput {
            id: None,
            thread_id: thread_id.clone(),
            project_id: None,
            parent_message_id: None,
            use_active_leaf_parent: false,
            role: "user".into(),
            mode: "work".into(),
            content: "Build the model".into(),
            content_format: None,
            status: None,
            source: "test".into(),
            created_at: None,
            run_id: None,
            retry_of_message_id: None,
            metadata: serde_json::json!({}),
        })
        .unwrap();
        let run = store::start_run(store::StartRunInput {
            id: None,
            thread_id: thread_id.clone(),
            project_id: None,
            user_message_id: message.id,
            mode: "work".into(),
            provider: None,
            model: None,
            retry_of_run_id: None,
            metadata: serde_json::json!({}),
        })
        .unwrap();
        (thread_id, run.id)
    }

    /// The run body's first `?` — a workspace that cannot be created —
    /// returned before the loop existed, so nothing finished the ledger run
    /// or told the frontend: the row stayed 'running' and the thread
    /// refused every new send as `run_in_flight` until restart.
    #[tokio::test]
    async fn a_run_that_fails_before_its_loop_exists_still_ends_exactly_once() {
        let _ = crate::storage::db::init_with_connection(Connection::open_in_memory().unwrap());
        let (thread_id, run_id) = start_ledger_run();
        // A directory cannot be created under a regular file.
        let blocker = tempfile::NamedTempFile::new().unwrap();
        let config = AgentConfig {
            working_directory: Some(
                blocker
                    .path()
                    .join("workspace")
                    .to_string_lossy()
                    .into_owned(),
            ),
            conversation_thread_id: Some(thread_id.clone()),
            conversation_run_id: Some(run_id.clone()),
            ..AgentConfig::default()
        };
        let setup_error =
            resolve_workspace(&config, "session").expect_err("the workspace cannot be created");

        let sink = CapturingSink::default();
        let announced = Mutex::new(Vec::new());
        let settled = Mutex::new(Vec::new());
        let result = end_run(
            async { Err(RunFailure::from(setup_error)) },
            |completed| {
                settled.lock().push(completed);
                async {}
            },
            &config,
            "session",
            &sink,
            &|thread, run| announced.lock().push((thread.to_string(), run.to_string())),
        )
        .await;

        let error = result.expect_err("the run failed");
        assert!(error.contains("failed to create workspace"), "{error}");
        let run = crate::conversation::store::get_run(&run_id)
            .unwrap()
            .expect("run row");
        assert_eq!(run.status, "failed");
        assert_eq!(run.error_code.as_deref(), Some("run_failed"));
        assert_eq!(run.error_message.as_deref(), Some(error.as_str()));
        assert_eq!(*announced.lock(), vec![(thread_id, run_id)]);
        assert_eq!(*settled.lock(), [false]);
        let events = sink.0.lock();
        assert_eq!(events.len(), 1, "exactly one terminal event: {events:?}");
        assert!(matches!(
            &events[0],
            crate::agent::event_sink::AgentEvent::Error { session_id, error_code, .. }
                if session_id == "session" && error_code.as_deref() == Some("run_failed")
        ));
    }

    fn a_tool_worker_that_panics() -> Result<RunAnswer, RunFailure> {
        panic!("index out of bounds: the len is 0 but the index is 3")
    }

    /// In a build that unwinds, a panicking run body used to vanish with its
    /// task: no terminal event, a 'running' ledger row and a registration
    /// nobody released. It now ends like any other failed run. This drives
    /// `end_run`, the call `run_simple_loop_task` makes, so taking the guard
    /// out of the run's one exit fails it.
    #[tokio::test]
    async fn a_run_body_that_panics_ends_as_one_failed_run_and_releases() {
        let _ = crate::storage::db::init_with_connection(Connection::open_in_memory().unwrap());
        let (thread_id, run_id) = start_ledger_run();
        let config = AgentConfig {
            conversation_thread_id: Some(thread_id.clone()),
            conversation_run_id: Some(run_id.clone()),
            ..AgentConfig::default()
        };
        let state = AgentState::new();
        let run = register(&state, "session", &run_id);
        assert_eq!(state.live_runs.counts().live, 1);

        let sink = CapturingSink::default();
        let announced = Mutex::new(Vec::new());
        let result = end_run(
            async { a_tool_worker_that_panics() },
            |_| async {},
            &config,
            "session",
            &sink,
            &|thread, ledger_run| {
                announced
                    .lock()
                    .push((thread.to_string(), ledger_run.to_string()))
            },
        )
        .await;
        run.release(&state);

        let error = result.expect_err("the run failed");
        assert!(error.contains("internal error"), "{error}");
        assert!(error.contains("the len is 0 but the index is 3"), "{error}");
        assert!(error.contains("Crash reports"), "{error}");
        let row = crate::conversation::store::get_run(&run_id)
            .unwrap()
            .expect("run row");
        assert_eq!(row.status, "failed");
        assert_eq!(*announced.lock(), vec![(thread_id, run_id)]);
        let events = sink.0.lock();
        assert_eq!(events.len(), 1, "exactly one terminal event: {events:?}");
        assert!(matches!(
            &events[0],
            crate::agent::event_sink::AgentEvent::Error { session_id, error_code, .. }
                if session_id == "session" && error_code.as_deref() == Some("run_failed")
        ));
        assert_eq!(state.live_runs.counts().live, 0);
        assert!(state.live_runs.snapshot().runs.is_empty());
    }

    /// The quit confirmation counts what the record holds: a run counts
    /// from its start until its end releases it.
    #[test]
    fn a_run_counts_as_active_from_registration_to_release() {
        let state = AgentState::new();
        assert_eq!(state.live_runs.counts().live, 0);
        let run_a = register(&state, "a", "run-a");
        let run_b = register(&state, "b", "run-b");
        assert_eq!(state.live_runs.counts().live, 2);
        run_a.release(&state);
        assert_eq!(state.live_runs.counts().live, 1);
        run_b.release(&state);
        assert_eq!(state.live_runs.counts().live, 0);
    }

    /// A run's end removes what IT registered: a newer run already live on
    /// the same session keeps its record, cancel flag and queue.
    #[tokio::test]
    async fn a_run_end_releases_only_its_own_registration() {
        use crate::agent::run_queue::QueueDrainMode;
        let state = AgentState::new();
        let run_a = register(&state, "s", "run-a");
        let run_b = register(&state, "s", "run-b");
        let b_cancel = run_b.cancel_flag.clone();
        let b_queue = run_b.queue.clone();
        state
            .enqueue_runtime_message("s", QueueDrainMode::FollowUp, "for B".into())
            .expect("B is live");

        run_a.release(&state);

        assert_eq!(state.live_runs.snapshot().runs[0].run_id, "run-b");
        assert!(Arc::ptr_eq(&state.cancel_flags.lock()["s"], &b_cancel));
        assert_eq!(
            b_queue.drain("s", QueueDrainMode::FollowUp).await,
            vec!["for B".to_string()]
        );

        // B ends too: nothing it was sent outlives it for a later run.
        state
            .enqueue_runtime_message("s", QueueDrainMode::Steer, "undelivered".into())
            .expect("B is still live");
        run_b.release(&state);
        assert!(state.live_runs.snapshot().runs.is_empty());
        assert!(state.cancel_flags.lock().is_empty());
        let run_c = register(&state, "s", "run-c");
        assert!(run_c
            .queue
            .drain("s", QueueDrainMode::Steer)
            .await
            .is_empty());
    }
}
