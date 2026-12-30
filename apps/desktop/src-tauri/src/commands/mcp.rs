//! Tauri commands for MCP connector management (Settings -> Connectors).
//!
//! Thin layer: validate, call the storage/mcp domain modules, map errors
//! to strings. Bearer tokens pass through to the OS keychain and are
//! never echoed back to the frontend.

use crate::mcp::{
    self, oauth, ConnectorManager, ConnectorStatus, McpToolInfo, SECRET_FIELD_BEARER,
    SECRET_FIELD_CLIENT_ID,
};
use crate::storage::keychain;
use crate::storage::mcp_servers::{self, McpTransport};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_shell::ShellExt;

/// One connector as the Settings UI sees it: persisted record + live
/// connection status. Never carries the bearer token.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerView {
    pub id: String,
    pub name: String,
    pub transport: McpTransport,
    pub endpoint: String,
    pub enabled: bool,
    pub status: ConnectorStatus,
    pub tools: Vec<McpToolInfo>,
    pub has_bearer_token: bool,
    /// Names (never values) of the stdio environment variables set for
    /// this connector, so the UI can show what's configured without
    /// exposing secrets.
    pub env_keys: Vec<String>,
    /// A bring-your-own OAuth client id is configured (Slack-style servers
    /// that don't support dynamic registration).
    pub has_oauth_client: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerUpsertInput {
    pub id: Option<String>,
    pub name: String,
    pub transport: String,
    pub endpoint: String,
    /// Some("") clears the stored token; None leaves it untouched.
    pub bearer_token: Option<String>,
    /// stdio environment variables. Some(map) replaces the stored set
    /// (empty map clears it); None leaves it untouched.
    pub env: Option<HashMap<String, String>>,
    /// Bring-your-own OAuth app fields (remote servers without DCR).
    /// Some("") clears; None leaves untouched.
    pub oauth_client_id: Option<String>,
    pub oauth_client_secret: Option<String>,
    pub oauth_scope: Option<String>,
}

fn view(record: mcp_servers::McpServerRecord, manager: &ConnectorManager) -> McpServerView {
    let status = manager.status(&record.id);
    let tools = manager.tools(&record.id).unwrap_or_default();
    let (has_bearer_token, has_oauth_client, mut env_keys, status) = match (
        keychain::get_connector_secret(&record.id, SECRET_FIELD_BEARER),
        keychain::get_connector_secret(&record.id, SECRET_FIELD_CLIENT_ID),
        mcp::stdio_env(&record.id),
    ) {
        (Ok(token), Ok(client), Ok(env)) => (
            token.is_some(),
            client.is_some(),
            env.into_keys().collect(),
            status,
        ),
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => (
            false,
            false,
            Vec::new(),
            ConnectorStatus::Error {
                message: e.to_string(),
            },
        ),
    };
    env_keys.sort();
    McpServerView {
        id: record.id,
        name: record.name,
        transport: record.transport,
        endpoint: record.endpoint,
        enabled: record.enabled,
        status,
        tools,
        has_bearer_token,
        env_keys,
        has_oauth_client,
    }
}

/// Persist one secret field: Some("") clears it, Some(value) stores it,
/// None leaves the stored value untouched.
fn apply_secret_field(
    server_id: &str,
    field: &str,
    value: Option<&String>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    match value.map(String::as_str) {
        Some("") => keychain::delete_connector_secret(server_id, field),
        Some(v) => keychain::set_connector_secret(server_id, field, v),
        None => Ok(()),
    }
}

/// Every secret an upsert carries: the bearer token, stdio environment
/// and bring-your-own OAuth app fields.
fn store_upsert_secrets(
    server_id: &str,
    input: &McpServerUpsertInput,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    apply_secret_field(server_id, SECRET_FIELD_BEARER, input.bearer_token.as_ref())?;
    if let Some(env) = &input.env {
        mcp::store_stdio_env(server_id, env)?;
    }
    apply_secret_field(
        server_id,
        SECRET_FIELD_CLIENT_ID,
        input.oauth_client_id.as_ref(),
    )?;
    apply_secret_field(
        server_id,
        mcp::SECRET_FIELD_CLIENT_SECRET,
        input.oauth_client_secret.as_ref(),
    )?;
    apply_secret_field(
        server_id,
        mcp::SECRET_FIELD_SCOPE,
        input.oauth_scope.as_ref(),
    )
}

/// List configured connectors with live status. Lazily connects enabled
/// servers first, so opening Settings (or starting a run) restores the
/// user's connectors after an app restart.
#[tauri::command]
pub async fn mcp_servers_list(
    manager: State<'_, Arc<ConnectorManager>>,
) -> Result<Vec<McpServerView>, String> {
    manager.ensure_enabled_connected().await;
    server_views(&manager)
}

/// Every connector as Settings shows it: names of its secrets and whether
/// they are set, never their values.
pub(crate) fn server_views(manager: &ConnectorManager) -> Result<Vec<McpServerView>, String> {
    let records = mcp_servers::list().map_err(|e| e.to_string())?;
    Ok(records
        .into_iter()
        .map(|record| view(record, manager))
        .collect())
}

#[tauri::command]
pub async fn mcp_server_upsert(
    manager: State<'_, Arc<ConnectorManager>>,
    input: McpServerUpsertInput,
) -> Result<McpServerView, String> {
    let transport = McpTransport::parse(&input.transport).map_err(|e| e.to_string())?;
    let created = input.id.is_none();
    let record = mcp_servers::upsert(input.id.clone(), &input.name, transport, &input.endpoint)
        .map_err(|e| e.to_string())?;
    // Config changed; a live session against the old config is stale.
    manager.disconnect(&record.id);
    if let Err(error) = store_upsert_secrets(&record.id, &input) {
        let mut message = format!("Could not store the connector's credentials: {error}");
        // A new connector must not survive without the credentials the
        // user gave it: it would fail later with a confusing auth error,
        // and retrying the still-open form would add a duplicate.
        if created {
            if let Err(error) = mcp::clear_connector_secrets(&record.id) {
                message.push_str(&format!(
                    " (some credentials it stored could not be removed: {error})"
                ));
            }
            if let Err(error) = mcp_servers::delete(&record.id) {
                message.push_str(&format!(
                    " (the connector was saved without them and could not be removed: {error})"
                ));
            }
        }
        return Err(message);
    }
    Ok(view(record, &manager))
}

#[tauri::command]
pub async fn mcp_server_delete(
    manager: State<'_, Arc<ConnectorManager>>,
    id: String,
) -> Result<(), String> {
    manager.disconnect(&id);
    // Secrets go first: a connector whose credentials could not be removed
    // stays listed, so the user can see it and retry.
    mcp::clear_connector_secrets(&id)
        .map_err(|e| format!("Could not remove the connector's stored credentials: {e}"))?;
    mcp_servers::delete(&id).map_err(|e| e.to_string())?;
    manager.disconnect(&id);
    Ok(())
}

/// Connect a configured server. For remote servers that require sign-in,
/// this transparently runs the OAuth flow: it only opens the browser once
/// discovery confirms the server advertises OAuth, so an unreachable or
/// non-OAuth server surfaces its real error instead of a spurious tab.
///
/// Connect also turns the connector on (stored first, so the choice holds
/// even when this attempt fails): enabled connectors reconnect at run
/// start and after restarts, in every project.
#[tauri::command]
pub async fn mcp_server_connect(
    app: AppHandle,
    manager: State<'_, Arc<ConnectorManager>>,
    id: String,
) -> Result<McpServerView, String> {
    let record = mcp_servers::set_enabled(&id, true).map_err(|e| e.to_string())?;

    let connect_err = match manager.connect(&record).await {
        Ok(_) => return Ok(view(record, &manager)),
        Err(e) => e.to_string(),
    };

    // Only remote servers can do the browser OAuth dance.
    if record.transport != McpTransport::Http {
        return Err(connect_err);
    }

    let http = reqwest::Client::new();
    let oauth_config = oauth::OAuthClientConfig {
        client_id: keychain::get_connector_secret(&record.id, SECRET_FIELD_CLIENT_ID)
            .map_err(|e| e.to_string())?,
        client_secret: keychain::get_connector_secret(&record.id, mcp::SECRET_FIELD_CLIENT_SECRET)
            .map_err(|e| e.to_string())?,
        scope: keychain::get_connector_secret(&record.id, mcp::SECRET_FIELD_SCOPE)
            .map_err(|e| e.to_string())?,
    };
    let browser = app.clone();
    // shell().open is deprecated upstream, but it's the browser-open path
    // the app already grants (shell:allow-open) and uses elsewhere; adopt
    // tauri-plugin-opener app-wide in a separate change rather than pull in
    // a second plugin here.
    #[allow(deprecated)]
    let open = move |url: &str| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        browser
            .shell()
            .open(url.to_string(), None)
            .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.to_string().into() })
    };

    let authorized = oauth::authorize(&http, &record.endpoint, oauth_config, open).await;

    // The sign-in happened in the system browser; bring the app back to
    // the front so the user lands where the connector status updates.
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_focus();
    }

    match authorized {
        Ok(tokens) => {
            mcp::store_oauth_tokens(&record.id, &tokens).map_err(|e| {
                format!("Signed in, but could not store the connector's sign-in: {e}")
            })?;
            manager.connect(&record).await.map_err(|e| e.to_string())?;
            Ok(view(record, &manager))
        }
        Err(oauth_err) => Err(format!("{connect_err} (sign-in also failed: {oauth_err})")),
    }
}

/// Disconnect turns the connector off until the user connects it again:
/// refreshes, run starts and restarts leave it disconnected.
#[tauri::command]
pub async fn mcp_server_disconnect(
    manager: State<'_, Arc<ConnectorManager>>,
    id: String,
) -> Result<McpServerView, String> {
    let record = manager
        .disable(&id)
        .map_err(|e| format!("Could not turn the connector off: {e}"))?;
    Ok(view(record, &manager))
}
