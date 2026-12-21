//! # Transcript record and replay — the agent loop's regression harness
//!
//! Every other gate in this crate proves the CODE is correct. None of them
//! prove the AGENT is good. A change to a system prompt, a tool schema, the
//! result projector, or the permission gate compiles clean, passes every
//! test, and silently changes what the model sees on every run.
//!
//! This module closes that gap the way a VCR test does:
//!
//! 1. **Record.** A real run in the desktop app writes a *cassette* — the
//!    run's inputs (profile, config, prompt, tool manifest), the model's
//!    replies turn by turn, and every tool's RAW result. Recording is
//!    opt-in through `GLASSWORK_RECORD_TRANSCRIPT` and costs a production
//!    run two decorator allocations.
//! 2. **Replay.** `tests/transcript_replay.rs` drives the REAL
//!    [`SimpleLoop`](super::simple_loop::SimpleLoop) with the recorded
//!    replies and stub tools that hand back the recorded results. No API
//!    key, no network, no database, no filesystem.
//! 3. **Diff.** Everything the loop produced — each assembled request and
//!    each emitted event, in one chronological stream — renders to a
//!    normalized text *snapshot* checked against a committed golden.
//!
//! ## The split that keeps this maintainable
//!
//! The cassette is the FIXTURE and the snapshot is the ASSERTION, and they
//! are separate files. Nothing about the request lives in the cassette, so
//! editing a system prompt rewrites one snapshot rather than invalidating
//! every recording. Re-bless with:
//!
//! ```text
//! GLASSWORK_UPDATE_TRANSCRIPT_GOLDENS=1 cargo test --lib transcript
//! ```
//!
//! ## Why the snapshot digests most text
//!
//! A snapshot that inlined every system prompt would be a 40 KB file per
//! scenario and every prompt edit would rewrite all of them. Instead each
//! scenario renders prompts and schemas as `sha=… chars=…` fingerprints,
//! and exactly one cassette sets `pinFullPrompt` so the full text is
//! pinned somewhere. A digest changing tells you THAT something moved;
//! `GLASSWORK_TRANSCRIPT_VERBOSE=1` re-renders in full to tell you what.
//!
//! ## Recording a real run: read the cassette before you commit it
//!
//! A cassette is a verbatim recording of a session on a real machine, and
//! this repository is prepared for public mirroring. [`RunRecorder::finish`]
//! scrubs credentials, the workspace path and the home directory, and
//! `no_cassette_carries_a_home_directory_or_an_address` is a tripwire for
//! what it missed. Neither can scrub PROSE, and two prose sources reach a
//! recording:
//!
//! - `repoRules` — the instruction files the host loaded. The ancestor walk
//!   reaches `$HOME/AGENTS.md`, which on a developer machine tends to open
//!   with their name and employer.
//! - `constraints` — pinned project memory, read from `~/.glasswork`.
//!
//! Record from a workspace that carries only the instruction files you mean
//! to publish, and read both fields before committing.
//!
//! ## What this does not cover
//!
//! - **Tool schemas.** Stub tools serve the recorded manifest, so a change
//!   to a tool's own parameter schema shows up only when a cassette is
//!   re-recorded. What IS live on every replay is the registry cross-check
//!   ([`tool_names_for_run`](super::tool_registry::tool_names_for_run)),
//!   which catches a tool entering or leaving a profile. A cassette
//!   recorded from real tools can close the rest of the gap by recording
//!   itself again and diffing: `pdf_transcript_baseline.rs` does this for
//!   the PDF flow, so its schemas and results cannot go stale unnoticed.
//! - **Compaction.** Replay runs with the no-op compaction strategy, so a
//!   cassette recorded from a run long enough to compact will diverge from
//!   the turn compaction fired onward. Record scenarios that fit the
//!   window.
//! - **Typed outcomes.** A stub cannot re-derive the `ToolOutcome` a real
//!   tool parses out of its own result, so effects that widen a run's
//!   scope mid-run (an approved import earning spreadsheet scope) are not
//!   replayed. `tool_gate.rs` owns those.
//! - **Streamed text.** Answer and reasoning deltas are batched on an 80 ms
//!   wall clock, so they are neither recorded nor replayed. The
//!   authoritative answer is in the golden; the deltas are preview-only.
//! - **Denied calls.** A tool the user denied never reached `execute`, so
//!   nothing was recorded for it. Replay auto-approves and the stub reports
//!   a miss, which lands in the golden as a visible divergence rather than
//!   a silent one — but it is not a faithful replay of that turn.
//! - **The malformed-call breaker.** `validation_contract` is not part of a
//!   tool manifest, so a stub declares none and the loop's repeated-
//!   validation-failure breaker never arms on replay.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::config::{AgentConfig, AgentRunProfile};
use super::event_sink::{AgentEvent, EventSink};
use super::pinned_constraints::PinnedConstraints;
use super::tools::{Tool, ToolIntent, ToolResult, ToolValidationContract};
use super::types::{ToolCategory, ToolManifestEntry};
use crate::llm::{ChatClient, ChatResponse, Message, ModelTarget, StreamDelta, ToolDefinition};

/// Bumped whenever the on-disk cassette shape changes incompatibly. The
/// replay test refuses a cassette from a different version rather than
/// deserializing it into something that looks plausible and is not.
pub const CASSETTE_SCHEMA_VERSION: u32 = 1;

/// Environment variable that turns recording on for a production run. Its
/// value is the scenario directory the cassette is written into, and the
/// directory's name becomes the scenario name:
///
/// ```text
/// GLASSWORK_RECORD_TRANSCRIPT=.../fixtures/transcripts/code-fix-failing-test
/// ```
pub const RECORD_ENV: &str = "GLASSWORK_RECORD_TRANSCRIPT";

/// Environment variable that makes the snapshot renderer inline every
/// prompt and schema instead of fingerprinting them. Debugging aid — never
/// set in CI, because the goldens are rendered in digest form.
pub const VERBOSE_ENV: &str = "GLASSWORK_TRANSCRIPT_VERBOSE";

/// Environment variable that rewrites golden snapshots instead of
/// asserting against them, following the house `GLASSWORK_UPDATE_<AREA>_
/// GOLDENS` spelling. Any value enables it, including an empty one.
pub const UPDATE_GOLDENS_ENV: &str = "GLASSWORK_UPDATE_TRANSCRIPT_GOLDENS";

// ── The cassette ──────────────────────────────────────────────────

/// One recorded run. Inputs plus everything that came back from outside
/// the loop — the model's replies and the tools' results. Deliberately
/// carries no copy of any request: the request is what replay REGENERATES,
/// and a recorded copy would rot into a second source of truth.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cassette {
    pub schema_version: u32,
    /// Directory-safe scenario name. Also the fixture directory's name.
    pub scenario: String,
    /// One cassette in the suite should set this so the full system prompt
    /// and tool schemas are pinned somewhere. See the module docs.
    #[serde(default)]
    pub pin_full_prompt: bool,
    pub profile: AgentRunProfile,
    pub session_id: String,
    pub user_prompt: String,
    pub config: AgentConfig,
    /// The run's pinned constraints as the host assembled them — the
    /// caller's own pins plus anything the extension context added, such as
    /// project memory. Recorded whole because replay cannot reach the
    /// database those additions came from.
    #[serde(default)]
    pub constraints: PinnedConstraints,
    /// Instruction-file rules the run host loaded from the workspace
    /// (AGENTS.md and friends). Recorded because the host reads them off
    /// the developer's real disk, which replay must not do.
    #[serde(default)]
    pub repo_rules: Option<String>,
    /// The tools the run actually carried, with the categories and schemas
    /// they carried them with. Replay rebuilds stub tools from this.
    pub tool_manifest: Vec<ToolManifestEntry>,
    /// The model's replies, in order.
    pub model_turns: Vec<ChatResponse>,
    /// Every tool execution, with the RAW result — the payload before
    /// `bound_tool_result_for_history` projects it. Recording the raw
    /// result is what lets replay exercise the projector.
    #[serde(default)]
    pub tool_calls: Vec<RecordedToolCall>,
}

/// One executed tool call: the input it ran on, the permission contract it
/// declared, and the result it produced.
///
/// The result is the tool's own typed `ToolResult`, captured before the
/// loop flattens it, appends its citation blocks and nudges, or projects it
/// for history. Anything later than that is the loop's own work, and replay
/// must redo it rather than replay it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedToolCall {
    pub tool_name: String,
    pub input: Value,
    /// What the tool told the gate this invocation would do. Recorded
    /// rather than recomputed because the gate decides from it: `shell`
    /// escalates itself to Destructive for some commands, and a stub that
    /// guessed would be testing the guess.
    pub intent: ToolIntent,
    pub result: ToolResult,
}

impl RecordedToolCall {
    /// Lookup key for replay: a tool's identity plus the exact input it was
    /// called with. Keying on the input rather than on call order means a
    /// denied or skipped call cannot shift every later result by one.
    ///
    /// `serde_json`'s `Map` is a `BTreeMap` unless the `preserve_order`
    /// feature is on, so the rendering is canonical — and features unify
    /// across the graph, so a future dependency could turn that on without
    /// anyone here choosing it. `key_ignores_object_key_order_…` below is
    /// the tripwire: it fails the moment that happens.
    fn key(tool_name: &str, input: &Value) -> String {
        let mut hasher = Sha256::new();
        hasher.update(tool_name.as_bytes());
        hasher.update([0x1f]);
        hasher.update(serde_json::to_string(input).unwrap_or_default().as_bytes());
        format!("{:x}", hasher.finalize())
    }
}

impl Cassette {
    pub fn read(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("could not read cassette {}: {error}", path.display()))?;
        let cassette: Self = serde_json::from_str(&text)
            .map_err(|error| format!("could not parse cassette {}: {error}", path.display()))?;
        if cassette.schema_version != CASSETTE_SCHEMA_VERSION {
            return Err(format!(
                "cassette {} is schema version {} but this build reads version {CASSETTE_SCHEMA_VERSION}; re-record it",
                path.display(),
                cassette.schema_version
            ));
        }
        Ok(cassette)
    }

    pub fn write(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|error| format!("could not serialize cassette: {error}"))?;
        std::fs::write(path, format!("{text}\n"))
            .map_err(|error| format!("could not write {}: {error}", path.display()))
    }
}

// ── Recording (production side) ───────────────────────────────────

/// Accumulates a cassette while a real run executes. Shared by the two
/// decorators below; neither owns the data.
pub struct RunRecorder {
    /// Where `finish` writes. Held here so the env variable is read once,
    /// by the module that owns its meaning.
    scenario_dir: PathBuf,
    state: Mutex<RecorderState>,
}

struct RecorderState {
    cassette: Cassette,
}

impl RunRecorder {
    /// `tool_manifest` comes from the built tools' `manifest_entry()`, so
    /// the recording carries the real categories and schemas rather than
    /// the ones the wire format happens to expose. The scenario name is not
    /// taken here — [`RunRecorder::finish`] derives it from the directory
    /// the cassette lands in.
    /// A recorder for this run, or `None` when recording is off.
    #[allow(clippy::too_many_arguments)]
    pub fn from_env(
        profile: AgentRunProfile,
        session_id: impl Into<String>,
        user_prompt: impl Into<String>,
        config: AgentConfig,
        constraints: PinnedConstraints,
        repo_rules: Option<String>,
        tool_manifest: Vec<ToolManifestEntry>,
    ) -> Option<Arc<Self>> {
        let directory = std::env::var(RECORD_ENV).ok()?;
        if directory.trim().is_empty() {
            return None;
        }
        Some(Arc::new(Self::new(
            PathBuf::from(directory),
            profile,
            session_id,
            user_prompt,
            config,
            constraints,
            repo_rules,
            tool_manifest,
        )))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        scenario_dir: PathBuf,
        profile: AgentRunProfile,
        session_id: impl Into<String>,
        user_prompt: impl Into<String>,
        config: AgentConfig,
        constraints: PinnedConstraints,
        repo_rules: Option<String>,
        tool_manifest: Vec<ToolManifestEntry>,
    ) -> Self {
        Self {
            scenario_dir,
            state: Mutex::new(RecorderState {
                cassette: Cassette {
                    schema_version: CASSETTE_SCHEMA_VERSION,
                    scenario: String::new(),
                    pin_full_prompt: false,
                    profile,
                    session_id: session_id.into(),
                    user_prompt: user_prompt.into(),
                    config,
                    constraints,
                    repo_rules,
                    tool_manifest,
                    model_turns: Vec::new(),
                    tool_calls: Vec::new(),
                },
            }),
        }
    }

    fn record_model_turn(&self, response: &ChatResponse) {
        self.state
            .lock()
            .cassette
            .model_turns
            .push(response.clone());
    }

    fn record_tool_call(&self, call: RecordedToolCall) {
        self.state.lock().cassette.tool_calls.push(call);
    }

    /// Scrub the accumulated recording and write it to
    /// `<scenario_dir>/cassette.json`. The directory's name becomes the
    /// scenario name. Returns the file path.
    ///
    /// The scrub is not optional and not a flag: a cassette is committed to
    /// a repository prepared for public mirroring, and it holds the run's
    /// file contents, shell output, and prompts verbatim. Anything left in
    /// here is published.
    pub fn finish(&self) -> Result<PathBuf, String> {
        let mut cassette = self.state.lock().cassette.clone();
        cassette.scenario = self
            .scenario_dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or_else(|| {
                format!(
                    "{RECORD_ENV} must name a scenario directory, not {}",
                    self.scenario_dir.display()
                )
            })?;
        scrub_cassette(&mut cassette);
        let path = self.scenario_dir.join("cassette.json");
        cassette.write(&path)?;
        Ok(path)
    }
}

/// Replace machine-identifying and secret-shaped text throughout a
/// recording. Runs at RECORD time so nothing sensitive ever reaches disk.
///
/// It works over the cassette's whole JSON form rather than field by field.
/// A field-by-field scrub is a list that has to be extended every time the
/// recorded types grow a string, and the fields it forgets are published:
/// `ChatResponse::reasoning_details` is raw provider JSON restating whatever
/// the model just read, `AgentConfig::base_url` is a private inference
/// endpoint, `AgentConfig::attachments` carries absolute paths and the full
/// bytes of anything pasted into the composer. Scrubbing the serialized
/// form reaches all of them, and reaches whatever is added next.
fn scrub_cassette(cassette: &mut Cassette) {
    let workspace = cassette
        .config
        .working_directory
        .clone()
        // A pathologically short workspace ("/" on a misconfigured host)
        // would rewrite every path in the recording into nonsense.
        .filter(|path| path.len() >= 4);
    let home = dirs::home_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .filter(|path| path.len() >= 4);
    let scrub = |text: &mut String| {
        if let Some(workspace) = workspace.as_deref() {
            *text = text.replace(workspace, REPLAY_WORKSPACE);
        }
        if let Some(home) = home.as_deref() {
            *text = text.replace(home, "/home/user");
        }
        *text = crate::llm::redact::redact_export_text(text);
    };

    let mut value = match serde_json::to_value(&*cassette) {
        Ok(value) => value,
        Err(error) => {
            // Never write a recording that could not be scrubbed.
            tracing::error!(target: "transcript", "could not scrub cassette: {error}");
            *cassette = Cassette {
                model_turns: Vec::new(),
                tool_calls: Vec::new(),
                ..cassette.clone()
            };
            return;
        }
    };
    scrub_json(&mut value, &scrub);
    if let Ok(scrubbed) = serde_json::from_value::<Cassette>(value) {
        *cassette = scrubbed;
    }

    // A tool call's arguments ride the recording TWICE: parsed, as
    // `RecordedToolCall::input`, and as the raw JSON string the model
    // emitted. The pass above rewrote the parsed copy path-by-path and the
    // raw copy as flat text, and those two agree only while the workspace
    // path survives JSON encoding unchanged — which a Windows path, with
    // its escaped backslashes, does not. Re-scrub the raw copy through the
    // parser so both representations say the same thing, or every replayed
    // tool call on a Windows recording misses its result.
    for turn in cassette.model_turns.iter_mut() {
        for call in turn.tool_calls.iter_mut().flatten() {
            let Ok(mut parsed) = serde_json::from_str::<Value>(&call.function.arguments) else {
                continue;
            };
            scrub_json(&mut parsed, &scrub);
            if let Ok(rendered) = serde_json::to_string(&parsed) {
                call.function.arguments = rendered;
            }
        }
    }

    // Credentials and machine identity never belong in a fixture, and a
    // recorded attachment is a file the developer pasted in, inlined.
    cassette.config.api_key = None;
    cassette.config.base_url = None;
    cassette.config.attachments.clear();
    cassette.config.working_directory = Some(REPLAY_WORKSPACE.to_string());
    cassette.session_id = "replay-session".to_string();
}

/// Apply `scrub` to every string inside a JSON value.
fn scrub_json(value: &mut Value, scrub: &dyn Fn(&mut String)) {
    match value {
        Value::String(text) => scrub(text),
        Value::Array(items) => items.iter_mut().for_each(|item| scrub_json(item, scrub)),
        Value::Object(map) => map.values_mut().for_each(|item| scrub_json(item, scrub)),
        _ => {}
    }
}

/// Wraps the production `ChatClient` and records each reply.
pub struct RecordingChatClient {
    inner: Arc<dyn ChatClient>,
    recorder: Arc<RunRecorder>,
}

impl RecordingChatClient {
    pub fn new(inner: Arc<dyn ChatClient>, recorder: Arc<RunRecorder>) -> Self {
        Self { inner, recorder }
    }
}

#[async_trait]
impl ChatClient for RecordingChatClient {
    async fn chat(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        let response = self.inner.chat(target, messages, tools).await?;
        self.recorder.record_model_turn(&response);
        Ok(response)
    }

    async fn chat_streamed(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        let response = self
            .inner
            .chat_streamed(target, messages, tools, on_delta)
            .await?;
        self.recorder.record_model_turn(&response);
        Ok(response)
    }

    async fn chat_one_shot(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        // Deliberately unrecorded: the compaction summariser's one-shot
        // calls are not turns of the conversation, and replaying them in
        // sequence with the real turns would desynchronise the script.
        self.inner.chat_one_shot(target, messages, tools).await
    }
}

/// Wraps one production tool: delegates its whole contract, records what
/// it returned, and hands the real result straight back.
///
/// Recording HERE rather than off the event stream is what makes a cassette
/// replayable. By the time a result reaches an event the loop has already
/// flattened `ToolResult` into text and appended its citation blocks, its
/// artifact-verify reminder, and its office/python nudge — so a stub that
/// returned that text would have those decorations applied to it a second
/// time on replay.
pub struct RecordingTool {
    inner: Box<dyn Tool + Send + Sync>,
    recorder: Arc<RunRecorder>,
}

impl RecordingTool {
    /// Wrap every tool of a run. The tools keep their exact names: the loop
    /// looks up writable paths, result paths, and trust policies BY NAME in
    /// the registry, so a renamed decorator would silently change
    /// behaviour.
    pub fn wrap_all(
        tools: Vec<Box<dyn Tool + Send + Sync>>,
        recorder: Arc<RunRecorder>,
    ) -> Vec<Box<dyn Tool + Send + Sync>> {
        tools
            .into_iter()
            .map(|inner| {
                Box::new(RecordingTool {
                    inner,
                    recorder: recorder.clone(),
                }) as Box<dyn Tool + Send + Sync>
            })
            .collect()
    }
}

#[async_trait]
impl Tool for RecordingTool {
    fn executes_arbitrary_code(&self) -> bool {
        self.inner.executes_arbitrary_code()
    }

    fn name(&self) -> &str {
        self.inner.name()
    }

    fn description(&self) -> &str {
        self.inner.description()
    }

    fn parameters_schema(&self) -> Value {
        self.inner.parameters_schema()
    }

    fn category(&self) -> ToolCategory {
        self.inner.category()
    }

    fn side_effects(&self) -> &str {
        self.inner.side_effects()
    }

    fn intent(&self, input: &Value) -> ToolIntent {
        self.inner.intent(input)
    }

    fn validate_input(&self, input: &Value) -> Result<(), String> {
        self.inner.validate_input(input)
    }
    fn progress_semantics(
        &self,
        input: &Value,
        result: &ToolResult,
    ) -> super::run_control::ToolProgress {
        self.inner.progress_semantics(input, result)
    }
    fn input_for_record(&self, input: &Value) -> Value {
        self.inner.input_for_record(input)
    }
    fn selects_run_outputs(&self) -> bool {
        self.inner.selects_run_outputs()
    }

    fn evidence_from_result(
        &self,
        input: &Value,
        result: &ToolResult,
    ) -> Vec<super::evidence::EvidenceRecord> {
        self.inner.evidence_from_result(input, result)
    }

    fn outcome(&self, input: &Value, result: &ToolResult) -> super::tools::ToolOutcome {
        self.inner.outcome(input, result)
    }

    fn effects_after_failure(
        &self,
        input: &Value,
        result: &ToolResult,
    ) -> Vec<super::tools::ToolEffect> {
        self.inner.effects_after_failure(input, result)
    }

    fn validation_contract(&self) -> Option<ToolValidationContract> {
        self.inner.validation_contract()
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let intent = self.inner.intent(&input);
        let mut result = self.inner.execute(input.clone()).await;
        // Persist the producer's execution-time judgment, including verified
        // Waiting. Replay must not re-infer it from permission category.
        result.progress = Some(self.inner.progress_semantics(&input, &result));
        self.recorder.record_tool_call(RecordedToolCall {
            tool_name: self.inner.name().to_string(),
            input,
            intent,
            result: result.clone(),
        });
        result
    }
}

// ── Replay (test side) ────────────────────────────────────────────

/// The working directory every replayed run reports. A literal, not a real
/// path: replay tools never touch the filesystem, and a real temp directory
/// would put a random path in the system prompt.
pub const REPLAY_WORKSPACE: &str = "/workspace";

/// One chronological transcript of a replayed run. The replay chat client
/// and the capturing event sink both append here, so requests and events
/// interleave in the order the loop produced them.
#[derive(Default)]
pub struct ReplayLog {
    entries: Mutex<Vec<LogEntry>>,
    sequence: AtomicU64,
}

enum LogEntry {
    Request {
        messages: Vec<Message>,
        tools: Vec<ToolDefinition>,
    },
    Event(AgentEvent),
}

impl ReplayLog {
    pub fn new() -> Self {
        Self::default()
    }

    fn push(&self, entry: LogEntry) {
        self.sequence.fetch_add(1, Ordering::SeqCst);
        self.entries.lock().push(entry);
    }

    /// The emitted events alone, in order: what `struggle::classify` reads.
    pub fn events(&self) -> Vec<AgentEvent> {
        self.entries
            .lock()
            .iter()
            .filter_map(|entry| match entry {
                LogEntry::Event(event) => Some(event.clone()),
                LogEntry::Request { .. } => None,
            })
            .collect()
    }
}

/// Serves recorded model replies.
///
/// It implements `chat_streamed` as well as `chat` because production
/// always tries the streamed path first, and the loop emits a
/// `drafting_tool_call` progress event off a `ToolCallPending` delta. Those
/// deltas are one-per-tool-call and therefore deterministic.
///
/// Answer and reasoning deltas are deliberately NOT replayed. The forwarder
/// batches them on an 80 ms wall clock, so their count and boundaries
/// depend on arrival timing rather than on content — a guaranteed flaky
/// golden. They are preview-only and never part of the authoritative
/// answer, which the snapshot records in full.
pub struct ReplayChatClient {
    turns: Mutex<std::collections::VecDeque<ChatResponse>>,
    log: Arc<ReplayLog>,
}

impl ReplayChatClient {
    pub fn new(turns: Vec<ChatResponse>, log: Arc<ReplayLog>) -> Self {
        Self {
            turns: Mutex::new(turns.into()),
            log,
        }
    }

    /// Recorded turns the loop never asked for. Non-zero after a replay
    /// means the recorded run took a round the replay did not, so the
    /// golden is missing something the recording saw.
    pub fn unserved(&self) -> usize {
        self.turns.lock().len()
    }
}

#[async_trait]
impl ChatClient for ReplayChatClient {
    async fn chat(
        &self,
        _target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        self.log.push(LogEntry::Request {
            messages,
            tools: tools.map(<[ToolDefinition]>::to_vec).unwrap_or_default(),
        });
        match self.turns.lock().pop_front() {
            Some(response) => Ok(response),
            // The loop asked for a turn the recording does not have, which
            // means replay diverged from the recorded run. Say so in the
            // error rather than looping on the last reply.
            None => Err(
                "transcript replay: the loop requested more model turns than the cassette recorded"
                    .into(),
            ),
        }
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

/// Appends every emitted event to the shared log.
pub struct CapturingEventSink {
    log: Arc<ReplayLog>,
}

impl CapturingEventSink {
    pub fn new(log: Arc<ReplayLog>) -> Self {
        Self { log }
    }
}

#[async_trait]
impl EventSink for CapturingEventSink {
    async fn emit(&self, event: AgentEvent) {
        self.log.push(LogEntry::Event(event));
    }
}

/// A tool that carries a recorded tool's whole identity — name,
/// description, schema, category, side effects — and returns its recorded
/// result and its recorded permission contract instead of executing.
///
/// Identity matters more than it looks. `ToolGate` reads two different
/// category surfaces at two different junctures: the static `category()`
/// for the Plan check, and the per-invocation `intent().category` for
/// accept-edits eligibility and the destructive backstop. `shell` is
/// statically Write and dynamically escalates itself to Destructive for
/// some commands, so replaying the recorded intent is the only way the
/// replayed run takes the permission path the recorded one took.
pub struct RecordedTool {
    entry: ToolManifestEntry,
    /// Recorded calls for this tool, keyed by input. A tool called twice
    /// with identical input replays its results in order.
    calls: Mutex<HashMap<String, std::collections::VecDeque<RecordedToolCall>>>,
    /// A second, read-only index for `intent()`, which the gate calls
    /// before `execute` and which must not consume a recorded call.
    intents: HashMap<String, ToolIntent>,
}

impl RecordedTool {
    pub fn new(entry: ToolManifestEntry, calls: Vec<RecordedToolCall>) -> Self {
        let mut by_input: HashMap<String, std::collections::VecDeque<RecordedToolCall>> =
            HashMap::new();
        let mut intents: HashMap<String, ToolIntent> = HashMap::new();
        for call in calls {
            let key = RecordedToolCall::key(&call.tool_name, &call.input);
            intents.entry(key.clone()).or_insert(call.intent.clone());
            by_input.entry(key).or_default().push_back(call);
        }
        Self {
            entry,
            calls: Mutex::new(by_input),
            intents,
        }
    }

    /// Build the full stub tool set for a cassette.
    pub fn tool_set(cassette: &Cassette) -> Vec<Box<dyn Tool + Send + Sync>> {
        cassette
            .tool_manifest
            .iter()
            .map(|entry| {
                let calls = cassette
                    .tool_calls
                    .iter()
                    .filter(|call| call.tool_name == entry.name)
                    .cloned()
                    .collect();
                Box::new(RecordedTool::new(entry.clone(), calls)) as Box<dyn Tool + Send + Sync>
            })
            .collect()
    }
}

#[async_trait]
impl Tool for RecordedTool {
    fn name(&self) -> &str {
        &self.entry.name
    }

    fn description(&self) -> &str {
        &self.entry.description
    }

    fn parameters_schema(&self) -> Value {
        self.entry.parameters_schema.clone()
    }

    fn category(&self) -> ToolCategory {
        self.entry.category
    }

    fn side_effects(&self) -> &str {
        &self.entry.side_effects
    }

    fn intent(&self, input: &Value) -> ToolIntent {
        // An unrecorded input falls back to the plain category contract.
        // That is the trait's own default, so an unmatched call is gated
        // exactly as a tool that declares nothing would be — never more
        // permissively.
        self.intents
            .get(&RecordedToolCall::key(&self.entry.name, input))
            .cloned()
            .unwrap_or_else(|| ToolIntent::new(self.entry.category))
    }

    async fn execute(&self, input: Value) -> ToolResult {
        let key = RecordedToolCall::key(&self.entry.name, &input);
        let recorded = self
            .calls
            .lock()
            .get_mut(&key)
            .and_then(|queue| queue.pop_front());
        match recorded {
            Some(call) => call.result,
            // A miss means the loop called this tool with an input the
            // recorded run never produced — a real divergence. Return it as
            // a tool error so it lands in the snapshot beside the call that
            // caused it, instead of panicking with no context.
            None => ToolResult::error(format!(
                "transcript replay: no recorded result for {} with this input",
                self.entry.name
            )),
        }
    }
}

// ── Snapshot rendering ────────────────────────────────────────────

/// How much of a message body to show before fingerprinting the rest.
const BODY_PREVIEW_CHARS: usize = 160;

/// Render the whole replayed run as normalized, diffable text.
///
/// `registry_tools` is the tool list the LIVE registry produces for this
/// cassette's profile and config. It is rendered into the header so a tool
/// entering or leaving a profile shows up as a snapshot diff even though
/// the stub tools come from the recording.
pub fn render_snapshot(
    cassette: &Cassette,
    log: &ReplayLog,
    registry_tools: &[String],
    final_answer: &Result<String, String>,
) -> String {
    let verbose = std::env::var(VERBOSE_ENV).is_ok_and(|value| value == "1");
    let mut out = String::new();

    out.push_str(&format!("scenario: {}\n", cassette.scenario));
    out.push_str(&format!("profile: {:?}\n", cassette.profile));
    out.push_str(&format!(
        "permission-mode: {:?}\n",
        cassette.config.effective_permission_mode()
    ));
    out.push_str(&format!("registry-tools: {}\n", registry_tools.join(", ")));
    out.push_str(&format!(
        "cassette-tools: {}\n",
        cassette
            .tool_manifest
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    ));
    out.push_str(&format!("pinned-prompt: {}\n", cassette.pin_full_prompt));

    // The pin expands the first request only. The tool list is built once
    // per run and the system prompt is rebuilt from the same parts every
    // turn, so expanding all four requests would quadruple the file and
    // turn a one-word prompt edit into four identical diff hunks. A prompt
    // that genuinely changes mid-run still shows: later requests carry the
    // digest, and the digest would move.
    let pin = cassette.pin_full_prompt;
    let mut request_number = 0;
    for entry in log.entries.lock().iter() {
        match entry {
            LogEntry::Request { messages, tools } => {
                request_number += 1;
                let expand = verbose || (pin && request_number == 1);
                out.push_str(&format!("\n== request {request_number} ==\n"));
                out.push_str(&render_tools(tools, expand));
                for (index, message) in messages.iter().enumerate() {
                    let expand_body = verbose
                        || (expand && matches!(message.role, crate::llm::MessageRole::System));
                    out.push_str(&render_message(index, message, expand_body));
                }
            }
            LogEntry::Event(event) => {
                out.push_str(&render_event(event));
            }
        }
    }

    out.push_str("\n== outcome ==\n");
    match final_answer {
        Ok(answer) => out.push_str(&format!("ok: {}\n", preview(answer))),
        Err(error) => out.push_str(&format!("err: {}\n", preview(error))),
    }
    normalize(&out)
}

fn render_tools(tools: &[ToolDefinition], full: bool) -> String {
    // Every fingerprint below is taken over NORMALIZED text. A digest of the
    // raw text would be a digest of today's date and this machine's OS —
    // `normalize` rewrites those in the rendered output, but it cannot
    // un-hash a digest, so the golden would fail tomorrow and on any host
    // but the one that blessed it.
    if tools.is_empty() {
        return "tools: (none)\n".to_string();
    }
    if full {
        let mut out = format!("tools: {}\n", tools.len());
        for tool in tools {
            out.push_str(&format!("  --- {} ---\n", tool.name));
            for line in normalize(&tool.description).lines() {
                out.push_str(&format!("  | {line}\n"));
            }
            let schema =
                serde_json::to_string_pretty(&tool.parameters).unwrap_or_else(|_| "{}".to_string());
            for line in normalize(&schema).lines() {
                out.push_str(&format!("  # {line}\n"));
            }
        }
        return out;
    }
    let rendered = tools
        .iter()
        .map(|tool| {
            let schema =
                serde_json::to_string(&tool.parameters).unwrap_or_else(|_| "{}".to_string());
            format!(
                "{}#{}/{}",
                tool.name,
                digest(&normalize(&tool.description)),
                digest(&normalize(&schema))
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!("tools: {} [{rendered}]\n", tools.len())
}

fn render_message(index: usize, message: &Message, full: bool) -> String {
    // Normalized BEFORE it is measured or hashed — see `render_tools`. The
    // system prompt carries the environment block, so this is the line that
    // decides whether the golden survives midnight and a Linux runner.
    let content = normalize(&message.content);
    let role = format!("{:?}", message.role).to_lowercase();
    let mut head = format!("  [{index}] {role:<9}");
    if let Some(name) = message.name.as_deref() {
        head.push_str(&format!(" name={name}"));
    }
    if let Some(id) = message.tool_call_id.as_deref() {
        head.push_str(&format!(" id={id}"));
    }
    if let Some(calls) = message.tool_calls.as_deref() {
        for call in calls {
            head.push_str(&format!(
                " call={}({})",
                call.function.name,
                one_line(&call.function.arguments)
            ));
        }
    }
    if let Some(images) = message.images.as_deref() {
        head.push_str(&format!(" images={}", images.len()));
    }
    if full {
        head.push('\n');
        for line in content.lines() {
            head.push_str("      |");
            if !line.is_empty() {
                head.push(' ');
                head.push_str(line);
            }
            head.push('\n');
        }
        return head;
    }
    head.push_str(&format!(
        " chars={} sha={} {}\n",
        content.chars().count(),
        digest(&content),
        preview(&content)
    ));
    head
}

fn render_event(event: &AgentEvent) -> String {
    let payload = event.payload();
    let body = match &payload {
        Value::Object(map) => {
            let mut fields: Vec<String> = map
                .iter()
                .filter(|(key, _)| !is_noisy_event_field(key))
                .map(|(key, value)| format!("{key}={}", one_line(&render_value(value))))
                .collect();
            fields.sort();
            fields.join(" ")
        }
        other => one_line(&other.to_string()),
    };
    format!("  · {} {body}\n", event.name())
}

/// Fields dropped from the snapshot because they vary run to run or would
/// churn on every unrelated edit.
///
/// The token estimates go for a subtler reason than the clock does: they
/// are computed over the system prompt, whose environment block carries the
/// host's OS name — so the same code produces a different estimate on a
/// developer's Mac and on a Linux runner. What the estimates would have
/// caught, the system-prompt digest catches directly.
fn is_noisy_event_field(key: &str) -> bool {
    matches!(
        key,
        "sessionId"
            | "durationMs"
            | "modelDurationMs"
            | "promptTokens"
            | "completionTokens"
            | "totalTokens"
            | "cachedPromptTokens"
            | "systemTokensEst"
            | "toolDefTokensEst"
            | "historyTokensEst"
    )
}

fn render_value(value: &Value) -> String {
    match value {
        Value::String(text) if text.chars().count() > BODY_PREVIEW_CHARS => {
            let text = normalize(text);
            format!(
                "<chars={} sha={} {}>",
                text.chars().count(),
                digest(&text),
                preview(&text)
            )
        }
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn digest(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    format!("{:x}", hasher.finalize())[..12].to_string()
}

fn preview(text: &str) -> String {
    let flat = one_line(text);
    let chars: Vec<char> = flat.chars().collect();
    if chars.len() <= BODY_PREVIEW_CHARS {
        return format!("\"{}\"", chars.iter().collect::<String>());
    }
    format!(
        "\"{}…\"",
        chars[..BODY_PREVIEW_CHARS].iter().collect::<String>()
    )
}

fn one_line(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "")
        .replace('\t', "\\t")
        .replace('"', "\\\"")
}

/// Erase the handful of things that legitimately differ between two
/// machines running identical code. Everything else must match exactly.
fn normalize(text: &str) -> String {
    let mut out = text.to_string();

    // The environment block in the system prompt: today's date, the host
    // platform, and the app version. All three are correct to send and
    // impossible to pin.
    out = regex_replace(
        &out,
        r"Today’s date: \d{4}-\d{2}-\d{2}",
        "Today’s date: <DATE>",
    );
    out = regex_replace(
        &out,
        r"Today's date: \d{4}-\d{2}-\d{2}",
        "Today's date: <DATE>",
    );
    out = regex_replace(
        &out,
        r"Platform: [a-z0-9_]+ \([a-z0-9_]+\)",
        "Platform: <OS> (<ARCH>)",
    );
    out = regex_replace(
        &out,
        r"App: GlassWork \d+\.\d+\.\d+[^\s\\]*",
        "App: GlassWork <VERSION>",
    );
    // Ids minted per run.
    out = regex_replace(
        &out,
        r"\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b",
        "<UUID>",
    );
    // A tool-result handle, minted per run and referenced from the
    // projection the loop writes into history.
    out = regex_replace(&out, r"trh_[0-9a-fA-F-]{8,36}", "<HANDLE>");
    out
}

fn regex_replace(text: &str, pattern: &str, replacement: &str) -> String {
    match regex::Regex::new(pattern) {
        Ok(regex) => regex.replace_all(text, replacement).into_owned(),
        Err(error) => {
            debug_assert!(false, "bad normalization pattern {pattern}: {error}");
            text.to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{ToolCall, ToolCallFunction};
    use crate::security::sandbox::FileOperation;

    fn manifest_entry(name: &str) -> ToolManifestEntry {
        ToolManifestEntry {
            name: name.to_string(),
            category: ToolCategory::Read,
            description: format!("{name} description"),
            side_effects: "none".to_string(),
            parameters_schema: serde_json::json!({"type": "object"}),
        }
    }

    fn recorded(command: &str, output: &str) -> RecordedToolCall {
        RecordedToolCall {
            tool_name: "shell".to_string(),
            input: serde_json::json!({ "command": command }),
            intent: ToolIntent::new(ToolCategory::Write),
            result: ToolResult::ok(output.to_string()),
        }
    }

    #[tokio::test]
    async fn recording_and_replay_preserve_verified_waiting_without_reinferring_intent() {
        use super::super::run_control::{ProgressAction, RunControl, ToolProgress};
        struct Pending;
        #[async_trait]
        impl Tool for Pending {
            fn name(&self) -> &str {
                "inspect"
            }
            fn description(&self) -> &str {
                "synthetic verified pending producer"
            }
            fn parameters_schema(&self) -> Value {
                serde_json::json!({"type":"object"})
            }
            fn category(&self) -> ToolCategory {
                ToolCategory::Read
            }
            fn side_effects(&self) -> &str {
                "none"
            }
            fn progress_semantics(&self, _: &Value, result: &ToolResult) -> ToolProgress {
                if result.success && result.output.as_deref() == Some("pending") {
                    ToolProgress::Waiting
                } else {
                    ToolProgress::Evidence
                }
            }
            fn input_for_record(&self, _: &Value) -> Value {
                serde_json::json!({"safe":true})
            }
            fn selects_run_outputs(&self) -> bool {
                true
            }
            async fn execute(&self, _: Value) -> ToolResult {
                ToolResult::ok("pending")
            }
        }
        let recorder = Arc::new(RunRecorder::new(
            PathBuf::new(),
            AgentRunProfile::Workroom,
            "test",
            "test",
            AgentConfig::default(),
            PinnedConstraints::new(),
            None,
            Vec::new(),
        ));
        let wrapped = RecordingTool::wrap_all(vec![Box::new(Pending)], recorder.clone());
        let input = serde_json::json!({});
        let plain = Pending.execute(input.clone()).await;
        assert_eq!(
            wrapped[0].input_for_record(&input),
            serde_json::json!({"safe":true})
        );
        assert!(wrapped[0].selects_run_outputs());
        for _ in 0..45 {
            let result = wrapped[0].execute(input.clone()).await;
            assert_eq!(
                wrapped[0].progress_semantics(&input, &result),
                Pending.progress_semantics(&input, &plain)
            );
        }
        let calls = recorder.state.lock().cassette.tool_calls.clone();
        let encoded = serde_json::to_string(&calls).unwrap();
        let calls: Vec<RecordedToolCall> = serde_json::from_str(&encoded).unwrap();
        let replay = RecordedTool::new(wrapped[0].manifest_entry(), calls);
        let mut control = RunControl::default();
        for _ in 0..45 {
            let result = replay.execute(input.clone()).await;
            let progress = replay.progress_semantics(&input, &result);
            assert_eq!(progress, ToolProgress::Waiting);
            assert_eq!(
                control.observe("inspect".into(), "pending".into(), result.success, progress),
                ProgressAction::Continue
            );
        }
        let legacy = serde_json::json!({"success":true,"output":"pending","error":null});
        let legacy: ToolResult = serde_json::from_value(legacy).unwrap();
        assert!(
            legacy.progress.is_none(),
            "old traces must not invent Waiting"
        );
        assert_eq!(
            replay.progress_semantics(&input, &legacy),
            ToolProgress::Evidence
        );
    }

    #[test]
    fn recording_wrapper_preserves_input_validation_before_any_execution() {
        struct ValidatedTool;
        #[async_trait]
        impl Tool for ValidatedTool {
            fn name(&self) -> &str {
                "validated"
            }
            fn description(&self) -> &str {
                "test"
            }
            fn parameters_schema(&self) -> Value {
                serde_json::json!({"type":"object"})
            }
            fn category(&self) -> ToolCategory {
                ToolCategory::Read
            }
            fn side_effects(&self) -> &str {
                "none"
            }
            fn validate_input(&self, input: &Value) -> Result<(), String> {
                if input.get("target").and_then(Value::as_str).is_some() {
                    Ok(())
                } else {
                    Err("Missing top-level target".into())
                }
            }
            async fn execute(&self, _input: Value) -> ToolResult {
                panic!("validation must not execute the tool")
            }
        }
        let recorder = Arc::new(RunRecorder::new(
            PathBuf::new(),
            AgentRunProfile::Workroom,
            "test",
            "test",
            AgentConfig::default(),
            PinnedConstraints::new(),
            None,
            Vec::new(),
        ));
        let tools = RecordingTool::wrap_all(vec![Box::new(ValidatedTool)], recorder.clone());
        assert_eq!(
            tools[0].validate_input(&serde_json::json!({"request":{"target":"a"}})),
            Err("Missing top-level target".into())
        );
        assert!(tools[0]
            .validate_input(&serde_json::json!({"target":"a"}))
            .is_ok());
        assert!(recorder.state.lock().cassette.tool_calls.is_empty());
    }

    #[test]
    fn recorded_results_match_on_input_not_on_call_order() {
        let tool = RecordedTool::new(
            manifest_entry("shell"),
            vec![recorded("a", "result a"), recorded("b", "result b")],
        );
        // Ask for the SECOND recorded call first. Order-keyed matching
        // would hand back "result a".
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(tool.execute(serde_json::json!({"command": "b"})));
        assert_eq!(result.output.as_deref(), Some("result b"));
    }

    #[test]
    fn key_ignores_object_key_order_so_a_reordered_input_still_matches() {
        let tool = RecordedTool::new(
            manifest_entry("text_edit"),
            vec![RecordedToolCall {
                tool_name: "text_edit".to_string(),
                input: serde_json::json!({"path": "a.rs", "mode": "replace"}),
                intent: ToolIntent::new(ToolCategory::Write),
                result: ToolResult::ok("done".to_string()),
            }],
        );
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(tool.execute(serde_json::json!({"mode": "replace", "path": "a.rs"})));
        assert_eq!(result.output.as_deref(), Some("done"));
    }

    #[test]
    fn a_tool_called_twice_with_one_input_replays_in_order() {
        let tool = RecordedTool::new(
            manifest_entry("shell"),
            vec![
                recorded("cargo test", "failed"),
                recorded("cargo test", "passed"),
            ],
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let input = serde_json::json!({"command": "cargo test"});
        assert_eq!(
            runtime
                .block_on(tool.execute(input.clone()))
                .output
                .as_deref(),
            Some("failed")
        );
        assert_eq!(
            runtime.block_on(tool.execute(input)).output.as_deref(),
            Some("passed")
        );
    }

    #[test]
    fn a_miss_reports_divergence_instead_of_serving_the_wrong_result() {
        let tool = RecordedTool::new(manifest_entry("shell"), Vec::new());
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(tool.execute(serde_json::json!({"command": "ls"})));
        assert!(!result.success);
        assert!(result
            .error
            .unwrap_or_default()
            .contains("no recorded result"));
    }

    /// The gate reads the per-invocation intent, and `shell` escalates
    /// itself to Destructive for some commands. A stub that returned the
    /// static category would replay a destructive command down the
    /// non-destructive path.
    #[test]
    fn the_stub_replays_the_recorded_intent_including_an_escalated_category() {
        let mut entry = manifest_entry("shell");
        entry.category = ToolCategory::Write;
        let mut call = recorded("rm -rf build", "removed");
        call.intent = ToolIntent::new(ToolCategory::Destructive).with_resource(
            super::super::tools::ToolResourceIntent::ShellCommand("rm -rf build".to_string()),
        );
        let tool = RecordedTool::new(entry, vec![call]);
        let input = serde_json::json!({"command": "rm -rf build"});
        assert_eq!(tool.category(), ToolCategory::Write);
        assert_eq!(tool.intent(&input).category, ToolCategory::Destructive);
        // Reading the intent must not consume the recorded result.
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(tool.execute(input));
        assert_eq!(result.output.as_deref(), Some("removed"));
    }

    #[test]
    fn an_unrecorded_input_gets_the_plain_category_contract_never_a_wider_one() {
        let tool = RecordedTool::new(manifest_entry("shell"), Vec::new());
        let intent = tool.intent(&serde_json::json!({"command": "ls"}));
        assert_eq!(intent.category, ToolCategory::Read);
        assert!(intent.paths.is_empty());
    }

    #[test]
    fn normalization_erases_the_environment_block_but_keeps_its_shape() {
        let block =
            "Today\u{2019}s date: 2026-09-10\nPlatform: macos (aarch64)\nApp: GlassWork 1.1.8\n";
        let normalized = normalize(block);
        assert_eq!(
            normalized,
            "Today\u{2019}s date: <DATE>\nPlatform: <OS> (<ARCH>)\nApp: GlassWork <VERSION>\n"
        );
    }

    #[test]
    fn normalization_erases_run_minted_uuids_and_result_handles() {
        assert_eq!(
            normalize("run 9f2a1c3d-4b5e-6f70-8192-a3b4c5d6e7f8 finished"),
            "run <UUID> finished"
        );
        assert_eq!(
            normalize("resultHandle: trh_0f3a91c2b7d4e5f60718293a4b5c6d7e"),
            "resultHandle: <HANDLE>"
        );
    }

    #[test]
    fn scrubbing_reaches_every_string_in_the_recording_not_a_list_of_fields() {
        let mut cassette = Cassette {
            schema_version: CASSETTE_SCHEMA_VERSION,
            scenario: "demo".to_string(),
            pin_full_prompt: false,
            profile: AgentRunProfile::Code,
            session_id: "real-session".to_string(),
            user_prompt: "look in /Users/someone/Repo/src".to_string(),
            config: AgentConfig {
                working_directory: Some("/Users/someone/Repo".to_string()),
                api_key: Some("sk-ant-secret".to_string()),
                base_url: Some("http://192.168.1.42:11434".to_string()),
                pinned_constraints: vec!["notes live in /Users/someone/Repo/notes".to_string()],
                attachments: vec![super::super::config::ChatAttachmentPayload {
                    kind: "image".to_string(),
                    label: "screenshot.png".to_string(),
                    mime: Some("image/png".to_string()),
                    path: Some("/Users/someone/Desktop/screenshot.png".to_string()),
                    data_base64: Some("iVBORw0KGgo=".to_string()),
                }],
                ..AgentConfig::default()
            },
            constraints: PinnedConstraints::new(),
            repo_rules: None,
            tool_manifest: Vec::new(),
            model_turns: vec![ChatResponse {
                output_limit_reached: false,
                content: "reading /Users/someone/Repo/src".to_string(),
                model: "test".to_string(),
                usage: None,
                tool_calls: None,
                fallback: None,
                // Raw provider JSON, restating whatever the model just read.
                // A field-by-field scrub forgets this one.
                reasoning_details: Some(vec![serde_json::json!({
                    "summary": "the tests live under /Users/someone/Repo/tests"
                })]),
            }],
            tool_calls: vec![RecordedToolCall {
                tool_name: "shell".to_string(),
                input: serde_json::json!({"command": "ls /Users/someone/Repo/src"}),
                intent: ToolIntent::new(ToolCategory::Write)
                    // Only ShellCommand used to be scrubbed; a spreadsheet
                    // target kept the real path.
                    .with_resource(super::super::tools::ToolResourceIntent::Spreadsheet {
                        target: Some("/Users/someone/Repo/book.xlsx".to_string()),
                        model_backed: true,
                    })
                    .touching("/Users/someone/Repo/src/main.rs", FileOperation::Write),
                result: ToolResult::ok("/Users/someone/Repo/src/main.rs".to_string()),
            }],
        };
        scrub_cassette(&mut cassette);

        let published = serde_json::to_string(&cassette).expect("serializable");
        assert!(
            !published.contains("/Users/someone"),
            "a real path survived the scrub: {published}"
        );
        assert_eq!(cassette.config.api_key, None);
        assert_eq!(cassette.config.base_url, None);
        assert!(cassette.config.attachments.is_empty());
        assert_eq!(
            cassette.config.working_directory.as_deref(),
            Some(REPLAY_WORKSPACE)
        );
        assert_eq!(cassette.session_id, "replay-session");
        assert_eq!(cassette.user_prompt, "look in /workspace/src");
        assert_eq!(
            cassette.config.pinned_constraints,
            vec!["notes live in /workspace/notes".to_string()]
        );
    }

    /// The parsed input and the raw arguments string are two spellings of
    /// the same call, and replay matches on the parsed one derived from the
    /// raw one. A Windows path is escaped in the raw JSON and not in the
    /// parsed value, so a text-only scrub rewrites one and not the other,
    /// and every replayed call on that recording misses.
    #[test]
    fn a_windows_workspace_scrubs_the_same_in_both_spellings_of_a_tool_call() {
        let workspace = r"C:\Users\dev\Repo";
        let arguments = serde_json::to_string(&serde_json::json!({
            "path": format!(r"{workspace}\src\sum.rs")
        }))
        .expect("serializable");
        let input: Value = serde_json::from_str(&arguments).expect("valid json");
        let mut cassette = Cassette {
            schema_version: CASSETTE_SCHEMA_VERSION,
            scenario: "demo".to_string(),
            pin_full_prompt: false,
            profile: AgentRunProfile::Code,
            session_id: "s".to_string(),
            user_prompt: "fix it".to_string(),
            config: AgentConfig {
                working_directory: Some(workspace.to_string()),
                ..AgentConfig::default()
            },
            constraints: PinnedConstraints::new(),
            repo_rules: None,
            tool_manifest: Vec::new(),
            model_turns: vec![ChatResponse {
                output_limit_reached: false,
                content: String::new(),
                model: "test".to_string(),
                usage: None,
                tool_calls: Some(vec![ToolCall {
                    id: "call_1".to_string(),
                    function: ToolCallFunction {
                        name: "text_edit".to_string(),
                        arguments,
                    },
                }]),
                fallback: None,
                reasoning_details: None,
            }],
            tool_calls: vec![RecordedToolCall {
                tool_name: "text_edit".to_string(),
                input,
                intent: ToolIntent::new(ToolCategory::Write),
                result: ToolResult::ok("done".to_string()),
            }],
        };
        scrub_cassette(&mut cassette);

        // What replay will look the result up by, derived the way the loop
        // derives it: parse the recorded arguments string.
        let replayed: Value = serde_json::from_str(
            &cassette.model_turns[0].tool_calls.as_ref().unwrap()[0]
                .function
                .arguments,
        )
        .expect("valid json");
        assert_eq!(
            RecordedToolCall::key("text_edit", &replayed),
            RecordedToolCall::key("text_edit", &cassette.tool_calls[0].input),
            "the two spellings of one call must scrub to the same value"
        );
    }

    /// The system prompt carries the environment block, so a fingerprint
    /// taken over the raw text is a fingerprint of today's date and this
    /// machine's OS. Every measurement in a rendered line must be taken
    /// after normalization.
    #[test]
    fn a_message_is_measured_after_normalization_not_before() {
        let raw = "Preamble.\n<environment>\nToday\u{2019}s date: 2026-09-10\nPlatform: macos (aarch64)\nApp: GlassWork 1.1.8\n</environment>";
        let tomorrow = raw.replace("2026-09-10", "2027-01-01");
        let on_linux = raw.replace("macos (aarch64)", "linux (x86_64)");
        let today = render_message(0, &Message::system(raw), false);
        assert_eq!(today, render_message(0, &Message::system(&tomorrow), false));
        assert_eq!(today, render_message(0, &Message::system(&on_linux), false));
        // And it still moves when the prompt itself changes.
        assert_ne!(
            today,
            render_message(
                0,
                &Message::system(raw.replace("Preamble.", "Preface.")),
                false
            )
        );
    }

    #[test]
    fn the_replay_client_serves_turns_in_order_then_reports_running_dry() {
        let response = |content: &str| ChatResponse {
            output_limit_reached: false,
            content: content.to_string(),
            model: "test".to_string(),
            usage: None,
            tool_calls: None,
            fallback: None,
            reasoning_details: None,
        };
        let log = Arc::new(ReplayLog::new());
        let client = ReplayChatClient::new(vec![response("one")], log.clone());
        assert_eq!(client.unserved(), 1);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let target = ModelTarget::new("test", "test", None, None);
        let first = runtime.block_on(client.chat(target, Vec::new(), None));
        assert_eq!(first.unwrap().content, "one");
        assert_eq!(client.unserved(), 0);
        let second = runtime.block_on(client.chat(target, Vec::new(), None));
        assert!(second
            .unwrap_err()
            .to_string()
            .contains("more model turns than the cassette recorded"));
        // Both attempts recorded a request, including the one that ran dry.
        assert_eq!(log.entries.lock().len(), 2);
    }

    /// The streamed path is the production path, and the loop turns a
    /// pending-tool-call delta into the "Drafting …" progress row.
    #[test]
    fn the_replay_client_streams_one_pending_delta_per_recorded_tool_call() {
        let log = Arc::new(ReplayLog::new());
        let client = ReplayChatClient::new(
            vec![ChatResponse {
                output_limit_reached: false,
                content: String::new(),
                model: "test".to_string(),
                usage: None,
                tool_calls: Some(vec![ToolCall {
                    id: "call_1".to_string(),
                    function: ToolCallFunction {
                        name: "shell".to_string(),
                        arguments: "{}".to_string(),
                    },
                }]),
                fallback: None,
                reasoning_details: None,
            }],
            log,
        );
        let seen = Arc::new(Mutex::new(Vec::new()));
        let collected = seen.clone();
        let mut on_delta = move |delta: StreamDelta<'_>| {
            if let StreamDelta::ToolCallPending(name) = delta {
                collected.lock().push(name.to_string());
            }
        };
        let target = ModelTarget::new("test", "test", None, None);
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(client.chat_streamed(target, Vec::new(), None, &mut on_delta))
            .unwrap();
        assert_eq!(seen.lock().as_slice(), ["shell".to_string()]);
    }

    #[test]
    fn a_recorded_run_round_trips_through_the_cassette_file() {
        let directory = tempfile::tempdir().unwrap();
        let scenario_dir = directory.path().join("demo");
        let recorder = RunRecorder::new(
            scenario_dir.clone(),
            AgentRunProfile::Code,
            "session",
            "fix it",
            AgentConfig::default(),
            PinnedConstraints::new(),
            Some("## Rules".to_string()),
            vec![manifest_entry("shell")],
        );
        recorder.record_model_turn(&ChatResponse {
            output_limit_reached: false,
            content: "done".to_string(),
            model: "test".to_string(),
            usage: None,
            tool_calls: None,
            fallback: None,
            reasoning_details: None,
        });
        recorder.record_tool_call(recorded("ls", "src"));
        let path = recorder.finish().unwrap();

        let read_back = Cassette::read(&path).unwrap();
        assert_eq!(read_back.scenario, "demo");
        assert_eq!(read_back.model_turns.len(), 1);
        assert_eq!(
            read_back.tool_calls[0].result.output.as_deref(),
            Some("src")
        );
        assert_eq!(read_back.repo_rules.as_deref(), Some("## Rules"));
    }

    #[test]
    fn a_cassette_from_another_schema_version_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cassette.json");
        std::fs::write(
            &path,
            serde_json::json!({
                "schemaVersion": CASSETTE_SCHEMA_VERSION + 1,
                "scenario": "demo",
                "profile": "code",
                "sessionId": "s",
                "userPrompt": "p",
                "config": AgentConfig::default(),
                "toolManifest": [],
                "modelTurns": [],
            })
            .to_string(),
        )
        .unwrap();
        let error = Cassette::read(&path).unwrap_err();
        assert!(error.contains("re-record it"), "{error}");
    }
}
