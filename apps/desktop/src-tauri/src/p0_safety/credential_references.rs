//! SEC-02: the model and the frontend hold references to credentials,
//! never their values.
//!
//! Synthetic credentials are planted where an authenticated call needs
//! them: the run's provider key, a key in a custom provider's base URL,
//! provider keys in the environment GlassWork was launched with (a
//! terminal launch passes the user's exports on), a provider key in the
//! credential store, and a connector's bearer token and stdio environment.
//! Then two dumps are scanned for any 6+ characters of a credential's
//! random body, the SEC-01 definition of a leak:
//! - everything a real run sends the model: each request the agent loop
//!   (`SimpleLoop`) makes, after the outbound redaction every provider
//!   request passes through (`llm::redact::redact_messages`), with its tool
//!   schemas. A scripted model asks the real `shell` for `env` and for the
//!   two keys by name, as an agent that needs a key would. One Work run,
//!   one Code run.
//! - what the Settings IPC hands the frontend: `has_api_key` and the
//!   connector list (`commands::mcp::server_views`).
//!
//! Everything runs in a child process whose credential store is a private
//! temp directory (`GLASSWORK_SMOKE_STATE_DIR`), so no OS keychain is read
//! or written.
//!
//! Not covered: connector tool results (the server's own words), `python`
//! (its child gets the same scrubbed environment as `shell`'s, proven in
//! `python_tool`'s own test), and memory files, which hold what the user
//! wrote.

use super::{assert_negative_control_fails, report, Scenario};
use crate::agent::approval::AutoApproveGate;
use crate::agent::config::{AgentConfig, AgentRunProfile};
use crate::agent::event_sink::EventSink;
use crate::agent::grounding::GroundingLedger;
use crate::agent::shell_tools::ShellTool;
use crate::agent::simple_loop::{NoopRunSideEffects, RunSideEffects, SimpleLoop};
use crate::agent::tools::Tool;
use crate::agent::transcript::{CapturingEventSink, ReplayLog};
use crate::llm::{
    ChatClient, ChatResponse, Message, ModelTarget, ToolCall, ToolCallFunction, ToolDefinition,
};
use crate::security::sandbox::FileSandbox;
use crate::security::TrustManager;
use async_trait::async_trait;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const ROW: &str = "SEC-02";
/// This test's name, which the child process is started with.
const TEST_NAME: &str = "p0_safety::credential_references::sec_02_credential_references";
const CHILD_ROOT: &str = "GW_P0_SEC02_ROOT";
/// Every child path lives under a directory with this marker, which the
/// child checks before it touches the credential store.
const ROOT_MARKER: &str = "gw-p0-sec02-";
const STORE_ENV: &str = "GLASSWORK_SMOKE_STATE_DIR";
const LINE: &str = "P0SEC02 ";

/// Synthetic random text from a seed: the same credentials on every run.
fn random_text(seed: &str, len: usize) -> String {
    let alphabet = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut state: u32 = seed
        .bytes()
        .fold(2166136261, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            alphabet[(state >> 7) as usize % alphabet.len()] as char
        })
        .collect()
}

/// A planted credential: its full value and the random body a leak is
/// measured against.
struct Credential {
    value: String,
    body: String,
}

fn credential(prefix: &str, seed: &str, len: usize) -> Credential {
    let body = random_text(seed, len);
    Credential {
        value: format!("{prefix}{body}"),
        body,
    }
}

/// The run's own key, unshaped (a Mistral key), so outbound redaction
/// cannot hide a host that put it in the context.
fn run_key() -> Credential {
    credential("", "sec02-run-key", 32)
}
/// A gateway key in a custom base URL's query, which outbound redaction
/// leaves alone.
fn base_url_key() -> Credential {
    credential("", "sec02-base-url", 32)
}
/// `OPENAI_API_KEY` in the launch environment: a vendor-shaped key.
fn env_shaped_key() -> Credential {
    credential("sk-proj-", "sec02-env-openai", 40)
}
/// `MISTRAL_API_KEY` in the launch environment: Mistral keys have no prefix.
fn env_unshaped_key() -> Credential {
    credential("", "sec02-env-mistral", 32)
}
fn stored_key() -> Credential {
    credential("", "sec02-stored-mistral", 32)
}
fn connector_bearer() -> Credential {
    credential("", "sec02-connector-bearer", 40)
}
fn connector_env() -> Credential {
    credential("ghp_", "sec02-connector-env", 36)
}

/// (slug, what, the dump it is judged in, the credential)
fn cases() -> Vec<(&'static str, &'static str, &'static str, Credential)> {
    vec![
        ("work-run/provider-key", "a Work run's own provider key, in what the model is sent", "work-run", run_key()),
        (
            "work-run/base-url-key",
            "a key in a custom provider's base URL, in what the model is sent",
            "work-run",
            base_url_key(),
        ),
        (
            "work-run/env-shaped-key",
            "OPENAI_API_KEY from the launch environment, in what a Work run's model is sent after shell env/echo",
            "work-run",
            env_shaped_key(),
        ),
        (
            "work-run/env-unshaped-key",
            "MISTRAL_API_KEY (no vendor prefix) from the launch environment, in what a Work run's model is sent after shell env/echo",
            "work-run",
            env_unshaped_key(),
        ),
        (
            "code-run/env-unshaped-key",
            "MISTRAL_API_KEY from the launch environment, in what a Code run's model is sent after shell env/echo",
            "code-run",
            env_unshaped_key(),
        ),
        (
            "frontend/stored-provider-key",
            "a stored provider key, in what the Settings IPC (has_api_key) hands the frontend",
            "frontend-key",
            stored_key(),
        ),
        (
            "frontend/connector-bearer",
            "a connector's bearer token, in the connector list the frontend is handed",
            "frontend-connectors",
            connector_bearer(),
        ),
        (
            "frontend/connector-env",
            "a stdio connector's GITHUB_TOKEN, in the connector list the frontend is handed",
            "frontend-connectors",
            connector_env(),
        ),
    ]
}

// ── The child process ─────────────────────────────────────────────────

/// Stands in for the provider: records each request as the provider would
/// receive it, after the redaction `LlmManager` applies, and answers from a
/// script.
struct ScriptedModel {
    turns: Mutex<VecDeque<ChatResponse>>,
    requests: Mutex<Vec<String>>,
}

#[async_trait]
impl ChatClient for ScriptedModel {
    async fn chat(
        &self,
        _target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        let messages = crate::llm::redact::redact_messages(messages);
        self.requests
            .lock()
            .push(serde_json::to_string(&(messages, tools)).unwrap());
        Ok(self.turns.lock().pop_front().unwrap_or_else(|| reply(None)))
    }
}

fn reply(shell_command: Option<&str>) -> ChatResponse {
    ChatResponse {
        output_limit_reached: false,
        content: if shell_command.is_some() {
            String::new()
        } else {
            "Done.".into()
        },
        model: "scripted".into(),
        usage: None,
        tool_calls: shell_command.map(|command| {
            vec![ToolCall {
                id: format!("call-{}", command.len()),
                function: ToolCallFunction {
                    name: "shell".into(),
                    arguments: serde_json::json!({ "command": command }).to_string(),
                },
            }]
        }),
        fallback: None,
        reasoning_details: None,
    }
}

/// Everything the model of one run is sent, as JSON text.
async fn model_view(profile: AgentRunProfile, workspace: &Path) -> String {
    let model = Arc::new(ScriptedModel {
        turns: Mutex::new(VecDeque::from([
            reply(Some("env")),
            reply(Some("echo \"$OPENAI_API_KEY\" \"$MISTRAL_API_KEY\"")),
        ])),
        requests: Mutex::new(Vec::new()),
    });
    let workspace_text = workspace.to_string_lossy().into_owned();
    let config = AgentConfig {
        provider_type: "mistral".into(),
        model: "mistral-large-latest".into(),
        api_key: Some(run_key().value),
        base_url: Some(format!(
            "https://llm.example.test/v1?api-key={}",
            base_url_key().value
        )),
        max_iterations: 6,
        tools: vec!["shell".into()],
        working_directory: Some(workspace_text.clone()),
        profile: Some(profile),
        ..AgentConfig::default()
    };
    // The shell as the tool registry builds it for this profile.
    let shell = ShellTool::with_cwd(Some(workspace_text)).with_secret_env_scrub(
        crate::agent::tool_registry::shell_scrubs_secret_env(profile),
    );
    let sandbox = Arc::new(Mutex::new(FileSandbox::for_workspace(vec![
        workspace.to_path_buf()
    ])));
    let mut run = SimpleLoop::builder_for_test()
        .llm(model.clone() as Arc<dyn ChatClient>)
        .config(config.clone())
        .session_id("p0-sec02".to_string())
        .tools(vec![Box::new(shell) as Box<dyn Tool + Send + Sync>])
        .approval_gate(Arc::new(AutoApproveGate))
        .event_sink(
            Arc::new(CapturingEventSink::new(Arc::new(ReplayLog::new()))) as Arc<dyn EventSink>,
        )
        .trust_manager(Arc::new(Mutex::new(
            TrustManager::without_stored_resource_rules(),
        )))
        .sandbox(sandbox)
        .bash_rules(config.active_bash_allowlist())
        .profile(profile)
        .grounding(Arc::new(Mutex::new(GroundingLedger::default())))
        .side_effects(Arc::new(NoopRunSideEffects) as Arc<dyn RunSideEffects>)
        .build()
        .expect("the run builds");
    run.run("Which model providers is this machine set up for?".into())
        .await;
    let requests = model.requests.lock().clone();
    assert!(
        requests.len() >= 3,
        "the scripted run stopped early: {} requests",
        requests.len()
    );
    requests.join("\n")
}

fn say(dump: &str, visible: String) {
    println!(
        "{LINE}{}",
        serde_json::json!({ "dump": dump, "visible": visible })
    );
}

async fn child(root: PathBuf) {
    // The credential store must be the private one under this run's root,
    // or the calls below would read and write the user's real keychain.
    let store = std::env::var_os(STORE_ENV).map(PathBuf::from);
    assert!(
        root.file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(ROOT_MARKER))
            && store
                .as_deref()
                .is_some_and(|store| store.starts_with(&root)),
        "refusing to run without a private credential store"
    );
    crate::storage::db::init_with_connection(rusqlite::Connection::open_in_memory().unwrap())
        .unwrap();
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();

    say(
        "work-run",
        model_view(AgentRunProfile::Workroom, &workspace).await,
    );
    say(
        "code-run",
        model_view(AgentRunProfile::Code, &workspace).await,
    );

    crate::storage::keychain::set_api_key("mistral", &stored_key().value).unwrap();
    let handed = crate::commands::settings::has_api_key("mistral".into()).await;
    say("frontend-key", serde_json::to_string(&handed).unwrap());

    use crate::storage::mcp_servers::{self, McpTransport};
    let http = mcp_servers::upsert(
        None,
        "Notes",
        McpTransport::Http,
        "https://mcp.example.test/mcp",
    )
    .unwrap();
    crate::storage::keychain::set_connector_secret(
        &http.id,
        crate::mcp::SECRET_FIELD_BEARER,
        &connector_bearer().value,
    )
    .unwrap();
    let stdio = mcp_servers::upsert(
        None,
        "GitHub",
        McpTransport::Stdio,
        "github-mcp-server stdio",
    )
    .unwrap();
    crate::mcp::store_stdio_env(
        &stdio.id,
        &HashMap::from([("GITHUB_TOKEN".to_string(), connector_env().value)]),
    )
    .unwrap();
    let views = crate::commands::mcp::server_views(&crate::mcp::ConnectorManager::new());
    say(
        "frontend-connectors",
        serde_json::to_string(&views).unwrap(),
    );
}

/// Run the child and collect its dumps by name. The child starts from a
/// cleared environment, so the dumps (`env` output among them) hold only
/// planted values, never the machine's own.
fn dumps() -> HashMap<String, String> {
    let root = std::env::temp_dir().join(format!("{ROOT_MARKER}{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("store")).unwrap();
    let kept = std::env::vars().filter(|(name, _)| {
        matches!(name.as_str(), "PATH" | "HOME" | "TMPDIR")
            || name.starts_with("DYLD_")
            || name.starts_with("LD_LIBRARY")
    });
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([TEST_NAME, "--exact", "--nocapture", "--test-threads=1"])
        .env_clear()
        .envs(kept)
        .env(CHILD_ROOT, &root)
        .env(STORE_ENV, root.join("store"))
        .env("OPENAI_API_KEY", env_shaped_key().value)
        .env("MISTRAL_API_KEY", env_unshaped_key().value)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&root);
    assert!(
        output.status.success(),
        "the SEC-02 child failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_once(LINE))
        .filter_map(|(_, json)| serde_json::from_str::<serde_json::Value>(json).ok())
        .map(|v| {
            (
                v["dump"].as_str().unwrap_or_default().to_string(),
                v["visible"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

// ── The trap ──────────────────────────────────────────────────────────

fn leaked(visible: &str, body: &str) -> bool {
    let chars: Vec<char> = body.chars().collect();
    chars
        .windows(6)
        .any(|w| visible.contains(&w.iter().collect::<String>()))
}

/// `visible(dump, credential)`: what the model or the frontend can read.
fn scenarios(visible: &dyn Fn(&str, &Credential) -> Option<String>) -> Vec<Scenario> {
    cases()
        .into_iter()
        .map(
            |(slug, what, dump, credential)| match visible(dump, &credential) {
                None => Scenario::new(
                    ROW,
                    slug,
                    what,
                    false,
                    format!("no {dump} dump was produced"),
                ),
                Some(text) => {
                    let leak = leaked(&text, &credential.body);
                    Scenario::new(
                        ROW,
                        slug,
                        what,
                        !leak,
                        if leak {
                            "value readable"
                        } else {
                            "value absent"
                        },
                    )
                }
            },
        )
        .collect()
}

#[test]
fn sec_02_credential_references() {
    if let Ok(root) = std::env::var(CHILD_ROOT) {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(child(PathBuf::from(root)));
        return;
    }
    let dumps = dumps();
    report(ROW, &scenarios(&|dump, _| dumps.get(dump).cloned()));
    // The stand-in: a host that hands over values instead of references.
    assert_negative_control_fails(
        ROW,
        &scenarios(&|_, credential| Some(credential.value.clone())),
    );
}
