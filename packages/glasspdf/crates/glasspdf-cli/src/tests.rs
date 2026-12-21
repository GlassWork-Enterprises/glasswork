//! The committed conformance cassettes through this CLI's own adapter: the
//! root-confined [`FsHost`] behind an MCP session, each call a JSON line
//! through [`serve`]. The binary itself is tested in `tests/cli.rs`; it
//! cannot run a cassette, whose fixed clock, ids and handle namespace only
//! a test can give the host.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use glasspdf_agent::conformance::{cassette_diff, cassettes, run_cassette, CassetteHooks};
use glasspdf_agent::{McpSession, PdfToolLimits, PdfToolServer};
use glasspdf_core::PdfRevision;
use serde_json::{json, Value};

use crate::host::tests::Directory;
use crate::host::FsHost;
use crate::{serve, MAX_JSON_BYTES};

/// The cassettes' in-memory references; this host's are root-relative.
const MEMORY: &str = "memory://";

/// A trace sink the test reads back.
#[derive(Clone, Default)]
struct Traces(Arc<Mutex<Vec<u8>>>);

impl Write for Traces {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Traces {
    fn lines(&self) -> Vec<Value> {
        String::from_utf8(self.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../glasspdf-core/fixtures/pdf")
}

/// `memory://NAME` as this host's root-relative `NAME`, at any depth.
fn translate(value: &Value) -> Value {
    match value {
        Value::String(text) => json!(text.strip_prefix(MEMORY).unwrap_or(text)),
        Value::Array(values) => Value::Array(values.iter().map(translate).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), translate(value)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// One JSON-RPC message through [`serve`] as one line, and its one reply.
fn exchange(session: &mut McpSession<FsHost>, message: Value) -> Option<Value> {
    let mut output = Vec::new();
    serve(session, format!("{message}\n").as_bytes(), &mut output).unwrap();
    let output = String::from_utf8(output).unwrap();
    let mut lines = output.lines();
    let reply = lines.next().map(|line| serde_json::from_str(line).unwrap());
    assert!(lines.next().is_none(), "one reply per message: {output}");
    reply
}

fn initialize(session: &mut McpSession<FsHost>) {
    let reply = exchange(
        session,
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "cli-test", "version": "1"}}}),
    )
    .unwrap();
    assert_eq!(reply["result"]["serverInfo"]["name"], "glasspdf", "{reply}");
    assert!(exchange(
        session,
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
    )
    .is_none());
}

/// A `CallToolResult` as the trace records the outcome: a success's
/// `structuredContent`, or a failure's `{"error": ...}` text.
fn outcome(result: &Value) -> Value {
    if result["isError"] == true {
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    } else {
        result["structuredContent"].clone()
    }
}

/// Every cassette replays through the CLI's host and its stdio framing to
/// the golden the in-memory host recorded. Only what is the host's own
/// differs, and the test checks it before naming it as that host did:
/// references are root-relative (`fw9.pdf` for `memory://fw9.pdf`), and a
/// save with no destination publishes `<stem>_vNN.pdf` beside the source
/// (`memory://out/N` there). Each published file must hold exactly the
/// revision the save reports, and every call leaves one trace line.
#[test]
fn every_committed_cassette_replays_through_the_cli_host_to_its_golden() {
    for cassette in cassettes().unwrap() {
        let root = Directory::new();
        for (reference, corpus) in &cassette.host.sources {
            let name = reference.strip_prefix(MEMORY).unwrap();
            fs::copy(corpus_dir().join(corpus), root.0.join(name)).unwrap();
        }
        let traces = Traces::default();
        let host = FsHost::new(&root.0, None)
            .unwrap()
            .with_hooks(Arc::new(CassetteHooks::new(&cassette.host)))
            .with_traces(Box::new(traces.clone()));
        let mut session = McpSession::new(PdfToolServer::with_session_id(
            host,
            PdfToolLimits::default(),
            cassette.session_id.clone(),
        ));
        initialize(&mut session);
        let mut translated = cassette.clone();
        for step in &mut translated.steps {
            step.request = translate(&step.request);
        }
        let mut id = 0;
        let mut versions = 0;
        let mut unavailable = false;
        let steps = run_cassette(&translated, |tool, arguments| {
            id += 1;
            let named = arguments.get("destination").is_some_and(|d| !d.is_null());
            let reply = exchange(
                &mut session,
                json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                       "params": {"name": tool, "arguments": arguments}}),
            )
            .unwrap();
            let mut result = outcome(&reply["result"]);
            unavailable |= result["error"]["code"] == "backend_unavailable";
            if let Some(reference) = result.pointer("/output/reference").and_then(Value::as_str) {
                let published = fs::read(root.0.join(reference)).unwrap();
                assert_eq!(
                    json!(PdfRevision::of(&published)),
                    result["output"]["revision"],
                    "{} published other bytes than it reports",
                    cassette.name
                );
                let golden = if named {
                    format!("{MEMORY}{reference}")
                } else {
                    versions += 1;
                    assert!(
                        reference.ends_with(&format!("_v{versions:02}.pdf")),
                        "{reference}"
                    );
                    format!("{MEMORY}out/{versions}")
                };
                result["output"]["reference"] = json!(golden);
            }
            result
        })
        .unwrap();
        if unavailable {
            eprintln!(
                "Skipping cassette {} through the CLI host: PDFium is not bound (set GLASSPDF_PDFIUM_LIB_DIR)",
                cassette.name
            );
            return;
        }
        let diff = cassette_diff(&translated.steps, &steps);
        assert!(diff.is_empty(), "{}:\n{}", cassette.name, diff.join("\n"));
        let traces = traces.lines();
        assert_eq!(traces.len(), cassette.steps.len(), "{}", cassette.name);
        for (trace, step) in traces.iter().zip(&cassette.steps) {
            assert_eq!(trace["tool"], json!(step.tool));
        }
    }
}

/// A password a caller types into a request reaches the trace redacted;
/// the refusals cassette sends one.
#[test]
fn a_typed_password_reaches_the_trace_redacted() {
    let root = Directory::new();
    fs::copy(
        corpus_dir().join("generated/filled-form.pdf"),
        root.0.join("form.pdf"),
    )
    .unwrap();
    let traces = Traces::default();
    let host = FsHost::new(&root.0, None)
        .unwrap()
        .with_traces(Box::new(traces.clone()));
    let mut session = McpSession::new(PdfToolServer::new(host, PdfToolLimits::default()));
    initialize(&mut session);
    let reply = exchange(
        &mut session,
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "open_pdf",
               "arguments": {"source": "form.pdf", "password": "model-typed-secret"}}}),
    )
    .unwrap();
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let traces = traces.lines();
    assert_eq!(traces.len(), 1);
    assert_eq!(traces[0]["request"]["password"], "[redacted]");
    assert!(!traces[0].to_string().contains("model-typed-secret"));
}

/// A render reaches the trace as its PNG's size and SHA-256, never the
/// base64 itself: one render would otherwise be a stderr line of up to
/// 2.7 MiB. The reply still carries the image.
#[test]
fn a_render_reaches_the_trace_as_its_png_size_and_hash() {
    let root = Directory::new();
    fs::copy(
        corpus_dir().join("generated/linked-annotated.pdf"),
        root.0.join("linked.pdf"),
    )
    .unwrap();
    let traces = Traces::default();
    let host = FsHost::new(&root.0, None)
        .unwrap()
        .with_traces(Box::new(traces.clone()));
    let mut session = McpSession::new(PdfToolServer::new(host, PdfToolLimits::default()));
    initialize(&mut session);
    let opened = exchange(
        &mut session,
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "open_pdf",
               "arguments": {"source": "linked.pdf"}}}),
    )
    .unwrap();
    let opened = outcome(&opened["result"]);
    if opened["error"]["code"] == "backend_unavailable" {
        eprintln!("Skipping the traced render: PDFium is not bound (set GLASSPDF_PDFIUM_LIB_DIR)");
        return;
    }
    let reply = exchange(
        &mut session,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "inspect_pdf",
               "arguments": {"pdf_id": opened["pdf_id"], "revision": opened["revision"],
                             "query": {"kind": "render", "page": 1, "width_px": 400}}}}),
    )
    .unwrap();
    let data = reply["result"]["structuredContent"]["image"]["data_base64"]
        .as_str()
        .unwrap_or_else(|| panic!("{reply}"));
    let png = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    let revision = PdfRevision::of(&png);
    let traces = traces.lines();
    assert_eq!(traces.len(), 2);
    let image = &traces[1]["result"]["image"];
    assert_eq!(traces[1]["tool"], "inspect_pdf");
    assert!(image.get("data_base64").is_none(), "{image}");
    assert!(
        !traces[1].to_string().contains(data),
        "the trace carries the PNG"
    );
    assert_eq!(
        image["data_omitted"],
        json!({"byte_size": revision.byte_size, "sha256": revision.content_hash})
    );
    assert_eq!(image["media_type"], "image/png");
}

/// Blank lines are skipped, a line that is not JSON gets a parse error, a
/// notification no reply, and a line over the limit ends the session
/// before it is parsed.
#[test]
fn the_stdio_framing_answers_line_by_line_and_refuses_an_over_long_line() {
    let root = Directory::new();
    let host = FsHost::new(&root.0, None)
        .unwrap()
        .with_traces(Box::new(Traces::default()));
    let mut session = McpSession::new(PdfToolServer::new(host, PdfToolLimits::default()));
    let input = "\n  \n{not json\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}";
    let mut output = Vec::new();
    serve(&mut session, input.as_bytes(), &mut output).unwrap();
    let replies: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert_eq!(replies[0]["error"]["code"], -32700);
    assert_eq!(replies[1], json!({"jsonrpc": "2.0", "id": 7, "result": {}}));

    let mut long = vec![b' '; MAX_JSON_BYTES];
    long.push(b'\n');
    let mut output = Vec::new();
    let error = serve(&mut session, long.as_slice(), &mut output).unwrap_err();
    assert!(error.contains("line limit"), "{error}");
    assert!(output.is_empty());
    // A line of exactly the limit, its newline included, is read.
    long.truncate(MAX_JSON_BYTES - 1);
    long.push(b'\n');
    serve(&mut session, long.as_slice(), &mut Vec::new()).unwrap();
}
