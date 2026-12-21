//! MCP JSON-RPC lifecycle, transport-neutral. CLI supplies bounded newline-delimited stdio.
use super::{tool_catalog, DocxToolHost, DocxToolServer};
use serde_json::{json, Value};

pub struct McpSession<H: DocxToolHost> {
    server: DocxToolServer<H>,
    initializing: bool,
    ready: bool,
}
impl<H: DocxToolHost> McpSession<H> {
    pub fn new(server: DocxToolServer<H>) -> Self {
        Self {
            server,
            initializing: false,
            ready: false,
        }
    }
    pub fn server(&self) -> &DocxToolServer<H> {
        &self.server
    }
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
        if id.is_none() {
            if method == "notifications/initialized" && self.initializing {
                self.ready = true;
            }
            return None;
        }
        let id = id.unwrap();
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
                json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{"listChanged":false}},"serverInfo":{"name":"glassdocx","version":env!("CARGO_PKG_VERSION")},"instructions":"Open a document, inspect revision-bound anchors, apply typed edits, verify, then save. Source and output access are restricted by the host."})
            }
            "ping" => json!({}),
            _ if !self.ready => {
                return Some(rpc_error(
                    id,
                    -32002,
                    "Initialize and send notifications/initialized before using tools",
                ))
            }
            "tools/list" => json!({"tools":tool_catalog()}),
            "tools/call" => {
                let Some(name) = params.get("name").and_then(Value::as_str) else {
                    return Some(rpc_error(id, -32602, "Tool name is required"));
                };
                let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
                if !arguments.is_object() {
                    return Some(rpc_error(id, -32602, "Tool arguments must be an object"));
                }
                match self.server.call(name, arguments) {
                    Ok(result) => {
                        json!({"content":[{"type":"text","text":result.to_string()}],"structuredContent":result,"isError":false})
                    }
                    Err(failure) => {
                        json!({"content":[{"type":"text","text":failure.message}],"structuredContent":{"error":failure},"isError":true})
                    }
                }
            }
            _ => return Some(rpc_error(id, -32601, "Method not found")),
        };
        Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
    }
}
fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
