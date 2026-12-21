//! The five tools as an MCP server, request/response and transport-neutral:
//! the host reads each JSON-RPC message from its transport (a CLI's
//! newline-delimited stdio, a socket), passes it to [`McpSession::handle`]
//! and writes back what it returns. The lifecycle is GlassDocx's: tools
//! answer only after `initialize` and `notifications/initialized`, and a
//! notification gets no reply.
//!
//! A tool's result maps to MCP content like this:
//!
//! - Success: `structuredContent` is the result exactly as
//!   [`PdfToolServer::call`] returns it, which satisfies the tool's
//!   `outputSchema`. The first content block is that result as JSON text;
//!   a render's text leaves out `image.data_base64`, whose PNG follows as
//!   one `image` content block, so a client that shows text to a model
//!   never feeds it the base64.
//! - Failure: `isError` with one text block, `{"error": {"code",
//!   "message"}}`, the shape the trace records, and no `structuredContent`:
//!   the MCP TypeScript SDK client (1.15 and 1.25) validates any
//!   `structuredContent` against the tool's `outputSchema`, error or not,
//!   so an error object there would reach the client as a schema failure
//!   instead of the refusal.
//!
//! The server records every `tools/call` that names a tool, known or not,
//! in the host's trace; a protocol error (no name, arguments that are not
//! an object) reaches no tool and no trace.

use serde_json::{json, Value};

use crate::{tool_catalog, PdfToolError, PdfToolHost, PdfToolServer};

/// The MCP revision these results follow (`structuredContent` and
/// `outputSchema` arrived in it). `initialize` answers with it whatever the
/// client asks, as the protocol allows; a client that cannot speak it
/// disconnects.
const PROTOCOL_VERSION: &str = "2025-06-18";

pub struct McpSession<H: PdfToolHost> {
    server: PdfToolServer<H>,
    initializing: bool,
    ready: bool,
}

impl<H: PdfToolHost> McpSession<H> {
    pub fn new(server: PdfToolServer<H>) -> Self {
        Self {
            server,
            initializing: false,
            ready: false,
        }
    }

    pub fn server(&self) -> &PdfToolServer<H> {
        &self.server
    }

    /// Answer one JSON-RPC message; `None` for a notification.
    pub fn handle(&mut self, message: Value) -> Option<Value> {
        let id = message.get("id").cloned();
        let method = message.get("method").and_then(Value::as_str);
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") || method.is_none() {
            return Some(rpc_error(
                id.unwrap_or(Value::Null),
                -32600,
                "Invalid JSON-RPC request",
            ));
        }
        let method = method.unwrap_or_default();
        let Some(id) = id else {
            if method == "notifications/initialized" && self.initializing {
                self.ready = true;
            }
            return None;
        };
        if !id.is_string() && !id.is_i64() && !id.is_u64() {
            return Some(rpc_error(
                Value::Null,
                -32600,
                "Request id must be a string or integer",
            ));
        }
        let params = message.get("params").cloned().unwrap_or(json!({}));
        let result = match method {
            "initialize" => {
                if self.initializing {
                    return Some(rpc_error(id, -32600, "Session is already initialized"));
                }
                if params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .is_none()
                    || !params.get("capabilities").is_some_and(Value::is_object)
                    || !params.get("clientInfo").is_some_and(Value::is_object)
                {
                    return Some(rpc_error(
                        id,
                        -32602,
                        "Initialize requires protocolVersion, capabilities and clientInfo",
                    ));
                }
                self.initializing = true;
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "glasspdf", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "Open a PDF, inspect one exact revision, apply a typed \
                        transaction, verify it, then save. The host resolves sources, supplies \
                        any password (never send one), authorizes every call and publishes \
                        outputs.",
                })
            }
            "ping" => json!({}),
            _ if !self.ready => {
                return Some(rpc_error(
                    id,
                    -32002,
                    "Initialize and send notifications/initialized before using tools",
                ))
            }
            "tools/list" => json!({"tools": tool_catalog()}),
            "tools/call" => {
                let Some(name) = params.get("name").and_then(Value::as_str) else {
                    return Some(rpc_error(id, -32602, "Tool name is required"));
                };
                let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
                if !arguments.is_object() {
                    return Some(rpc_error(id, -32602, "Tool arguments must be an object"));
                }
                call_result(self.server.call(name, arguments))
            }
            _ => return Some(rpc_error(id, -32601, "Method not found")),
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }
}

/// A tool's outcome as an MCP `CallToolResult` (see the module docs).
fn call_result(response: Result<Value, PdfToolError>) -> Value {
    match response {
        Ok(mut result) => {
            // Only a render's result carries an `image`.
            let png = result
                .get_mut("image")
                .and_then(Value::as_object_mut)
                .and_then(|image| image.remove("data_base64"));
            let mut content = vec![json!({"type": "text", "text": result.to_string()})];
            if let Some(png) = png {
                content.push(json!({
                    "type": "image",
                    "data": png.clone(),
                    "mimeType": result["image"]["media_type"].clone(),
                }));
                result["image"]["data_base64"] = png;
            }
            json!({"content": content, "structuredContent": result, "isError": false})
        }
        Err(failure) => json!({
            "content": [{"type": "text", "text": json!({"error": failure}).to_string()}],
            "isError": true,
        }),
    }
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}
