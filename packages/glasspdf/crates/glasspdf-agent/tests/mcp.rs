//! The five tools through `McpSession`: the lifecycle, the catalog as
//! `tools/list`, every committed cassette replayed through `tools/call` to
//! its golden, a render as one image block and a refusal with no
//! `structuredContent`. Against the real PDFium; a test that finds none
//! prints `Skipping`.

#[allow(dead_code)]
mod common;

use base64::Engine as _;
use glasspdf_agent::conformance::{cassette_diff, cassettes, run_cassette, Cassette};
use glasspdf_agent::{tool_catalog, McpSession};
use serde_json::{json, Value};

type Session = McpSession<common::CassetteHost>;

fn cassette(name: &str) -> Cassette {
    cassettes()
        .unwrap()
        .into_iter()
        .find(|cassette| cassette.name == name)
        .unwrap()
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn initialize_params() -> Value {
    json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}})
}

/// A session over `cassette`'s host, through `initialize` and
/// `notifications/initialized`.
fn initialized(cassette: &Cassette) -> Session {
    let mut session = McpSession::new(common::server(cassette));
    let reply = session
        .handle(request(0, "initialize", initialize_params()))
        .unwrap();
    assert_eq!(reply["result"]["protocolVersion"], "2025-06-18", "{reply}");
    assert!(session
        .handle(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .is_none());
    session
}

/// One `tools/call`: the `CallToolResult` of a JSON-RPC result that
/// answers `id`.
fn call(session: &mut Session, id: u64, tool: &str, arguments: Value) -> Value {
    let reply = session
        .handle(request(
            id,
            "tools/call",
            json!({"name": tool, "arguments": arguments}),
        ))
        .expect("a request gets a reply");
    assert_eq!(reply["jsonrpc"], "2.0");
    assert_eq!(reply["id"], id);
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}

fn rpc_error_code(reply: Option<Value>) -> Value {
    let reply = reply.expect("a request gets a reply");
    assert!(reply.get("result").is_none(), "{reply}");
    reply["error"]["code"].clone()
}

/// The outcome a trace records, read back from a result with no render: a
/// success's `structuredContent`, which its one text block repeats, or a
/// failure's one text block, `{"error": {"code", "message"}}`, with no
/// `structuredContent` (an MCP client validates that against the output
/// schema even on an error).
fn outcome(result: &Value) -> Value {
    let content = result["content"].as_array().unwrap();
    assert_eq!(content.len(), 1, "{result}");
    assert_eq!(content[0]["type"], "text");
    let text: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
    if result["isError"] == true {
        assert!(
            result.get("structuredContent").is_none(),
            "an error carries structuredContent: {result}"
        );
        assert!(text["error"]["code"].is_string(), "{text}");
        assert!(text["error"]["message"].is_string(), "{text}");
        text
    } else {
        assert_eq!(result["isError"], false, "{result}");
        assert_eq!(text, result["structuredContent"]);
        text
    }
}

/// Every string a key naming a password holds, at any depth.
fn passwords(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                match value {
                    Value::String(secret) if key.to_ascii_lowercase().contains("password") => {
                        found.push(secret.clone())
                    }
                    other => passwords(other, found),
                }
            }
        }
        Value::Array(values) => values.iter().for_each(|value| passwords(value, found)),
        _ => {}
    }
}

/// Tools answer only after `initialize` and `notifications/initialized`;
/// `tools/list` is the committed catalog in the tool shape MCP clients
/// parse; protocol errors are JSON-RPC errors that reach no tool and no
/// trace; a notification gets no reply. Needs no PDFium: no tool runs.
#[test]
fn the_lifecycle_gates_tools_and_lists_the_catalog() {
    let mut session = McpSession::new(common::server(&cassette("fill-form")));
    let arguments = json!({"name": "open_pdf", "arguments": {"source": "memory://fw9.pdf"}});
    assert_eq!(
        rpc_error_code(session.handle(request(1, "tools/list", json!({})))),
        -32002
    );
    assert_eq!(
        rpc_error_code(session.handle(request(2, "tools/call", arguments.clone()))),
        -32002
    );
    assert_eq!(
        session.handle(request(3, "ping", json!({}))).unwrap()["result"],
        json!({})
    );
    let mut incomplete = initialize_params();
    incomplete.as_object_mut().unwrap().remove("clientInfo");
    assert_eq!(
        rpc_error_code(session.handle(request(4, "initialize", incomplete))),
        -32602
    );
    let initialized = session
        .handle(request(5, "initialize", initialize_params()))
        .unwrap();
    assert_eq!(initialized["id"], 5);
    assert_eq!(initialized["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(initialized["result"]["serverInfo"]["name"], "glasspdf");
    assert_eq!(
        initialized["result"]["capabilities"],
        json!({"tools": {"listChanged": false}})
    );
    assert_eq!(
        rpc_error_code(session.handle(request(6, "tools/list", json!({})))),
        -32002,
        "tools wait for notifications/initialized"
    );
    assert_eq!(
        rpc_error_code(session.handle(request(7, "initialize", initialize_params()))),
        -32600
    );
    assert!(session
        .handle(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .is_none());

    let listed = session.handle(request(8, "tools/list", json!({}))).unwrap();
    let tools = &listed["result"]["tools"];
    assert_eq!(*tools, tool_catalog());
    for tool in tools.as_array().unwrap() {
        assert!(tool["name"].is_string() && tool["description"].is_string());
        for schema in ["inputSchema", "outputSchema"] {
            assert_eq!(tool[schema]["type"], "object", "{} {schema}", tool["name"]);
            for (property, value) in tool[schema]["properties"].as_object().unwrap() {
                assert!(
                    value.is_object(),
                    "{} {schema} property {property} is not an object schema",
                    tool["name"]
                );
            }
        }
    }

    assert_eq!(
        rpc_error_code(session.handle(request(9, "resources/list", json!({})))),
        -32601
    );
    assert!(session
        .handle(json!({"jsonrpc": "2.0", "method": "notifications/cancelled"}))
        .is_none());
    let old = session
        .handle(json!({"jsonrpc": "1.0", "id": 10, "method": "ping"}))
        .unwrap();
    assert_eq!(old["error"]["code"], -32600);
    assert_eq!(old["id"], 10);
    assert_eq!(
        rpc_error_code(session.handle(json!({"jsonrpc": "2.0", "id": 11}))),
        -32600
    );
    let fractional = session
        .handle(json!({"jsonrpc": "2.0", "id": 1.5, "method": "ping"}))
        .unwrap();
    assert_eq!(fractional["error"]["code"], -32600);
    assert_eq!(fractional["id"], Value::Null);
    assert_eq!(
        rpc_error_code(session.handle(request(12, "tools/call", json!({"arguments": {}})))),
        -32602
    );
    assert_eq!(
        rpc_error_code(session.handle(request(
            13,
            "tools/call",
            json!({"name": "open_pdf", "arguments": ["memory://fw9.pdf"]})
        ))),
        -32602
    );
    assert!(
        session.server().host().traces.is_empty(),
        "a protocol error reached a tool"
    );
}

/// Each committed cassette, driven through `tools/call`, returns its
/// golden results: an MCP client sees exactly what a direct caller sees.
/// Each call's trace holds the outcome the client read back, and no reply
/// carries a password value its request sent.
#[test]
fn every_committed_cassette_replays_through_mcp_to_its_golden() {
    let mut failures = Vec::new();
    for cassette in cassettes().unwrap() {
        let mut session = initialized(&cassette);
        let mut outcomes = Vec::new();
        let steps = run_cassette(&cassette, |tool, arguments| {
            let step = outcomes.len();
            let result = call(&mut session, step as u64 + 1, tool, arguments.clone());
            let mut secrets = Vec::new();
            passwords(&arguments, &mut secrets);
            for secret in secrets {
                assert!(
                    !result.to_string().contains(&secret),
                    "{} step {step}: the reply echoes a password the request sent",
                    cassette.name
                );
            }
            let outcome = outcome(&result);
            outcomes.push(outcome.clone());
            outcome
        })
        .unwrap_or_else(|problem| panic!("{problem}"));
        if outcomes
            .iter()
            .any(|outcome| outcome["error"]["code"] == "backend_unavailable")
        {
            eprintln!(
                "Skipping cassette {} through MCP: PDFium is not bound (set \
                 GLASSPDF_PDFIUM_LIB_DIR)",
                cassette.name
            );
            return;
        }
        let traces = &session.server().host().traces;
        assert_eq!(traces.len(), outcomes.len(), "{}", cassette.name);
        for ((trace, step), outcome) in traces.iter().zip(&cassette.steps).zip(&outcomes) {
            assert_eq!(trace.tool, step.tool, "{}", cassette.name);
            assert_eq!(trace.result, *outcome, "{}", cassette.name);
        }
        let lines = cassette_diff(&cassette.steps, &steps);
        if !lines.is_empty() {
            let shown = lines.len().min(40);
            failures.push(format!(
                "cassette {} through MCP differs from its golden ({} value(s)):\n  {}{}",
                cassette.name,
                lines.len(),
                lines[..shown].join("\n  "),
                if shown < lines.len() { "\n  ..." } else { "" }
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A render reaches a client as its PNG once, in one `image` block, beside
/// the result's text without the base64; `structuredContent` keeps the
/// whole result the output schema describes. A refusal is `isError` with
/// its code in the text and no `structuredContent`.
#[test]
fn a_render_is_one_image_block_and_a_refusal_has_no_structured_content() {
    let mut session = initialized(&cassette("fill-form"));
    let opened = call(
        &mut session,
        1,
        "open_pdf",
        json!({"source": "memory://fw9.pdf"}),
    );
    let opened = outcome(&opened);
    if opened["error"]["code"] == "backend_unavailable" {
        eprintln!("Skipping the MCP render: PDFium is not bound (set GLASSPDF_PDFIUM_LIB_DIR)");
        return;
    }
    let pdf_id = opened["pdf_id"].clone();
    let revision = opened["revision"].clone();
    let rendered = call(
        &mut session,
        2,
        "inspect_pdf",
        json!({"pdf_id": pdf_id, "revision": revision, "query": {"kind": "render", "page": 1, "width_px": 400}}),
    );
    assert_eq!(rendered["isError"], false, "{rendered}");
    let structured = &rendered["structuredContent"];
    assert_eq!(structured["page"], 1);
    assert_eq!(structured["image"]["width_px"], 400);
    let data = structured["image"]["data_base64"].as_str().unwrap();
    let png = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let content = rendered["content"].as_array().unwrap();
    assert_eq!(content.len(), 2, "{content:?}");
    assert_eq!(
        content[1],
        json!({"type": "image", "data": data, "mimeType": "image/png"})
    );
    assert_eq!(content[0]["type"], "text");
    let text = content[0]["text"].as_str().unwrap();
    assert!(!text.contains(data), "the text block carries the base64");
    let mut without_data = structured.clone();
    without_data["image"]
        .as_object_mut()
        .unwrap()
        .remove("data_base64");
    assert_eq!(serde_json::from_str::<Value>(text).unwrap(), without_data);
    // The host's trace keeps the whole result.
    let traces = &session.server().host().traces;
    assert_eq!(traces.last().unwrap().result, *structured);

    let mut stale = revision.clone();
    stale["byte_size"] = json!(stale["byte_size"].as_u64().unwrap() + 1);
    let refused = call(
        &mut session,
        3,
        "inspect_pdf",
        json!({"pdf_id": pdf_id, "revision": stale, "query": {"kind": "describe"}}),
    );
    assert_eq!(refused["isError"], true, "{refused}");
    assert_eq!(outcome(&refused)["error"]["code"], "stale_revision");
}
