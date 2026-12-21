//! Replays every recorded cassette in `fixtures/transcripts/` through the
//! real [`SimpleLoop`] and diffs the result against a committed golden.
//!
//! This is the gate that notices when a prompt edit, a tool-surface change,
//! or a tweak to the result projector changes what the model actually sees.
//! A replay must also serve every recorded model turn: one left over means
//! the recording took a round the replay skipped, and the golden lacks it.
//! Nothing here reaches a provider, a database, or a file outside the
//! fixture directory.
//!
//! Regenerate after an intentional change:
//!
//! ```text
//! GLASSWORK_UPDATE_TRANSCRIPT_GOLDENS=1 cargo test --lib transcript
//! ```
//!
//! and READ the resulting diff before committing it. A golden updated
//! without reading the diff is a golden that no longer tests anything —
//! and here it is a claim about what the agent does.
//!
//! It lives in `src/` rather than `tests/` because a replay needs the
//! crate's private `llm` and `security` modules, which an integration test
//! links against as an external crate and cannot name.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;

use super::approval::{ApprovalGate, AutoApproveGate};
use super::bash_allowlist::ShellDialect;
use super::config::{AgentConfig, AgentRunProfile};
use super::event_sink::EventSink;
use super::grounding::GroundingLedger;
use super::simple_loop::{NoopRunSideEffects, RunSideEffects, SimpleLoop, SimpleLoopBuilder};
use super::tool_registry;
use super::tools::{Tool, ToolResult};
use super::transcript::{
    render_snapshot, CapturingEventSink, Cassette, RecordedTool, RecordedToolCall,
    ReplayChatClient, ReplayLog, CASSETTE_SCHEMA_VERSION, REPLAY_WORKSPACE, UPDATE_GOLDENS_ENV,
};
use super::types::PermissionMode;
use crate::llm::{ChatClient, ChatResponse, ToolCall, ToolCallFunction};
use crate::security::sandbox::FileSandbox;
use crate::security::TrustManager;

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("transcripts")
}

/// Every scenario directory holding a cassette, sorted so a failure names
/// the same scenario on every machine.
fn scenarios() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(fixtures_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join("cassette.json").is_file())
        .collect();
    found.sort();
    found
}

fn read_cassette(directory: &Path) -> Cassette {
    Cassette::read(&directory.join("cassette.json")).unwrap_or_else(|error| panic!("{error}"))
}

/// The loop a replay and the live Code eval (`code_eval_tests`) both
/// drive: the production `ToolGate` and built-in hooks over `config`'s bash
/// rules, the default tool policies with no stored resource rules, and a
/// fresh grounding ledger. Callers add what differs between them, then
/// build.
#[allow(clippy::too_many_arguments)]
pub(super) fn harness_loop(
    config: &AgentConfig,
    profile: AgentRunProfile,
    session_id: &str,
    chat: Arc<dyn ChatClient>,
    tools: Vec<Box<dyn Tool + Send + Sync>>,
    approval_gate: Arc<dyn ApprovalGate>,
    event_sink: Arc<dyn EventSink>,
    sandbox: Arc<Mutex<FileSandbox>>,
) -> SimpleLoopBuilder {
    SimpleLoop::builder_for_test()
        .llm(chat)
        .config(config.clone())
        .session_id(session_id.to_string())
        .tools(tools)
        .approval_gate(approval_gate)
        .event_sink(event_sink)
        // Tool policies are the defaults and resource rules are never read:
        // the test database is shared, and a rule another test left there
        // would move an approval row in a golden or a grade.
        .trust_manager(Arc::new(Mutex::new(
            TrustManager::without_stored_resource_rules(),
        )))
        .sandbox(sandbox)
        .bash_rules(config.active_bash_allowlist())
        .profile(profile)
        .grounding(Arc::new(Mutex::new(GroundingLedger::default())))
        // The production side effects write file-change and work-tree rows
        // to the database. The event stream carries the same facts, so the
        // harness takes the no-op host.
        .side_effects(Arc::new(NoopRunSideEffects) as Arc<dyn RunSideEffects>)
}

/// The sandbox of a run over the literal `/workspace`, never a real
/// directory: stub tools touch no files, and a temp path would put a random
/// string in the system prompt.
fn replay_sandbox() -> Arc<Mutex<FileSandbox>> {
    Arc::new(Mutex::new(FileSandbox::for_workspace(vec![PathBuf::from(
        REPLAY_WORKSPACE,
    )])))
}

/// One cassette driven through the real loop.
struct Replayed {
    golden: String,
    /// Recorded model turns the replay never asked for.
    unserved_turns: usize,
}

/// Drive one cassette through the real loop and return its golden text.
async fn replay(cassette: &Cassette) -> Replayed {
    let log = Arc::new(ReplayLog::new());
    let replay_chat = Arc::new(ReplayChatClient::new(
        cassette.model_turns.clone(),
        log.clone(),
    ));
    let chat = replay_chat.clone() as Arc<dyn ChatClient>;
    let event_sink = Arc::new(CapturingEventSink::new(log.clone())) as Arc<dyn EventSink>;

    let mut loop_ = harness_loop(
        &cassette.config,
        cassette.profile,
        &cassette.session_id,
        chat,
        RecordedTool::tool_set(cassette),
        // Approvals are auto-granted so the replay stays on the recorded
        // rails. What the gate DECIDED is still asserted: an approval that
        // stops or starts being asked for moves an `approval_requested` row
        // in the golden.
        Arc::new(AutoApproveGate),
        event_sink.clone(),
        replay_sandbox(),
    )
    .constraints(cassette.constraints.clone())
    // Every committed cassette was recorded under `sh`, so a replay on the
    // Windows lane must not read its commands as PowerShell.
    .shell_dialect(ShellDialect::PosixSh)
    .repo_rules(cassette.repo_rules.clone())
    // The artifact-verify reminder names what this machine can render.
    // Pinned, or a golden would differ where LibreOffice is installed.
    .office_render_available(true)
    .build()
    .expect("replay loop should build");

    // `into_result()` keeps this golden's shape: the host's two paths are
    // answer-or-failure, and `RunOutcome` maps onto them the same way the old
    // `Result` did. The variant itself carries the finer classification the
    // host now uses for the ledger status.
    let answer = loop_.run(cassette.user_prompt.clone()).await.into_result();
    // `run` does not emit the terminal event; the Tauri host does, through
    // the run's sink. Doing the same here keeps the `agent:done` /
    // `agent:error` payload — the one the frontend reads to close a run —
    // inside the golden.
    let (content, ok) = match &answer {
        Ok(content) => (content.clone(), true),
        Err(error) => (error.clone(), false),
    };
    event_sink
        .emit(super::simple_loop::completion_event(
            cassette.session_id.clone(),
            content,
            ok,
            None,
            None,
        ))
        .await;

    let registry_tools = tool_registry::tool_names_for_run(&cassette.config, cassette.profile);
    raw_approval_order(&log.events()).expect("raw replay execution must have fresh approval");
    Replayed {
        golden: render_snapshot(cassette, &log, &registry_tools, &answer),
        unserved_turns: replay_chat.unserved(),
    }
}

/// Golden acceptance cannot authorize a raw replay call: every shell/Python
/// execution also needs its own completed approval in the actual event log.
fn raw_approval_order(events: &[super::event_sink::AgentEvent]) -> Result<(), String> {
    use super::event_sink::AgentEvent;
    let mut pending = std::collections::HashMap::new();
    for event in events {
        match event {
            AgentEvent::ApprovalRequested { tool_name, .. }
                if matches!(tool_name.as_str(), "shell" | "python") =>
            {
                if pending.insert(tool_name.clone(), false).is_some() {
                    return Err("raw approval replaced an unresolved or unused approval".into());
                }
            }
            AgentEvent::ApprovalResolved {
                tool_name,
                approved,
                reason,
                ..
            } if matches!(tool_name.as_str(), "shell" | "python") => {
                if pending.get(tool_name) != Some(&false) {
                    return Err("raw approval resolved without a matching request".into());
                }
                if *approved && reason.is_none() {
                    pending.insert(tool_name.clone(), true);
                } else {
                    pending.remove(tool_name);
                }
            }
            AgentEvent::ToolExecutionStart { tool_name, .. }
                if matches!(tool_name.as_str(), "shell" | "python")
                    && pending.remove(tool_name) != Some(true) =>
            {
                return Err("raw execution lacked a fresh completed approval".into());
            }
            _ => {}
        }
    }
    if !pending.is_empty() {
        return Err("raw replay ended with unresolved or unused approval".into());
    }
    Ok(())
}

#[test]
fn raw_replay_approvals_are_per_call_and_cannot_be_removed_by_a_golden_update() {
    use super::event_sink::AgentEvent;
    let request = || AgentEvent::ApprovalRequested {
        session_id: "test".into(),
        tool_name: "shell".into(),
        reason: "fixture".into(),
        side_effects: "recording only".into(),
        category: "Read".into(),
    };
    let approve = || AgentEvent::ApprovalResolved {
        session_id: "test".into(),
        tool_name: "shell".into(),
        approved: true,
        edited: false,
        reason: None,
    };
    let execute = || AgentEvent::ToolExecutionStart {
        session_id: "test".into(),
        tool_name: "shell".into(),
        tool_input: "{}".into(),
    };
    assert!(raw_approval_order(&[
        request(),
        approve(),
        execute(),
        request(),
        approve(),
        execute()
    ])
    .is_ok());
    assert!(raw_approval_order(&[execute()]).is_err());
    assert!(raw_approval_order(&[approve(), execute()]).is_err());
    assert!(raw_approval_order(&[request(), approve(), execute(), execute()]).is_err());
    assert!(raw_approval_order(&[request()]).is_err());
}

/// The whole suite in one test so a regeneration rewrites every golden in a
/// single pass and one failure names all the drifted scenarios.
#[tokio::test]
async fn transcript_goldens() {
    let update = std::env::var(UPDATE_GOLDENS_ENV).is_ok();
    if update {
        // Rewritten before the replay below so the seed's schemas are
        // whatever the tools declare today, in the same pass that
        // regenerates its golden.
        write_seed_cassette();
        // The PDF cassette is recorded from the real PDF tools, so it is
        // re-recorded here for the same reason. It needs PDFium.
        super::pdf_transcript_cassette::rewrite_committed().await;
    }

    let scenarios = scenarios();
    assert!(
        !scenarios.is_empty(),
        "no cassettes in {} — the replay gate is only a gate while it has \
         something to replay",
        fixtures_dir().display()
    );

    let mut failures: Vec<String> = Vec::new();
    let mut unserved: Vec<String> = Vec::new();
    let mut pinned = 0;

    for directory in &scenarios {
        let cassette = read_cassette(directory);
        assert_eq!(
            cassette.scenario,
            directory
                .file_name()
                .expect("scenario directory")
                .to_string_lossy(),
            "a cassette's scenario name must match its directory"
        );
        if cassette.pin_full_prompt {
            pinned += 1;
        }

        let Replayed {
            golden: actual,
            unserved_turns,
        } = replay(&cassette).await;
        // Checked under the update flag too: rewriting the golden cannot
        // fix a recording the replay does not follow to its end.
        if unserved_turns > 0 {
            unserved.push(format!(
                "{}: the replay left {unserved_turns} of {} recorded model turns unserved. \
                 The recorded run took a round this replay did not, so the golden is \
                 missing what the model saw there. A host reminder that reads disk state \
                 (the replay touches no files) is the usual cause.",
                cassette.scenario,
                cassette.model_turns.len()
            ));
        }
        let golden_path = directory.join("transcript.txt");
        if update {
            std::fs::write(&golden_path, &actual).expect("write golden");
            continue;
        }
        let expected = std::fs::read_to_string(&golden_path).unwrap_or_else(|error| {
            panic!(
                "missing golden {}: {error} — regenerate with {UPDATE_GOLDENS_ENV}=1",
                golden_path.display()
            )
        });
        if expected != actual {
            failures.push(format!(
                "{} ({} turns):\n{}",
                cassette.scenario,
                cassette.model_turns.len(),
                first_diff(&expected, &actual)
            ));
        }
    }

    assert!(
        unserved.is_empty(),
        "a replay did not follow its recording to the end:\n{}",
        unserved.join("\n")
    );
    if update {
        return;
    }

    assert!(
        failures.is_empty(),
        "transcript goldens drifted — the agent behaves differently than it \
         did when these were recorded. Read every line below before \
         regenerating with {UPDATE_GOLDENS_ENV}=1 — an unread golden update \
         tests nothing.\n\n{}",
        failures.join("\n\n")
    );

    assert_eq!(
        pinned, 1,
        "exactly one cassette must set pinFullPrompt so the full system \
         prompt and every tool schema stay pinned in some golden; found {pinned}"
    );
}

/// The differing lines. A whole-file diff of a transcript is unreadable in
/// test output, and the first few lines are almost always the story.
fn first_diff(expected: &str, actual: &str) -> String {
    let expected: Vec<&str> = expected.lines().collect();
    let actual: Vec<&str> = actual.lines().collect();
    let mut out = Vec::new();
    for index in 0..expected.len().max(actual.len()) {
        let (left, right) = (expected.get(index), actual.get(index));
        if left != right {
            out.push(format!(
                "  line {}:\n    expected: {}\n    actual:   {}",
                index + 1,
                left.unwrap_or(&"<end of file>"),
                right.unwrap_or(&"<end of file>")
            ));
        }
        if out.len() >= 8 {
            out.push("  ... (further differences suppressed)".to_string());
            break;
        }
    }
    out.join("\n")
}

/// The registry is the live half of the harness: stub tools carry the
/// recorded schemas, so this is what notices a tool entering or leaving a
/// profile. Failing here means the profile changed — on purpose, in which
/// case re-record, or by accident, in which case do not.
#[test]
fn every_cassette_carries_the_tools_its_profile_still_grants() {
    for directory in scenarios() {
        let cassette = read_cassette(&directory);
        let mut recorded: Vec<String> = cassette
            .tool_manifest
            .iter()
            .map(|entry| entry.name.clone())
            .collect();
        let mut live = tool_registry::tool_names_for_run(&cassette.config, cassette.profile);
        recorded.sort();
        live.sort();
        assert_eq!(
            recorded, live,
            "cassette {} was recorded with a different tool surface than the \
             registry grants today; re-record it if the change was intended",
            cassette.scenario
        );
    }
}

/// A cassette is a verbatim recording of a real session on a real machine,
/// and this repository is prepared for public mirroring. The recorder
/// scrubs credentials and the workspace path, but it cannot scrub prose —
/// and a run's instruction files and pinned memory are prose that routinely
/// names people and employers. This is the tripwire for the review that
/// should have happened before the commit.
#[test]
fn no_cassette_carries_a_home_directory_or_an_address() {
    let email = regex::Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}")
        .expect("valid pattern");
    for directory in scenarios() {
        let raw = std::fs::read_to_string(directory.join("cassette.json")).expect("read cassette");
        let scenario = directory.file_name().unwrap_or_default().to_string_lossy();
        // `/home/user` is the recorder's own placeholder for a scrubbed
        // home directory, so it is the one spelling that is allowed.
        let remaining = raw.replace("/home/user", "");
        for marker in ["/Users/", "/home/", "C:\\\\Users\\\\"] {
            assert!(
                !remaining.contains(marker),
                "cassette {scenario} still contains {marker} — a home \
                 directory leaked past the recorder's scrub"
            );
        }
        assert!(
            !email.is_match(&raw),
            "cassette {scenario} contains an email address; the outbound \
             redaction deliberately preserves those, so this one has to be \
             removed by hand"
        );
    }
}

// ── The seed scenario ─────────────────────────────────────────────
//
// Every other cassette should come from `RunRecorder` against a real
// provider. This one cannot: the harness has to gate something on the day
// it lands, before anyone has recorded a run. It is written from REAL tool
// instances, so the schemas, categories and permission contracts are the
// ones the code declares — only the model's replies are invented.
//
// It runs three tools rather than Code's five: `inspect` needs an app
// handle a test cannot build, and the seed's invented turns never search
// (the live Code eval does carry `search`). Naming a narrower set in
// `config.tools` is a supported way to run a smaller surface, not a fiction
// about the profile — and
// `every_cassette_carries_the_tools_its_profile_still_grants` checks that
// claim against the live registry.

const SEED_SCENARIO: &str = "code-fix-failing-test";
const SEED_TOOLS: [&str; 3] = ["shell", "text_edit", "result_slice"];

fn seed_config() -> AgentConfig {
    AgentConfig {
        provider_type: "anthropic".to_string(),
        model: "claude-opus-5".to_string(),
        max_iterations: 8,
        tools: SEED_TOOLS.iter().map(|name| name.to_string()).collect(),
        permission_mode: Some(PermissionMode::AcceptEdits),
        working_directory: Some(REPLAY_WORKSPACE.to_string()),
        profile: Some(AgentRunProfile::Code),
        ..AgentConfig::default()
    }
}

/// Code's three AppHandle-free tools, built the way `tool_registry`'s
/// build closures build them for a Code run (the shell withholds
/// secret-shaped variables). The seed runs them over `/workspace`; the live
/// Code eval over a scratch copy of a real project.
pub(super) fn seed_tools(
    sandbox: &Arc<Mutex<FileSandbox>>,
    workspace: &str,
    session_id: &str,
) -> Vec<Box<dyn Tool + Send + Sync>> {
    vec![
        Box::new(
            super::shell_tools::ShellTool::with_cwd(Some(workspace.to_string()))
                .with_secret_env_scrub(true),
        ) as Box<dyn Tool + Send + Sync>,
        Box::new(super::facades::TextEditTool::new(
            sandbox.clone(),
            Some(workspace.to_string()),
        )),
        Box::new(super::result_projection::ResultSliceTool::new(
            session_id.to_string(),
        )),
    ]
}

pub(super) fn assistant_tool_call(id: &str, name: &str, arguments: &str) -> ChatResponse {
    ChatResponse {
        output_limit_reached: false,
        content: String::new(),
        model: "claude-opus-5".to_string(),
        usage: None,
        tool_calls: Some(vec![ToolCall {
            id: id.to_string(),
            function: ToolCallFunction {
                name: name.to_string(),
                arguments: arguments.to_string(),
            },
        }]),
        fallback: None,
        reasoning_details: None,
    }
}

fn write_seed_cassette() {
    let tools = seed_tools(&replay_sandbox(), REPLAY_WORKSPACE, "replay-session");
    let intent_of = |name: &str, input: &serde_json::Value| {
        tools
            .iter()
            .find(|tool| tool.name() == name)
            .expect("seed tool")
            .intent(input)
    };
    let call = |name: &str, input: serde_json::Value, result: ToolResult| RecordedToolCall {
        tool_name: name.to_string(),
        intent: intent_of(name, &input),
        input,
        result,
    };

    let test_command = serde_json::json!({ "command": "cargo test sums_empty_rows" });
    let edit = serde_json::json!({
        "path": "src/sum.rs",
        "mode": "replace",
        "targetText": "rows.len()",
        "replacementText": "rows.iter().filter(|row| !row.is_empty()).count()",
    });

    let cassette = Cassette {
        schema_version: CASSETTE_SCHEMA_VERSION,
        scenario: SEED_SCENARIO.to_string(),
        // The one cassette that pins the full system prompt and every tool
        // schema. See the module docs on transcript.rs.
        pin_full_prompt: true,
        profile: AgentRunProfile::Code,
        session_id: "replay-session".to_string(),
        user_prompt: "The `sums_empty_rows` test is failing. Fix it.".to_string(),
        config: seed_config(),
        constraints: super::pinned_constraints::PinnedConstraints::new(),
        repo_rules: Some(
            "## Repository rules\n\nRun `cargo test` before you claim a fix works.".to_string(),
        ),
        tool_manifest: tools.iter().map(|tool| tool.manifest_entry()).collect(),
        model_turns: vec![
            assistant_tool_call(
                "call_1",
                "shell",
                r#"{"command":"cargo test sums_empty_rows"}"#,
            ),
            assistant_tool_call(
                "call_2",
                "text_edit",
                r#"{"path":"src/sum.rs","mode":"replace","targetText":"rows.len()","replacementText":"rows.iter().filter(|row| !row.is_empty()).count()"}"#,
            ),
            assistant_tool_call(
                "call_3",
                "shell",
                r#"{"command":"cargo test sums_empty_rows"}"#,
            ),
            ChatResponse {
                output_limit_reached: false,
                content: "Fixed. `sum_rows` counted empty rows; it now skips them.\n\nFiles changed: src/sum.rs".to_string(),
                model: "claude-opus-5".to_string(),
                usage: None,
                tool_calls: None,
                fallback: None,
                reasoning_details: None,
            },
        ],
        tool_calls: vec![
            call(
                "shell",
                test_command.clone(),
                ToolResult::error(
                    "running 1 test\ntest sums_empty_rows ... FAILED\n\nassertion `left == right` failed\n  left: 3\n right: 2".to_string(),
                ),
            ),
            call(
                "text_edit",
                edit,
                ToolResult::ok("Replaced 1 occurrence in src/sum.rs".to_string()),
            ),
            call(
                "shell",
                test_command,
                ToolResult::ok(
                    "running 1 test\ntest sums_empty_rows ... ok\n\ntest result: ok. 1 passed; 0 failed".to_string(),
                ),
            ),
        ],
    };
    cassette
        .write(&fixtures_dir().join(SEED_SCENARIO).join("cassette.json"))
        .expect("write seed cassette");
}
