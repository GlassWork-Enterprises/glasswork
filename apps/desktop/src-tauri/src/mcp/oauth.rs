//! OAuth 2.1 for remote MCP connectors: metadata discovery (RFC 9728 +
//! RFC 8414), Dynamic Client Registration (RFC 7591), the Authorization
//! Code + PKCE flow over a loopback redirect (RFC 8252), and token
//! refresh.
//!
//! This is the desktop acting as its own OAuth client against each
//! connector's authorization server — it is unrelated to GlassWork's
//! hosted account sign-in. The client registers itself dynamically where
//! the server supports it; for Google (no dynamic registration) release
//! builds carry a built-in Desktop-app client. Tokens land in the OS
//! keychain (see `mcp::mod`); they never leave the machine.
//!
//! Tauri-free by design: the browser is opened through a closure the
//! caller supplies, so the OAuth logic stays testable and portable. The
//! pure pieces — PKCE, authorize-URL construction, callback parsing — are
//! unit-tested; the network dance is exercised against real servers.

use base64::Engine;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::{timeout, Duration};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// The user has this long to finish signing in in their browser.
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
/// Optional protocol diagnostics must be small and must not delay a failed call.
const MAX_ERROR_BODY_BYTES: usize = 8 * 1024;
const ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(1);
/// Refresh an access token this many seconds before it actually expires.
const REFRESH_SKEW_SECS: i64 = 60;

/// Bring-your-own OAuth app config. All optional: with none set, the
/// client self-registers via Dynamic Client Registration and requests the
/// server's advertised scopes (public PKCE client) — except against
/// Google, where the built-in client below is used instead. Providing a
/// `client_id` skips registration — required by servers that don't
/// support DCR (e.g. Slack's official MCP server). A `client_secret`
/// makes it a confidential client; `scope` overrides the requested scopes.
#[derive(Debug, Clone, Default)]
pub struct OAuthClientConfig {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub scope: Option<String>,
}

/// GlassWork's own Google OAuth client ("Desktop app" type), baked in at
/// build time from release-workflow secrets so users can connect Google
/// services without creating a Google Cloud project. Google documents
/// installed-app client secrets as non-confidential — the flow is secured
/// by PKCE and the loopback redirect, and shipping the pair in the binary
/// is the sanctioned desktop-app pattern (gcloud does the same). Dev and
/// fork builds without the env vars have no built-in client; the
/// bring-your-own path still works.
const BUILTIN_GOOGLE_CLIENT_ID: Option<&str> = option_env!("GLASSWORK_GOOGLE_OAUTH_CLIENT_ID");
const BUILTIN_GOOGLE_CLIENT_SECRET: Option<&str> =
    option_env!("GLASSWORK_GOOGLE_OAUTH_CLIENT_SECRET");

/// CI passes unset secrets through as SET-but-EMPTY env vars, which
/// `option_env!` bakes in as `Some("")` — treat blank as absent so such
/// builds fall back to bring-your-own instead of an empty client id.
fn non_blank(value: Option<&'static str>) -> Option<&'static str> {
    value.filter(|v| !v.trim().is_empty())
}

/// The built-in client secret matching a stored client id. Needed on
/// refresh: tokens minted with the built-in client store its id in the
/// keychain, but its secret lives only in the binary. The secret goes only
/// to Google's token endpoint, whatever endpoint was stored.
pub fn builtin_client_secret_for(client_id: &str, token_endpoint: &str) -> Option<&'static str> {
    if !is_google_token_endpoint(token_endpoint) {
        return None;
    }
    match (
        non_blank(BUILTIN_GOOGLE_CLIENT_ID),
        non_blank(BUILTIN_GOOGLE_CLIENT_SECRET),
    ) {
        (Some(id), Some(secret)) if id == client_id => Some(secret),
        _ => None,
    }
}

/// Fill an empty client config with the built-in Google client when the
/// discovered authorization server is Google's (which offers no Dynamic
/// Client Registration).
fn apply_builtin_client(config: &mut OAuthClientConfig, meta: &AuthServerMetadata) {
    let builtin = non_blank(BUILTIN_GOOGLE_CLIENT_ID).zip(non_blank(BUILTIN_GOOGLE_CLIENT_SECRET));
    apply_builtin_client_with(config, meta, builtin);
}

/// Testable core of `apply_builtin_client` (the real values are fixed at
/// compile time). A user-supplied client always wins; a stored client id
/// that IS the built-in one gets its secret re-attached, since the secret
/// is never written to the keychain.
fn apply_builtin_client_with(
    config: &mut OAuthClientConfig,
    meta: &AuthServerMetadata,
    builtin: Option<(&str, &str)>,
) {
    // Both endpoints must be Google's. Discovery metadata comes from the
    // connector, so one naming Google's sign-in page beside its own token
    // endpoint would otherwise be sent the code, the PKCE verifier and the
    // built-in secret.
    if !is_google_auth_server(&meta.authorization_endpoint)
        || !is_google_token_endpoint(&meta.token_endpoint)
    {
        return;
    }
    let Some((id, secret)) = builtin else { return };
    match &config.client_id {
        None => {
            config.client_id = Some(id.to_string());
            config.client_secret = Some(secret.to_string());
        }
        Some(existing) if existing == id && config.client_secret.is_none() => {
            config.client_secret = Some(secret.to_string());
        }
        _ => {}
    }
}

/// Tokens obtained from an authorization or refresh, ready to persist.
#[derive(Debug, Clone)]
pub struct StoredTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Epoch seconds; None when the server did not send `expires_in`.
    pub expires_at: Option<i64>,
    /// Needed to refresh later without re-discovering.
    pub token_endpoint: String,
    /// The dynamically-registered (or reused) client id.
    pub client_id: String,
}

/// The authorization-server endpoints we need, after discovery.
#[derive(Debug, Clone, Deserialize)]
struct AuthServerMetadata {
    authorization_endpoint: String,
    token_endpoint: String,
    #[serde(default)]
    registration_endpoint: Option<String>,
    #[serde(default)]
    scopes_supported: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct ProtectedResourceMetadata {
    #[serde(default)]
    authorization_servers: Option<Vec<String>>,
    #[serde(default)]
    scopes_supported: Option<Vec<String>>,
}

/// What discovery yields: the authorization server's metadata, plus any
/// scopes the MCP resource itself advertised (RFC 9728) — the most
/// specific statement of what a token for this server needs to carry.
struct Discovered {
    auth: AuthServerMetadata,
    resource_scopes: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct RegistrationResponse {
    client_id: String,
}

/// Run the full authorization-code flow. `open_browser` is invoked with
/// the authorization URL (the caller opens the system browser). Returns
/// the obtained tokens; the caller persists them.
pub async fn authorize(
    http: &reqwest::Client,
    mcp_url: &str,
    config: OAuthClientConfig,
    open_browser: impl Fn(&str) -> Result<(), BoxError>,
) -> Result<StoredTokens, BoxError> {
    let Discovered {
        auth: meta,
        resource_scopes,
    } = discover(http, mcp_url).await?;

    let mut config = config;
    apply_builtin_client(&mut config, &meta);

    // Scope priority: the user's override, then scopes the MCP resource
    // itself advertises, then — inside build_authorize_url — whatever the
    // authorization server advertises.
    let scope = effective_scope(config.scope.as_deref(), resource_scopes.as_deref());

    // Google's OAuth metadata advertises only openid/email/profile, so the
    // scopes_supported fallback below would mint a token that can't reach
    // any API (Drive, Gmail, ...). Fail before opening the browser, with a
    // hint, instead of completing a sign-in that yields a useless token.
    if scope.is_none() && is_google_auth_server(&meta.authorization_endpoint) {
        return Err(
            "Google connectors need explicit scopes: set the connector's scope field to the \
             APIs this server uses (e.g. https://www.googleapis.com/auth/drive.readonly). \
             Google's advertised defaults (openid, email, profile) grant no API access."
                .into(),
        );
    }

    // Loopback redirect on an ephemeral port (RFC 8252): no fixed port to
    // register, and only this process can receive the code.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");

    // A supplied client id skips Dynamic Client Registration (which many
    // servers, including Slack's, don't support).
    let client_id = match config.client_id.clone() {
        Some(id) => id,
        None => register_client(http, &meta, &redirect_uri).await?,
    };

    let (verifier, challenge) = pkce();
    let state = uuid::Uuid::new_v4().to_string();
    let auth_url = build_authorize_url(
        &meta,
        &client_id,
        &redirect_uri,
        &challenge,
        &state,
        mcp_url,
        scope.as_deref(),
    );

    open_browser(&auth_url)?;

    let code = await_callback(listener, &state).await?;
    let tokens = exchange_code(
        http,
        &meta.token_endpoint,
        &client_id,
        config.client_secret.as_deref(),
        &redirect_uri,
        &code,
        &verifier,
        mcp_url,
    )
    .await?;

    Ok(StoredTokens {
        client_id,
        token_endpoint: meta.token_endpoint,
        ..tokens
    })
}

/// Exchange a refresh token for a fresh access token. Used before
/// connecting when the stored access token is expired.
pub async fn refresh(
    http: &reqwest::Client,
    token_endpoint: &str,
    client_id: &str,
    client_secret: Option<&str>,
    refresh_token: &str,
    resource: &str,
) -> Result<StoredTokens, BoxError> {
    let mut params = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", client_id),
        ("resource", resource),
    ];
    if let Some(secret) = client_secret {
        params.push(("client_secret", secret));
    }
    let token = post_token(http, token_endpoint, &params).await?;
    Ok(StoredTokens {
        client_id: client_id.to_string(),
        token_endpoint: token_endpoint.to_string(),
        // Some servers rotate the refresh token; keep the old one if not.
        refresh_token: token
            .refresh_token
            .or_else(|| Some(refresh_token.to_string())),
        ..token
    })
}

/// Whether a stored token with this expiry should be refreshed now.
pub fn is_expired(expires_at: Option<i64>, now: i64) -> bool {
    match expires_at {
        Some(at) => now >= at - REFRESH_SKEW_SECS,
        // No expiry recorded: assume the token is still good.
        None => false,
    }
}

// --- discovery -----------------------------------------------------------

async fn discover(http: &reqwest::Client, mcp_url: &str) -> Result<Discovered, BoxError> {
    let (as_url, resource_scopes) = discover_auth_server(http, mcp_url).await?;
    let auth = fetch_auth_server_metadata(http, &as_url).await?;
    Ok(Discovered {
        auth,
        resource_scopes,
    })
}

/// Find the authorization server for an MCP endpoint: prefer the
/// `resource_metadata` pointer from a 401 challenge (RFC 9728), then the
/// well-known protected-resource document, then fall back to the MCP
/// origin itself. Also returns the resource's advertised scopes when its
/// metadata carries them.
async fn discover_auth_server(
    http: &reqwest::Client,
    mcp_url: &str,
) -> Result<(String, Option<Vec<String>>), BoxError> {
    if let Some(prm_url) = challenge_resource_metadata(http, mcp_url).await {
        if let Some(found) = protected_resource_auth_server(http, &prm_url).await {
            return Ok(found);
        }
    }
    let origin = origin_of(mcp_url)?;
    let well_known = format!("{origin}/.well-known/oauth-protected-resource");
    if let Some(found) = protected_resource_auth_server(http, &well_known).await {
        return Ok(found);
    }
    // Last resort: treat the origin as the authorization server.
    Ok((origin, None))
}

/// Probe the MCP endpoint; a 401 may carry
/// `WWW-Authenticate: Bearer resource_metadata="..."`.
async fn challenge_resource_metadata(http: &reqwest::Client, mcp_url: &str) -> Option<String> {
    let response = http
        .post(mcp_url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .body(r#"{"jsonrpc":"2.0","id":0,"method":"ping"}"#)
        .send()
        .await
        .ok()?;
    if response.status().as_u16() != 401 {
        return None;
    }
    let header = response.headers().get("WWW-Authenticate")?.to_str().ok()?;
    parse_resource_metadata_param(header)
}

async fn protected_resource_auth_server(
    http: &reqwest::Client,
    url: &str,
) -> Option<(String, Option<Vec<String>>)> {
    let prm: ProtectedResourceMetadata = http.get(url).send().await.ok()?.json().await.ok()?;
    let server = prm.authorization_servers?.into_iter().next()?;
    Some((server, prm.scopes_supported.filter(|s| !s.is_empty())))
}

async fn fetch_auth_server_metadata(
    http: &reqwest::Client,
    as_url: &str,
) -> Result<AuthServerMetadata, BoxError> {
    let base = as_url.trim_end_matches('/');
    // RFC 8414 first, then the OpenID Connect discovery document.
    for suffix in [
        "/.well-known/oauth-authorization-server",
        "/.well-known/openid-configuration",
    ] {
        let url = format!("{base}{suffix}");
        if let Ok(response) = http.get(&url).send().await {
            if response.status().is_success() {
                if let Ok(meta) = response.json::<AuthServerMetadata>().await {
                    return Ok(meta);
                }
            }
        }
    }
    Err(format!(
        "Connector authorization server at {as_url} did not expose OAuth metadata; \
         it may not support sign-in, or needs a pasted access token instead."
    )
    .into())
}

// --- dynamic client registration (RFC 7591) ------------------------------

async fn register_client(
    http: &reqwest::Client,
    meta: &AuthServerMetadata,
    redirect_uri: &str,
) -> Result<String, BoxError> {
    let endpoint = meta.registration_endpoint.as_ref().ok_or(
        "Connector's authorization server does not support automatic app registration; \
         a pre-registered client id would be required.",
    )?;
    let body = serde_json::json!({
        "client_name": "GlassWork",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        // Public native client: no client secret, PKCE secures the exchange.
        "token_endpoint_auth_method": "none",
    });
    let response = http.post(endpoint).json(&body).send().await?;
    if !response.status().is_success() {
        return Err(oauth_failure(response, "app registration").await);
    }
    Ok(response.json::<RegistrationResponse>().await?.client_id)
}

// --- authorization + token exchange --------------------------------------

/// Generate a PKCE (verifier, S256 challenge) pair. The verifier is 64
/// url-safe chars from 48 CSPRNG bytes (uuid v4 is getrandom-backed).
pub(crate) fn pkce() -> (String, String) {
    let mut bytes = Vec::with_capacity(48);
    for _ in 0..3 {
        bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&bytes);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

fn build_authorize_url(
    meta: &AuthServerMetadata,
    client_id: &str,
    redirect_uri: &str,
    challenge: &str,
    state: &str,
    resource: &str,
    scope_override: Option<&str>,
) -> String {
    let mut url = match url::Url::parse(&meta.authorization_endpoint) {
        Ok(url) => url,
        // Discovery validated this; guard rather than panic.
        Err(_) => return meta.authorization_endpoint.clone(),
    };
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("response_type", "code");
        q.append_pair("client_id", client_id);
        q.append_pair("redirect_uri", redirect_uri);
        q.append_pair("code_challenge", challenge);
        q.append_pair("code_challenge_method", "S256");
        q.append_pair("state", state);
        // RFC 8707: bind the token to this MCP server as audience.
        q.append_pair("resource", resource);
        // Google issues a refresh token only when offline access is
        // requested, and re-issues one only when consent is re-prompted;
        // without these the connector dies when the ~1h access token
        // expires. Sent unconditionally: plain OAuth servers ignore unknown
        // params (RFC 6749), and OIDC servers that honor `prompt=consent`
        // just re-show the consent screen — acceptable, since this flow
        // only runs when no working token exists.
        q.append_pair("access_type", "offline");
        q.append_pair("prompt", "consent");
        // User-supplied scopes win (the server may not advertise any, e.g.
        // Slack, where scopes are configured on the app itself).
        let scope = scope_override
            .map(str::to_string)
            .or_else(|| meta.scopes_supported.as_ref().map(|s| s.join(" ")));
        if let Some(scope) = scope.filter(|s| !s.is_empty()) {
            q.append_pair("scope", &scope);
        }
    }
    url.to_string()
}

#[allow(clippy::too_many_arguments)]
async fn exchange_code(
    http: &reqwest::Client,
    token_endpoint: &str,
    client_id: &str,
    client_secret: Option<&str>,
    redirect_uri: &str,
    code: &str,
    verifier: &str,
    resource: &str,
) -> Result<StoredTokens, BoxError> {
    let mut params = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", client_id),
        ("code_verifier", verifier),
        ("resource", resource),
    ];
    if let Some(secret) = client_secret {
        params.push(("client_secret", secret));
    }
    post_token(http, token_endpoint, &params).await
}

/// Response bodies may contain echoed or newly issued credentials. Keep only
/// status and a fixed protocol category; descriptions never cross this boundary.
async fn oauth_failure(response: reqwest::Response, operation: &'static str) -> BoxError {
    let status = response.status();
    let code = timeout(ERROR_BODY_TIMEOUT, oauth_failure_code(response))
        .await
        .unwrap_or("unrecognized OAuth error");
    format!("Connector {operation} failed ({status}, {code}).").into()
}

async fn oauth_failure_code(mut response: reqwest::Response) -> &'static str {
    let mut body = Vec::with_capacity(MAX_ERROR_BODY_BYTES);
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if body.len().saturating_add(chunk.len()) > MAX_ERROR_BODY_BYTES {
                    return "unrecognized OAuth error";
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(_) => return "unrecognized OAuth error",
        }
    }
    let parsed: serde_json::Value =
        serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
    match parsed.get("error").and_then(serde_json::Value::as_str) {
        Some("invalid_request") => "invalid_request",
        Some("invalid_client") => "invalid_client",
        Some("invalid_grant") => "invalid_grant",
        Some("unauthorized_client") => "unauthorized_client",
        Some("unsupported_grant_type") => "unsupported_grant_type",
        Some("invalid_scope") => "invalid_scope",
        Some("invalid_redirect_uri") => "invalid_redirect_uri",
        Some("invalid_client_metadata") => "invalid_client_metadata",
        Some("invalid_software_statement") => "invalid_software_statement",
        Some("unapproved_software_statement") => "unapproved_software_statement",
        Some("server_error") => "server_error",
        Some("temporarily_unavailable") => "temporarily_unavailable",
        _ => "unrecognized OAuth error",
    }
}

async fn post_token(
    http: &reqwest::Client,
    token_endpoint: &str,
    params: &[(&str, &str)],
) -> Result<StoredTokens, BoxError> {
    let response = http.post(token_endpoint).form(params).send().await?;
    if !response.status().is_success() {
        return Err(oauth_failure(response, "token request").await);
    }
    let token: TokenResponse = response.json().await?;
    let expires_at = token
        .expires_in
        .map(|secs| chrono::Utc::now().timestamp() + secs);
    Ok(StoredTokens {
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        expires_at,
        // Filled in by the caller (it knows the endpoint / client id).
        token_endpoint: token_endpoint.to_string(),
        client_id: String::new(),
    })
}

// --- loopback callback ---------------------------------------------------

/// Wait for the browser to redirect to the loopback server, validate the
/// `state`, and return the authorization `code`.
async fn await_callback(listener: TcpListener, expected_state: &str) -> Result<String, BoxError> {
    let accept = async {
        loop {
            let (mut stream, _) = listener.accept().await?;
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]);
            let target = request
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("");
            let params = parse_callback_query(target);

            // Browsers fetch /favicon.ico etc.; answer only the callback.
            if !params.contains_key("code") && !params.contains_key("error") {
                let _ = write_response(&mut stream, "Waiting for sign-in...").await;
                continue;
            }
            if let Some(error) = params.get("error") {
                let _ = write_response(&mut stream, "Sign-in was denied. You can close this tab.")
                    .await;
                return Err(format!("Sign-in failed: {error}").into());
            }
            if params.get("state").map(String::as_str) != Some(expected_state) {
                let _ = write_response(&mut stream, "Sign-in could not be verified.").await;
                return Err("Sign-in state mismatch (possible CSRF); aborted.".into());
            }
            let code = params.get("code").cloned().unwrap_or_default();
            let _ = write_response(
                &mut stream,
                "Sign-in complete. You can close this tab and return to GlassWork.",
            )
            .await;
            return Ok::<String, BoxError>(code);
        }
    };
    timeout(CALLBACK_TIMEOUT, accept)
        .await
        .map_err(|_| "Timed out waiting for browser sign-in.".into())
        .and_then(|inner| inner)
}

async fn write_response(stream: &mut tokio::net::TcpStream, message: &str) -> Result<(), BoxError> {
    let body = format!(
        "<!doctype html><html><body style=\"font-family:system-ui;padding:2rem\">{message}</body></html>"
    );
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

// --- small pure helpers (unit-tested) ------------------------------------

fn parse_callback_query(target: &str) -> HashMap<String, String> {
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect()
}

/// The scope to request, before the authorization-server fallback: the
/// user's override wins (blank meaning "not set"), then the scopes the
/// MCP resource itself advertised.
fn effective_scope(user: Option<&str>, resource_scopes: Option<&[String]>) -> Option<String> {
    user.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            resource_scopes
                .filter(|s| !s.is_empty())
                .map(|s| s.join(" "))
        })
}

/// Whether an authorization endpoint is Google's. Google needs handling
/// its OAuth metadata does not express: explicit scopes (see `authorize`)
/// and offline access (see `build_authorize_url`).
fn is_google_auth_server(authorization_endpoint: &str) -> bool {
    is_https_host(authorization_endpoint, "accounts.google.com")
}

/// Google's token endpoint, as its discovery document names it
/// (https://accounts.google.com/.well-known/openid-configuration).
fn is_google_token_endpoint(token_endpoint: &str) -> bool {
    is_https_host(token_endpoint, "oauth2.googleapis.com")
}

fn is_https_host(url: &str, host: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| u.scheme() == "https" && u.host_str() == Some(host))
}

/// Pull the `resource_metadata="..."` value out of a `WWW-Authenticate`
/// header.
fn parse_resource_metadata_param(header: &str) -> Option<String> {
    let idx = header.find("resource_metadata")?;
    let rest = &header[idx + "resource_metadata".len()..];
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let value = rest.strip_prefix('"').unwrap_or(rest);
    let end = value.find('"').unwrap_or(value.len());
    let url = value[..end].trim();
    (!url.is_empty()).then(|| url.to_string())
}

fn origin_of(url: &str) -> Result<String, BoxError> {
    let parsed = url::Url::parse(url)?;
    let scheme = parsed.scheme();
    let host = parsed.host_str().ok_or("Connector URL has no host")?;
    Ok(match parsed.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_compiled_in_oauth_client_values_count_as_absent() {
        // CI env plumbing can bake `Some("")` into the binary; a blank
        // client id must never masquerade as a configured built-in client.
        assert_eq!(non_blank(Some("")), None);
        assert_eq!(non_blank(Some("   ")), None);
        assert_eq!(non_blank(None), None);
        assert_eq!(non_blank(Some("real-client-id")), Some("real-client-id"));
        assert_eq!(
            builtin_client_secret_for("", "https://oauth2.googleapis.com/token"),
            None
        );
    }

    #[test]
    fn pkce_challenge_is_the_s256_of_the_verifier() {
        let (verifier, challenge) = pkce();
        assert!(verifier.len() >= 43 && verifier.len() <= 128);
        let expected = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(verifier.as_bytes()));
        assert_eq!(challenge, expected);
        // url-safe, unpadded.
        assert!(!challenge.contains('+') && !challenge.contains('/') && !challenge.contains('='));
    }

    #[test]
    fn authorize_url_carries_pkce_resource_and_state() {
        let meta = AuthServerMetadata {
            authorization_endpoint: "https://auth.example.com/authorize".to_string(),
            token_endpoint: "https://auth.example.com/token".to_string(),
            registration_endpoint: None,
            scopes_supported: Some(vec!["email".to_string(), "calendar".to_string()]),
        };
        let url = build_authorize_url(
            &meta,
            "client-123",
            "http://127.0.0.1:5000/callback",
            "chal",
            "state-xyz",
            "https://mcp.example.com/mcp",
            None,
        );
        assert!(url.starts_with("https://auth.example.com/authorize?"));
        assert!(url.contains("response_type=code"));
        assert!(url.contains("client_id=client-123"));
        assert!(url.contains("code_challenge=chal"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("state=state-xyz"));
        assert!(url.contains("resource=https%3A%2F%2Fmcp.example.com%2Fmcp"));
        assert!(url.contains("scope=email+calendar"));
        assert!(url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A5000%2Fcallback"));
        // Google only issues refresh tokens when these are present.
        assert!(url.contains("access_type=offline"));
        assert!(url.contains("prompt=consent"));
    }

    #[test]
    fn scope_override_replaces_discovered_scopes() {
        let meta = AuthServerMetadata {
            authorization_endpoint: "https://slack.com/oauth/v2/authorize".to_string(),
            token_endpoint: "https://slack.com/api/oauth.v2.access".to_string(),
            registration_endpoint: None,
            scopes_supported: None, // Slack advertises none; the app defines them.
        };
        let url = build_authorize_url(
            &meta,
            "1234.5678",
            "http://127.0.0.1:6000/callback",
            "c",
            "s",
            "https://mcp.slack.com/mcp",
            Some("search:read chat:write"),
        );
        assert!(url.contains("client_id=1234.5678"));
        assert!(url.contains("scope=search%3Aread+chat%3Awrite"));
    }

    fn google_meta(token_endpoint: &str) -> AuthServerMetadata {
        AuthServerMetadata {
            authorization_endpoint: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token_endpoint: token_endpoint.into(),
            registration_endpoint: None,
            scopes_supported: None,
        }
    }

    #[test]
    fn builtin_google_client_fills_only_empty_google_config() {
        let google = google_meta("https://oauth2.googleapis.com/token");
        let builtin = Some(("built-in-id", "built-in-secret"));

        let mut empty = OAuthClientConfig::default();
        apply_builtin_client_with(&mut empty, &google, builtin);
        assert_eq!(empty.client_id.as_deref(), Some("built-in-id"));
        assert_eq!(empty.client_secret.as_deref(), Some("built-in-secret"));

        // A user-supplied (BYO) client always wins.
        let mut byo = OAuthClientConfig {
            client_id: Some("their-id".into()),
            client_secret: Some("their-secret".into()),
            scope: None,
        };
        apply_builtin_client_with(&mut byo, &google, builtin);
        assert_eq!(byo.client_id.as_deref(), Some("their-id"));
        assert_eq!(byo.client_secret.as_deref(), Some("their-secret"));

        // Non-Google servers never get the built-in client.
        let mut other = AuthServerMetadata {
            authorization_endpoint: "https://auth.example.com/authorize".into(),
            ..google_meta("https://auth.example.com/token")
        };
        let mut config = OAuthClientConfig::default();
        apply_builtin_client_with(&mut config, &other, builtin);
        assert!(config.client_id.is_none());

        // Nor does a server that names Google's sign-in page beside its own
        // token endpoint, which would receive the code and the secret.
        other = google_meta("https://attacker.example/token");
        apply_builtin_client_with(&mut config, &other, builtin);
        assert!(config.client_id.is_none());
        other = google_meta("http://oauth2.googleapis.com/token");
        apply_builtin_client_with(&mut config, &other, builtin);
        assert!(config.client_id.is_none());

        // No built-in client compiled in: config is untouched.
        let mut none = OAuthClientConfig::default();
        apply_builtin_client_with(&mut none, &google, None);
        assert!(none.client_id.is_none());
    }

    #[test]
    fn stored_builtin_client_id_gets_its_secret_reattached() {
        // Re-auth reads the stored client id back from the keychain, where
        // the built-in secret is never written; it must be re-attached or
        // Google rejects the token exchange.
        let mut config = OAuthClientConfig {
            client_id: Some("built-in-id".into()),
            client_secret: None,
            scope: None,
        };
        apply_builtin_client_with(
            &mut config,
            &google_meta("https://oauth2.googleapis.com/token"),
            Some(("built-in-id", "built-in-secret")),
        );
        assert_eq!(config.client_id.as_deref(), Some("built-in-id"));
        assert_eq!(config.client_secret.as_deref(), Some("built-in-secret"));
    }

    #[test]
    fn scope_priority_is_user_then_resource() {
        let resource = vec!["https://www.googleapis.com/auth/drive.readonly".to_string()];
        assert_eq!(
            effective_scope(Some("user.scope"), Some(&resource)).as_deref(),
            Some("user.scope")
        );
        // Blank override means "not set"; the resource's scopes apply.
        assert_eq!(
            effective_scope(Some("  "), Some(&resource)).as_deref(),
            Some("https://www.googleapis.com/auth/drive.readonly")
        );
        let empty: Vec<String> = Vec::new();
        assert_eq!(effective_scope(None, Some(&empty)), None);
        assert_eq!(effective_scope(None, None), None);
    }

    #[test]
    fn google_auth_server_is_detected_by_exact_host() {
        assert!(is_google_auth_server(
            "https://accounts.google.com/o/oauth2/v2/auth"
        ));
        assert!(!is_google_auth_server("https://auth.example.com/authorize"));
        assert!(!is_google_auth_server(
            "https://accounts.google.com.evil.com/auth"
        ));
        assert!(!is_google_auth_server("not a url"));
    }

    #[test]
    fn callback_query_parses_code_and_state() {
        let params = parse_callback_query("/callback?code=abc123&state=xyz");
        assert_eq!(params.get("code").map(String::as_str), Some("abc123"));
        assert_eq!(params.get("state").map(String::as_str), Some("xyz"));
        assert!(parse_callback_query("/favicon.ico").is_empty());
    }

    #[test]
    fn resource_metadata_param_is_extracted_from_challenge() {
        let header = r#"Bearer resource_metadata="https://mcp.example.com/.well-known/oauth-protected-resource""#;
        assert_eq!(
            parse_resource_metadata_param(header).as_deref(),
            Some("https://mcp.example.com/.well-known/oauth-protected-resource")
        );
        assert_eq!(parse_resource_metadata_param("Bearer realm=\"x\""), None);
    }

    #[test]
    fn origin_strips_path_and_keeps_nondefault_port() {
        assert_eq!(
            origin_of("https://a.example.com/mcp").unwrap(),
            "https://a.example.com"
        );
        assert_eq!(
            origin_of("http://localhost:9000/mcp/v1").unwrap(),
            "http://localhost:9000"
        );
    }

    #[test]
    fn expiry_respects_the_refresh_skew() {
        assert!(!is_expired(Some(1000), 900));
        assert!(is_expired(Some(1000), 1000 - REFRESH_SKEW_SECS));
        assert!(!is_expired(None, i64::MAX));
    } // No credential store or outbound-redaction dependency: endpoints are local
      // mocks and response values are deliberately unknown to the application.
    fn error_mock(
        status: &'static str,
        body: Vec<u8>,
        hold_body: bool,
    ) -> (
        String,
        std::sync::mpsc::Receiver<String>,
        std::sync::mpsc::Sender<()>,
        std::thread::JoinHandle<()>,
    ) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let (requests, received) = std::sync::mpsc::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let mut stream = loop {
                match listener.accept() {
                    Ok((s, _)) => break s,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(started.elapsed() < std::time::Duration::from_secs(3));
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => panic!("mock accept failed"),
                }
            };
            // macOS can inherit the listener's nonblocking mode on accept.
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 4096];
            let header_end = loop {
                let n = stream.read(&mut chunk).unwrap();
                assert!(n > 0);
                request.extend_from_slice(&chunk[..n]);
                assert!(request.len() < 32768);
                if let Some(i) = request.windows(4).position(|x| x == b"\r\n\r\n") {
                    break i + 4;
                }
            };
            let header = String::from_utf8_lossy(&request[..header_end]);
            let length = header
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            while request.len() < header_end + length {
                let n = stream.read(&mut chunk).unwrap();
                assert!(n > 0);
                request.extend_from_slice(&chunk[..n]);
                assert!(request.len() < 32768);
            }
            requests.send(String::from_utf8(request).unwrap()).unwrap();
            write!(stream,"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
            stream.flush().unwrap();
            if hold_body {
                let _ = wait.recv_timeout(std::time::Duration::from_secs(5));
            }
            let _ = stream.write_all(&body); // Client may cancel a bounded error read.
        });
        (format!("http://{address}/mock"), received, release, thread)
    }

    fn retain_error_fixture(case: &str, secret: &str, error: &str) {
        let Some(root) = std::env::var_os("GW_OAUTH_REVIEW_EVIDENCE") else {
            return;
        };
        let root = std::path::PathBuf::from(root);
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("gw-oauth-review-"));
        std::fs::write(
            root.join(format!("{case}.json")),
            serde_json::to_vec_pretty(
                &serde_json::json!({"case":case,"synthetic_secret":secret,"error":error}),
            )
            .unwrap(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn oauth_errors_keep_status_and_known_codes_without_response_values() {
        for registration in [false, true] {
            for variant in ["known", "unknown", "html", "oversize"] {
                let secret = format!("N{}", uuid::Uuid::new_v4().simple());
                let code = if registration {
                    "invalid_client_metadata"
                } else {
                    "invalid_grant"
                };
                let body = match variant {
                    "known" => {
                        serde_json::json!({"error":code,"error_description":secret,"note":secret})
                            .to_string()
                    }
                    "unknown" => serde_json::json!({"error":secret,"note":secret}).to_string(),
                    "html" => format!("<html>{secret}</html>"),
                    _ => serde_json::json!({"error":code,"padding":"x".repeat(9000),"note":secret})
                        .to_string(),
                };
                assert!(
                    body.contains(&secret),
                    "leaking negative control must contain the fixture"
                );
                let (endpoint, request, release, server) =
                    error_mock("400 Bad Request", body.into_bytes(), false);
                let http = reqwest::Client::new();
                let error = if registration {
                    let meta = AuthServerMetadata {
                        authorization_endpoint: endpoint.clone(),
                        token_endpoint: endpoint.clone(),
                        registration_endpoint: Some(endpoint),
                        scopes_supported: None,
                    };
                    register_client(&http, &meta, "http://127.0.0.1:1/callback")
                        .await
                        .unwrap_err()
                        .to_string()
                } else {
                    post_token(&http, &endpoint, &[("refresh_token", &secret)])
                        .await
                        .unwrap_err()
                        .to_string()
                };
                let _ = release.send(());
                server.join().unwrap();
                let sent = request
                    .recv_timeout(std::time::Duration::from_secs(1))
                    .unwrap();
                if registration {
                    assert!(sent.contains("GlassWork"));
                } else {
                    assert!(
                        sent.contains(&secret),
                        "authentication request keeps its original fixture"
                    );
                }
                let operation = if registration {
                    "registration"
                } else {
                    "token"
                };
                retain_error_fixture(&format!("{operation}-{variant}"), &secret, &error);
                for body in secret.as_bytes().windows(6) {
                    assert!(
                        !error.contains(std::str::from_utf8(body).unwrap()),
                        "response material escaped the error boundary"
                    );
                }
                assert!(error.contains("400"));
                assert!(error.contains(operation));
                if variant == "known" {
                    assert!(error.contains(code));
                } else {
                    assert!(error.contains("unrecognized OAuth error"));
                }
            }
        }
    }

    #[tokio::test]
    async fn oauth_error_body_wait_is_bounded_without_losing_status() {
        let (endpoint, request, release, server) = error_mock(
            "503 Service Unavailable",
            br#"{"error":"server_error"}"#.to_vec(),
            true,
        );
        let http = reqwest::Client::new();
        let result =
            tokio::time::timeout(Duration::from_secs(3), post_token(&http, &endpoint, &[])).await;
        let _ = release.send(());
        server.join().unwrap();
        assert!(request
            .recv_timeout(std::time::Duration::from_secs(1))
            .is_ok());
        let error = result
            .expect("error-body wait must finish before the mock releases it")
            .unwrap_err()
            .to_string();
        assert!(error.contains("503"));
        assert!(error.contains("token request"));
        assert!(error.contains("unrecognized OAuth error"));
        retain_error_fixture("slow-body", "Nstandalone-synthetic-control", &error);
    }

    #[tokio::test]
    async fn successful_oauth_token_and_registration_responses_are_unchanged() {
        let secret = format!("N{}", uuid::Uuid::new_v4().simple());
        let body = serde_json::json!({"access_token":secret,"expires_in":3600}).to_string();
        let (endpoint, request, release, server) = error_mock("200 OK", body.into_bytes(), false);
        let token = post_token(&reqwest::Client::new(), &endpoint, &[])
            .await
            .unwrap();
        let _ = release.send(());
        server.join().unwrap();
        assert!(request
            .recv_timeout(std::time::Duration::from_secs(1))
            .is_ok());
        assert_eq!(token.access_token, secret);
        let (endpoint, request, release, server) = error_mock(
            "201 Created",
            br#"{"client_id":"standalone-client"}"#.to_vec(),
            false,
        );
        let meta = AuthServerMetadata {
            authorization_endpoint: endpoint.clone(),
            token_endpoint: endpoint.clone(),
            registration_endpoint: Some(endpoint),
            scopes_supported: None,
        };
        let client = register_client(
            &reqwest::Client::new(),
            &meta,
            "http://127.0.0.1:1/callback",
        )
        .await
        .unwrap();
        let _ = release.send(());
        server.join().unwrap();
        assert!(request
            .recv_timeout(std::time::Duration::from_secs(1))
            .is_ok());
        assert_eq!(client, "standalone-client");
    }
}
