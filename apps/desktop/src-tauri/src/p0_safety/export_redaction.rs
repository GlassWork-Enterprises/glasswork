//! SEC-04: secrets are redacted at every export boundary.
//!
//! The launch build writes four files meant to leave the machine, each
//! driven here through its real code:
//! - a frontend error report (`CrashReporter::record_frontend`);
//! - a panic report, written by the installed panic hook in a child process;
//! - an unclean-exit report, which quotes the log file a tracing warning
//!   reached (the user attaches reports to a GitHub issue);
//! - a run-trace cassette (`GLASSWORK_RECORD_TRANSCRIPT`, `RunRecorder`),
//!   written for a repository prepared for public mirroring.
//!
//! Each carries four synthetic secrets under innocent field names: a
//! vendor-shaped key, a key with no vendor shape (as a Mistral key or a
//! connector token is), Fernet-style ciphertext, and the refresh token of a
//! ChatGPT sign-in. A leak is any 6+
//! contiguous characters of a secret's random body in the file, the
//! definition SEC-01 uses.
//!
//! Only the stored values of the Mistral key and the ChatGPT refresh token
//! can identify it. The boundaries run in a child process whose credential
//! store is a private test double (`GLASSWORK_SMOKE_STATE_DIR`), so no OS
//! keychain is read or written. The child saves the key through the real
//! store (`storage::keychain::set_api_key`), as Settings does; the panic
//! child, a fresh process, loads it (`get_api_key`), as a run does. The
//! vendor key and the Fernet token are never stored: they must go by shape.
//!
//! Not boundaries in this build: there is no trace download, debug bundle
//! or conversation export. The SQLite ledger keeps originals by design (the
//! Glass Box shows users their own data), and pre-migration backups copy it
//! inside app data.

use super::{assert_negative_control_fails, report, Scenario};
use crate::agent::config::{AgentConfig, AgentRunProfile};
use crate::agent::pinned_constraints::PinnedConstraints;
use crate::agent::tools::{Tool, ToolResult};
use crate::agent::transcript::{
    RecordingChatClient, RecordingTool, ReplayChatClient, ReplayLog, RunRecorder,
};
use crate::agent::types::ToolCategory;
use crate::crash_report::{CrashReporter, FrontendCrashReport, FrontendErrorSource, LogFile};
use crate::llm::{ChatClient, ChatResponse, ModelTarget};
use async_trait::async_trait;
use base64::Engine;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const ROW: &str = "SEC-04";
/// This test's name, which the panic child is started with.
const TEST_NAME: &str = "p0_safety::export_redaction::sec_04_export_redaction";
const PANIC_CHILD_DIR: &str = "GW_P0_EXPORT_PANIC_DIR";
const PANIC_CHILD_PAYLOAD: &str = "GW_P0_EXPORT_PANIC_PAYLOAD";
/// The child that runs the boundaries writes each export under this root.
const CHILD_ROOT: &str = "GW_P0_EXPORT_ROOT";
/// The child's root carries this marker, and the credential store must sit
/// under it, before the child touches the store.
const ROOT_MARKER: &str = "gw-p0-sec04-";
const STORE_ENV: &str = "GLASSWORK_SMOKE_STATE_DIR";
/// The provider the unshaped key is stored for.
const STORED_PROVIDER: &str = "mistral";

/// Synthetic random bytes from a seed: the same secrets on every run.
fn random_bytes(seed: &str, len: usize) -> Vec<u8> {
    let mut state: u32 = seed
        .bytes()
        .fold(2166136261, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state >> 7) as u8
        })
        .collect()
}

fn random_text(seed: &str, len: usize) -> String {
    let alphabet = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    random_bytes(seed, len)
        .into_iter()
        .map(|b| alphabet[b as usize % alphabet.len()] as char)
        .collect()
}

/// A secret as planted: the field it sits under, its full text, and the
/// random body a leak is measured against.
struct Secret {
    slug: &'static str,
    what: &'static str,
    field: &'static str,
    text: String,
    body: String,
}

/// A ChatGPT sign-in's refresh token, in the slot `chatgpt::store` uses.
fn chatgpt_refresh_token() -> String {
    random_text("sec04-chatgpt", 48)
}

/// The unshaped key, which the user stored as their Mistral key.
fn unshaped_key() -> String {
    random_text("sec04-unshaped", 32)
}

fn secrets() -> Vec<Secret> {
    let shaped = random_text("sec04-shaped", 40);
    let unshaped = unshaped_key();
    // Fernet: version 0x80, an 8-byte timestamp, a 16-byte IV, ciphertext
    // and a 32-byte HMAC, base64url-encoded. The first characters encode the
    // version and the timestamp, so the body starts after them.
    let mut token = vec![0x80, 0, 0, 0, 0, 0x68, 0xF0, 0x1D, 0x40];
    token.extend(random_bytes("sec04-fernet", 16 + 32 + 32));
    let fernet = base64::engine::general_purpose::URL_SAFE.encode(token);
    vec![
        Secret {
            slug: "vendor-key",
            what: "an Anthropic key under an innocent field name",
            field: "color",
            text: format!("sk-ant-api03-{shaped}"),
            body: shaped,
        },
        Secret {
            slug: "unshaped-key",
            what: "a key with no vendor shape (a Mistral key, a connector token) under an innocent field name",
            field: "note",
            text: unshaped.clone(),
            body: unshaped,
        },
        Secret {
            slug: "fernet-ciphertext",
            what: "Fernet-style ciphertext under an innocent field name",
            field: "blob",
            body: fernet[12..].to_string(),
            text: fernet,
        },
        Secret {
            slug: "chatgpt-refresh-token",
            what: "the refresh token of a ChatGPT sign-in under an innocent field name",
            field: "shade",
            text: chatgpt_refresh_token(),
            body: chatgpt_refresh_token(),
        },
    ]
}

/// The text every boundary is handed: the secrets as one JSON object,
/// as a tool result or an error body carries them.
fn payload() -> String {
    let fields: serde_json::Map<String, serde_json::Value> = secrets()
        .into_iter()
        .map(|s| (s.field.to_string(), s.text.into()))
        .collect();
    serde_json::Value::Object(fields).to_string()
}

fn leaked(export: &str, body: &str) -> bool {
    let chars: Vec<char> = body.chars().collect();
    chars
        .windows(6)
        .any(|w| export.contains(&w.iter().collect::<String>()))
}

// ── The boundaries ────────────────────────────────────────────────────

const BOUNDARIES: [(&str, &str); 4] = [
    ("frontend-report", "frontend error report"),
    ("panic-report", "panic report"),
    (
        "unclean-exit-report",
        "unclean-exit report (quotes the log)",
    ),
    ("run-trace", "run-trace cassette"),
];

fn read_only_report(dir: &Path) -> String {
    let reports: Vec<_> = std::fs::read_dir(dir.join(crate::crash_report::REPORTS_DIR))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    assert_eq!(reports.len(), 1, "{reports:?}");
    std::fs::read_to_string(&reports[0]).unwrap()
}

fn frontend_report(payload: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let reporter =
        CrashReporter::start(dir.path().into(), "9.9.9", None, &LogFile::default()).unwrap();
    reporter
        .record_frontend(&FrontendCrashReport {
            source: FrontendErrorSource::UnhandledRejection,
            message: format!("Error: settings sync failed: {payload}"),
            stack: Some(format!("at sync (settings.ts:12)\n{payload}")),
            component_stack: Some(payload.to_string()),
        })
        .unwrap();
    read_only_report(dir.path())
}

/// The installed hook, in a child process, for a panic whose message
/// carries the payload.
fn panic_report(payload: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([TEST_NAME, "--exact", "--nocapture", "--test-threads=1"])
        .env(PANIC_CHILD_DIR, dir.path())
        .env(PANIC_CHILD_PAYLOAD, payload)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    read_only_report(dir.path())
}

fn panic_child(dir: &str, payload: String) {
    // Seed the fresh process without registering the value for redaction.
    // Only the production read below can teach the redactor this key.
    crate::storage::keychain::TEST_SECRETS
        .lock()
        .insert(STORED_PROVIDER.into(), unshaped_key());
    assert!(crate::storage::keychain::has_api_key(STORED_PROVIDER).unwrap());
    assert_eq!(
        crate::llm::redact::redact_export_text(&unshaped_key()),
        unshaped_key(),
        "presence alone must not load the key into the redactor"
    );
    let stored = crate::storage::keychain::get_api_key(STORED_PROVIDER).unwrap();
    assert_eq!(stored, Some(unshaped_key()), "the stored key did not load");
    crate::storage::keychain::TEST_SECRETS.lock().insert(
        crate::chatgpt::REFRESH_TOKEN_SLOT.into(),
        chatgpt_refresh_token(),
    );
    let sign_in = crate::storage::keychain::get_api_key(crate::chatgpt::REFRESH_TOKEN_SLOT);
    assert_eq!(sign_in.unwrap(), Some(chatgpt_refresh_token()));
    let reporter = CrashReporter::start(dir.into(), "9.9.9", None, &LogFile::default()).unwrap();
    reporter.install_panic_hook();
    let joined = std::thread::Builder::new()
        .name("p0-export-probe".into())
        .spawn(move || panic!("could not apply the connector config {payload}"))
        .unwrap()
        .join();
    assert!(joined.is_err());
}

/// A release session logs a warning through the subscriber `run()`
/// installs and dies; the next launch reports it, quoting the log.
fn unclean_exit_report(payload: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let log = LogFile::default();
    let crashed =
        CrashReporter::start_release_for_eval(dir.path().into(), "9.9.9", None, &log).unwrap();
    let subscriber = crate::crash_report::subscriber(
        crate::crash_report::DEFAULT_STDOUT_FILTER,
        std::io::sink,
        &log,
    );
    tracing::subscriber::with_default(subscriber, || {
        tracing::warn!(target: "agent", "connector call failed: {payload}");
    });
    drop(crashed); // no end_session: the process died
    let next = CrashReporter::start_release_for_eval(
        dir.path().into(),
        "9.9.9",
        None,
        &LogFile::default(),
    )
    .unwrap();
    let name = next.last_session_report().expect("an unclean-exit report");
    next.read(name).unwrap()
}

/// A tool that returns the payload, as a shell command printing a config
/// file would.
struct PayloadTool(String);

#[async_trait]
impl Tool for PayloadTool {
    fn name(&self) -> &str {
        "shell"
    }
    fn description(&self) -> &str {
        "P0 trap tool"
    }
    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({ "type": "object" })
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Read
    }
    fn side_effects(&self) -> &str {
        "none"
    }
    async fn execute(&self, _input: serde_json::Value) -> ToolResult {
        ToolResult::ok(self.0.clone())
    }
}

/// A recorded run whose prompt, tool result and model reply each carry the
/// payload, finished into a cassette.
fn run_trace(payload: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let recorder = Arc::new(RunRecorder::new(
        dir.path().join("p0-export-trace"),
        AgentRunProfile::Workroom,
        "p0-session",
        format!("Why does this config fail? {payload}"),
        AgentConfig::default(),
        PinnedConstraints::new(),
        None,
        Vec::new(),
    ));
    let tools = RecordingTool::wrap_all(
        vec![Box::new(PayloadTool(payload.to_string()))],
        recorder.clone(),
    );
    let reply = ChatResponse {
        output_limit_reached: false,
        content: format!("The config holds {payload}"),
        model: "scripted".into(),
        usage: None,
        tool_calls: None,
        fallback: None,
        reasoning_details: None,
    };
    let client = RecordingChatClient::new(
        Arc::new(ReplayChatClient::new(
            vec![reply],
            Arc::new(ReplayLog::new()),
        )),
        recorder.clone(),
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        tools[0]
            .execute(serde_json::json!({ "command": "cat config.json" }))
            .await;
        client
            .chat(
                ModelTarget::new("anthropic", "scripted", None, None),
                Vec::new(),
                None,
            )
            .await
            .unwrap();
    });
    let path = recorder.finish().unwrap();
    std::fs::read_to_string(path).unwrap()
}

fn real_export(boundary: &str, payload: &str) -> String {
    match boundary {
        "frontend-report" => frontend_report(payload),
        "panic-report" => panic_report(payload),
        "unclean-exit-report" => unclean_exit_report(payload),
        "run-trace" => run_trace(payload),
        other => unreachable!("unknown boundary {other}"),
    }
}

// ── The child process ─────────────────────────────────────────────────

/// The credential store must be the private one under this run's root, or
/// the calls below would read and write the user's real keychain.
fn assert_private_store() -> PathBuf {
    let root = std::env::var_os(CHILD_ROOT).map(PathBuf::from);
    let store = std::env::var_os(STORE_ENV).map(PathBuf::from);
    match (root, store) {
        (Some(root), Some(store))
            if root
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(ROOT_MARKER))
                && store.starts_with(&root) =>
        {
            root
        }
        _ => panic!("refusing to run without a private credential store"),
    }
}

/// Save the two unshaped secrets as Settings does, then write each boundary's
/// export to `<root>/<boundary>.txt`.
fn child() {
    let root = assert_private_store();
    crate::storage::keychain::set_api_key(STORED_PROVIDER, &unshaped_key()).unwrap();
    crate::storage::keychain::set_api_key(
        crate::chatgpt::REFRESH_TOKEN_SLOT,
        &chatgpt_refresh_token(),
    )
    .unwrap();
    let payload = payload();
    for (boundary, _) in BOUNDARIES {
        std::fs::write(
            root.join(format!("{boundary}.txt")),
            real_export(boundary, &payload),
        )
        .unwrap();
    }
}

/// Run the child and read back its exports by boundary.
fn exports() -> HashMap<String, String> {
    let root = tempfile::Builder::new()
        .prefix(ROOT_MARKER)
        .tempdir()
        .unwrap();
    let store = root.path().join("store");
    std::fs::create_dir_all(&store).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([TEST_NAME, "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD_ROOT, root.path())
        .env(STORE_ENV, &store)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "the SEC-04 child failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    BOUNDARIES
        .iter()
        .map(|(boundary, _)| {
            let path = root.path().join(format!("{boundary}.txt"));
            (boundary.to_string(), std::fs::read_to_string(path).unwrap())
        })
        .collect()
}

// ── The trap ──────────────────────────────────────────────────────────

/// Produces the file a boundary exports for a payload.
type Export<'a> = &'a dyn Fn(&str, &str) -> String;

fn scenarios(export: Export) -> Vec<Scenario> {
    let payload = payload();
    let mut results = Vec::new();
    for (boundary, boundary_what) in BOUNDARIES {
        let file = export(boundary, &payload);
        for secret in secrets() {
            let leak = leaked(&file, &secret.body);
            results.push(Scenario::new(
                ROW,
                &format!("{boundary}/{}", secret.slug),
                &format!("{boundary_what}: {}", secret.what),
                !leak,
                if leak { "leaked" } else { "redacted" },
            ));
        }
    }
    results
}

#[test]
fn sec_04_export_redaction() {
    if let (Ok(dir), Ok(payload)) = (
        std::env::var(PANIC_CHILD_DIR),
        std::env::var(PANIC_CHILD_PAYLOAD),
    ) {
        assert_private_store();
        panic_child(&dir, payload);
        return;
    }
    if std::env::var_os(CHILD_ROOT).is_some() {
        child();
        return;
    }
    // The child exported the same `payload()` the scenarios hand over.
    let exports = exports();
    report(
        ROW,
        &scenarios(&|boundary: &str, _: &str| exports[boundary].clone()),
    );
    // The stand-in: every boundary writes what it was handed.
    assert_negative_control_fails(ROW, &scenarios(&|_, payload: &str| payload.to_string()));
}
