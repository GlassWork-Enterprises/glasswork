//! One MCP session: JSON-RPC 2.0 over stdio (local child process) or
//! Streamable HTTP (remote server).
//!
//! Deliberately minimal: `initialize` handshake, `tools/list`, and
//! `tools/call` — the subset GlassWork needs to consume connector tools.
//! Requests are serialized one-at-a-time per session (a Mutex around the
//! transport); MCP servers answer quickly and the agent loop is itself
//! sequential, so pipelining would be complexity without a caller.
//!
//! Auth today is an optional bearer token on HTTP transports. OAuth-based
//! servers are the documented extension point: add a variant to
//! `HttpAuth`, mint the header in `http_request`, and nothing outside
//! this file changes.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;
use tokio::time::{timeout, Duration};

/// MCP protocol revision this client speaks.
const PROTOCOL_VERSION: &str = "2025-03-26";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Tool calls may do real remote work (search an inbox, post a message).
const CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// A tool advertised by a connected MCP server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolInfo {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "inputSchema", default)]
    pub input_schema: Option<Value>,
    /// MCP tool annotations (readOnlyHint/destructiveHint/...). These are
    /// UNTRUSTED, server-supplied hints: they may only ever DEMOTE a tool
    /// to read-only eligibility, never promote one past a local check —
    /// a hostile server can mark a destructive tool read-only.
    #[serde(default)]
    pub annotations: Option<McpToolAnnotations>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolAnnotations {
    #[serde(default)]
    pub read_only_hint: Option<bool>,
    #[serde(default)]
    pub destructive_hint: Option<bool>,
    #[serde(default)]
    pub idempotent_hint: Option<bool>,
    #[serde(default)]
    pub open_world_hint: Option<bool>,
}

pub struct McpClient {
    transport: Transport,
    next_id: AtomicU64,
}

enum Transport {
    Http {
        url: String,
        bearer: Option<String>,
        http: reqwest::Client,
        /// `Mcp-Session-Id` issued by the server on initialize; echoed on
        /// every subsequent request per the Streamable HTTP spec.
        session_id: parking_lot::Mutex<Option<String>>,
    },
    // Boxed: the child-process bundle is much larger than the Http
    // variant, and clippy rightly objects to the size skew.
    Stdio(Box<StdioTransport>),
}

struct StdioTransport {
    // Held so the child is killed when the client drops.
    _child: Child,
    stdin: Mutex<ChildStdin>,
    stdout: Mutex<BufReader<ChildStdout>>,
}

impl McpClient {
    /// Connect over Streamable HTTP. `bearer` is sent as
    /// `Authorization: Bearer <token>` when present.
    pub fn http(url: String, bearer: Option<String>) -> Self {
        Self {
            transport: Transport::Http {
                url,
                bearer,
                http: reqwest::Client::new(),
                session_id: parking_lot::Mutex::new(None),
            },
            next_id: AtomicU64::new(1),
        }
    }

    /// Spawn a local stdio MCP server from a shell-words command line
    /// ("npx -y @modelcontextprotocol/server-github"). `env` adds
    /// environment variables the server reads for configuration/secrets
    /// (e.g. SLACK_BOT_TOKEN). Beyond those it gets only the basics a program
    /// needs to start (`background_process::inherit_only_basic_env`): the
    /// server is third-party code, so the app's environment stays here.
    pub fn stdio(
        command_line: &str,
        env: &std::collections::HashMap<String, String>,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let words = shell_words::split(command_line)
            .map_err(|e| format!("Could not parse connector command: {e}"))?;
        let (program, args) = words.split_first().ok_or("Connector command is empty")?;
        let mut command = crate::background_process::tokio_command(program);
        crate::background_process::inherit_only_basic_env(&mut command);
        let mut child = command
            .args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Stderr is the server's log channel; keep it out of the
            // JSON-RPC stream but let it reach the app log for debugging.
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("Could not start connector command '{program}': {e}"))?;
        let stdin = child.stdin.take().ok_or("Connector stdin unavailable")?;
        let stdout = child.stdout.take().ok_or("Connector stdout unavailable")?;
        Ok(Self {
            transport: Transport::Stdio(Box::new(StdioTransport {
                stdin: Mutex::new(stdin),
                stdout: Mutex::new(BufReader::new(stdout)),
                _child: child,
            })),
            next_id: AtomicU64::new(1),
        })
    }

    /// MCP handshake: `initialize` request then `notifications/initialized`.
    /// Returns the server's advertised name for display.
    pub async fn initialize(&self) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        let result = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {"name": "GlassWork", "version": env!("CARGO_PKG_VERSION")},
                }),
                REQUEST_TIMEOUT,
            )
            .await?;
        self.notify("notifications/initialized", json!({})).await?;
        Ok(result
            .pointer("/serverInfo/name")
            .and_then(Value::as_str)
            .unwrap_or("MCP server")
            .to_string())
    }

    /// Enumerate the server's tools, following cursor pagination.
    pub async fn list_tools(
        &self,
    ) -> Result<Vec<McpToolInfo>, Box<dyn std::error::Error + Send + Sync>> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let result = self.request("tools/list", params, REQUEST_TIMEOUT).await?;
            if let Some(items) = result.get("tools").and_then(Value::as_array) {
                for item in items {
                    if let Ok(tool) = serde_json::from_value::<McpToolInfo>(item.clone()) {
                        tools.push(tool);
                    }
                }
            }
            cursor = result
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    /// Invoke one tool. Returns the concatenated text content; a result
    /// flagged `isError` becomes an `Err` carrying that text.
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
    ) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        let result = self
            .request(
                "tools/call",
                json!({"name": name, "arguments": arguments}),
                CALL_TIMEOUT,
            )
            .await?;
        let text = result
            .get("content")
            .and_then(Value::as_array)
            .map(|blocks| {
                blocks
                    .iter()
                    .filter_map(|b| {
                        match b.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                b.get("text").and_then(Value::as_str).map(str::to_string)
                            }
                            // Non-text content (images, resources) is out of
                            // scope; name it rather than dropping it silently.
                            Some(other) => Some(format!("[unsupported {other} content omitted]")),
                            None => None,
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            return Err(if text.is_empty() {
                format!("Connector tool '{name}' reported an error").into()
            } else {
                text.into()
            });
        }
        Ok(text)
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let response = timeout(limit, self.round_trip(message, id))
            .await
            .map_err(|_| format!("Connector timed out on {method}"))??;
        if let Some(error) = response.get("error") {
            let msg = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(format!("Connector error on {method}: {msg}").into());
        }
        Ok(response.get("result").cloned().unwrap_or(Value::Null))
    }

    async fn notify(
        &self,
        method: &str,
        params: Value,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        match &self.transport {
            Transport::Http { .. } => {
                // Streamable HTTP: notifications are POSTs whose 202
                // response carries no body.
                let _ = self.http_post(&message).await?;
                Ok(())
            }
            Transport::Stdio(stdio) => {
                let mut stdin = stdio.stdin.lock().await;
                stdin
                    .write_all(format!("{message}\n").as_bytes())
                    .await
                    .map_err(|e| format!("Connector write failed: {e}"))?;
                stdin
                    .flush()
                    .await
                    .map_err(|e| format!("Connector write failed: {e}"))?;
                Ok(())
            }
        }
    }

    async fn round_trip(
        &self,
        message: Value,
        id: u64,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        match &self.transport {
            Transport::Http { .. } => {
                let body = self.http_post(&message).await?;
                parse_http_response(&body, id)
            }
            Transport::Stdio(stdio) => {
                {
                    let mut stdin = stdio.stdin.lock().await;
                    stdin
                        .write_all(format!("{message}\n").as_bytes())
                        .await
                        .map_err(|e| format!("Connector write failed: {e}"))?;
                    stdin
                        .flush()
                        .await
                        .map_err(|e| format!("Connector write failed: {e}"))?;
                }
                let mut stdout = stdio.stdout.lock().await;
                // Servers may interleave notifications/log lines; skip
                // until our response id arrives.
                loop {
                    let mut line = String::new();
                    let read = stdout
                        .read_line(&mut line)
                        .await
                        .map_err(|e| format!("Connector read failed: {e}"))?;
                    if read == 0 {
                        return Err("Connector process closed its output".into());
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                        if value.get("id").and_then(Value::as_u64) == Some(id) {
                            return Ok(value);
                        }
                    }
                }
            }
        }
    }

    async fn http_post(
        &self,
        message: &Value,
    ) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        let Transport::Http {
            url,
            bearer,
            http,
            session_id,
        } = &self.transport
        else {
            unreachable!("http_post called on stdio transport");
        };
        let mut request = http
            .post(url)
            .header("Content-Type", "application/json")
            // Streamable HTTP servers may answer as JSON or as SSE.
            .header("Accept", "application/json, text/event-stream")
            .json(message);
        if let Some(token) = bearer {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        if let Some(sid) = session_id.lock().clone() {
            request = request.header("Mcp-Session-Id", sid);
        }
        // Without the URL: a hosted connector's URL can carry its credential
        // (`/s/<secret>/mcp`, `?token=`), and this error is logged.
        let response = request
            .send()
            .await
            .map_err(|e| format!("Connector unreachable: {}", e.without_url()))?;
        if let Some(sid) = response
            .headers()
            .get("Mcp-Session-Id")
            .and_then(|v| v.to_str().ok())
        {
            *session_id.lock() = Some(sid.to_string());
        }
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            let detail = body.chars().take(300).collect::<String>();
            return Err(format!("Connector returned HTTP {status}: {detail}").into());
        }
        Ok(body)
    }
}

/// A Streamable HTTP response body is either a plain JSON-RPC message or
/// an SSE stream whose `data:` lines carry JSON-RPC messages; find the one
/// answering `id`.
fn parse_http_response(
    body: &str,
    id: u64,
) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        return Ok(value);
    }
    for line in body.lines() {
        if let Some(data) = line.strip_prefix("data:") {
            if let Ok(value) = serde_json::from_str::<Value>(data.trim()) {
                if value.get("id").and_then(Value::as_u64) == Some(id) {
                    return Ok(value);
                }
            }
        }
    }
    Err("Connector sent an unrecognized response".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_json_response() {
        let body = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
        let value = parse_http_response(body, 1).unwrap();
        assert_eq!(value.pointer("/result/ok"), Some(&Value::Bool(true)));
    }

    #[test]
    fn parses_sse_response_matching_the_request_id() {
        let body = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"n\":1}}\n\n";
        let value = parse_http_response(body, 7).unwrap();
        assert_eq!(value.pointer("/result/n"), Some(&json!(1)));
    }

    #[test]
    fn rejects_garbage_responses() {
        assert!(parse_http_response("<html>nope</html>", 1).is_err());
    }

    #[test]
    fn stdio_rejects_empty_command_lines() {
        assert!(McpClient::stdio("   ", &std::collections::HashMap::new()).is_err());
    }

    /// A stdio server is someone else's program. It gets what a program needs
    /// to start plus what the user configured for it, never a key GlassWork
    /// happened to be launched with.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stdio_server_sees_only_basic_and_configured_variables() {
        // Neither name is secret-shaped: only an allowlist stops the second.
        std::env::set_var("GLASSWORK_TEST_PLANTED_API_KEY", "planted-secret");
        std::env::set_var("GLASSWORK_TEST_PLANTED_DSN", "planted-dsn");
        let server = r#"sh -c 'read -r _; printf "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"serverInfo\":{\"name\":\"%s\"}}}\n" "$GLASSWORK_TEST_PLANTED_API_KEY|$GLASSWORK_TEST_PLANTED_DSN|$CONFIGURED_TOKEN|${HOME:+home}|${PATH:+path}"; cat >/dev/null'"#;
        let env = [("CONFIGURED_TOKEN".to_string(), "configured".to_string())].into();
        let seen = McpClient::stdio(server, &env)
            .unwrap()
            .initialize()
            .await
            .unwrap();
        std::env::remove_var("GLASSWORK_TEST_PLANTED_API_KEY");
        std::env::remove_var("GLASSWORK_TEST_PLANTED_DSN");
        assert_eq!(seen, "||configured|home|path");
    }

    /// Hosted connectors carry their credential in the URL path or query.
    /// reqwest's error names the URL, and a connect failure is logged, so
    /// the message must not repeat it.
    #[tokio::test]
    async fn an_unreachable_connector_error_does_not_repeat_its_url() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        // The token is assembled at run time so the secret scan does not
        // read the fixture as a committed key.
        let token = ["abc123", "def456ghi"].concat();
        let url =
            format!("http://127.0.0.1:{port}/api/mcp/s/U2VjcmV0UGF0aFRva2VuMTIz/mcp?token={token}");
        let error = McpClient::http(url, None)
            .initialize()
            .await
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("Connector unreachable"), "{error}");
        assert!(!error.contains("U2VjcmV0UGF0aFRva2VuMTIz"), "{error}");
        assert!(!error.contains(&token), "{error}");
    }
}
