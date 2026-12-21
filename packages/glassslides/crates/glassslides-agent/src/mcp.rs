//! MCP JSON-RPC lifecycle, transport-neutral. The CLI supplies bounded
//! newline-delimited stdio. Kept in the shape of glassdocx-agent's `mcp.rs`
//! so a later shared extraction is mechanical.
use super::{tool_catalog, SlidesToolHost, SlidesToolServer};
use serde_json::{json, Value};

/// The MCP protocol revision this session answers `initialize` with.
const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

pub struct McpSession<H: SlidesToolHost> {
    server: SlidesToolServer<H>,
    initializing: bool,
    ready: bool,
}

impl<H: SlidesToolHost> McpSession<H> {
    pub fn new(server: SlidesToolServer<H>) -> Self {
        Self {
            server,
            initializing: false,
            ready: false,
        }
    }

    pub fn server(&self) -> &SlidesToolServer<H> {
        &self.server
    }

    /// The response to one JSON-RPC message, or `None` for a notification.
    /// A tool's refusal is a successful response whose result has `isError`
    /// true; protocol misuse is a JSON-RPC error.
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
        let method = method.unwrap();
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
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "glassslides", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "Open a deck, inspect revision-bound anchors, apply typed edits, verify, then save. Source and output access are restricted by the host. Native PowerPoint rendering is unverified: inspect_pptx's render kind is GlassSlides' own preview.",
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
                match self.server.call(name, arguments) {
                    Ok(result) => json!({
                        "content": [{"type": "text", "text": result.to_string()}],
                        "structuredContent": result,
                        "isError": false,
                    }),
                    Err(failure) => json!({
                        "content": [{"type": "text", "text": failure.message}],
                        "structuredContent": {"error": failure},
                        "isError": true,
                    }),
                }
            }
            _ => return Some(rpc_error(id, -32601, "Method not found")),
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}
