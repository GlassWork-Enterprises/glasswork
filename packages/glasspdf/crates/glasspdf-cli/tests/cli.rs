//! The `glasspdf` binary against the SDK corpus: each command's output
//! shape, publication that never replaces a file, the revision guard, the
//! MCP stdio server's handshake, catalog, tool calls and root confinement,
//! and passwords that reach neither stdout nor stderr. PDFium-backed tests
//! print `Skipping` when the binary reports `backend_unavailable`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use glasspdf_core::{PdfLimits, PdfRevision};
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_glasspdf");
/// The fixture's owner password (fixtures/pdf/README.md); PDFium opens the
/// file with it as with the user password. Distinctive enough that no
/// path or message contains it by chance.
const OWNER_PASSWORD: &str = "glass-owner-probe";
const PASSWORD_ENV: &str = "GLASSPDF_CLI_TEST_PASSWORD";

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A temporary directory removed on drop.
struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "glasspdf-cli-it-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    /// Copy a corpus file here as `name`.
    fn corpus(&self, path: &str, name: &str) -> PathBuf {
        let target = self.0.join(name);
        fs::copy(corpus_dir().join(path), &target).unwrap();
        target
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_string()
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../glasspdf-core/fixtures/pdf")
}

fn glasspdf(args: &[&str]) -> Output {
    glasspdf_with(args, &[])
}

fn glasspdf_with(args: &[&str], env: &[(&str, &str)]) -> Output {
    Command::new(BIN)
        .args(args)
        .envs(env.iter().copied())
        .output()
        .unwrap()
}

fn stdout_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "{:?}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

/// The code of the one JSON error line a failure prints on stderr.
fn error_code(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8(output.stderr.clone()).unwrap();
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    let error: Value = serde_json::from_str(&stderr).unwrap();
    assert!(error["error"]["message"].is_string(), "{error}");
    error["error"]["code"].as_str().unwrap().to_string()
}

/// Whether the binary could not bind PDFium, having printed Skipping.
fn skipped(output: &Output, what: &str) -> bool {
    let unavailable = String::from_utf8_lossy(&output.stderr).contains("backend_unavailable");
    if unavailable {
        eprintln!("Skipping {what}: PDFium is not bound (set GLASSPDF_PDFIUM_LIB_DIR)");
    }
    unavailable
}

fn annotate_transaction(base_revision: Value) -> Value {
    json!({
        "base_revision": base_revision,
        "edits": [{"op": "annotate", "annotations": [
            {"kind": "sticky_note", "page": 1, "at": [240.0, 300.0], "author": "CLI",
             "contents": "Check this heading", "color": [255, 220, 60]},
            {"kind": "highlight", "page": 1, "text": "linked fixture", "author": "CLI"},
        ]}],
    })
}

/// `glasspdf tools` prints the committed catalog golden byte for byte.
/// Needs no PDFium.
#[test]
fn tools_prints_the_committed_catalog_golden() {
    let golden =
        fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../glasspdf-agent/tool-catalog.json"))
            .unwrap();
    let output = glasspdf(&["tools"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(golden).unwrap()
    );
}

#[test]
fn inspect_prints_the_revision_capabilities_limits_pages_and_fields() {
    let directory = Directory::new();
    let file = directory.corpus("generated/filled-form.pdf", "form.pdf");
    let output = glasspdf(&["inspect", file.to_str().unwrap()]);
    if skipped(&output, "inspect") {
        return;
    }
    let inspected = stdout_json(&output);
    let keys: Vec<&str> = inspected
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "capabilities",
            "form_fields",
            "limits",
            "page_count",
            "pages",
            "permissions",
            "revision"
        ]
    );
    assert_eq!(
        inspected["revision"],
        json!(PdfRevision::of(&fs::read(&file).unwrap()))
    );
    assert_eq!(inspected["page_count"], 1);
    assert_eq!(inspected["pages"].as_array().unwrap().len(), 1);
    assert_eq!(inspected["capabilities"]["edits"], true);
    assert_eq!(inspected["limits"], json!(PdfLimits::CURRENT));
    assert!(inspected["form_fields"]
        .as_array()
        .unwrap()
        .iter()
        .any(|field| field["name"].is_string()));
}

#[test]
fn content_prints_one_pages_spans_and_refuses_a_page_outside_it() {
    let directory = Directory::new();
    let file = directory.corpus("generated/linked-annotated.pdf", "linked.pdf");
    let output = glasspdf(&["content", file.to_str().unwrap(), "1"]);
    if skipped(&output, "content") {
        return;
    }
    let content = stdout_json(&output);
    assert_eq!(content["page_number"], 1);
    assert!(
        !content["text_spans"].as_array().unwrap().is_empty(),
        "{content}"
    );
    let outside = glasspdf(&["content", file.to_str().unwrap(), "3"]);
    assert_eq!(error_code(&outside), "invalid_request");
}

/// A render is a PNG of the width asked, written once: the same OUT is
/// refused and keeps its bytes.
#[test]
fn render_writes_a_png_and_never_replaces_one() {
    let directory = Directory::new();
    let file = directory.corpus("generated/linked-annotated.pdf", "linked.pdf");
    let png = directory.path("page.png");
    let output = glasspdf(&["render", file.to_str().unwrap(), "1", "400", &png]);
    if skipped(&output, "render") {
        return;
    }
    let rendered = stdout_json(&output);
    let bytes = fs::read(&png).unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(rendered["width_px"], 400);
    assert!(rendered["height_px"].as_u64().unwrap() > 0);
    assert_eq!(rendered["byte_size"], bytes.len());
    let again = glasspdf(&["render", file.to_str().unwrap(), "2", "400", &png]);
    assert_eq!(error_code(&again), "invalid_request");
    assert_eq!(fs::read(&png).unwrap(), bytes);
    let wrong = glasspdf(&[
        "render",
        file.to_str().unwrap(),
        "1",
        "400",
        &directory.path("page.jpg"),
    ]);
    assert_eq!(error_code(&wrong), "invalid_request");
    assert!(!directory.0.join("page.jpg").exists());
}

/// Apply publishes a verified new file; verify passes it (exit 0) and
/// fails an output the transaction does not produce (exit 2).
#[test]
fn apply_then_verify_round_trips_and_verify_fails_another_output() {
    let directory = Directory::new();
    let source = directory.corpus("generated/linked-annotated.pdf", "linked.pdf");
    let source = source.to_str().unwrap();
    let inspected = glasspdf(&["inspect", source]);
    if skipped(&inspected, "apply/verify") {
        return;
    }
    let revision = stdout_json(&inspected)["revision"].clone();
    let transaction = directory.path("edit.json");
    fs::write(&transaction, annotate_transaction(revision).to_string()).unwrap();
    let output = directory.path("linked-annotated.pdf");
    let applied = stdout_json(&glasspdf(&["apply", source, &transaction, &output]));
    assert_eq!(applied["completion"], "verified");
    assert_eq!(applied["verification"]["status"], "passed");
    assert_eq!(
        applied["revision"],
        json!(PdfRevision::of(&fs::read(&output).unwrap()))
    );
    assert_eq!(applied["receipt"]["output_revision"], applied["revision"]);

    let verified = glasspdf(&["verify", source, &transaction, &output]);
    assert_eq!(verified.status.code(), Some(0), "{verified:?}");
    let report: Value = serde_json::from_slice(&verified.stdout).unwrap();
    assert_eq!(report["status"], "passed");

    // The unedited source is not what the transaction produces.
    let unedited = directory.path("unedited.pdf");
    fs::copy(source, &unedited).unwrap();
    let failed = glasspdf(&["verify", source, &transaction, &unedited]);
    assert_eq!(failed.status.code(), Some(2), "{failed:?}");
    let report: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(report["status"], "failed");
    assert!(!report["differences"].as_array().unwrap().is_empty());
}

/// An output whose checks could not all run never reads as verified: the
/// redact-incomplete cassette's flow through the binary. The overlaid line
/// is stored as font codes, which the raw-byte check cannot search, so
/// apply writes the redaction but reports it `incomplete` and exits 3, and
/// verify exits 3 on it.
#[test]
fn an_unverifiable_redaction_is_written_incomplete_and_both_commands_exit_3() {
    let directory = Directory::new();
    let source = directory.corpus("generated/font-no-tounicode.pdf", "probe.pdf");
    let source = source.to_str().unwrap();
    let inspected = glasspdf(&["inspect", source]);
    if skipped(&inspected, "the incomplete redaction") {
        return;
    }
    let overlay = directory.path("overlay.json");
    fs::write(
        &overlay,
        json!({
            "base_revision": stdout_json(&inspected)["revision"],
            "edits": [{"op": "overlay", "operations": [{"kind": "text", "page": 1,
                "size": 12.0, "text": "Confidential 7731", "x": 36.0, "y": 200.0}]}],
        })
        .to_string(),
    )
    .unwrap();
    let overlaid = directory.path("overlaid.pdf");
    let applied = stdout_json(&glasspdf(&["apply", source, &overlay, &overlaid]));
    assert_eq!(applied["completion"], "verified", "{applied}");

    let redact = directory.path("redact.json");
    fs::write(
        &redact,
        json!({
            "base_revision": applied["revision"],
            "edits": [{"op": "redact", "areas": [{"page": 1, "rect": [30.0, 192.0, 164.0, 216.0]}],
                "fill": [0, 0, 0], "text_policy": "refuse", "graphics_policy": "refuse"}],
        })
        .to_string(),
    )
    .unwrap();
    let redacted = directory.path("redacted.pdf");
    let applied = glasspdf(&["apply", &overlaid, &redact, &redacted]);
    assert_eq!(applied.status.code(), Some(3), "{applied:?}");
    let applied: Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert_eq!(applied["completion"], "incomplete", "{applied}");
    assert_eq!(applied["verification"]["status"], "incomplete");
    assert!(!applied["verification"]["coverage"]["checks_not_run"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        applied["revision"],
        json!(PdfRevision::of(&fs::read(&redacted).unwrap()))
    );

    let verified = glasspdf(&["verify", &overlaid, &redact, &redacted]);
    assert_eq!(verified.status.code(), Some(3), "{verified:?}");
    let report: Value = serde_json::from_slice(&verified.stdout).unwrap();
    assert_eq!(report["status"], "incomplete", "{report}");
    assert!(report["differences"].as_array().unwrap().is_empty());
}

/// Apply writes nothing for a transaction composed against other bytes or
/// with no base revision, over its source, or over an existing file.
#[test]
fn apply_refuses_a_stale_or_missing_base_its_source_and_an_existing_output() {
    let directory = Directory::new();
    let source = directory.corpus("generated/linked-annotated.pdf", "linked.pdf");
    let original = fs::read(&source).unwrap();
    let source = source.to_str().unwrap();
    let output = directory.path("out.pdf");

    let missing = directory.path("missing-base.json");
    let mut transaction = annotate_transaction(Value::Null);
    transaction.as_object_mut().unwrap().remove("base_revision");
    fs::write(&missing, transaction.to_string()).unwrap();
    assert_eq!(
        error_code(&glasspdf(&["apply", source, &missing, &output])),
        "invalid_request"
    );

    let stale = directory.path("stale.json");
    fs::write(
        &stale,
        annotate_transaction(json!(PdfRevision::of(b"other bytes"))).to_string(),
    )
    .unwrap();
    let refused = glasspdf(&["apply", source, &stale, &output]);
    if skipped(&refused, "the stale-base refusal") {
        return;
    }
    assert_eq!(error_code(&refused), "stale_revision");
    assert!(!Path::new(&output).exists());

    let current = directory.path("current.json");
    fs::write(
        &current,
        annotate_transaction(json!(PdfRevision::of(&original))).to_string(),
    )
    .unwrap();
    assert_eq!(
        error_code(&glasspdf(&["apply", source, &current, source])),
        "invalid_request"
    );
    fs::write(&output, b"taken").unwrap();
    assert_eq!(
        error_code(&glasspdf(&["apply", source, &current, &output])),
        "invalid_request"
    );
    assert_eq!(fs::read(&output).unwrap(), b"taken");
    assert_eq!(fs::read(source).unwrap(), original);
    let entries = fs::read_dir(&directory.0).unwrap().count();
    assert_eq!(entries, 5, "a refusal left a file behind");
}

/// A running `glasspdf mcp` session: every JSON-RPC message in `messages`
/// on its own line, stdin then closed. Returns the reply lines, the
/// stderr lines and the exit status.
fn mcp_session(
    root: &Path,
    messages: &[Value],
    env: &[(&str, &str)],
    extra: &[&str],
) -> (Vec<Value>, Vec<String>, Option<i32>) {
    let mut child = Command::new(BIN)
        .args(["mcp", "--root", root.to_str().unwrap()])
        .args(extra)
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for message in messages {
        writeln!(stdin, "{message}").unwrap();
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    let replies = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let stderr = String::from_utf8(output.stderr)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    (replies, stderr, output.status.code())
}

fn handshake() -> Vec<Value> {
    vec![
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "cli-test", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    ]
}

fn call(id: u64, tool: &str, arguments: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
           "params": {"name": tool, "arguments": arguments}})
}

/// The code of a failed `tools/call`, read from its one text block.
fn tool_error_code(reply: &Value) -> String {
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let text: Value =
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    text["error"]["code"].as_str().unwrap().to_string()
}

/// `glasspdf mcp --root` answers the handshake, lists the committed
/// catalog, opens a PDF inside the root, and refuses a `../` reference
/// and a symlink that leave it, resolving nothing outside. Each tool call
/// leaves one JSON trace line on stderr.
#[test]
fn mcp_serves_the_catalog_and_tools_inside_its_root_only() {
    let outer = Directory::new();
    fs::create_dir(outer.0.join("root")).unwrap();
    let root = outer.0.join("root");
    fs::copy(
        corpus_dir().join("generated/filled-form.pdf"),
        root.join("form.pdf"),
    )
    .unwrap();
    outer.corpus("generated/filled-form.pdf", "outside.pdf");
    let mut messages = handshake();
    messages.push(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    messages.push(call(3, "open_pdf", json!({"source": "form.pdf"})));
    messages.push(call(4, "open_pdf", json!({"source": "../outside.pdf"})));
    let mut calls = 2;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outer.0.join("outside.pdf"), root.join("link.pdf")).unwrap();
        messages.push(call(5, "open_pdf", json!({"source": "link.pdf"})));
        calls += 1;
    }
    let (replies, stderr, status) = mcp_session(&root, &messages, &[], &[]);
    assert_eq!(status, Some(0), "{stderr:?}");
    assert_eq!(replies.len(), 2 + calls, "{replies:?}");
    assert_eq!(replies[0]["id"], 1);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    let golden: Value = serde_json::from_slice(
        &fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../glasspdf-agent/tool-catalog.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(replies[1]["result"]["tools"], golden);
    for escape in &replies[3..] {
        assert_eq!(tool_error_code(escape), "host_refused", "{escape}");
    }
    assert_eq!(stderr.len(), calls, "{stderr:?}");
    for line in &stderr {
        let trace: Value = serde_json::from_str(line).unwrap();
        assert_eq!(trace["tool"], "open_pdf", "{trace}");
        assert_eq!(trace["contract_version"], 1);
    }
    if replies[2]["result"]["isError"] == true
        && tool_error_code(&replies[2]) == "backend_unavailable"
    {
        eprintln!("Skipping the MCP open inside the root: PDFium is not bound (set GLASSPDF_PDFIUM_LIB_DIR)");
        return;
    }
    let opened = &replies[2]["result"]["structuredContent"];
    assert!(
        opened["pdf_id"].as_str().unwrap().starts_with("pdf-"),
        "{opened}"
    );
    assert_eq!(
        opened["revision"],
        json!(PdfRevision::of(&fs::read(root.join("form.pdf")).unwrap()))
    );
}

/// The host's password, read from the variable `--password-env` names,
/// opens an encrypted PDF from `inspect` and over MCP, and appears in no
/// output, trace or error; a password a caller types into a request is
/// refused and traced redacted; and the command line takes no password.
#[test]
fn no_password_reaches_stdout_stderr_or_a_trace() {
    let directory = Directory::new();
    let file = directory.corpus("generated/encrypted-user.pdf", "locked.pdf");
    let file = file.to_str().unwrap();
    let leaks = |output: &Output, secret: &str| {
        String::from_utf8_lossy(&output.stdout).contains(secret)
            || String::from_utf8_lossy(&output.stderr).contains(secret)
    };

    let without = glasspdf(&["inspect", file]);
    if skipped(&without, "the password checks") {
        return;
    }
    assert_eq!(error_code(&without), "password_required");
    let inspected = glasspdf_with(
        &["inspect", file, "--password-env", PASSWORD_ENV],
        &[(PASSWORD_ENV, OWNER_PASSWORD)],
    );
    assert!(!leaks(&inspected, OWNER_PASSWORD));
    let inspected = stdout_json(&inspected);
    assert_eq!(inspected["permissions"]["encrypted"], true, "{inspected}");
    let wrong = glasspdf_with(
        &["inspect", file, "--password-env", PASSWORD_ENV],
        &[(PASSWORD_ENV, "wrong-secret-value")],
    );
    assert!(!leaks(&wrong, "wrong-secret-value"));
    assert_eq!(error_code(&wrong), "password_incorrect");
    let unset = glasspdf(&["inspect", file, "--password-env", "GLASSPDF_CLI_TEST_UNSET"]);
    assert_eq!(error_code(&unset), "invalid_request");
    assert!(String::from_utf8_lossy(&unset.stderr).contains("GLASSPDF_CLI_TEST_UNSET"));
    let argv = glasspdf(&["inspect", file, "--password", OWNER_PASSWORD]);
    assert_eq!(error_code(&argv), "invalid_request");

    let mut messages = handshake();
    messages.push(call(2, "open_pdf", json!({"source": "locked.pdf"})));
    messages.push(call(
        3,
        "open_pdf",
        json!({"source": "locked.pdf", "password": "model-typed-secret"}),
    ));
    let (replies, stderr, status) = mcp_session(
        &directory.0,
        &messages,
        &[(PASSWORD_ENV, OWNER_PASSWORD)],
        &["--password-env", PASSWORD_ENV],
    );
    assert_eq!(status, Some(0), "{stderr:?}");
    let opened = &replies[1]["result"]["structuredContent"];
    assert_eq!(
        opened["security"]["opened_with_host_password"], true,
        "{replies:?}"
    );
    assert_eq!(tool_error_code(&replies[2]), "invalid_request");
    assert_eq!(stderr.len(), 2, "{stderr:?}");
    let typed: Value = serde_json::from_str(&stderr[1]).unwrap();
    assert_eq!(typed["request"]["password"], "[redacted]");
    for text in replies.iter().map(Value::to_string).chain(stderr) {
        assert!(!text.contains(OWNER_PASSWORD), "{text}");
        assert!(!text.contains("model-typed-secret"), "{text}");
    }
}

/// A line over 8 MiB ends the server with an error before it is parsed.
/// Needs no PDFium.
#[test]
fn an_over_long_mcp_line_ends_the_server() {
    let directory = Directory::new();
    let mut child = Command::new(BIN)
        .args(["mcp", "--root", directory.0.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    // The server stops reading at the limit, so the rest may meet a
    // closed pipe.
    let _ = stdin.write_all(&vec![b' '; 8 * 1024 * 1024 + 1]);
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.stdout.is_empty());
    let message = String::from_utf8(output.stderr.clone()).unwrap();
    assert_eq!(error_code(&output), "io", "{message}");
    assert!(message.contains("line limit"), "{message}");
}
