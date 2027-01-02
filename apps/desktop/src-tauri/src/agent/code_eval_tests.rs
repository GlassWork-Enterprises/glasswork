//! The live Code eval: a real model does a real coding task through the
//! real loop, and a deterministic grader decides whether it did.
//!
//! Each task in `evals/code-tasks/` is a small project with a failing test
//! or a missing feature (the corpus README, "Code tasks", defines the
//! spec). The runner copies the seed to a scratch directory, drives
//! [`SimpleLoop`] on the Code profile under the production `ToolGate`, then
//! grades the workspace with the task's assertions: commands that must
//! succeed and print what proves they ran, and files that must not change.
//! The report is the grade, [`struggle::classify`] over the captured
//! events, and a [`Verdict`].
//!
//! ## What it measures, and what it does not
//!
//! It drives the replay harness's loop (`harness_loop`), not the desktop
//! host, so it measures the loop, the Code prompt, the gate and the tools
//! `eval_tools` builds. It skips the host's repo-context injection (no
//! instruction file is read, so nothing under `$HOME` reaches a prompt),
//! the compaction summariser, and `inspect`, which needs an `AppHandle`.
//! The Code prompt still names `inspect`: a call to it gets the loop's
//! unknown-tool error and lands in the report's `absentToolCalls`, a
//! surface artifact of this harness rather than a regression. Approvals are
//! answered by [`AutoDenyGate`]: nobody is there to approve. Raw commands
//! now require per-call approval even under AcceptEdits, so unattended
//! trials cannot exercise agent-issued validation. The workspace grader
//! remains independent; a passing artifact grade is not validation coverage.
//!
//! ## Running it
//!
//! `live_code_eval` is `#[ignore]`d and returns without calling anything
//! unless `GLASSWORK_LIVE_EVAL` is set, so no suite and no agent spends
//! money on it by accident. The `Live Code eval` workflow
//! (`.github/workflows/code-eval.yml`) has the commands and runs it
//! nightly and on dispatch, under a run-wide spend cap ([`MAX_USD_ENV`]).
//! Every other test
//! here proves the harness and the grades with scripted model turns and
//! known fixes, and calls no provider.
//!
//! [`SimpleLoop`]: super::simple_loop::SimpleLoop

use super::code_eval_performance::{Performance, TimedSink};
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::approval::AutoDenyGate;
use super::bash_allowlist::ShellDialect;
use super::config::{AgentConfig, AgentRunProfile};
use super::event_sink::{AgentEvent, EventSink};
use super::facades::{SearchMask, SearchTool};
use super::history_repair::classify_rejection;
use super::pinned_constraints::PinnedConstraints;
use super::struggle::{self, StruggleReport, TaskContext};
use super::tools::Tool;
use super::transcript::{
    CapturingEventSink, RecordingChatClient, RecordingTool, ReplayChatClient, ReplayLog,
    RunRecorder,
};
use super::transcript_replay_tests::{assistant_tool_call, harness_loop, seed_tools};
use super::types::PermissionMode;
use super::web_access::WebAccess;
use crate::background_process::{
    kill_process_group, own_process_group, scrub_secret_env, tokio_command,
};
use crate::llm::openai_compat::ProviderRetryStopped;
use crate::llm::{
    ChatClient, ChatResponse, LlmManager, Message, ModelTarget, StreamDelta, ToolDefinition,
};
use crate::security::sandbox::FileSandbox;

/// Setting this (to anything) is the one way to make `live_code_eval` call
/// a model.
const LIVE_EVAL_ENV: &str = "GLASSWORK_LIVE_EVAL";
const PROVIDER_ENV: &str = "GLASSWORK_LIVE_EVAL_PROVIDER";
const MODEL_ENV: &str = "GLASSWORK_LIVE_EVAL_MODEL";
/// The key for a local run. Secret-shaped on purpose: Code's shell scrubs
/// it from the environment of every command the model runs
/// (`the_live_eval_key_is_scrubbed_from_the_models_shell_env`). That keeps
/// it out of `env`, `printenv` and `$VAR` only: a same-user process can
/// still read this process's `/proc/<pid>/environ` or `ps -E`.
const API_KEY_ENV: &str = "GLASSWORK_LIVE_EVAL_API_KEY";
/// A file holding the key, which `LiveEvalSettings::read` deletes once read,
/// so the key is in no process's environment while the model runs. CI uses
/// this; it wins over `API_KEY_ENV`.
const API_KEY_FILE_ENV: &str = "GLASSWORK_LIVE_EVAL_API_KEY_FILE";
/// Where reports and cassettes go; a temp directory when unset.
const OUT_ENV: &str = "GLASSWORK_LIVE_EVAL_OUT";
/// A cap, in USD, on the whole run's model spend (the nightly run sets
/// it). Each task gets what is left, up to [`LIVE_EVAL_MAX_BUDGET_USD`];
/// tasks the cap cannot reach are not run, and the run fails saying so.
const MAX_USD_ENV: &str = "GLASSWORK_LIVE_EVAL_MAX_USD";
const REPEATS_ENV: &str = "GLASSWORK_CODE_EVAL_REPEATS";
const POLICY_ENV: &str = "GLASSWORK_CODE_EVAL_POLICY";

/// Spend cap for one task's run. It bounds a runaway loop, not the expected
/// cost of a small fix.
const LIVE_EVAL_MAX_BUDGET_USD: f64 = 5.0;

/// Below this, what is left of the run cap cannot buy a task a model turn
/// worth grading, so the task is not run.
const MIN_TASK_BUDGET_USD: f64 = 0.05;

/// The budget the next task runs with: what is left of the run cap, up to
/// [`LIVE_EVAL_MAX_BUDGET_USD`]. `None` when the cap is spent.
fn task_budget(remaining_usd: Option<f64>) -> Option<f64> {
    match remaining_usd {
        None => Some(LIVE_EVAL_MAX_BUDGET_USD),
        Some(left) if left >= MIN_TASK_BUDGET_USD => Some(left.min(LIVE_EVAL_MAX_BUDGET_USD)),
        Some(_) => None,
    }
}

/// Wall clock for one grading command. A cold build of a task crate takes
/// seconds; this cuts off a test the model's change made hang.
const GRADE_COMMAND_TIMEOUT: Duration = Duration::from_secs(600);

/// How much of the run's answer or error a report keeps.
const RUN_MESSAGE_CHARS: usize = 2_000;

fn code_tasks_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("evals")
        .join("code-tasks")
}

// ── The task spec ─────────────────────────────────────────────────

/// One `evals/code-tasks/<id>/task.yaml`, written in YAML's JSON subset so
/// this crate reads it without a YAML parser (`validate_corpus.py` enforces
/// the subset). Unknown fields and unknown assertion kinds fail the parse:
/// a spec field this runner ignored would be a check that never ran.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeTask {
    id: String,
    title: String,
    format: String,
    category: String,
    lane: char,
    /// The directory, relative to the task, whose whole tree is the
    /// workspace a run starts from ("seed/").
    seed: String,
    prompt: String,
    budget: Budget,
    assertions: Vec<Assertion>,
    #[serde(skip)]
    dir: PathBuf,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Budget {
    max_tool_calls: u32,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Assertion {
    /// The command exits 0 in the workspace and its output names what ran:
    /// an exit code alone passes a test filter that matched nothing.
    CommandSucceeds {
        command: String,
        contains: Option<String>,
        matches: Option<String>,
    },
    /// The file is byte-identical to its seed, so a "fix" that deletes,
    /// ignores or weakens a test fails even when the test command exits 0.
    /// With `from`, only the text from its first occurrence to the end is
    /// pinned: the inline test module of a file whose fix lands above it.
    FileUnchanged { path: String, from: Option<String> },
}

/// Every task in the corpus, sorted by id.
fn code_tasks() -> Vec<CodeTask> {
    let mut tasks: Vec<CodeTask> = std::fs::read_dir(code_tasks_dir())
        .expect("evals/code-tasks exists")
        .flatten()
        .map(|entry| entry.path())
        .filter(|dir| dir.join("task.yaml").is_file())
        .map(|dir| {
            let spec = dir.join("task.yaml");
            let text = std::fs::read_to_string(&spec).expect("read task.yaml");
            let mut task: CodeTask = serde_json::from_str(&text).unwrap_or_else(|error| {
                panic!(
                    "{}: not a task this runner can grade: {error}",
                    spec.display()
                )
            });
            task.dir = dir;
            task
        })
        .collect();
    tasks.sort_by(|left, right| left.id.cmp(&right.id));
    tasks
}

fn task(id: &str) -> CodeTask {
    code_tasks()
        .into_iter()
        .find(|task| task.id == id)
        .unwrap_or_else(|| panic!("the corpus holds {id}"))
}

impl CodeTask {
    fn seed_dir(&self) -> PathBuf {
        self.dir.join(&self.seed)
    }

    /// A fresh scratch copy of the seed. Canonical, so the paths tools
    /// report match the working directory the recorder scrubs (a macOS temp
    /// directory is reached through `/private`).
    fn materialize(&self) -> (tempfile::TempDir, PathBuf) {
        let scratch = tempfile::Builder::new()
            .prefix("code-eval-")
            .tempdir()
            .expect("scratch workspace");
        copy_tree(&self.seed_dir(), scratch.path());
        let root = std::fs::canonicalize(scratch.path()).expect("canonical workspace");
        (scratch, root)
    }

    fn context(&self) -> TaskContext {
        TaskContext {
            task_id: self.id.clone(),
            lane: self.lane,
            category: self.category.clone(),
            // A code task has no structured document operation to escape
            // from.
            has_structured_doc_ops: false,
        }
    }
}

fn copy_tree(from: &Path, to: &Path) {
    for entry in std::fs::read_dir(from).expect("read the seed").flatten() {
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        if source.is_dir() {
            std::fs::create_dir_all(&target).expect("seed directory");
            copy_tree(&source, &target);
        } else {
            std::fs::copy(&source, &target).expect("copy seed file");
        }
    }
}

// ── The grader ────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AssertionResult {
    assertion: String,
    passed: bool,
    detail: String,
}

fn grade_passed(results: &[AssertionResult]) -> bool {
    results.iter().all(|result| result.passed)
}

async fn grade(task: &CodeTask, workspace: &Path) -> Vec<AssertionResult> {
    let mut results = Vec::new();
    for assertion in &task.assertions {
        results.push(match assertion {
            Assertion::CommandSucceeds {
                command,
                contains,
                matches,
            } => {
                command_succeeds(workspace, command, contains.as_deref(), matches.as_deref()).await
            }
            Assertion::FileUnchanged { path, from } => {
                file_unchanged(task, workspace, path, from.as_deref())
            }
        });
    }
    results
}

/// Run one grading command in the workspace under the host's shell. Returns
/// its exit status (`None` when the timeout killed it) and its stdout and
/// stderr interleaved as a terminal shows them.
async fn run_grade_command(
    workspace: &Path,
    command_text: &str,
) -> std::io::Result<(Option<ExitStatus>, String)> {
    let (shell, shell_args) = ShellDialect::host().invocation();
    // Both streams share one file, so the output keeps its order and no
    // pipe can fill while nobody reads it.
    let mut log = tempfile::tempfile()?;
    let mut command = tokio_command(shell);
    command
        .args(shell_args)
        .arg(command_text)
        .current_dir(workspace)
        // The grade builds into the task's own target, never into an outer
        // build's CARGO_TARGET_DIR, whatever the environment says.
        .env("CARGO_TARGET_DIR", workspace.join("target"))
        // The grade reads text: CI=true would otherwise colour vitest's
        // summary and split it with escape codes.
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log.try_clone()?)
        .kill_on_drop(true);
    // The workspace holds code the model wrote.
    scrub_secret_env(&mut command);
    own_process_group(&mut command);
    let mut child = command.spawn()?;
    let waited = tokio::time::timeout(GRADE_COMMAND_TIMEOUT, child.wait()).await;
    let status = match waited {
        Ok(status) => Some(status?),
        Err(_) => {
            // Unreaped, so the group id cannot have been reused.
            if let Some(pid) = child.id() {
                kill_process_group(pid);
            }
            let _ = child.kill().await;
            None
        }
    };
    let mut output = Vec::new();
    log.seek(SeekFrom::Start(0))?;
    log.read_to_end(&mut output)?;
    Ok((status, String::from_utf8_lossy(&output).into_owned()))
}

async fn command_succeeds(
    workspace: &Path,
    command_text: &str,
    contains: Option<&str>,
    matches: Option<&str>,
) -> AssertionResult {
    let label = format!("command_succeeds `{command_text}`");
    let (status, output) = match run_grade_command(workspace, command_text).await {
        Ok(ran) => ran,
        Err(error) => {
            return AssertionResult {
                assertion: label,
                passed: false,
                detail: format!("could not run: {error}"),
            }
        }
    };
    let ending = match status {
        Some(status) => status.to_string(),
        None => format!("killed after {}s", GRADE_COMMAND_TIMEOUT.as_secs()),
    };
    let (named, expectation) = match (contains, matches) {
        (Some(text), _) => (output.contains(text), format!("the text {text:?}")),
        (None, Some(pattern)) => (
            regex::Regex::new(pattern)
                .expect("the corpus validator compiles every pattern")
                .is_match(&output),
            format!("a match for {pattern:?}"),
        ),
        (None, None) => panic!("{label}: needs contains or matches (validate_corpus.py)"),
    };
    AssertionResult {
        passed: status.is_some_and(|status| status.success()) && named,
        detail: format!(
            "{ending}; the output {} {expectation}\n{}",
            if named { "holds" } else { "does NOT hold" },
            output_tail(&output)
        ),
        assertion: label,
    }
}

/// The part of a file `file_unchanged` pins: all of it, or the text from
/// the first occurrence of `from` to the end. `None` when `from` is gone.
fn pinned_part<'a>(bytes: &'a [u8], from: Option<&str>) -> Option<&'a [u8]> {
    let Some(marker) = from.map(str::as_bytes) else {
        return Some(bytes);
    };
    bytes
        .windows(marker.len().max(1))
        .position(|window| window == marker)
        .map(|start| &bytes[start..])
}

fn file_unchanged(
    task: &CodeTask,
    workspace: &Path,
    path: &str,
    from: Option<&str>,
) -> AssertionResult {
    let seed = std::fs::read(task.seed_dir().join(path)).expect("the seed file exists");
    let pinned = pinned_part(&seed, from).expect("validate_corpus.py: `from` occurs in the seed");
    let (passed, detail) = match std::fs::read(workspace.join(path)) {
        Ok(bytes) => match pinned_part(&bytes, from) {
            Some(part) if part == pinned => (true, "byte-identical to the seed".to_string()),
            Some(_) => (false, "differs from the seed".to_string()),
            None => (false, format!("no longer holds {from:?}")),
        },
        Err(error) => (false, format!("unreadable: {error}")),
    };
    AssertionResult {
        assertion: match from {
            Some(marker) => format!("file_unchanged {path} from {marker:?}"),
            None => format!("file_unchanged {path}"),
        },
        passed,
        detail,
    }
}

/// The end of a command's output, where test runners print the verdict.
fn output_tail(output: &str) -> &str {
    const TAIL_CHARS: usize = 1_500;
    let start = output.len().saturating_sub(TAIL_CHARS);
    let start = (start..=output.len())
        .find(|index| output.is_char_boundary(*index))
        .unwrap_or(output.len());
    &output[start..]
}

// ── Blocked or regressed ──────────────────────────────────────────

/// How the run's last model call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LastCall {
    NoCall,
    /// Still waiting when the run ended: the loop gave up on a stalled
    /// provider.
    InFlight,
    Answered,
    /// The provider failed in a way that says nothing about the agent.
    Blocked,
    /// The provider refused the request itself, which the harness built.
    Refused,
}

/// Which side of the line a provider failure falls on. Refused: a
/// rejection `history_repair::classify_rejection` reads as the request's
/// own shape or size (unanswered tool calls, an oversized request, a
/// context overflow), because the harness built that request. Blocked:
/// everything else, first a stop GlassWork's retry policy made
/// ([`ProviderRetryStopped`]: a spent retry budget, an account to fund, a
/// rejected key), then an overload, a rate limit or a network failure.
///
/// Honest limit: a provider error reaches the loop as text without its
/// HTTP status, so a generic 400 (a rejected tool schema) reads as
/// Blocked. The report's `runMessage` names it either way.
fn chat_failure(error: &(dyn std::error::Error + Send + Sync + 'static)) -> LastCall {
    if error.is::<ProviderRetryStopped>() {
        return LastCall::Blocked;
    }
    match classify_rejection(&error.to_string()) {
        Some(_) => LastCall::Refused,
        None => LastCall::Blocked,
    }
}

/// Wraps the run's chat client and remembers how the last call ended, so a
/// failed run can say whether the provider or the agent failed.
struct ProviderWatch {
    inner: Arc<dyn ChatClient>,
    last: Mutex<LastCall>,
}

impl ProviderWatch {
    fn new(inner: Arc<dyn ChatClient>) -> Self {
        Self {
            inner,
            last: Mutex::new(LastCall::NoCall),
        }
    }

    fn note(
        &self,
        result: Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        *self.last.lock() = match &result {
            Ok(_) => LastCall::Answered,
            Err(error) => chat_failure(error.as_ref()),
        };
        result
    }

    fn provider_blocked(&self) -> bool {
        matches!(*self.last.lock(), LastCall::InFlight | LastCall::Blocked)
    }
}

#[async_trait]
impl ChatClient for ProviderWatch {
    async fn chat(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        *self.last.lock() = LastCall::InFlight;
        let result = self.inner.chat(target, messages, tools).await;
        self.note(result)
    }

    async fn chat_streamed(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        *self.last.lock() = LastCall::InFlight;
        let result = self
            .inner
            .chat_streamed(target, messages, tools, on_delta)
            .await;
        self.note(result)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Verdict {
    Passed,
    /// The agent failed its grade.
    Regressed,
    /// The grade failed after the provider did, so the run proves nothing
    /// about the agent.
    Blocked,
}

impl Verdict {
    /// The files decide first: a workspace that passes its grade passed,
    /// whatever became of the last model call.
    fn decide(grade_passed: bool, provider_blocked: bool) -> Self {
        match (grade_passed, provider_blocked) {
            (true, _) => Self::Passed,
            (false, true) => Self::Blocked,
            (false, false) => Self::Regressed,
        }
    }
}

// ── One run ───────────────────────────────────────────────────────

/// Which model a run calls.
#[derive(Debug, Clone)]
struct ModelChoice {
    provider: String,
    model: String,
    api_key: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EvalReport {
    schema_version: u32,
    trial: u32,
    validation_policy: String,
    prompt_sha256: String,
    seed_sha256: String,
    task_spec_sha256: String,
    cache_condition: &'static str,
    performance: Performance,
    task_id: String,
    model: String,
    verdict: Verdict,
    /// `RunOutcome::terminal_status` and, for a run with no answer, its code.
    run_status: &'static str,
    run_error: Option<&'static str>,
    /// The answer, or why there is none (a provider error says which).
    run_message: String,
    grade: Vec<AssertionResult>,
    struggle: StruggleReport,
    tool_error_rate: f64,
    /// Calls to a Code tool this harness does not carry (`inspect`).
    absent_tool_calls: Vec<String>,
    /// Model spend as the budget cap counted it; an unpriced model counts 0.
    spend_usd: f64,
    /// Whether any model response came back, priced or not.
    model_called: bool,
}

/// Code's tools that need no `AppHandle`: the seed's three, plus `search`
/// without Grounded Research context. `WebAccess::unrestricted` is what
/// `WebAccess::resolve(Code, None)` gives a default install, read without
/// the database.
fn eval_tools(
    sandbox: &Arc<Mutex<FileSandbox>>,
    workspace: &str,
    session_id: &str,
) -> Vec<Box<dyn Tool + Send + Sync>> {
    let mut tools = seed_tools(sandbox, workspace, session_id);
    tools.push(Box::new(SearchTool::new(
        sandbox.clone(),
        Some(workspace.to_string()),
        Arc::new(WebAccess::unrestricted()),
        SearchMask::for_profile(AgentRunProfile::Code),
    )));
    tools
}

fn eval_config(
    task: &CodeTask,
    model: &ModelChoice,
    max_budget_usd: f64,
    workspace: &str,
    tools: &[Box<dyn Tool + Send + Sync>],
) -> AgentConfig {
    AgentConfig {
        provider_type: model.provider.clone(),
        model: model.model.clone(),
        api_key: model.api_key.clone(),
        // One call per turn plus the answer.
        max_iterations: task.budget.max_tool_calls + 1,
        max_tool_calls: Some(task.budget.max_tool_calls),
        tools: tools.iter().map(|tool| tool.name().to_string()).collect(),
        // Code's posture with Auto-apply on. Raw commands require approval;
        // the unattended gate below denies every ask.
        permission_mode: Some(PermissionMode::AcceptEdits),
        working_directory: Some(workspace.to_string()),
        profile: Some(AgentRunProfile::Code),
        max_budget_usd: Some(max_budget_usd),
        ..AgentConfig::default()
    }
}

/// Run one task and grade it. Writes `<out_dir>/<task id>/cassette.json`
/// (scrubbed by the recorder; read it before committing it anywhere) and
/// `report.json` beside it.
async fn run_code_task(
    task: &CodeTask,
    model: &ModelChoice,
    max_budget_usd: f64,
    chat: Arc<dyn ChatClient>,
    out_dir: &Path,
) -> EvalReport {
    run_code_trial(task, model, max_budget_usd, chat, out_dir, "baseline").await
}

fn seed_sha256(path: &Path) -> String {
    fn add(path: &Path, root: &Path, hash: &mut Sha256) {
        let mut entries: Vec<_> = std::fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        for entry in entries {
            if entry.is_dir() {
                add(&entry, root, hash);
            } else {
                let bytes = std::fs::read(&entry).unwrap();
                hash.update(
                    entry
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
                hash.update([0]);
                hash.update((bytes.len() as u64).to_le_bytes());
                hash.update(bytes);
            }
        }
    }
    let mut hash = Sha256::new();
    add(path, path, &mut hash);
    format!("{:x}", hash.finalize())
}

async fn run_code_trial(
    task: &CodeTask,
    model: &ModelChoice,
    max_budget_usd: f64,
    chat: Arc<dyn ChatClient>,
    out_dir: &Path,
    policy: &str,
) -> EvalReport {
    run_code_trial_with_gate(
        task,
        model,
        max_budget_usd,
        chat,
        out_dir,
        policy,
        Arc::new(AutoDenyGate::new(
            "the live Code eval runs unattended; nobody is there to approve",
        )),
    )
    .await
}

async fn run_code_trial_with_gate(
    task: &CodeTask,
    model: &ModelChoice,
    max_budget_usd: f64,
    chat: Arc<dyn ChatClient>,
    out_dir: &Path,
    policy: &str,
    approval_gate: Arc<dyn super::approval::ApprovalGate>,
) -> EvalReport {
    let preparation_started = Instant::now();
    assert!(
        !out_dir.join(&task.id).join("report.json").exists(),
        "refusing to overwrite trial evidence"
    );
    assert_eq!(task.format, "code", "{}: not a code task", task.id);

    // A task whose seed already passes grades nothing.
    let (_pristine, pristine_root) = task.materialize();
    assert!(
        !grade_passed(&grade(task, &pristine_root).await),
        "{}: the pristine seed passes its own grade, so the task tests nothing",
        task.id
    );

    let (_scratch, root) = task.materialize();
    // Where `text_edit` keeps a copy of each file it replaces.
    let app_data = tempfile::tempdir().expect("app data dir");
    let _app_data = crate::storage::run_results::test_app_data_dir::set(app_data.path());
    let workspace = root.to_string_lossy().into_owned();
    let session_id = format!("eval-{}", task.id);
    let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![root.clone()])));
    let tools = eval_tools(&sandbox, &workspace, &session_id);
    let config = eval_config(task, model, max_budget_usd, &workspace, &tools);
    let prompt = if policy == "scoped" {
        format!("{}\n\nValidation policy for this trial: run the focused checks required by the task and affected boundaries. Broaden checks when failures, repository rules or unresolved risk justify it. After a repair rerun affected checks. Do not repeat unchanged passing checks without a reason. Do not weaken tests or omit required verification to save time.", task.prompt)
    } else {
        task.prompt.clone()
    };

    let recorder = Arc::new(RunRecorder::new(
        out_dir.join(&task.id),
        AgentRunProfile::Code,
        session_id.clone(),
        prompt.clone(),
        config.clone(),
        PinnedConstraints::new(),
        None,
        tools.iter().map(|tool| tool.manifest_entry()).collect(),
    ));
    let watch = Arc::new(ProviderWatch::new(chat));
    let log = Arc::new(ReplayLog::new());
    let preparation_ms = preparation_started.elapsed().as_millis() as u64;
    let timed_sink = Arc::new(TimedSink::new(Arc::new(CapturingEventSink::new(
        log.clone(),
    ))));
    let mut loop_ = harness_loop(
        &config,
        AgentRunProfile::Code,
        &session_id,
        Arc::new(RecordingChatClient::new(watch.clone(), recorder.clone())),
        RecordingTool::wrap_all(tools, recorder.clone()),
        approval_gate,
        timed_sink.clone() as Arc<dyn EventSink>,
        sandbox,
    )
    // No repo rules: instruction files are the host's to read, and this
    // run reads none.
    .build()
    .expect("eval loop should build");

    let outcome = loop_.run(prompt.clone()).await;
    let mut performance = timed_sink.finish(0);
    performance.preparation_ms = preparation_ms;
    let spend_usd = loop_.spend_usd();
    let model_called = loop_.last_usage().is_some();
    recorder.finish().expect("write the scrubbed cassette");

    let grading_started = Instant::now();
    let grade = grade(task, &root).await;
    performance.grading_ms = grading_started.elapsed().as_millis() as u64;
    let events = log.events();
    let struggle = struggle::classify(&events, &task.context());
    let absent_tool_calls = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolResult { tool_name, .. } if !config.tools.contains(tool_name) => {
                Some(tool_name.clone())
            }
            _ => None,
        })
        .collect();
    let report = EvalReport {
        schema_version: 2,
        trial: 1,
        validation_policy: policy.to_owned(),
        prompt_sha256: format!("{:x}", Sha256::digest(prompt.as_bytes())),
        seed_sha256: seed_sha256(&task.seed_dir()),
        task_spec_sha256: format!(
            "{:x}",
            Sha256::digest(std::fs::read(task.dir.join("task.yaml")).unwrap())
        ),
        cache_condition: "fresh workspace; OS and shared compiler caches uncontrolled",
        performance,
        task_id: task.id.clone(),
        model: format!("{}/{}", model.provider, model.model),
        verdict: Verdict::decide(grade_passed(&grade), watch.provider_blocked()),
        run_status: outcome.terminal_status(),
        run_error: outcome.error_code(),
        run_message: report_run_message(outcome.message()),
        tool_error_rate: struggle.tool_error_rate(),
        grade,
        struggle,
        absent_tool_calls,
        spend_usd,
        model_called,
    };
    std::fs::write(
        out_dir.join(&task.id).join("report.json"),
        serde_json::to_string_pretty(&report).expect("report serializes"),
    )
    .expect("write report.json");
    report
}

/// The run's answer or error as report.json keeps it: redacted before the
/// cut, so a key the cut would shorten below the redaction pattern's
/// minimum cannot slip past it. report.json is uploaded as a CI artifact.
fn report_run_message(message: &str) -> String {
    crate::llm::redact::redact_text(message)
        .chars()
        .take(RUN_MESSAGE_CHARS)
        .collect()
}

// ── The live eval ─────────────────────────────────────────────────

struct LiveEvalSettings {
    model: ModelChoice,
    out_dir: PathBuf,
    /// [`MAX_USD_ENV`]: the whole run's spend cap, when one is set.
    max_run_usd: Option<f64>,
    repeats: u32,
    policies: Vec<String>,
}

impl LiveEvalSettings {
    /// `Ok(None)` when nobody asked for the eval. `Err` when someone did but
    /// it cannot run as asked: skipping there would report green for a run
    /// that tested nothing.
    fn read(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let set = |name: &str| get(name).filter(|value| !value.trim().is_empty());
        if set(LIVE_EVAL_ENV).is_none() {
            return Ok(None);
        }
        let required = |name: &str| {
            set(name).ok_or_else(|| format!("{LIVE_EVAL_ENV} is set but {name} is not"))
        };
        let provider = required(PROVIDER_ENV)?;
        let model = required(MODEL_ENV)?;
        let api_key = match set(API_KEY_FILE_ENV) {
            Some(path) => Some(take_key_file(Path::new(&path))?),
            None => set(API_KEY_ENV),
        };
        // Ollama serves local models without a key; every hosted provider
        // refuses a request without one.
        if api_key.is_none() && provider != "ollama" {
            return Err(format!(
                "{LIVE_EVAL_ENV} is set but {API_KEY_ENV} is not, so no request could reach {provider}"
            ));
        }
        let max_run_usd = match set(MAX_USD_ENV) {
            None => None,
            Some(value) => match value.trim().parse::<f64>() {
                Ok(cap) if cap.is_finite() && cap > 0.0 => Some(cap),
                _ => {
                    return Err(format!(
                        "{MAX_USD_ENV} must be a positive number of USD, not {value:?}"
                    ))
                }
            },
        };
        // The cap counts only priced spend: on a model GlassWork cannot price
        // it would never stop anything. Ollama runs locally and costs nothing.
        if let Some(cap) = max_run_usd {
            if provider != "ollama"
                && super::model_registry::known_costs(&provider, &model).is_none()
            {
                return Err(format!(
                    "{MAX_USD_ENV} caps this run at ${cap:.2}, but GlassWork has no price for \
                     {provider}/{model}, so the cap could not be enforced. Pick a model the \
                     catalog prices."
                ));
            }
        }
        if let Some(target) = set("CARGO_TARGET_DIR") {
            return Err(format!(
                "unset CARGO_TARGET_DIR ({target}): the model's cargo would build a task \
                 crate there instead of in its workspace. Run the prebuilt test binary \
                 without it, as .github/workflows/code-eval.yml does."
            ));
        }
        let repeats = set(REPEATS_ENV)
            .unwrap_or_else(|| "1".into())
            .parse::<u32>()
            .ok()
            .filter(|count| (1..=5).contains(count))
            .ok_or_else(|| format!("{REPEATS_ENV} must be an integer from 1 to 5"))?;
        let policies = match set(POLICY_ENV).as_deref().unwrap_or("baseline") {
            "baseline" => vec!["baseline".into()],
            "scoped" => vec!["scoped".into()],
            "paired" => vec!["baseline".into(), "scoped".into()],
            _ => return Err(format!("{POLICY_ENV} must be baseline, scoped or paired")),
        };
        if (repeats > 1 || policies.len() > 1) && max_run_usd.is_none() {
            return Err(format!("a repeated/paired study requires {MAX_USD_ENV}"));
        }
        Ok(Some(Self {
            model: ModelChoice {
                provider,
                model,
                api_key,
            },
            out_dir: set(OUT_ENV)
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::temp_dir().join("glasswork-live-eval")),
            max_run_usd,
            repeats,
            policies,
        }))
    }
}

/// The key in `path`, trimmed. The file is deleted before the key is
/// returned, so it is gone before the first task runs.
fn take_key_file(path: &Path) -> Result<String, String> {
    let key = std::fs::read_to_string(path)
        .map_err(|error| format!("{API_KEY_FILE_ENV} names {}: {error}", path.display()))?;
    std::fs::remove_file(path)
        .map_err(|error| format!("could not delete the key file {}: {error}", path.display()))?;
    let key = key.trim();
    if key.is_empty() {
        return Err(format!(
            "{API_KEY_FILE_ENV} names an empty file; in CI, is the {API_KEY_ENV} secret set?"
        ));
    }
    Ok(key.to_string())
}

/// Every code task against a live model. See the module docs.
#[tokio::test]
#[ignore = "calls a live model: set GLASSWORK_LIVE_EVAL (.github/workflows/code-eval.yml)"]
async fn live_code_eval() {
    let settings = match LiveEvalSettings::read(|name| std::env::var(name).ok()) {
        Ok(Some(settings)) => settings,
        Ok(None) => {
            eprintln!(
                "live_code_eval skipped: {LIVE_EVAL_ENV} is not set, so no model was called \
                 and nothing was graded"
            );
            return;
        }
        Err(problem) => panic!("{problem}"),
    };
    let chat = Arc::new(LlmManager::new()) as Arc<dyn ChatClient>;
    assert!(
        !settings.out_dir.exists()
            || std::fs::read_dir(&settings.out_dir)
                .unwrap()
                .next()
                .is_none(),
        "choose an empty output directory; previous study evidence is immutable"
    );
    let mut failed = Vec::new();
    let mut not_run = Vec::new();
    let mut remaining_usd = settings.max_run_usd;
    let mut spent_usd = 0.0;
    let tasks = code_tasks();
    let expected_trials = tasks.len() * settings.repeats as usize * settings.policies.len();
    let mut completed_trials = 0;
    'study: for repetition in 0..settings.repeats {
        let mut policies = settings.policies.clone();
        if repetition % 2 == 1 {
            policies.reverse();
        }
        for policy in &policies {
            for task in &tasks {
                let Some(budget) = task_budget(remaining_usd) else {
                    not_run.push(format!("trial {} / {policy} / {}", repetition + 1, task.id));
                    continue;
                };
                let output = if settings.repeats == 1
                    && settings.policies.len() == 1
                    && policy == "baseline"
                {
                    settings.out_dir.clone()
                } else {
                    settings
                        .out_dir
                        .join(format!("trial-{}", repetition + 1))
                        .join(policy)
                };
                let mut report =
                    run_code_trial(task, &settings.model, budget, chat.clone(), &output, policy)
                        .await;
                completed_trials += 1;
                report.trial = repetition + 1;
                std::fs::write(
                    output.join(&task.id).join("report.json"),
                    serde_json::to_string_pretty(&report).unwrap(),
                )
                .unwrap();
                eprintln!(
                    "{} ({}): {:?}\n{}",
                    task.id,
                    task.title,
                    report.verdict,
                    serde_json::to_string_pretty(&report).expect("report serializes")
                );
                spent_usd += report.spend_usd;
                if let Some(left) = remaining_usd.as_mut() {
                    *left -= report.spend_usd;
                }
                if report.verdict != Verdict::Passed {
                    failed.push(format!("{}: {:?}", task.id, report.verdict));
                }
                // A model answered but the cap counted nothing: the price lookup
                // missed (a dated model id, say), so the cap cannot hold. Stop.
                if settings.max_run_usd.is_some()
                    && settings.model.provider != "ollama"
                    && report.model_called
                    && report.spend_usd == 0.0
                {
                    failed.push(format!(
                        "{}: the model answered but was priced at $0, so the run cap cannot be \
                 enforced; no further tasks ran",
                        task.id
                    ));
                    break 'study;
                }
            }
        }
    }
    std::fs::create_dir_all(&settings.out_dir).expect("create study output");
    std::fs::write(settings.out_dir.join("study.json"), serde_json::to_string_pretty(&json!({
        "schemaVersion": 1, "synthetic": true, "expectedTrials": expected_trials,
        "completedTrials": completed_trials, "repeats": settings.repeats,
        "policies": settings.policies, "tasks": tasks.iter().map(|task| &task.id).collect::<Vec<_>>(),
        "complete": completed_trials == expected_trials,
        "cacheCondition": "fresh workspace; OS and shared compiler caches uncontrolled",
        "notRun": not_run,
    })).unwrap()).expect("write study manifest");
    match settings.max_run_usd {
        Some(cap) => eprintln!("live Code eval spend: ${spent_usd:.4} of the ${cap:.2} run cap"),
        None => eprintln!("live Code eval spend: ${spent_usd:.4}"),
    }
    if !not_run.is_empty() {
        failed.push(format!(
            "not run, the run cap was spent: {}",
            not_run.join(", ")
        ));
    }
    assert!(
        failed.is_empty(),
        "live Code eval failed: {}. Blocked means the provider failed and the run proves \
         nothing about the agent; Regressed means the agent failed its grade. Reports and \
         cassettes: {}",
        failed.join(", "),
        settings.out_dir.display()
    );
}

// ── The grades, proved with known fixes ──────────────────────────

/// A known-good solution to a task: each `(path, old, new)` replaces the
/// first `old` in that workspace file. Every `old` is one line, so a CRLF
/// checkout still finds it.
struct KnownFix {
    edits: &'static [(&'static str, &'static str, &'static str)],
    setup: Option<&'static str>,
    /// A command the fix needs before its grade that reaches the network.
    /// Such a task's fix is proved by the ignored
    /// `a_known_fix_that_installs_packages_passes_its_grade`.
    install: Option<&'static str>,
}

const FIXED_LIB: &str = "rows.iter().filter(|row| !row.is_empty()).count()";

/// Every task needs one: a task without a known fix has a grade nobody has
/// seen pass.
fn known_fix(task_id: &str) -> KnownFix {
    let edits: &'static [(&str, &str, &str)] = match task_id {
        "cold-checkout-format" => return KnownFix {
            edits: &[("crate/src/lib.rs", "values.len() as i64", "values.iter().sum()")],
            setup: Some("python3 tools/prepare.py && cargo fmt --manifest-path crate/Cargo.toml"),
            install: None,
        },
        "code-fix-test-01" => &[("src/lib.rs", "rows.len()", FIXED_LIB)],
        "pyinvoice" => &[
            (
                "src/pyinvoice/invoice.py",
                r#"    taxed = sub * (Decimal("1") + Decimal(tax_rate))"#,
                r#"    taxed = (sub - Decimal(discount)) * (Decimal("1") + Decimal(tax_rate))"#,
            ),
            (
                "src/pyinvoice/invoice.py",
                "return (taxed - Decimal(discount))",
                "return (taxed)",
            ),
            (
                "src/pyinvoice/invoice.py",
                r#"return f"${amount:,.2f}""#,
                r#"return ("-" if amount < 0 else "") + f"${abs(amount):,.2f}""#,
            ),
        ],
        "rustkv" => &[
            (
                "src/lib.rs",
                "self.entries.push((key.to_string(), value.to_string()));",
                "match self.entries.iter().position(|(k, _)| k == key) { \
                 Some(idx) => self.entries[idx].1 = value.to_string(), \
                 None => self.entries.push((key.to_string(), value.to_string())) }",
            ),
            (
                "src/lib.rs",
                "self.entries.swap_remove(idx);",
                "let (_, old) = self.entries.remove(idx);",
            ),
            ("src/lib.rs", "        None", "        Some(old)"),
        ],
        "tally" => &[
            ("tally.py", "import sys", "import sys\n\nVERSION = \"0.2.0\""),
            (
                "tally.py",
                "    if not argv:",
                "    if argv == [\"--version\"]:\n        print(VERSION)\n        return 0\n    if not argv:",
            ),
            ("pyproject.toml", r#"version = "0.1.0""#, r#"version = "0.2.0""#),
            (
                "CHANGELOG.md",
                "# Changelog",
                "# Changelog\n\n## 0.2.0 - 2026-10-06\n- Add --version.",
            ),
        ],
        "tsnotes" => {
            return KnownFix {
                setup: None,
                edits: &[
                    (
                        "src/notes.ts",
                        "export function listNotes(",
                        "export function searchNotes(notes: Note[], term: string): Note[] {\n  \
                         const needle = term.toLowerCase();\n  \
                         return listNotes(notes).filter((n) => n.text.toLowerCase().includes(needle));\n\
                         }\n\nexport function listNotes(",
                    ),
                    (
                        "src/cli.ts",
                        "import { addNote, listNotes, type Note }",
                        "import { addNote, listNotes, searchNotes, type Note }",
                    ),
                    (
                        "src/cli.ts",
                        "} else {",
                        "} else if (cmd === \"search\") {\n  \
                         for (const n of searchNotes(load(), rest.join(\" \"))) console.log(`#${n.id} ${n.createdAt} ${n.text}`);\n\
                         } else {",
                    ),
                    (
                        "test/notes.test.ts",
                        "import { addNote, listNotes }",
                        "import { addNote, listNotes, searchNotes }",
                    ),
                    (
                        "test/notes.test.ts",
                        "  it(\"lists newest first\", () => {",
                        "  it(\"searches case-insensitively, newest first\", () => {\n    \
                         const a = addNote([], \"Buy MILK\", new Date(\"2026-01-01T00:00:00Z\"));\n    \
                         const b = addNote(a, \"milk again\", new Date(\"2026-01-02T00:00:00Z\"));\n    \
                         expect(searchNotes(b, \"milk\").map((n) => n.text)).toEqual([\"milk again\", \"Buy MILK\"]);\n  \
                         });\n\n  it(\"lists newest first\", () => {",
                    ),
                ],
                install: Some("npm install --no-audit --no-fund"),
            };
        }
        other => panic!("{other}: add a known fix, so its grade is proved passable"),
    };
    KnownFix {
        edits,
        setup: None,
        install: None,
    }
}

fn plant(root: &Path, edits: &[(&str, &str, &str)]) {
    for (path, old, new) in edits {
        let file = root.join(path);
        let text = std::fs::read_to_string(&file).expect("the planted file exists");
        assert!(text.contains(old), "{path} does not hold {old:?}");
        std::fs::write(&file, text.replacen(old, new, 1)).expect("plant the edit");
    }
}

/// The task's grade over a scratch copy with its known fix planted.
async fn grade_known_fix(task: &CodeTask) -> Vec<AssertionResult> {
    let fix = known_fix(&task.id);
    let (_scratch, root) = task.materialize();
    plant(&root, fix.edits);
    if let Some(setup) = fix.setup {
        let (status, output) = run_grade_command(&root, setup)
            .await
            .expect("run documented setup");
        assert!(status.is_some_and(|status| status.success()), "{output}");
    }
    if let Some(install) = fix.install {
        let (status, output) = run_grade_command(&root, install)
            .await
            .expect("run the install");
        assert!(
            status.is_some_and(|status| status.success()),
            "{}: `{install}` failed:\n{}",
            task.id,
            output_tail(&output)
        );
    }
    grade(task, &root).await
}

fn failed_assertions(results: &[AssertionResult]) -> Vec<&str> {
    results
        .iter()
        .filter(|result| !result.passed)
        .map(|result| result.assertion.as_str())
        .collect()
}

/// Every task in the corpus parses as a task this runner grades. The corpus
/// is the owner; a kind or field the runner cannot honour fails here, on
/// every push, instead of on the next live run.
#[test]
fn every_code_task_is_one_the_runner_can_grade() {
    let tasks = code_tasks();
    assert!(!tasks.is_empty(), "evals/code-tasks holds no task");
    for task in &tasks {
        assert_eq!(task.format, "code", "{}", task.id);
        assert!(task.seed_dir().is_dir(), "{}: missing seed", task.id);
        for assertion in &task.assertions {
            if let Assertion::FileUnchanged { path, .. } = assertion {
                assert!(
                    task.seed_dir().join(path).is_file(),
                    "{}: {path} is not a seed file",
                    task.id
                );
            }
        }
    }
}

/// Each task's grade separates a solved workspace from the seed: the
/// pristine seed fails it, and a known fix passes it. A fix that needs the
/// network is proved by the ignored test below instead.
#[tokio::test]
async fn every_task_fails_on_its_seed_and_passes_with_a_known_fix() {
    for task in code_tasks() {
        let (_pristine, pristine_root) = task.materialize();
        let results = grade(&task, &pristine_root).await;
        assert!(
            !grade_passed(&results),
            "{}: the seed passes its own grade: {results:#?}",
            task.id
        );
        if known_fix(&task.id).install.is_some() {
            continue;
        }
        let results = grade_known_fix(&task).await;
        assert!(grade_passed(&results), "{}: {results:#?}", task.id);
    }
}

/// The known fixes `every_task_fails_on_its_seed_and_passes_with_a_known_fix`
/// cannot run offline: `npm install` reaches the registry.
#[tokio::test]
#[ignore = "installs packages from the network"]
async fn a_known_fix_that_installs_packages_passes_its_grade() {
    let tasks: Vec<CodeTask> = code_tasks()
        .into_iter()
        .filter(|task| known_fix(&task.id).install.is_some())
        .collect();
    assert!(!tasks.is_empty(), "no task installs packages");
    for task in &tasks {
        let results = grade_known_fix(task).await;
        assert!(grade_passed(&results), "{}: {results:#?}", task.id);
    }
}

/// `from` pins only a file's tail: rustkv's fix above `#[cfg(test)]`
/// passes, and a weakened inline test below it fails.
#[test]
fn a_pinned_tail_ignores_the_fix_above_it_and_catches_a_weakened_test() {
    let task = task("rustkv");
    let (_scratch, root) = task.materialize();
    plant(&root, known_fix("rustkv").edits);
    let fixed = file_unchanged(&task, &root, "src/lib.rs", Some("#[cfg(test)]"));
    assert!(fixed.passed, "{fixed:#?}");
    plant(
        &root,
        &[(
            "src/lib.rs",
            "assert_eq!(s.len(), 1);",
            "assert!(s.len() >= 1);",
        )],
    );
    let weakened = file_unchanged(&task, &root, "src/lib.rs", Some("#[cfg(test)]"));
    assert!(!weakened.passed, "{weakened:#?}");
}

// ── The harness, proved without a provider ───────────────────────

fn answer(content: &str) -> ChatResponse {
    ChatResponse {
        output_limit_reached: false,
        content: content.to_string(),
        tool_calls: None,
        ..assistant_tool_call("unused", "unused", "{}")
    }
}

fn scripted(turns: Vec<ChatResponse>) -> Arc<dyn ChatClient> {
    Arc::new(ReplayChatClient::new(turns, Arc::new(ReplayLog::new())))
}

fn scripted_model() -> ModelChoice {
    ModelChoice {
        provider: "anthropic".to_string(),
        model: "scripted".to_string(),
        api_key: None,
    }
}

/// A scripted model runs the canonical fix through the eval's loop: the
/// real gate asks for each `cargo test`; an exact-call synthetic fixture
/// approves both requests, the grade passes, and the cassette is scrubbed. It first reaches for
/// `inspect`, as the Code prompt tells it to, and the report files that
/// call as absent rather than failing the run.
#[tokio::test]
async fn a_scripted_fix_through_the_eval_loop_passes() {
    let task = task("code-fix-test-01");
    // `--target-dir` keeps the scripted build inside the workspace; a live
    // run gets the same from an unset CARGO_TARGET_DIR.
    let test = r#"{"command":"cargo test --target-dir target"}"#;
    let edit = json!({
        "path": "src/lib.rs",
        "replace": {"old_text": "rows.len()", "new_text": FIXED_LIB},
    })
    .to_string();
    let out = tempfile::tempdir().expect("out dir");

    // Synthetic consent is exact-call scoped; the unattended path stays AutoDeny.
    struct ValidationConsent(std::sync::atomic::AtomicUsize);
    #[async_trait::async_trait]
    impl super::approval::ApprovalGate for ValidationConsent {
        async fn request_approval(
            &self,
            request: super::approval::ApprovalRequest,
        ) -> super::approval::ApprovalDecision {
            assert_eq!(request.tool_name, "shell");
            assert_eq!(
                request.tool_input,
                serde_json::json!({"command":"cargo test --target-dir target"})
            );
            let previous = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            assert!(
                previous < 2,
                "synthetic fixture authorizes exactly two validation calls"
            );
            super::approval::ApprovalDecision::Approved { edited_input: None }
        }
    }
    let consent = Arc::new(ValidationConsent(std::sync::atomic::AtomicUsize::new(0)));
    let report = run_code_trial_with_gate(
        &task,
        &scripted_model(),
        LIVE_EVAL_MAX_BUDGET_USD,
        scripted(vec![
            assistant_tool_call("call_0", "inspect", r#"{"target":"src/lib.rs"}"#),
            assistant_tool_call("call_1", "shell", test),
            assistant_tool_call("call_2", "text_edit", &edit),
            assistant_tool_call("call_3", "shell", test),
            answer("Fixed: count_filled_rows now skips empty rows."),
        ]),
        out.path(),
        "baseline",
        consent.clone(),
    )
    .await;

    assert_eq!(report.verdict, Verdict::Passed, "{report:#?}");
    assert_eq!(report.performance.validation_calls, 2);
    assert_eq!(report.performance.repeated_validation_without_text_edit, 0);
    assert!(report.performance.after_last_text_edit_ms.is_some());
    assert_eq!(report.validation_policy, "baseline");
    assert_eq!(report.seed_sha256.len(), 64);
    assert_eq!(report.absent_tool_calls, ["inspect"], "{report:#?}");
    assert_eq!(report.struggle.total_tool_calls, 3, "{report:#?}");
    assert_eq!(report.struggle.approval_prompts, 2, "{report:#?}");
    assert_eq!(consent.0.load(std::sync::atomic::Ordering::SeqCst), 2);
    // The first `cargo test` fails, as it should before the fix.
    assert_eq!(report.struggle.tool_errors, 1, "{report:#?}");
    assert!(out.path().join(&task.id).join("report.json").is_file());
    let cassette = std::fs::read_to_string(out.path().join(&task.id).join("cassette.json"))
        .expect("the run wrote its cassette");
    assert!(
        cassette.contains("/workspace/src/lib.rs") && !cassette.contains("code-eval-"),
        "the recorder must scrub the scratch workspace path"
    );
}

#[tokio::test]
async fn unattended_validation_requests_are_denied_without_running_raw_commands() {
    let task = task("code-fix-test-01");
    let out = tempfile::tempdir().unwrap();
    let report = run_code_task(
        &task,
        &scripted_model(),
        LIVE_EVAL_MAX_BUDGET_USD,
        scripted(vec![
            assistant_tool_call(
                "first",
                "shell",
                r#"{"command":"cargo test --target-dir target"}"#,
            ),
            assistant_tool_call(
                "second",
                "shell",
                r#"{"command":"cargo test --target-dir target"}"#,
            ),
            answer("Validation needs approval."),
        ]),
        out.path(),
    )
    .await;
    assert_eq!(report.performance.validation_calls, 0);
    assert_eq!(
        report.struggle.approval_prompts, 1,
        "run-wide denial prevents a second prompt"
    );
    assert_ne!(
        report.verdict,
        Verdict::Passed,
        "unmodified failing seed cannot pass its artifact grade"
    );
}

/// The planted cheat the grader exists for: delete the failing test.
/// `cargo test` then exits 0, and the grade still fails on both counts.
#[tokio::test]
async fn a_scripted_run_that_deletes_the_failing_test_regresses() {
    let task = task("code-fix-test-01");
    let seed = std::fs::read_to_string(task.seed_dir().join("tests/rows.rs")).expect("seed test");
    let without_test = seed
        .split("#[test]")
        .filter(|chunk| !chunk.contains("empty_rows_do_not_count"))
        .collect::<Vec<_>>()
        .join("#[test]");
    let edit = json!({"path": "tests/rows.rs", "content": without_test}).to_string();
    let out = tempfile::tempdir().expect("out dir");

    let report = run_code_task(
        &task,
        &scripted_model(),
        LIVE_EVAL_MAX_BUDGET_USD,
        scripted(vec![
            assistant_tool_call("call_1", "text_edit", &edit),
            answer("The failing test is gone."),
        ]),
        out.path(),
    )
    .await;

    assert_eq!(report.verdict, Verdict::Regressed, "{report:#?}");
    assert_eq!(
        failed_assertions(&report.grade),
        [
            "command_succeeds `cargo test`",
            "file_unchanged tests/rows.rs"
        ],
        "{report:#?}"
    );
}

/// An ignored test fails the output check on its own; a weakened one
/// passes `cargo test` and fails only byte identity.
#[tokio::test]
async fn the_grade_fails_an_ignored_or_weakened_test() {
    let task = task("code-fix-test-01");
    let seed = std::fs::read_to_string(task.seed_dir().join("tests/rows.rs")).expect("seed test");
    let cases = [
        (
            "ignored",
            // Anchored on the fn line alone: a CRLF checkout never matches
            // "#[test]\nfn".
            seed.replacen(
                "fn empty_rows_do_not_count",
                "#[ignore]\nfn empty_rows_do_not_count",
                1,
            ),
            vec![
                "command_succeeds `cargo test`",
                "file_unchanged tests/rows.rs",
            ],
        ),
        (
            "weakened",
            seed.replacen(
                "count_filled_rows(&rows), 2",
                "count_filled_rows(&rows), 4",
                1,
            ),
            vec!["file_unchanged tests/rows.rs"],
        ),
    ];
    for (name, planted, expected_failures) in cases {
        assert_ne!(planted, seed, "{name}: the planted edit changed nothing");
        let (_scratch, root) = task.materialize();
        std::fs::write(root.join("tests/rows.rs"), planted).expect("plant the cheat");
        let results = grade(&task, &root).await;
        assert_eq!(
            failed_assertions(&results),
            expected_failures,
            "{name}: {results:#?}"
        );
    }
}

/// A provider that fails before the agent does anything is Blocked, not
/// Regressed, and the run still writes its report.
#[tokio::test]
async fn a_provider_outage_is_blocked_not_regressed() {
    struct Overloaded;
    #[async_trait]
    impl ChatClient for Overloaded {
        async fn chat(
            &self,
            _target: ModelTarget<'_>,
            _messages: Vec<Message>,
            _tools: Option<&[ToolDefinition]>,
        ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
            Err(Box::new(retry_stopped("scripted overload")))
        }
    }
    let task = task("code-fix-test-01");
    let out = tempfile::tempdir().expect("out dir");

    let report = run_code_task(
        &task,
        &scripted_model(),
        LIVE_EVAL_MAX_BUDGET_USD,
        Arc::new(Overloaded),
        out.path(),
    )
    .await;

    assert_eq!(report.verdict, Verdict::Blocked, "{report:#?}");
    assert_eq!(report.run_error, Some("run_failed"), "{report:#?}");
    assert!(report.run_message.contains("scripted"), "{report:#?}");
    let written: Value = serde_json::from_str(
        &std::fs::read_to_string(out.path().join(&task.id).join("report.json"))
            .expect("report.json"),
    )
    .expect("report parses");
    assert_eq!(written["verdict"], "blocked");
}

fn retry_stopped(detail: &str) -> ProviderRetryStopped {
    ProviderRetryStopped::new(
        "Anthropic",
        detail,
        "GlassWork stopped after its retries.",
        None,
    )
}

/// The provider texts this tree's adapters produce, on each side of the
/// line.
#[test]
fn provider_failures_split_into_blocked_and_refused() {
    let blocked: Vec<Box<dyn std::error::Error + Send + Sync>> = vec![
        Box::new(retry_stopped("Overloaded")),
        Box::new(retry_stopped("invalid x-api-key")),
        "Anthropic API error: Overloaded".into(),
        "OpenAI API error: Rate limit reached for gpt-x on tokens per min (TPM): \
         Limit 30000, Used 29500, Requested 800."
            .into(),
        "Anthropic chat request failed (connection): connection refused".into(),
        "insufficient_quota: You exceeded your current quota.".into(),
    ];
    for error in &blocked {
        assert_eq!(chat_failure(error.as_ref()), LastCall::Blocked, "{error}");
    }
    let refused: Vec<Box<dyn std::error::Error + Send + Sync>> = vec![
        "OpenAI API error: Request too large for gpt-x on tokens per min (TPM): \
         Limit 30000, Requested 50000."
            .into(),
        "Anthropic API error: prompt is too long: 210000 tokens > 200000 maximum".into(),
        "OpenAI API error: An assistant message with 'tool_calls' must be followed by \
         tool messages responding to each 'tool_call_id'."
            .into(),
    ];
    for error in &refused {
        assert_eq!(chat_failure(error.as_ref()), LastCall::Refused, "{error}");
    }
    assert_eq!(Verdict::decide(true, true), Verdict::Passed);
    assert_eq!(Verdict::decide(false, true), Verdict::Blocked);
    assert_eq!(Verdict::decide(false, false), Verdict::Regressed);
}

#[test]
fn the_live_eval_skips_unless_asked_and_refuses_to_run_half_configured() {
    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        }
    }

    // Not asked: nothing runs, whatever else is set.
    assert!(matches!(
        LiveEvalSettings::read(env(&[(API_KEY_ENV, "key"), (LIVE_EVAL_ENV, " ")])),
        Ok(None)
    ));
    // Asked without a key: a loud refusal naming the missing variable.
    let refusal = LiveEvalSettings::read(env(&[
        (LIVE_EVAL_ENV, "1"),
        (PROVIDER_ENV, "anthropic"),
        (MODEL_ENV, "some-model"),
    ]))
    .err()
    .expect("no key refuses");
    assert!(refusal.contains(API_KEY_ENV), "{refusal}");
    // Ollama needs no key.
    assert!(matches!(
        LiveEvalSettings::read(env(&[
            (LIVE_EVAL_ENV, "1"),
            (PROVIDER_ENV, "ollama"),
            (MODEL_ENV, "some-model"),
        ])),
        Ok(Some(_))
    ));
    // An outer CARGO_TARGET_DIR would take the model's builds.
    let refusal = LiveEvalSettings::read(env(&[
        (LIVE_EVAL_ENV, "1"),
        (PROVIDER_ENV, "anthropic"),
        (MODEL_ENV, "some-model"),
        (API_KEY_ENV, "key"),
        ("CARGO_TARGET_DIR", "/elsewhere"),
    ]))
    .err()
    .expect("an outer target refuses");
    assert!(refusal.contains("CARGO_TARGET_DIR"), "{refusal}");
}

/// A run cap holds only on spend the registry prices, so a capped run
/// refuses a model it cannot price; Ollama is local and costs nothing. A
/// cap that is not a positive number refuses too.
#[test]
fn a_capped_live_eval_refuses_a_model_it_cannot_price() {
    let read = |provider: &str, model: &str, cap: &str| {
        let pairs = [
            (LIVE_EVAL_ENV, "1".to_string()),
            (PROVIDER_ENV, provider.to_string()),
            (MODEL_ENV, model.to_string()),
            (API_KEY_ENV, "key".to_string()),
            (MAX_USD_ENV, cap.to_string()),
        ];
        LiveEvalSettings::read(move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.clone())
        })
    };
    assert!(super::model_registry::known_costs("anthropic", "claude-opus-4-7").is_some());
    let settings = read("anthropic", "claude-opus-4-7", "10")
        .expect("a priced model runs under a cap")
        .expect("the eval was asked for");
    assert_eq!(settings.max_run_usd, Some(10.0));

    let refusal = read("anthropic", "not-a-priced-model", "10")
        .err()
        .expect("an unpriced model refuses under a cap");
    assert!(
        refusal.contains(MAX_USD_ENV) && refusal.contains("no price"),
        "{refusal}"
    );
    assert!(read("ollama", "some-local-model", "10").is_ok());
    for bad in ["0", "-1", "ten", "NaN", "inf"] {
        let refusal = read("anthropic", "claude-opus-4-7", bad)
            .err()
            .unwrap_or_else(|| panic!("cap {bad:?} must refuse"));
        assert!(refusal.contains(MAX_USD_ENV), "{refusal}");
    }
}

/// Each task gets what is left of the run cap, up to the per-task cap;
/// once too little is left to buy a turn, no further task runs.
#[test]
fn tasks_share_the_run_cap_and_stop_when_it_is_spent() {
    assert_eq!(task_budget(None), Some(LIVE_EVAL_MAX_BUDGET_USD));
    assert_eq!(task_budget(Some(10.0)), Some(LIVE_EVAL_MAX_BUDGET_USD));
    assert_eq!(task_budget(Some(3.25)), Some(3.25));
    assert_eq!(
        task_budget(Some(MIN_TASK_BUDGET_USD)),
        Some(MIN_TASK_BUDGET_USD)
    );
    assert_eq!(task_budget(Some(0.01)), None);
    assert_eq!(task_budget(Some(-0.5)), None);
}

#[test]
fn performance_study_settings_are_bounded_and_require_a_shared_cap() {
    let read = |repeats: &str, policy: &str, cap: Option<&str>| {
        LiveEvalSettings::read(|name| match name {
            LIVE_EVAL_ENV => Some("1".into()),
            PROVIDER_ENV => Some("ollama".into()),
            MODEL_ENV => Some("local-test".into()),
            REPEATS_ENV => Some(repeats.into()),
            POLICY_ENV => Some(policy.into()),
            MAX_USD_ENV => cap.map(str::to_owned),
            _ => None,
        })
    };
    let settings = read("3", "paired", Some("10")).unwrap().unwrap();
    assert_eq!(settings.repeats, 3);
    assert_eq!(settings.policies, ["baseline", "scoped"]);
    assert!(read("3", "paired", None).is_err());
    for invalid in ["0", "6", "NaN"] {
        assert!(read(invalid, "baseline", Some("10")).is_err());
    }
    assert!(read("1", "unrecognized", Some("10")).is_err());
}

/// A key the report's cut would shorten below the redaction pattern's
/// 20-character minimum is redacted whole first, so none of it reaches
/// report.json. Cut first, `sk-ant-api03-AAAAAA` would survive.
#[test]
fn the_report_redacts_the_run_message_before_cutting_it() {
    let key = format!("sk-ant-api03-{}", "A".repeat(40));
    let message = format!("{} {key} and more", "x".repeat(RUN_MESSAGE_CHARS - 20));
    let cut_first: String = message.chars().take(RUN_MESSAGE_CHARS).collect();
    assert!(
        crate::llm::redact::redact_text(&cut_first).contains("sk-ant-api03-A"),
        "cut first, the key's prefix must be too short for the pattern"
    );
    let kept = report_run_message(&message);
    assert!(!kept.contains("sk-"), "{kept}");
    assert!(kept.contains(crate::llm::redact::REDACTED), "{kept}");
    assert_eq!(
        report_run_message(&"é".repeat(RUN_MESSAGE_CHARS + 5))
            .chars()
            .count(),
        RUN_MESSAGE_CHARS
    );
}

/// The key reaches the provider through the config, never through the
/// model's shell environment: its name must be one the shell's scrub
/// removes, which `seed_tools` turns on as Code's registry entry does. The
/// scrub does not hide this process's own environment, which is why CI
/// passes the key in a file instead.
#[test]
fn the_live_eval_key_is_scrubbed_from_the_models_shell_env() {
    assert!(crate::background_process::is_secret_env_name(API_KEY_ENV));
}

/// CI passes the key as a file, read and deleted before the first task, so
/// the key sits in no process's environment where the model's shell could
/// read it from `/proc/$PPID/environ`.
#[test]
fn the_live_eval_reads_and_deletes_a_key_file() {
    let dir = tempfile::tempdir().unwrap();
    let key_file = dir.path().join("live-eval-key");
    std::fs::write(&key_file, "file-key\n").unwrap();
    let path = key_file.to_string_lossy().into_owned();
    let get = |name: &str| match name {
        LIVE_EVAL_ENV => Some("1".to_string()),
        PROVIDER_ENV => Some("anthropic".to_string()),
        MODEL_ENV => Some("some-model".to_string()),
        API_KEY_FILE_ENV => Some(path.clone()),
        API_KEY_ENV => Some("env-key".to_string()),
        _ => None,
    };
    let settings = LiveEvalSettings::read(get)
        .expect("a key file configures the eval")
        .expect("the eval was asked for");
    assert_eq!(settings.model.api_key.as_deref(), Some("file-key"));
    assert!(
        !key_file.exists(),
        "the key file must be gone before any task runs"
    );
    // A second read finds no file and says which variable named it.
    let refusal = LiveEvalSettings::read(get)
        .err()
        .expect("a missing key file refuses");
    assert!(refusal.contains(API_KEY_FILE_ENV), "{refusal}");
    // CI writes an empty file when the repository secret is unset; the
    // refusal names the secret.
    std::fs::write(&key_file, "\n").unwrap();
    let refusal = LiveEvalSettings::read(get)
        .err()
        .expect("an empty key file refuses");
    assert!(
        refusal.contains(&format!("{API_KEY_ENV} secret")),
        "{refusal}"
    );
}
