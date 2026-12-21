//! Locks part of scripts/conformance-mcp.py, a hand copy of the Rust kit.
//! Against `glassdocx mcp` it must report the same cases, flags, pass states
//! and versions as `glassdocx conformance`. Against a server that never
//! refuses (tests/fake_mcp_server.py), every case that expects a refusal must
//! fail at its first one, so a hollowed case cannot pass. The checks after a
//! case's first refusal are not locked. Needs a Python 3 interpreter;
//! GLASSDOCX_REQUIRE_PYTHON=1 turns its absence into a failure.
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const BINARY: &str = env!("CARGO_BIN_EXE_glassdocx");

fn python() -> Option<String> {
    let candidates = match std::env::var("GLASSDOCX_PYTHON") {
        Ok(interpreter) => vec![interpreter],
        Err(_) => vec!["python3".into(), "python".into()],
    };
    let found = candidates.into_iter().find(|candidate| {
        Command::new(candidate)
            .args(["-c", "import sys; sys.exit(sys.version_info[0] != 3)"])
            .output()
            .is_ok_and(|output| output.status.success())
    });
    if found.is_none() {
        let message = "no Python 3 interpreter (GLASSDOCX_PYTHON, python3 or python) on PATH";
        assert!(
            std::env::var("GLASSDOCX_REQUIRE_PYTHON").as_deref() != Ok("1"),
            "{message}, and GLASSDOCX_REQUIRE_PYTHON=1"
        );
        eprintln!("skipping the MCP conformance lock: {message}");
    }
    found
}

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "glassdocx-conformance-mcp-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A single-quoted shlex word; forward slashes keep Windows paths intact.
fn quoted(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    assert!(!text.contains('\''), "{text}");
    format!("'{text}'")
}

/// `glassdocx mcp` serving `root`, as a driver `--server-cmd`.
fn glassdocx_mcp(root: &Path) -> String {
    format!("{} mcp --root {}", quoted(Path::new(BINARY)), quoted(root))
}

/// tests/fake_mcp_server.py in `mode`, as a driver `--server-cmd`.
fn fake_server(python: &str, mode: &str) -> String {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_mcp_server.py");
    format!("{} {} {mode}", quoted(Path::new(python)), quoted(&script))
}

fn driver(python: &str, server_cmd: &str, report: &Path) -> Output {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/conformance-mcp.py");
    Command::new(python)
        .arg(script)
        .arg("--server-cmd")
        .arg(server_cmd)
        .arg("--report")
        .arg(report)
        .output()
        .unwrap()
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}
fn outline(report: &Value) -> Value {
    let cases: Vec<Value> = report["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| serde_json::json!([case["name"], case["host_specific"], case["passed"]]))
        .collect();
    serde_json::json!({
        "contract_version": report["contract_version"],
        "engine_version": report["engine_version"],
        "passed": report["passed"],
        "cases": cases,
    })
}

#[test]
fn the_mcp_driver_reports_what_the_rust_kit_reports() {
    let Some(python) = python() else { return };
    let work = Directory::new();
    let server_root = Directory::new();
    let rust = work.0.join("rust.json");
    let cli = Command::new(BINARY)
        .args(["conformance", "--report"])
        .arg(&rust)
        .output()
        .unwrap();
    assert!(cli.status.success(), "{cli:?}");
    let mcp = work.0.join("mcp.json");
    let output = driver(&python, &glassdocx_mcp(&server_root.0), &mcp);
    assert!(output.status.success(), "{output:?}");
    let (rust, mcp) = (read(&rust), read(&mcp));
    assert_eq!(outline(&mcp), outline(&rust));
    assert_eq!(rust["passed"], true);
    assert_eq!(rust["cases"].as_array().unwrap().len(), 9);
}

#[test]
fn a_server_that_exits_yields_a_failed_report_not_a_crash() {
    let Some(python) = python() else { return };
    let work = Directory::new();
    let report = work.0.join("report.json");
    let output = driver(
        &python,
        &glassdocx_mcp(&work.0.join("missing-root")),
        &report,
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report = read(&report);
    assert_eq!(report["passed"], false);
    let cases = report["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 9);
    for case in cases {
        assert_eq!(case["passed"], false, "{case}");
        assert!(
            case["detail"].as_str().unwrap().contains("exited"),
            "{case}"
        );
    }
}

/// The negative lock: a server that reports every failed tool call as a
/// success fails each refusal case at the first refusal it expects, and the
/// detail names that call. `canonical_workflow` expects none, so it passes.
#[test]
fn a_server_that_never_refuses_fails_each_refusal_case_at_its_first_refusal() {
    let Some(python) = python() else { return };
    let work = Directory::new();
    let server_root = Directory::new();
    let report = work.0.join("report.json");
    let proxied = format!(
        "{} {}",
        fake_server(&python, "never-refuse"),
        glassdocx_mcp(&server_root.0)
    );
    let output = driver(&python, &proxied, &report);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report = read(&report);
    let details: Vec<(&str, Option<&str>)> = report["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| (case["name"].as_str().unwrap(), case["detail"].as_str()))
        .collect();
    let expected = [
        (
            "mcp_lifecycle",
            Some("a failed tool call was not an isError result"),
        ),
        ("canonical_workflow", None),
        (
            "unknown_fields_refuse",
            Some("open_docx succeeded; expected a refusal"),
        ),
        (
            "creation_styles_and_image_sizes",
            Some("open_docx succeeded; expected a refusal"),
        ),
        (
            "stale_revision_refused",
            Some("inspect_docx succeeded; expected a refusal"),
        ),
        (
            "continuation_tokens_bound",
            Some("inspect_docx succeeded; expected a refusal"),
        ),
        (
            "oversized_destination_and_host_only_operations_refused",
            Some("save_docx succeeded; expected a refusal"),
        ),
        (
            "handles_do_not_alias_across_servers",
            Some("save_docx succeeded; expected a refusal"),
        ),
        (
            "save_never_overwrites_an_existing_output",
            Some("save_docx succeeded; expected a refusal"),
        ),
    ];
    assert_eq!(details.len(), expected.len(), "{details:?}");
    for ((name, detail), (expected_name, expected_detail)) in details.iter().zip(expected) {
        assert_eq!(*name, expected_name);
        match expected_detail {
            None => assert_eq!(*detail, None, "{name}"),
            Some(prefix) => assert!(
                detail.is_some_and(|detail| detail.starts_with(prefix)),
                "{name}: {detail:?} does not start with {prefix:?}"
            ),
        }
    }
    assert_eq!(report["passed"], false);
}

/// A server whose messages have shapes the driver does not expect fails the
/// cases; the driver still writes the report instead of crashing.
#[test]
fn malformed_server_messages_yield_a_failed_report_not_a_crash() {
    let Some(python) = python() else { return };
    for (mode, bootstrap) in [
        ("string-error", "bootstrap: open_docx failed (None): nope"),
        (
            "non-object",
            "bootstrap: open_docx failed (edit_refused): fake refusal",
        ),
        (
            "list-result",
            "bootstrap: open_docx: the result is not an object: []",
        ),
    ] {
        let work = Directory::new();
        let report = work.0.join("report.json");
        let output = driver(&python, &fake_server(&python, mode), &report);
        assert_eq!(output.status.code(), Some(1), "{mode}: {output:?}");
        let report = read(&report);
        assert_eq!(report["passed"], false, "{mode}");
        let cases = report["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 9, "{mode}");
        for case in cases {
            assert_eq!(case["passed"], false, "{mode}: {case}");
            assert!(case["detail"].is_string(), "{mode}: {case}");
        }
        assert_eq!(cases[1]["name"], "canonical_workflow");
        assert_eq!(cases[1]["detail"], bootstrap, "{mode}");
    }
}
