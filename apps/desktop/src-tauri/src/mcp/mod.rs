//! MCP connectors: consume external tool servers (Gmail, Slack, GitHub,
//! ...) over the Model Context Protocol.
//!
//! Deep-module boundary: everything outside this module sees only
//! `ConnectorManager` — configured in Settings, held as Tauri managed
//! state, queried by the agent's `connector_call` tool. The wire protocol,
//! transports, session lifecycles, and secrets never leak past it.
//!
//! Connections are lazy: an enabled server starts (stdio) or is contacted
//! (HTTP) the first time something needs it — no child processes spawn at
//! app boot. Bearer tokens come from the OS keychain at connect time and
//! live only inside the client for the session's lifetime.

mod client;
pub mod oauth;

pub use client::McpToolInfo;

use client::McpClient;
use parking_lot::RwLock;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;

use crate::storage::keychain;
use crate::storage::mcp_servers::{self, McpServerRecord, McpTransport};

/// Keychain fields for a connector's OAuth artifacts, namespaced per
/// server id (`connector::<id>::<field>`). The access token reuses the
/// bearer field so the connect path reads it uniformly whether it came
/// from a pasted token or an OAuth exchange.
pub const SECRET_FIELD_BEARER: &str = "bearer_token";
pub const SECRET_FIELD_REFRESH: &str = "oauth_refresh_token";
pub const SECRET_FIELD_TOKEN_ENDPOINT: &str = "oauth_token_endpoint";
pub const SECRET_FIELD_CLIENT_ID: &str = "oauth_client_id";
pub const SECRET_FIELD_EXPIRES_AT: &str = "oauth_expires_at";
/// User-supplied "bring your own OAuth app" fields. Present only for
/// connectors whose server requires a pre-registered client (no Dynamic
/// Client Registration), e.g. Slack. `client_id` shares the field above.
pub const SECRET_FIELD_CLIENT_SECRET: &str = "oauth_client_secret";
pub const SECRET_FIELD_SCOPE: &str = "oauth_scope";
/// Environment variables for a stdio connector, stored as a JSON object.
/// Kept in the keychain because these commonly carry secrets
/// (SLACK_BOT_TOKEN, API credentials), not just configuration.
pub const SECRET_FIELD_STDIO_ENV: &str = "stdio_env";

/// Persist a stdio connector's environment map (empty clears it). A
/// failed write is returned: a server started without its credentials
/// would only surface it later as a confusing auth error.
pub fn store_stdio_env(
    server_id: &str,
    env: &HashMap<String, String>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    remember_env_values(env);
    if env.is_empty() {
        keychain::delete_connector_secret(server_id, SECRET_FIELD_STDIO_ENV)
    } else {
        let json = serde_json::to_string(env)?;
        keychain::set_connector_secret(server_id, SECRET_FIELD_STDIO_ENV, &json)
    }
}

/// Load a stdio connector's environment map (empty when none/unreadable).
pub fn stdio_env(server_id: &str) -> HashMap<String, String> {
    let env = keychain::get_connector_secret(server_id, SECRET_FIELD_STDIO_ENV)
        .ok()
        .flatten()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();
    remember_env_values(&env);
    env
}

/// The credential store remembers the map as one JSON value, which no export
/// ever quotes whole; each value is what a log line or a tool result carries.
/// Every value counts, whatever its name: the map lives in the credential
/// store because names do not tell a token from configuration.
fn remember_env_values(env: &HashMap<String, String>) {
    for value in env.values() {
        crate::llm::redact::remember_stored_secret(value);
    }
}

/// Persist an OAuth result to the keychain. The access token lands in the
/// bearer field; refresh material is kept so the token can be renewed
/// without another browser round-trip. The first failed write is
/// returned, so the caller reports it instead of connecting on tokens
/// that will not be there next time.
pub fn store_oauth_tokens(
    server_id: &str,
    tokens: &oauth::StoredTokens,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    keychain::set_connector_secret(server_id, SECRET_FIELD_BEARER, &tokens.access_token)?;
    keychain::set_connector_secret(server_id, SECRET_FIELD_CLIENT_ID, &tokens.client_id)?;
    keychain::set_connector_secret(
        server_id,
        SECRET_FIELD_TOKEN_ENDPOINT,
        &tokens.token_endpoint,
    )?;
    if let Some(refresh) = &tokens.refresh_token {
        keychain::set_connector_secret(server_id, SECRET_FIELD_REFRESH, refresh)?;
    }
    if let Some(expires_at) = tokens.expires_at {
        keychain::set_connector_secret(
            server_id,
            SECRET_FIELD_EXPIRES_AT,
            &expires_at.to_string(),
        )?;
    }
    Ok(())
}

/// Clear every stored credential for a connector (used on delete).
pub fn clear_connector_secrets(
    server_id: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    for field in [
        SECRET_FIELD_BEARER,
        SECRET_FIELD_REFRESH,
        SECRET_FIELD_TOKEN_ENDPOINT,
        SECRET_FIELD_CLIENT_ID,
        SECRET_FIELD_CLIENT_SECRET,
        SECRET_FIELD_SCOPE,
        SECRET_FIELD_EXPIRES_AT,
        SECRET_FIELD_STDIO_ENV,
    ] {
        keychain::delete_connector_secret(server_id, field)?;
    }
    Ok(())
}

/// If a connector's access token is expired and a refresh token exists,
/// exchange it and update the stored tokens. Best-effort: a failed
/// refresh leaves the old token in place so the connect attempt can
/// surface the real auth error (and trigger a fresh sign-in). Only a
/// refresh that succeeded but could not be stored is an error: the
/// provider may already have rotated the old refresh token away.
async fn refresh_if_needed(
    http: &reqwest::Client,
    server_id: &str,
    resource: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let expires_at = keychain::get_connector_secret(server_id, SECRET_FIELD_EXPIRES_AT)
        .ok()
        .flatten()
        .and_then(|s| s.parse::<i64>().ok());
    if !oauth::is_expired(expires_at, chrono::Utc::now().timestamp()) {
        return Ok(());
    }
    let (Some(refresh), Some(token_endpoint), Some(client_id)) = (
        keychain::get_connector_secret(server_id, SECRET_FIELD_REFRESH)
            .ok()
            .flatten(),
        keychain::get_connector_secret(server_id, SECRET_FIELD_TOKEN_ENDPOINT)
            .ok()
            .flatten(),
        keychain::get_connector_secret(server_id, SECRET_FIELD_CLIENT_ID)
            .ok()
            .flatten(),
    ) else {
        return Ok(());
    };
    // A BYO client secret lives in the keychain; the built-in Google
    // client's secret lives only in the binary. Google rejects a refresh
    // for a Desktop-app client that omits its secret.
    let client_secret = keychain::get_connector_secret(server_id, SECRET_FIELD_CLIENT_SECRET)
        .ok()
        .flatten()
        .or_else(|| {
            oauth::builtin_client_secret_for(&client_id, &token_endpoint).map(str::to_string)
        });
    match oauth::refresh(
        http,
        &token_endpoint,
        &client_id,
        client_secret.as_deref(),
        &refresh,
        resource,
    )
    .await
    {
        Ok(tokens) => store_oauth_tokens(server_id, &tokens)
            .map_err(|e| format!("Could not store the connector's refreshed sign-in: {e}").into()),
        Err(e) => {
            tracing::warn!("Connector '{server_id}' token refresh failed: {e}");
            Ok(())
        }
    }
}

/// One live server session.
struct Connected {
    client: Arc<McpClient>,
    server_name: String,
    tools: Vec<McpToolInfo>,
}

/// Connection state reported to the UI, part of the connector status
/// contract (Connected / Disconnected / Error).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum ConnectorStatus {
    Connected { tool_count: usize },
    Disconnected,
    Error { message: String },
}

/// One connected server's tool surface, for the agent tool's manifest.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorSummary {
    pub id: String,
    pub name: String,
    pub tools: Vec<McpToolInfo>,
}

#[derive(Default)]
pub struct ConnectorManager {
    attempts: parking_lot::Mutex<HashMap<String, uuid::Uuid>>,
    sessions: RwLock<HashMap<String, Arc<Connected>>>,
    /// Last connection error per server id, so the UI can show why a
    /// connector is red without re-attempting.
    errors: RwLock<HashMap<String, String>>,
}

impl ConnectorManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Connect (or reconnect) one configured server: spawn/contact it,
    /// run the MCP handshake, and enumerate its tools.
    ///
    /// The whole setup — token refresh, spawn/contact, handshake, tool
    /// listing — runs under one deadline: agent-run start awaits this
    /// serially, so an unreachable endpoint must fail fast instead of
    /// stalling every run. A timeout is recorded like any other connect
    /// error, so the no-retry-until-reconnect rule applies to it too.
    pub async fn connect(
        &self,
        record: &McpServerRecord,
    ) -> Result<Vec<McpToolInfo>, Box<dyn std::error::Error + Send + Sync>> {
        const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
        let ticket = uuid::Uuid::new_v4();
        {
            let mut attempts = self.attempts.lock();
            if !record.enabled || mcp_servers::get(&record.id)?.as_ref() != Some(record) {
                return Err("Connector configuration changed".into());
            }
            attempts.insert(record.id.clone(), ticket);
            self.sessions.write().remove(&record.id);
        }
        let setup = async {
            let client = match record.transport {
                McpTransport::Http => {
                    // Renew an expired OAuth access token before using it.
                    refresh_if_needed(&reqwest::Client::new(), &record.id, &record.endpoint)
                        .await?;
                    let bearer = keychain::get_connector_secret(&record.id, SECRET_FIELD_BEARER)
                        .unwrap_or_default();
                    McpClient::http(record.endpoint.clone(), bearer)
                }
                McpTransport::Stdio => McpClient::stdio(&record.endpoint, &stdio_env(&record.id))?,
            };
            let server_name = client.initialize().await?;
            let tools = client.list_tools().await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((client, server_name, tools))
        };
        let connect = async {
            match tokio::time::timeout(CONNECT_TIMEOUT, setup).await {
                Ok(result) => result,
                Err(_) => {
                    Err(format!("connection timed out after {}s", CONNECT_TIMEOUT.as_secs()).into())
                }
            }
        };
        let result = connect.await;
        let mut attempts = self.attempts.lock();
        if attempts.get(&record.id) != Some(&ticket) {
            return Err("Connector attempt was superseded".into());
        }
        attempts.remove(&record.id);
        if mcp_servers::get(&record.id)?.as_ref() != Some(record) {
            return Err("Connector configuration changed".into());
        }
        match result {
            Ok((client, server_name, tools)) => {
                self.errors.write().remove(&record.id);
                self.sessions.write().insert(
                    record.id.clone(),
                    Arc::new(Connected {
                        client: Arc::new(client),
                        server_name,
                        tools: tools.clone(),
                    }),
                );
                Ok(tools)
            }
            Err(e) => {
                self.errors.write().insert(record.id.clone(), e.to_string());
                Err(e)
            }
        }
    }

    /// Drop a live session (stdio children are killed on drop).
    pub fn disconnect(&self, id: &str) {
        let mut attempts = self.attempts.lock();
        attempts.remove(id);
        self.sessions.write().remove(id);
        self.errors.write().remove(id);
    }

    /// Turn a connector off: store `enabled = false`, then drop its
    /// session. The stored flag is what keeps it off — dropping the
    /// session alone is undone by the next Settings refresh or run start
    /// (`ensure_enabled_connected`). Fails closed: the session drops even
    /// when the flag cannot be stored, and that error still reaches the
    /// caller, because without the flag the connector comes back.
    pub fn disable(
        &self,
        id: &str,
    ) -> Result<McpServerRecord, Box<dyn std::error::Error + Send + Sync>> {
        let stored = mcp_servers::set_enabled(id, false);
        self.disconnect(id);
        stored
    }

    pub fn status(&self, id: &str) -> ConnectorStatus {
        if let Some(session) = self.sessions.read().get(id) {
            return ConnectorStatus::Connected {
                tool_count: session.tools.len(),
            };
        }
        match self.errors.read().get(id) {
            Some(message) => ConnectorStatus::Error {
                message: message.clone(),
            },
            None => ConnectorStatus::Disconnected,
        }
    }

    pub fn tools(&self, id: &str) -> Option<Vec<McpToolInfo>> {
        self.sessions.read().get(id).map(|s| s.tools.clone())
    }

    /// A manager that holds one connected server publishing `tools`.
    #[cfg(test)]
    pub(crate) fn connected_for_test(id: &str, tools: Vec<McpToolInfo>) -> Self {
        let manager = Self::new();
        manager.sessions.write().insert(
            id.to_string(),
            Arc::new(Connected {
                client: Arc::new(McpClient::http("http://127.0.0.1:9".into(), None)),
                server_name: id.to_string(),
                tools,
            }),
        );
        manager
    }

    /// Every live session's tool surface — the input to the agent tool's
    /// dynamic manifest. Synchronous so tool construction stays sync.
    pub fn connected_summaries(&self) -> Vec<ConnectorSummary> {
        self.sessions
            .read()
            .iter()
            .map(|(id, s)| ConnectorSummary {
                id: id.clone(),
                name: s.server_name.clone(),
                tools: s.tools.clone(),
            })
            .collect()
    }

    /// Connect every enabled-but-idle server. Called lazily by the paths
    /// that need live sessions (agent run start, Settings open) so
    /// configured connectors survive app restarts without boot-time
    /// side effects. A connector the user turned off (`disable`) is never
    /// started here. Errors are recorded per server, not propagated —
    /// one broken connector must not block the rest.
    pub async fn ensure_enabled_connected(&self) {
        let records = match mcp_servers::list() {
            Ok(records) => records,
            Err(e) => {
                tracing::warn!("Could not list MCP servers: {e}");
                return;
            }
        };
        for record in records.into_iter().filter(|r| r.enabled) {
            let already = self.sessions.read().contains_key(&record.id);
            let errored = self.errors.read().contains_key(&record.id);
            // A server that failed once stays failed until the user
            // explicitly reconnects; retry loops against a broken
            // endpoint would just hide the error.
            if already || errored {
                continue;
            }
            if let Err(e) = self.connect(&record).await {
                tracing::warn!("Connector '{}' failed to connect: {e}", record.name);
            }
        }
    }

    /// Invoke a tool on a connected server.
    pub async fn call(
        &self,
        server_id: &str,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        let session = self
            .sessions
            .read()
            .get(server_id)
            .cloned()
            .ok_or_else(|| format!("Connector '{server_id}' is not connected"))?;
        if !session.tools.iter().any(|t| t.name == tool) {
            return Err(format!(
                "Connector '{}' has no tool named '{tool}'",
                session.server_name
            )
            .into());
        }
        session.client.call_tool(tool, arguments).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_outstanding_connector_attempt_cannot_publish_after_disable() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        let manager = ConnectorManager::new();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let record =
            mcp_servers::upsert(None, "Delayed handshake", McpTransport::Http, &endpoint).unwrap();
        let attempt = manager.connect(&record);
        tokio::pin!(attempt);
        let socket = tokio::select! {
            socket = listener.accept() => socket.unwrap().0,
            result = &mut attempt => panic!("expected a pending handshake, got {result:?}"),
        };
        manager.disable(&record.id).unwrap();
        drop(socket);
        assert!(attempt.await.is_err());
        assert!(matches!(
            manager.status(&record.id),
            ConnectorStatus::Disconnected
        ));
        assert!(manager.connected_summaries().is_empty());
        assert!(manager.connect(&record).await.is_err());
        mcp_servers::delete(&record.id).unwrap();
    }

    #[tokio::test]
    async fn replacing_a_connector_preserves_the_new_result_in_both_completion_orders() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
        );
        for old_finishes_first in [true, false] {
            let manager = ConnectorManager::new();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let old = mcp_servers::upsert(None, "First", McpTransport::Http, &endpoint).unwrap();
            let attempt = manager.connect(&old);
            tokio::pin!(attempt);
            let socket = tokio::select! {
                socket = listener.accept() => socket.unwrap().0,
                result = &mut attempt => panic!("expected a pending handshake, got {result:?}"),
            };
            let new = mcp_servers::upsert(
                Some(old.id.clone()),
                "Replacement",
                McpTransport::Stdio,
                "/nonexistent/glasswork-new-connector",
            )
            .unwrap();
            manager.disconnect(&old.id);
            let replacement = manager.connect(&new);
            let error = if old_finishes_first {
                drop(socket);
                assert!(attempt.await.is_err());
                replacement.await.unwrap_err().to_string()
            } else {
                let error = replacement.await.unwrap_err().to_string();
                drop(socket);
                assert!(attempt.await.is_err());
                error
            };
            assert!(
                matches!(manager.status(&new.id), ConnectorStatus::Error { message } if message == error)
            );
            mcp_servers::delete(&new.id).unwrap();
        }
    }

    /// Disconnect in Settings turns a connector off. It used to drop only
    /// the live session, so the Settings refresh that follows every click
    /// (`mcp_servers_list` -> `ensure_enabled_connected`) connected it
    /// straight back, as did the next run start or app restart.
    #[tokio::test]
    async fn a_disabled_connector_stays_off_when_enabled_ones_reconnect() {
        let _ = crate::storage::db::init_with_connection(
            rusqlite::Connection::open_in_memory().expect("open in-memory db"),
        );
        // A command that cannot start: any connect attempt records an
        // Error status, so Disconnected proves no attempt was made.
        let record = mcp_servers::upsert(
            None,
            "Turned off",
            McpTransport::Stdio,
            "/nonexistent/glasswork-test-connector",
        )
        .expect("store connector");
        assert!(record.enabled, "a new connector starts enabled");
        let manager = ConnectorManager::new();

        let disabled = manager.disable(&record.id).expect("turn connector off");
        assert!(!disabled.enabled);
        let stored = mcp_servers::get(&record.id).unwrap().expect("record kept");
        assert!(!stored.enabled, "the off switch is persisted");

        manager.ensure_enabled_connected().await;
        assert!(
            matches!(manager.status(&record.id), ConnectorStatus::Disconnected),
            "a refresh or run start must not reconnect a connector the user turned off, got {:?}",
            manager.status(&record.id)
        );

        // A connector that failed to connect can be turned off too, and
        // then reads off rather than failed.
        mcp_servers::set_enabled(&record.id, true).expect("turn on");
        manager.ensure_enabled_connected().await;
        assert!(matches!(
            manager.status(&record.id),
            ConnectorStatus::Error { .. }
        ));
        manager
            .disable(&record.id)
            .expect("turn errored connector off");
        assert!(matches!(
            manager.status(&record.id),
            ConnectorStatus::Disconnected
        ));

        // Connect turns it back on (mcp_server_connect stores this first).
        let enabled = mcp_servers::set_enabled(&record.id, true).expect("turn on");
        assert!(enabled.enabled);
        mcp_servers::delete(&record.id).expect("clean up");
    }
}
