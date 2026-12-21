//! # The PDF fill-form cassette
//!
//! A keyless recording of the canonical GlassPDF flow a user's form fill
//! takes: `open_pdf` opens the form, `inspect_pdf` reads its fields and one
//! page's text boxes, `apply_pdf_edits` fills a field and stamps a word in
//! one transaction, `verify_pdf_edits` re-derives it, `save_pdf` publishes
//! it, the saved file is opened and its fields read back, `inspect`
//! verifies the saved file, and `artifact_outputs` selects it as the
//! deliverable. The model's replies are scripted, each call's
//! handle and revision copied from the result before it, as a model does.
//! The real [`SimpleLoop`] drives the tools over the eval corpus's
//! `pdf-fill-01` edge variant in a temporary workspace, and the production
//! recorder ([`RunRecorder`], [`RecordingTool`], [`RecordingChatClient`])
//! writes the cassette. No provider key, no network.
//!
//! The run's config names the RETIRED `pdf_edit`, as a config saved before
//! the cutover does, so the cassette also records the saved-name migration:
//! the run carries the canonical five and `pdf_export`, never `pdf_edit`.
//!
//! ## Against the baseline
//!
//! `fixtures/transcripts/retired/pdf-fill-overlay-baseline` is the same
//! task recorded through the two retired facades (`inspect` reads,
//! `pdf_edit fill_form` then `overlay`) before the cutover. It is kept as
//! data, outside the replayed set, because its tools no longer exist.
//! [`the_canonical_flow_reaches_the_baseline_outcome`] reads both
//! cassettes, with no PDFium, and requires the same outcome: the same form
//! fields and values read back from the saved file, the stamp visible in
//! the render, the same verified text, the source
//! unchanged. It also pins the differences:
//!
//! - One published file instead of two. `pdf_edit` wrote the fill to
//!   `form-filled.pdf`, then stamped that into `form-reviewed.pdf`;
//!   `apply_pdf_edits` holds both edits in one transaction and only
//!   `save_pdf` writes.
//! - More calls: 10 against 6. The two `pdf_edit` calls became one
//!   `apply_pdf_edits`. The handle costs an `open_pdf` per file (reading
//!   the saved file back takes an open and a query where `inspect` took a
//!   path), publishing is its own `save_pdf` call, `verify_pdf_edits` is
//!   explicit (`save_pdf` re-verifies anyway), and the flow selects its
//!   deliverable.
//! - The deliverable selection. The loop holds a final answer for one
//!   round and asks for `artifact_outputs` while a file this run saved is
//!   on disk and unselected. The baseline never reached that round: its
//!   recorder watched no files, and `pdf_edit` reported its output under
//!   `output` rather than the registry's `path` result key. Production
//!   watches each call's declared outputs, so a real `pdf_edit` run reached
//!   it too. This recorder runs the production side effects, and the flow
//!   selects before answering, because a replay touches no files and would
//!   skip the round (`transcript_goldens` fails on an unserved turn).
//!
//! ## Gates
//!
//! - `transcript_goldens` replays it like every other cassette, so its
//!   golden pins what the model sees after projection. No PDFium.
//! - [`the_recorded_manifests_and_intents_are_what_todays_tools_declare`]
//!   builds the run's tools and requires their manifests, and the intent of
//!   every call whose intent needs no open handle, to equal the cassette's.
//!   No PDFium.
//! - [`the_committed_pdf_cassette_is_what_todays_pdf_tools_return`]
//!   records the flow again and requires the result to equal the committed
//!   cassette, intents included. Replay serves recorded results, so without
//!   this a renamed result field would leave the replay green. It needs
//!   PDFium and prints `Skipping` without it; CI runs it by exact filter
//!   against the real library, where a skip fails the step.
//!
//! After an intended change, re-record with
//! `GLASSWORK_UPDATE_TRANSCRIPT_GOLDENS=1 cargo test --lib transcript`
//! and read both diffs, the cassette's and the golden's, before committing.
//!
//! ## What is not the production tool
//!
//! `todo_write` (which the Work profile always carries) contributes its
//! manifest only; the script never calls it. `inspect` is recorded through
//! [`AppFreeInspect`], which shares `InspectTool`'s manifest functions and
//! intent and runs its verify branch. The canonical PDF tools, `pdf_export`
//! and `artifact_outputs` are built as the registry builds them, on one
//! run's PDF server.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};

use super::approval::AutoApproveGate;
use super::config::{AgentConfig, AgentRunProfile};
use super::event_sink::{EventSink, NoopEventSink};
use super::facades::{AppFreeInspect, InspectMask};
use super::glass_pdf_tools::{GlassPdfTool, SharedPdfServer};
use super::grounding::GroundingLedger;
use super::pdf_tools::PdfExportTool;
use super::pinned_constraints::PinnedConstraints;
use super::simple_loop::{RunSideEffects, SimpleLoop, StorageRunSideEffects};
use super::tool_gate::PublicationRefusalCheck;
use super::tool_registry;
use super::tools::Tool;
use super::transcript::{
    Cassette, RecordedTool, RecordingChatClient, RecordingTool, RunRecorder, REPLAY_WORKSPACE,
    UPDATE_GOLDENS_ENV,
};
use crate::llm::{
    ChatClient, ChatResponse, Message, MessageRole, ModelTarget, StreamDelta, ToolCall,
    ToolCallFunction, ToolDefinition,
};
use crate::security::sandbox::FileSandbox;
use crate::security::TrustManager;

/// The scenario's name, which is also its fixture directory's name.
pub(super) const SCENARIO: &str = "pdf-fill-form";

/// The pre-cutover recording of the same task, kept outside the replayed
/// set.
const BASELINE: &str = "retired/pdf-fill-overlay-baseline";

/// Work, the Workroom agent mode a user fills a form in.
const PROFILE: AgentRunProfile = AgentRunProfile::Workroom;

const MODEL: &str = "claude-opus-5";

/// The recorder scrubs every session id to this one.
const SESSION_ID: &str = "replay-session";

/// The PDF server's handle namespace: every `pdf_id` derives from it.
const RUN_ID: &str = "replay-run";

/// The conversation run the recording belongs to, as a Workroom run does.
/// The production side effects key the file versions they record by it, and
/// `artifact_outputs` selects among those versions.
const CONVERSATION_RUN_ID: &str = "replay-conversation-run";
const CONVERSATION_THREAD_ID: &str = "replay-conversation-thread";

/// The eval corpus's form with three empty text fields (Name, Department,
/// Amount), copied into the workspace under the task's `work_file` name.
const SOURCE_FORM: &str = "evals/doc-tasks/pdf-fill-01/variants/edge.pdf";
const WORK_FILE: &str = "form.pdf";
const SAVED_FILE: &str = "form-reviewed.pdf";

const USER_PROMPT: &str = "In form.pdf, fill the Name field with 'Ada Lovelace' and do not \
     change any other field. Then stamp 'Reviewed' at the top right of page 1 and save the \
     result as form-reviewed.pdf.";

const ANSWER: &str = "Filled Name with 'Ada Lovelace'; Department and Amount are still empty. \
     Stamped 'Reviewed' at the top right of page 1 and saved form-reviewed.pdf. form.pdf is \
     unchanged.";

/// Whether a recording ran.
pub(super) enum Recording {
    Written(PathBuf),
    /// The PDF library could not load, so no cassette was written. Carries
    /// the loader's own message.
    PdfiumUnavailable(String),
}

/// A config saved before the cutover: `inspect` and the retired
/// `pdf_edit`, which the registry migrates to its successors. The Work
/// profile appends its required `todo_write` and `artifact_outputs`.
fn config(workspace: &str) -> AgentConfig {
    AgentConfig {
        provider_type: "anthropic".to_string(),
        model: MODEL.to_string(),
        max_iterations: 12,
        tools: vec!["inspect".to_string(), "pdf_edit".to_string()],
        // Unset is the Glass Box switch's ask position: the backend's
        // default mode, where per-tool trust policies decide what asks.
        permission_mode: None,
        working_directory: Some(workspace.to_string()),
        profile: Some(PROFILE),
        conversation_run_id: Some(CONVERSATION_RUN_ID.to_string()),
        ..AgentConfig::default()
    }
}

/// The thread, user message and run [`CONVERSATION_RUN_ID`] names, in the
/// run's database. Created once per process: a later recording reuses the
/// run, and the loop's run start resets its output selection.
fn ensure_conversation_run() -> Result<(), String> {
    use crate::conversation::store::{self, AppendMessageInput, EnsureThreadInput, StartRunInput};
    if store::get_run(CONVERSATION_RUN_ID)
        .map_err(|error| error.to_string())?
        .is_some()
    {
        return Ok(());
    }
    store::ensure_thread(EnsureThreadInput {
        id: CONVERSATION_THREAD_ID.to_string(),
        project_id: None,
        title: None,
        mode: Some("work".into()),
    })
    .map_err(|error| error.to_string())?;
    let message = store::append_message(AppendMessageInput {
        id: None,
        thread_id: CONVERSATION_THREAD_ID.to_string(),
        project_id: None,
        parent_message_id: None,
        use_active_leaf_parent: false,
        role: "user".into(),
        mode: "work".into(),
        content: USER_PROMPT.into(),
        content_format: None,
        status: None,
        source: "test".into(),
        created_at: None,
        run_id: None,
        retry_of_message_id: None,
        metadata: json!({}),
    })
    .map_err(|error| error.to_string())?;
    store::start_run(StartRunInput {
        id: Some(CONVERSATION_RUN_ID.to_string()),
        thread_id: CONVERSATION_THREAD_ID.to_string(),
        project_id: None,
        user_message_id: message.id,
        mode: "work".into(),
        provider: None,
        model: None,
        retry_of_run_id: None,
        metadata: json!({}),
    })
    .map_err(|error| error.to_string())?;
    Ok(())
}

/// The model's side: one tool call per turn, then the answer. A request
/// names an earlier call's result with `{"$ref": "<call id>/<json
/// pointer>"}`, resolved against the result that call returned in this
/// run, as a model copies a handle and revision.
fn script() -> Vec<(&'static str, Value)> {
    vec![
        ("open_pdf", json!({"source": WORK_FILE})),
        (
            "inspect_pdf",
            json!({"pdf_id": {"$ref": "call_1/pdf_id"}, "revision": {"$ref": "call_1/revision"},
                   "query": {"kind": "forms"}}),
        ),
        (
            "inspect_pdf",
            json!({"pdf_id": {"$ref": "call_1/pdf_id"}, "revision": {"$ref": "call_1/revision"},
                   "query": {"kind": "content", "page": 1}}),
        ),
        (
            "apply_pdf_edits",
            json!({"pdf_id": {"$ref": "call_1/pdf_id"}, "transaction": {
            "base_revision": {"$ref": "call_1/revision"},
            "edits": [
                {"op": "fill_form", "fields": {"Name": "Ada Lovelace"}},
                {"op": "overlay", "operations": [
                    {"kind": "text", "page": 1, "x": 200, "y": 340, "text": "Reviewed", "size": 12}
                ]}
            ]}}),
        ),
        (
            "verify_pdf_edits",
            json!({"pdf_id": {"$ref": "call_1/pdf_id"}, "revision": {"$ref": "call_4/revision"}}),
        ),
        (
            "save_pdf",
            json!({"pdf_id": {"$ref": "call_1/pdf_id"}, "revision": {"$ref": "call_4/revision"},
                   "destination": SAVED_FILE}),
        ),
        ("open_pdf", json!({"source": SAVED_FILE})),
        (
            "inspect_pdf",
            json!({"pdf_id": {"$ref": "call_7/pdf_id"}, "revision": {"$ref": "call_7/revision"},
                   "query": {"kind": "forms"}}),
        ),
        (
            "inspect",
            json!({"target": SAVED_FILE,
                   "request": {"type": "verify", "expectedText": ["Expense form", "Reviewed"]}}),
        ),
        // Without a selection the loop holds the answer for one round and
        // asks for one, because the saved file is on disk. A replay touches
        // no files and would skip that round, so the flow selects first.
        (
            "artifact_outputs",
            json!({"paths": [{"$ref": "call_6/path"}]}),
        ),
    ]
}

/// The JSON a tool result message starts with: the loop may append its
/// reminders (a skill that auto-loaded) after it.
fn leading_json(text: &str) -> Option<Value> {
    serde_json::Deserializer::from_str(text)
        .into_iter::<Value>()
        .next()?
        .ok()
}

/// `request` with every `{"$ref": "<call id>/<pointer>"}` replaced by that
/// call's result value, read from the tool messages the model was sent.
fn resolve(request: &Value, messages: &[Message]) -> Result<Value, String> {
    Ok(match request {
        Value::Object(map) => {
            if let Some(Value::String(reference)) = map.get("$ref") {
                let (call, pointer) = reference
                    .split_once('/')
                    .ok_or_else(|| format!("bad $ref {reference}"))?;
                let result = messages
                    .iter()
                    .rev()
                    .find(|message| {
                        matches!(message.role, MessageRole::Tool)
                            && message.tool_call_id.as_deref() == Some(call)
                    })
                    .and_then(|message| leading_json(&message.content))
                    .ok_or_else(|| format!("no JSON result for {call}"))?;
                return result
                    .pointer(&format!("/{pointer}"))
                    .cloned()
                    .ok_or_else(|| format!("{call}'s result has no /{pointer}: {result}"));
            }
            Value::Object(
                map.iter()
                    .map(|(key, value)| Ok((key.clone(), resolve(value, messages)?)))
                    .collect::<Result<_, String>>()?,
            )
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| resolve(item, messages))
                .collect::<Result<_, _>>()?,
        ),
        other => other.clone(),
    })
}

/// The scripted model: serves [`script`]'s calls in order, each resolved
/// against the results already in the conversation, then [`ANSWER`].
struct ScriptedModel {
    turns: Mutex<VecDeque<(String, (&'static str, Value))>>,
}

impl ScriptedModel {
    fn new() -> Self {
        Self {
            turns: Mutex::new(
                script()
                    .into_iter()
                    .enumerate()
                    .map(|(index, call)| (format!("call_{}", index + 1), call))
                    .collect(),
            ),
        }
    }

    fn response(content: String, tool_calls: Option<Vec<ToolCall>>) -> ChatResponse {
        ChatResponse {
            output_limit_reached: false,
            content,
            model: MODEL.to_string(),
            usage: None,
            tool_calls,
            fallback: None,
            reasoning_details: None,
        }
    }
}

#[async_trait]
impl ChatClient for ScriptedModel {
    async fn chat(
        &self,
        _target: ModelTarget<'_>,
        messages: Vec<Message>,
        _tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        let Some((id, (name, request))) = self.turns.lock().pop_front() else {
            return Ok(Self::response(ANSWER.to_string(), None));
        };
        let arguments = resolve(&request, &messages)?;
        Ok(Self::response(
            String::new(),
            Some(vec![ToolCall {
                id,
                function: ToolCallFunction {
                    name: name.to_string(),
                    arguments: serde_json::to_string(&arguments)?,
                },
            }]),
        ))
    }

    async fn chat_streamed(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        let response = self.chat(target, messages, tools).await?;
        for call in response.tool_calls.iter().flatten() {
            on_delta(StreamDelta::ToolCallPending(&call.function.name));
        }
        Ok(response)
    }
}

/// The run's tools in the order the registry grants them, which is the
/// order the request's tool list takes, each built as the registry builds
/// it on this run's PDF server.
fn tools_for_run(
    config: &AgentConfig,
    sandbox: &Arc<Mutex<FileSandbox>>,
    workspace: &str,
    pdf_server: &SharedPdfServer,
) -> Vec<Box<dyn Tool + Send + Sync>> {
    let cwd = Some(workspace.to_string());
    tool_registry::tool_names_for_run(config, PROFILE)
        .into_iter()
        .map(|name| -> Box<dyn Tool + Send + Sync> {
            match name.as_str() {
                "inspect" => Box::new(AppFreeInspect {
                    sandbox: sandbox.clone(),
                    default_cwd: cwd.clone(),
                    mask: InspectMask::for_profile(PROFILE),
                }),
                "pdf_export" => Box::new(PdfExportTool::with_cwd(sandbox.clone(), cwd.clone())),
                "artifact_outputs" => Box::new(super::artifact_outputs::ArtifactOutputsTool::new(
                    config.conversation_run_id.clone(),
                    cwd.clone(),
                )),
                // Manifest only: a stub with no recorded calls. The script
                // never calls it, and a call would land in the cassette as
                // a replay miss rather than pass silently.
                "todo_write" => Box::new(RecordedTool::new(
                    super::todo_tool::todo_write_manifest_entry(),
                    Vec::new(),
                )),
                canonical => {
                    let name = glasspdf_agent::TOOL_NAMES
                        .into_iter()
                        .find(|tool| *tool == canonical)
                        .unwrap_or_else(|| {
                            panic!("the PDF cassette recorder cannot build '{canonical}'")
                        });
                    Box::new(GlassPdfTool::new(name, pdf_server.clone()))
                }
            }
        })
        .collect()
}

/// The run's publication re-check and PDF server, shared by the tools and
/// the loop as the run host shares them.
fn run_host(
    config: &AgentConfig,
    trust: &Arc<Mutex<TrustManager>>,
    sandbox: &Arc<Mutex<FileSandbox>>,
    workspace: &str,
) -> (Arc<PublicationRefusalCheck>, SharedPdfServer) {
    let publications = Arc::new(PublicationRefusalCheck::new(
        config.clone(),
        SESSION_ID.to_string(),
        trust.clone(),
        sandbox.clone(),
    ));
    // OCR is pinned off: whether this machine has an OCR engine is not
    // what the cassette records, and `open_pdf` reports it.
    let server = super::glass_pdf_tools::server_with(
        sandbox.clone(),
        Some(workspace.to_string()),
        SESSION_ID.to_string(),
        RUN_ID.to_string(),
        publications.clone(),
        crate::glass_pdf::hooks_for(None),
        false,
    );
    (publications, server)
}

/// Record the scenario into `<scenario_dir>/cassette.json`.
pub(super) async fn record(scenario_dir: &Path) -> Result<Recording, String> {
    // The server records every call's trace in the audit log.
    let _ = crate::storage::db::init_with_connection(
        rusqlite::Connection::open_in_memory().map_err(|error| error.to_string())?,
    );
    let workspace_dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    // Canonical, so the recorder's workspace scrub matches the paths the
    // tools report (on macOS the temp dir is a /var -> /private/var link).
    let workspace = workspace_dir
        .path()
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let form = workspace.join(WORK_FILE);
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join(SOURCE_FORM),
        &form,
    )
    .map_err(|error| format!("copy {SOURCE_FORM}: {error}"))?;
    let source = std::fs::read(&form).map_err(|error| format!("read {WORK_FILE}: {error}"))?;
    let source_hash = sha256_hex(&source);
    if let Err(error) = crate::glass_pdf::PdfDocument::open(source) {
        if error.is_backend_unavailable() {
            return Ok(Recording::PdfiumUnavailable(error.message));
        }
        return Err(format!("the form does not open: {error}"));
    }

    ensure_conversation_run()?;
    let workspace_text = workspace.to_string_lossy().into_owned();
    let config = config(&workspace_text);
    let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![
        workspace.clone()
    ])));
    let trust = Arc::new(Mutex::new(TrustManager::without_stored_resource_rules()));
    let (publications, pdf_server) = run_host(&config, &trust, &sandbox, &workspace_text);
    let tools = tools_for_run(&config, &sandbox, &workspace_text, &pdf_server);
    let recorder = Arc::new(RunRecorder::new(
        scenario_dir.to_path_buf(),
        PROFILE,
        SESSION_ID,
        USER_PROMPT,
        config.clone(),
        PinnedConstraints::new(),
        None,
        tools.iter().map(|tool| tool.manifest_entry()).collect(),
    ));
    let tools = RecordingTool::wrap_all(tools, recorder.clone());
    let chat = Arc::new(RecordingChatClient::new(
        Arc::new(ScriptedModel::new()),
        recorder.clone(),
    )) as Arc<dyn ChatClient>;

    let mut loop_ = SimpleLoop::builder_for_test()
        .llm(chat)
        .config(config.clone())
        .session_id(SESSION_ID.to_string())
        .tools(tools)
        .constraints(PinnedConstraints::new())
        .approval_gate(Arc::new(AutoApproveGate))
        .event_sink(Arc::new(NoopEventSink) as Arc<dyn EventSink>)
        .trust_manager(trust)
        .sandbox(sandbox)
        .publications(publications)
        // The production host's: it watches each call's declared outputs
        // and records the file versions `artifact_outputs` selects from.
        .side_effects(Arc::new(StorageRunSideEffects::new(false)) as Arc<dyn RunSideEffects>)
        .profile(PROFILE)
        .grounding(Arc::new(Mutex::new(GroundingLedger::default())))
        .office_render_available(true)
        .build()
        .map_err(|error| format!("the recording loop does not build: {error}"))?;
    loop_
        .run(USER_PROMPT.to_string())
        .await
        .into_result()
        .map_err(|error| format!("the scripted PDF run failed: {error}"))?;

    let path = recorder.finish()?;
    let cassette = Cassette::read(&path)?;
    let saved = std::fs::read(workspace.join(SAVED_FILE)).map_err(|error| error.to_string())?;
    let saved_hash = sha256_hex(&saved);
    let saved_receipts = results(&cassette, "save_pdf");
    let receipt = saved_receipts.last().ok_or("missing saved-file receipt")?;
    if receipt.1["revision"]["content_hash"].as_str() != Some(saved_hash.as_str())
        || receipt.1["revision"]["byte_size"].as_u64() != Some(saved.len() as u64)
    {
        return Err("saved PDF bytes do not match their revision receipt".into());
    }
    if sha256_hex(&std::fs::read(&form).map_err(|error| error.to_string())?) != source_hash {
        return Err("the PDF run changed its original source".into());
    }
    let cassette = normalize_volatile(&cassette, &[source_hash])?;
    cassette.write(&path)?;
    // CI retains only this synthetic fixture's PDFs and cassette, never
    // application databases or a user's workspace. Keep exact bytes when
    // a platform's native serializer differs, instead of loosening a golden.
    if let Some(root) = std::env::var_os("RUNNER_TEMP").filter(|_| std::env::var_os("CI").is_some())
    {
        let root = PathBuf::from(root).join("pdf-reliability");
        std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
        let diagnostic = tempfile::Builder::new()
            .prefix("pdf-cassette-")
            .tempdir_in(root)
            .map_err(|error| error.to_string())?;
        for name in [WORK_FILE, SAVED_FILE] {
            std::fs::copy(workspace.join(name), diagnostic.path().join(name))
                .map_err(|error| format!("retain synthetic {name}: {error}"))?;
        }
        cassette.write(&diagnostic.path().join("cassette.json"))?;
        let _retained = diagnostic.keep();
    }
    Ok(Recording::Written(path))
}

/// Stand-in for a written file's content hash. See [`normalize_volatile`].
const WRITTEN_REVISION: &str = "written-revision-";

/// Replace the one value that differs between two recordings of identical
/// code: the content hash of a file the run WROTE. PDFium stamps a random
/// trailer `/ID` on every save, so identical edits have different bytes.
/// Platform font metrics can also change auto-sized widget appearances
/// and their serialized length; see [`revision_comparison`]. Every 64-hex-digit hash in the
/// cassette (in results, in the inputs that copy them, and in the model
/// turns that carry those inputs) becomes `written-revision-N`, numbered by
/// first appearance, so the cassette keeps which revision each call names
/// and replay still matches each input to its result. Hashes in `stable`
/// (the source form's, which never changes) stay literal.
fn normalize_volatile(cassette: &Cassette, stable: &[String]) -> Result<Cassette, String> {
    let pattern = regex::Regex::new(r"\b[0-9a-f]{64}\b").expect("valid pattern");
    let text = serde_json::to_string(cassette).map_err(|error| error.to_string())?;
    let mut written: Vec<String> = Vec::new();
    let text = pattern.replace_all(&text, |captures: &regex::Captures| {
        let hash = &captures[0];
        if stable.iter().any(|kept| kept == hash) {
            return hash.to_string();
        }
        let index = match written.iter().position(|seen| seen == hash) {
            Some(index) => index,
            None => {
                written.push(hash.to_string());
                written.len() - 1
            }
        };
        format!("{WRITTEN_REVISION}{}", index + 1)
    });
    serde_json::from_str(&text).map_err(|error| error.to_string())
}

/// Compare written revisions by their continuity identity, not serializer
/// length. PDFium's auto-sized field appearance uses platform font metrics:
/// the retained Mac/Linux artifacts select 20/18 pt and differ by one byte.
/// Actual sizes stay in recordings; record() independently checks saved bytes.
/// Every occurrence of a revision must agree on a positive size before this
/// comparison-only projection. Source revisions and all other fields stay exact.
fn revision_comparison(value: &Value) -> Result<Value, String> {
    fn visit(
        value: &mut Value,
        sizes: &mut std::collections::BTreeMap<String, u64>,
    ) -> Result<(), String> {
        match value {
            Value::Object(object) => {
                // Artifact verification repeats its revision length as fileSize.
                // Require that duplication to agree before projecting either.
                if object.contains_key("fileSize") {
                    if let Some(revision) = object.get("revision") {
                        if let Some(hash) = revision
                            .get("content_hash")
                            .and_then(Value::as_str)
                            .filter(|hash| {
                                hash.strip_prefix(WRITTEN_REVISION).is_some_and(|suffix| {
                                    suffix.parse::<usize>().is_ok_and(|n| n > 0)
                                })
                            })
                        {
                            if object.get("fileSize") != revision.get("byte_size") {
                                return Err(format!("fileSize disagrees with revision {hash}"));
                            }
                            let token = format!("{hash}:byte-size");
                            object.insert("fileSize".into(), Value::String(token));
                        }
                    }
                }
                if let Some(hash) = object
                    .get("content_hash")
                    .and_then(Value::as_str)
                    .filter(|_| object.contains_key("byte_size"))
                    .filter(|hash| {
                        hash.strip_prefix(WRITTEN_REVISION)
                            .is_some_and(|suffix| suffix.parse::<usize>().is_ok_and(|n| n > 0))
                    })
                    .map(str::to_owned)
                {
                    let size = object
                        .get("byte_size")
                        .and_then(Value::as_u64)
                        .filter(|size| *size > 0)
                        .ok_or_else(|| format!("invalid size for {hash}"))?;
                    if sizes
                        .insert(hash.clone(), size)
                        .is_some_and(|prior| prior != size)
                    {
                        return Err(format!("inconsistent byte size for {hash}"));
                    }
                    object.insert(
                        "byte_size".into(),
                        Value::String(format!("{hash}:byte-size")),
                    );
                }
                for child in object.values_mut() {
                    visit(child, sizes)?;
                }
            }
            Value::Array(array) => {
                for child in array {
                    visit(child, sizes)?;
                }
            }
            Value::String(text) => {
                if let Ok(mut parsed @ (Value::Object(_) | Value::Array(_))) =
                    serde_json::from_str::<Value>(text)
                {
                    let pretty =
                        serde_json::to_string_pretty(&parsed).map_err(|e| e.to_string())? == *text;
                    let compact =
                        serde_json::to_string(&parsed).map_err(|e| e.to_string())? == *text;
                    if pretty || compact {
                        visit(&mut parsed, sizes)?;
                        *text = if pretty {
                            serde_json::to_string_pretty(&parsed)
                        } else {
                            serde_json::to_string(&parsed)
                        }
                        .map_err(|e| e.to_string())?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
    let mut projected = value.clone();
    visit(&mut projected, &mut std::collections::BTreeMap::new())?;
    Ok(projected)
}

#[test]
fn written_revision_comparison_preserves_source_semantics_and_consistency() {
    let before = serde_json::json!({"revision":{"content_hash":"written-revision-1","byte_size":222543},
        "source":{"content_hash":"literal-source","byte_size":100},"field":"Ada"});
    let mut after = before.clone();
    after["revision"]["byte_size"] = serde_json::json!(222544);
    assert_eq!(
        revision_comparison(&before).unwrap(),
        revision_comparison(&after).unwrap()
    );
    after["field"] = serde_json::json!("Wrong");
    assert_ne!(
        revision_comparison(&before).unwrap(),
        revision_comparison(&after).unwrap()
    );
    after = before.clone();
    after["source"]["byte_size"] = serde_json::json!(101);
    assert_ne!(
        revision_comparison(&before).unwrap(),
        revision_comparison(&after).unwrap()
    );
    let conflicting = serde_json::json!([before["revision"], {"content_hash":"written-revision-1","byte_size":1}]);
    assert!(revision_comparison(&conflicting).is_err());
    assert!(revision_comparison(
        &serde_json::json!({"content_hash":"written-revision-1","byte_size":0})
    )
    .is_err());
    let repeated_size = serde_json::json!({"fileSize": 222543, "revision": before["revision"]});
    assert!(revision_comparison(&repeated_size).is_ok());
    let mut mismatch = repeated_size.clone();
    mismatch["fileSize"] = serde_json::json!(1);
    assert!(revision_comparison(&mismatch).is_err());
    let encoded = serde_json::json!([
        serde_json::to_string(&before["revision"]).unwrap(),
        before["revision"]
    ]);
    assert!(revision_comparison(&encoded).is_ok());
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("transcripts")
}

fn committed_dir() -> PathBuf {
    fixtures().join(SCENARIO)
}

/// Re-record the committed cassette. Called by `transcript_goldens` under
/// the update flag, before it regenerates goldens.
pub(super) async fn rewrite_committed() {
    match record(&committed_dir()).await {
        Ok(Recording::Written(_)) => {}
        Ok(Recording::PdfiumUnavailable(reason)) => eprintln!(
            "NOT RE-RECORDED: {SCENARIO} needs PDFium ({reason}); its golden is regenerated \
             from the committed cassette"
        ),
        Err(error) => panic!("re-recording {SCENARIO} failed: {error}"),
    }
}

/// PDFium builds place text a fraction of a point differently per platform
/// (the macOS dylib that records the cassette against the Linux build CI
/// runs), so a number inside a `bbox` counts as unchanged within this many
/// points. Every other value must match exactly.
const BBOX_TOLERANCE_PT: f64 = 0.5;

fn within_bbox_tolerance(path: &str, expected: Option<&Value>, actual: Option<&Value>) -> bool {
    path.contains("/bbox/")
        && matches!(
            (expected.and_then(Value::as_f64), actual.and_then(Value::as_f64)),
            (Some(left), Some(right)) if (left - right).abs() <= BBOX_TOLERANCE_PT
        )
}

/// The first differing JSON paths between two values, with both sides.
/// `None` is a key one side lacks, which is not the same as `null`.
fn json_differences(
    path: &str,
    expected: Option<&Value>,
    actual: Option<&Value>,
    out: &mut Vec<String>,
) {
    const LIMIT: usize = 100;
    if out.len() >= LIMIT || expected == actual || within_bbox_tolerance(path, expected, actual) {
        return;
    }
    let before = out.len();
    match (expected, actual) {
        // Tool results carry their payload as JSON text; descend into it so
        // a difference names the field, not the whole payload.
        (Some(Value::String(left_text)), Some(Value::String(right_text))) => {
            if let (Ok(left @ (Value::Object(_) | Value::Array(_))), Ok(right)) = (
                serde_json::from_str::<Value>(left_text),
                serde_json::from_str::<Value>(right_text),
            ) {
                json_differences(path, Some(&left), Some(&right), out);
                // Both texts are serde's own pretty form, so the only text
                // that differs is the tolerated geometry above.
                let pretty = |value: &Value| serde_json::to_string_pretty(value).ok();
                if out.len() == before
                    && pretty(&left).as_deref() == Some(left_text.as_str())
                    && pretty(&right).as_deref() == Some(right_text.as_str())
                {
                    return;
                }
            }
        }
        // Every key and index is compared below, so the children name any
        // difference and the containers themselves need no whole report.
        (Some(Value::Object(left)), Some(Value::Object(right))) => {
            let mut keys: Vec<&String> = left.keys().chain(right.keys()).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                json_differences(&format!("{path}/{key}"), left.get(key), right.get(key), out);
            }
            return;
        }
        (Some(Value::Array(left)), Some(Value::Array(right))) if left.len() == right.len() => {
            for (index, (left, right)) in left.iter().zip(right).enumerate() {
                json_differences(&format!("{path}/{index}"), Some(left), Some(right), out);
            }
            return;
        }
        _ => {}
    }
    // Nothing below this point differed, yet the two are not equal: report
    // them whole. That covers scalars, and JSON text that differs only in
    // formatting, which the model still sees.
    if out.len() == before {
        out.push(format!(
            "  {path}\n    committed: {}\n    today:     {}",
            clip(expected),
            clip(actual)
        ));
    }
}

fn clip(value: Option<&Value>) -> String {
    let Some(value) = value else {
        return "<absent>".to_string();
    };
    let text = value.to_string();
    if text.chars().count() <= 240 {
        return text;
    }
    format!("{}…", text.chars().take(240).collect::<String>())
}

/// Every recorded call of `tool`, in order, with its parsed result.
fn results(cassette: &Cassette, tool: &str) -> Vec<(Value, Value)> {
    cassette
        .tool_calls
        .iter()
        .filter(|call| call.tool_name == tool)
        .map(|call| {
            let output = call.result.output.as_deref().unwrap_or_else(|| {
                panic!("{tool} failed in the cassette: {:?}", call.result.error)
            });
            (
                call.input.clone(),
                serde_json::from_str(output).expect("JSON result"),
            )
        })
        .collect()
}

/// Field name to value, as a forms read reports them.
fn field_values(fields: &Value) -> Vec<(String, Value)> {
    let mut values: Vec<(String, Value)> = fields
        .as_array()
        .expect("a field list")
        .iter()
        .map(|field| {
            (
                field["name"].as_str().unwrap().to_string(),
                field["value"].clone(),
            )
        })
        .collect();
    values.sort_by(|a, b| a.0.cmp(&b.0));
    values
}

/// The cutover's replay comparison: the canonical flow reaches what the
/// retired two-facade flow reached on the same form. Reads both committed
/// cassettes; needs no PDFium.
#[test]
fn the_canonical_flow_reaches_the_baseline_outcome() {
    let baseline =
        Cassette::read(&fixtures().join(BASELINE).join("cassette.json")).expect("baseline");
    let canonical = Cassette::read(&committed_dir().join("cassette.json")).expect("cassette");
    assert_eq!(baseline.user_prompt, canonical.user_prompt);
    assert_eq!(baseline.config.tools, canonical.config.tools);

    // The same fields and values, read back from the saved file.
    let baseline_forms = results(&baseline, "inspect")
        .into_iter()
        .filter(|(input, _)| input["request"]["type"] == "forms")
        .map(|(input, result)| (input["target"].clone(), result))
        .collect::<Vec<_>>();
    let (target, saved_forms) = baseline_forms.last().expect("a read-back").clone();
    assert_eq!(target, SAVED_FILE);
    let canonical_forms = results(&canonical, "inspect_pdf")
        .into_iter()
        .filter(|(input, _)| input["query"]["kind"] == "forms")
        .map(|(_, result)| result)
        .collect::<Vec<_>>();
    let read_back = canonical_forms.last().expect("a canonical read-back");
    let opened = results(&canonical, "open_pdf");
    assert_eq!(opened.last().unwrap().0["source"], SAVED_FILE);
    assert_eq!(read_back["pdf_id"], opened.last().unwrap().1["pdf_id"]);
    assert_eq!(read_back["complete"], true);
    let expected = field_values(&saved_forms["fields"]);
    assert_eq!(
        expected,
        [
            ("Amount".to_string(), Value::Null),
            ("Department".to_string(), Value::Null),
            ("Name".to_string(), json!("Ada Lovelace")),
        ]
    );
    assert_eq!(field_values(&read_back["items"]), expected);

    // The stamp drew, and was seen in the render, in both.
    let (_, overlay) = results(&baseline, "pdf_edit")
        .into_iter()
        .find(|(input, _)| input["action"] == "overlay")
        .expect("the baseline overlay");
    assert_eq!(overlay["placements"][0]["text"], "Reviewed");
    assert_eq!(overlay["placements"][0]["visible_in_render"], true);
    let (_, applied) = results(&canonical, "apply_pdf_edits")
        .pop()
        .expect("the canonical apply");
    let receipt = applied["receipt"].to_string();
    assert!(
        receipt.contains("\"text\":\"Reviewed\"") && receipt.contains("\"visible_in_render\":true"),
        "{receipt}"
    );
    assert_eq!(applied["receipt"]["verification"]["passed"], true);
    let (_, verified) = results(&canonical, "verify_pdf_edits").pop().unwrap();
    assert_eq!(verified["status"], "verified");
    let (_, saved) = results(&canonical, "save_pdf").pop().unwrap();
    assert_eq!(saved["completion"], "verified");
    assert!(saved["path"].as_str().unwrap().ends_with(SAVED_FILE));

    // The same text verified on the saved file, and the source untouched:
    // the canonical open reads the revision the baseline's edit started
    // from.
    let verify = |cassette: &Cassette| {
        results(cassette, "inspect")
            .into_iter()
            .find(|(input, _)| input["request"]["type"] == "verify")
            .expect("a verify")
    };
    let (baseline_input, baseline_verify) = verify(&baseline);
    let (canonical_input, canonical_verify) = verify(&canonical);
    assert_eq!(baseline_input, canonical_input);
    assert_eq!(baseline_verify["ok"], true);
    assert_eq!(canonical_verify["ok"], true);
    assert_eq!(
        baseline_verify["expectedText"],
        canonical_verify["expectedText"]
    );
    let (_, filled) = results(&baseline, "pdf_edit")
        .into_iter()
        .find(|(input, _)| input["action"] == "fill_form")
        .unwrap();
    assert_eq!(opened[0].1["revision"], filled["source_revision"]);
    assert_eq!(filled["source_unchanged"], true);

    // The explained differences (see the module docs).
    // 1. One published file instead of two. The historical fill omitted
    //    /AP /N, so byte-size equality would preserve the portability bug.
    //    The native saved-appearance regression checks /AP; this cassette
    //    pins the new bytes and checks revision continuity through save.
    let steps = applied["receipt"]["steps"].as_array().expect("steps");
    assert_eq!(steps[0]["op"], "fill_form");
    assert_ne!(
        steps[0]["output_revision"]["byte_size"],
        filled["output_revision"]["byte_size"]
    );
    assert_eq!(steps[1]["source_revision"], steps[0]["output_revision"]);
    assert_eq!(steps[1]["output_revision"], applied["revision"]);
    assert_eq!(saved["revision"], applied["revision"]);
    assert_eq!(opened.last().unwrap().1["revision"], saved["revision"]);
    assert_eq!(applied["completion_state"], "edited_not_saved");
    let written = |cassette: &Cassette, tool: &str, key: &str| {
        results(cassette, tool)
            .into_iter()
            .filter_map(|(_, result)| result[key].as_str().map(str::to_string))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        written(&baseline, "pdf_edit", "output"),
        [
            format!("{REPLAY_WORKSPACE}/form-filled.pdf"),
            format!("{REPLAY_WORKSPACE}/{SAVED_FILE}")
        ]
    );
    assert_eq!(
        written(&canonical, "save_pdf", "path"),
        [format!("{REPLAY_WORKSPACE}/{SAVED_FILE}")]
    );
    // 2. Only the canonical flow names its deliverable. The baseline's
    //    recorder watched no files and pdf_edit reported its output under
    //    `output`, not the registry's `path` result key, so its loop never
    //    saw a file to select; the canonical save reports `path`.
    assert!(results(&baseline, "artifact_outputs").is_empty());
    let (selection, _) = results(&canonical, "artifact_outputs")
        .pop()
        .expect("the canonical selection");
    assert_eq!(selection["paths"], json!([saved["path"]]));
    // 3. The canonical calls name a handle and a revision the model copies
    //    from the result before; the baseline named paths.
    for (input, _) in results(&canonical, "inspect_pdf") {
        assert!(input["pdf_id"].is_string() && input["revision"].is_object());
    }
}

/// `todo_write` and `inspect` are recorded through stand-ins that restate
/// their static category. The registry is where that category lives, so a
/// drift fails here without PDFium.
#[test]
fn the_recorded_manifest_categories_are_the_registrys() {
    let cassette = Cassette::read(&committed_dir().join("cassette.json")).expect("cassette");
    for entry in &cassette.tool_manifest {
        let spec = tool_registry::find_tool(&entry.name)
            .unwrap_or_else(|| panic!("{} is not a registered tool", entry.name));
        assert_eq!(entry.category, spec.category, "{}", entry.name);
    }
}

/// Replay serves the recorded manifests and intents, and in Default mode
/// the trust policies auto-approve whatever category a call declares, so
/// neither can move the golden. Building the tools and asking them needs
/// no PDFium; a canonical call on an open handle declares its paths from
/// the server's handle, which only the recording has, so those intents are
/// held by the freshness check instead.
#[test]
fn the_recorded_manifests_and_intents_are_what_todays_tools_declare() {
    let cassette = Cassette::read(&committed_dir().join("cassette.json")).expect("cassette");
    // The recorder scrubs the workspace to REPLAY_WORKSPACE, so tools built
    // on it describe paths the way the cassette does.
    let config = config(REPLAY_WORKSPACE);
    let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![PathBuf::from(
        REPLAY_WORKSPACE,
    )])));
    let trust = Arc::new(Mutex::new(TrustManager::without_stored_resource_rules()));
    let (_, pdf_server) = run_host(&config, &trust, &sandbox, REPLAY_WORKSPACE);
    let tools = tools_for_run(&config, &sandbox, REPLAY_WORKSPACE, &pdf_server);

    assert_eq!(
        tools.iter().map(|tool| tool.name()).collect::<Vec<_>>(),
        cassette
            .tool_manifest
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        "the run's tool set moved; re-record the PDF cassette"
    );
    for (tool, recorded) in tools.iter().zip(&cassette.tool_manifest) {
        assert_eq!(
            serde_json::to_value(tool.manifest_entry()).expect("serialize"),
            serde_json::to_value(recorded).expect("serialize"),
            "{}'s manifest moved; re-record the PDF cassette",
            recorded.name
        );
    }
    let mut checked = 0;
    for (index, call) in cassette.tool_calls.iter().enumerate() {
        if !matches!(call.tool_name.as_str(), "inspect" | "open_pdf") {
            continue;
        }
        let tool = tools
            .iter()
            .find(|tool| tool.name() == call.tool_name)
            .unwrap_or_else(|| panic!("call {index} names unbuilt tool {}", call.tool_name));
        assert_eq!(
            tool.intent(&call.input),
            call.intent,
            "call {index} ({} {}): the declared intent moved; re-record the PDF cassette",
            call.tool_name,
            call.input
        );
        checked += 1;
    }
    assert_eq!(checked, 3, "the two opens and the verify");
}

/// The normalization is what makes two recordings comparable: a written
/// hash becomes the same ordered stand-in wherever it appears (a result,
/// the input that copies it, the model turn that carries that input), and
/// the source's hash stays literal. Runs without PDFium.
#[test]
fn written_hashes_become_ordered_stand_ins_everywhere_and_source_hashes_stay_literal() {
    let source = "a".repeat(64);
    let (first, second) = ("b".repeat(64), "c".repeat(64));
    let mut cassette = Cassette::read(&committed_dir().join("cassette.json")).expect("cassette");
    cassette.tool_calls.truncate(2);
    cassette.tool_calls[0].result = super::tools::ToolResult::ok(format!(
        "{{\"source\": \"{source}\", \"revision\": {{\"content_hash\": \"{first}\"}}}}"
    ));
    cassette.tool_calls[1].input = json!({"revision": {"content_hash": first}});
    cassette.tool_calls[1].result =
        super::tools::ToolResult::error(format!("stale: {second} after {first}"));
    cassette.model_turns.truncate(1);
    cassette.model_turns[0].tool_calls = Some(vec![ToolCall {
        id: "call_2".into(),
        function: ToolCallFunction {
            name: "verify_pdf_edits".into(),
            arguments: format!("{{\"revision\":{{\"content_hash\":\"{first}\"}}}}"),
        },
    }]);

    let normalized = normalize_volatile(&cassette, std::slice::from_ref(&source)).unwrap();
    let text = serde_json::to_string(&normalized).unwrap();
    assert!(!text.contains(&first) && !text.contains(&second), "{text}");
    assert!(text.contains(&source));
    let result = normalized.tool_calls[0].result.output.as_deref().unwrap();
    assert!(
        result.contains("\"content_hash\": \"written-revision-1\""),
        "{result}"
    );
    assert_eq!(
        normalized.tool_calls[1].input,
        json!({"revision": {"content_hash": "written-revision-1"}})
    );
    assert_eq!(
        normalized.tool_calls[1].result.error.as_deref(),
        Some("stale: written-revision-2 after written-revision-1")
    );
    let turn = &normalized.model_turns[0].tool_calls.as_ref().unwrap()[0];
    assert_eq!(
        serde_json::from_str::<Value>(&turn.function.arguments).unwrap(),
        normalized.tool_calls[1].input,
        "a model turn and the call it made must still match after normalization"
    );
}

/// The freshness check is only as strict as this diff: a reformatted
/// payload or a key that became `null` must still count as a difference.
#[test]
fn the_diff_names_fields_and_misses_neither_formatting_nor_absent_keys() {
    let diff = |committed: Value, today: Value| {
        let mut out = Vec::new();
        json_differences("", Some(&committed), Some(&today), &mut out);
        out
    };
    let renamed = diff(
        json!({"output": "{\n  \"visibleInRender\": true\n}"}),
        json!({"output": "{\n  \"visible_in_render\": true\n}"}),
    );
    assert_eq!(renamed.len(), 2, "{renamed:?}");
    assert!(renamed[0].starts_with("  /output/visibleInRender\n"));
    assert!(renamed[0].ends_with("today:     <absent>"));

    let reformatted = diff(
        json!({"output": "{\n  \"a\": 1\n}"}),
        json!({"output": "{\"a\":1}"}),
    );
    assert_eq!(reformatted.len(), 1, "{reformatted:?}");
    assert!(reformatted[0].starts_with("  /output\n"));

    let nulled = diff(json!({"a": 1}), json!({"a": 1, "b": null}));
    assert_eq!(nulled.len(), 1, "{nulled:?}");
    assert!(nulled[0].contains("committed: <absent>"));

    assert!(diff(json!({"a": [1, 2]}), json!({"a": [1, 2]})).is_empty());

    let geometry = |x: f64, page: u32| {
        let payload = json!({"items": [{"bbox": [x, 337.2], "page": page}]});
        json!({"output": serde_json::to_string_pretty(&payload).unwrap()})
    };
    assert!(diff(geometry(31.106, 1), geometry(31.204, 1)).is_empty());
    let moved = diff(geometry(31.106, 1), geometry(32.0, 1));
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert!(
        moved[0].starts_with("  /output/items/0/bbox/0\n"),
        "{moved:?}"
    );
    assert_eq!(diff(geometry(31.106, 1), geometry(31.204, 2)).len(), 1);
    assert_eq!(diff(json!({"x": 1.0}), json!({"x": 1.1})).len(), 1);
}

#[tokio::test]
async fn the_committed_pdf_cassette_is_what_todays_pdf_tools_return() {
    // `cargo test --lib transcript` under the update flag also runs
    // `transcript_goldens`, which rewrites the committed cassette in the
    // same pass; comparing against a file mid-rewrite proves nothing.
    if std::env::var(UPDATE_GOLDENS_ENV).is_ok() {
        eprintln!(
            "Skipping the PDF cassette freshness check: {UPDATE_GOLDENS_ENV} is re-recording \
             the committed cassette in this pass"
        );
        return;
    }
    let scratch = tempfile::tempdir().expect("scratch dir");
    let fresh_dir = scratch.path().join(SCENARIO);
    let fresh_path = match record(&fresh_dir).await.expect("record the PDF cassette") {
        Recording::Written(path) => path,
        Recording::PdfiumUnavailable(reason) => {
            eprintln!("Skipping the PDF cassette freshness check: {reason}");
            return;
        }
    };
    let fresh = serde_json::to_value(Cassette::read(&fresh_path).expect("fresh cassette"))
        .expect("serialize");
    let committed = serde_json::to_value(
        Cassette::read(&committed_dir().join("cassette.json")).expect("committed cassette"),
    )
    .expect("serialize");

    let committed = revision_comparison(&committed).expect("consistent committed revisions");
    let fresh = revision_comparison(&fresh).expect("consistent freshly verified revisions");
    let mut differences = Vec::new();
    json_differences("", Some(&committed), Some(&fresh), &mut differences);
    assert!(
        differences.is_empty(),
        "today's PDF tools no longer return what the committed cassette recorded. If the \
         change is intended, re-record with {UPDATE_GOLDENS_ENV}=1 cargo test --lib transcript \
         and read the cassette and golden diffs before committing.\n{}",
        differences.join("\n")
    );
}
