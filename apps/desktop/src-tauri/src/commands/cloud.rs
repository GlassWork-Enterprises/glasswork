//! Tauri commands for the GlassWork account. These wrap
//! the hosted account service so the desktop app
//! never has to know about HTTP details — it just calls
//! `cloudSaveToken`, `cloudGetAccount`, etc. via the Tauri bridge.
//!
//! Auth flow:
//!   1. User signs in through GlassWork in a browser.
//!   2. The account service issues a `gw_live_…` API token through the desktop callback.
//!   3. `cloud_save_token` validates the token against `/api/account`, stores
//!      it in the keychain, and marks the account signed in.
//!
//! Once deep links are wired, the paste step gets replaced with an automatic
//! browser-redirect handshake; everything else stays the same.
//!
//! The launch is BYOK and local models only: the Settings entry point is
//! hidden (`PRODUCT_AVAILABILITY.cloudAccountUi`), no stored token is read
//! while [`ACCOUNT_SERVICE_ENABLED`] is false, and the desktop carries no
//! credit purchase or usage-billing commands.

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::storage::settings::{AccountMode, AppSettings, ProviderSettings};
use crate::storage::{keychain, settings as settings_store};

const DEFAULT_CLOUD_API_BASE: &str = "https://api.glasswork.app";
const KEYCHAIN_TOKEN_KEY: &str = "glasswork_cloud_token";

/// Whether this build uses a GlassWork account at all.
///
/// This MIRRORS `PRODUCT_AVAILABILITY.cloudAccountUi` in
/// `apps/desktop/src/lib/productAvailability.ts`, and the ACCOUNT
/// AVAILABILITY LOCK in `tests/contract_locks.rs` keeps the two equal. It has
/// to exist on this side because hiding the sign-in UI did not stop a token
/// that an earlier build saved: the keychain still held it, so a stored
/// `glasswork_pro` default kept routing chats and Grounded Research answers
/// through the account service on credits the app no longer shows. While
/// this is false, [`stored_account_token`] reports no token. Flip both
/// together.
pub(crate) const ACCOUNT_SERVICE_ENABLED: bool = false;

pub(super) fn has_account_token() -> Result<bool, String> {
    if !ACCOUNT_SERVICE_ENABLED {
        return Ok(false);
    }
    keychain::has_api_key(KEYCHAIN_TOKEN_KEY).map_err(|e| e.to_string())
}

/// The saved account token, or `None` when there is none or this build ships
/// without accounts. Every reader of the token goes through here.
pub(crate) fn stored_account_token() -> Result<Option<String>, String> {
    if !ACCOUNT_SERVICE_ENABLED {
        return Ok(None);
    }
    keychain::get_api_key(KEYCHAIN_TOKEN_KEY).map_err(|e| format!("Failed to read keychain: {}", e))
}

// ── Response shapes ────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudAccount {
    pub user_id: String,
    pub email: String,
    pub name: Option<String>,
    pub plan: Option<String>,
    pub plan_source: Option<String>,
    pub primary_organization: Option<CloudOrganization>,
    #[serde(default)]
    pub entitlements: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudOrganization {
    pub id: String,
    pub workos_organization_id: String,
    pub name: String,
    pub plan: String,
    pub plan_source: String,
    pub stripe_customer_id: Option<String>,
    pub membership_status: Option<String>,
    pub role: Option<String>,
    #[serde(default)]
    pub roles: Vec<String>,
}

// ── Helpers ────────────────────────────────────────────────────────

/// Resolve the account-service API base URL. Priority: explicit settings override,
/// then the production default. Trailing slashes are stripped so we can
/// concatenate with leading-slash paths safely.
fn resolve_api_base(settings: &AppSettings) -> String {
    let base = settings
        .cloud_api_base
        .clone()
        .unwrap_or_else(|| DEFAULT_CLOUD_API_BASE.to_string());
    base.trim_end_matches('/').to_string()
}

fn get_token() -> Result<String, String> {
    stored_account_token()?.ok_or_else(|| "Not signed in to GlassWork.".to_string())
}

async fn cloud_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .user_agent(concat!("GlassWork-Desktop/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("HTTP client build: {}", e))
}

// ── Commands ───────────────────────────────────────────────────────

#[tauri::command]
pub async fn router_catalog_fetch(
    app: AppHandle,
    url: Option<String>,
) -> Result<serde_json::Value, String> {
    let settings = settings_store::get_settings(&app)
        .await
        .map_err(|e| format!("Read settings: {}", e))?;
    let default_url = format!("{}/v1/catalog", resolve_api_base(&settings));
    let target = url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(default_url.as_str())
        .to_string();
    let parsed =
        reqwest::Url::parse(&target).map_err(|e| format!("Invalid router catalog URL: {}", e))?;
    let local_http = parsed
        .host_str()
        .is_some_and(|host| matches!(host, "localhost" | "127.0.0.1" | "::1"));
    if parsed.scheme() != "https" && !(parsed.scheme() == "http" && local_http) {
        return Err(
            "Router catalog URL must use https, except localhost development URLs.".to_string(),
        );
    }

    let client = cloud_client().await?;
    let resp = client
        .get(parsed)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| format!("Router catalog request: {}", e))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "Router catalog HTTP {}: {}",
            status.as_u16(),
            extract_error(&text)
        ));
    }
    serde_json::from_str::<serde_json::Value>(&text)
        .map_err(|e| format!("Parse router catalog response: {}", e))
}

/// Persist a GlassWork account API token. Validates by calling `/api/account`
/// first — a bad token fails loudly before we mark the account signed in.
#[tauri::command]
pub async fn cloud_save_token(app: AppHandle, token: String) -> Result<CloudAccount, String> {
    if !ACCOUNT_SERVICE_ENABLED {
        return Err("This GlassWork build has no account sign-in.".to_string());
    }
    let trimmed = token.trim().to_string();
    if trimmed.is_empty() {
        return Err("Token is empty.".to_string());
    }
    if !(trimmed.starts_with("gw_live_") || trimmed.starts_with("gw_test_")) {
        return Err(
            "Expected a GlassWork token starting with `gw_live_` or `gw_test_`.".to_string(),
        );
    }

    let settings = settings_store::get_settings(&app)
        .await
        .map_err(|e| format!("Read settings: {}", e))?;
    let base = resolve_api_base(&settings);

    let client = cloud_client().await?;
    let account = fetch_account_with_token(&client, &base, &trimmed).await?;

    // Valid. Persist the token and flip account mode.
    keychain::set_api_key(KEYCHAIN_TOKEN_KEY, &trimmed)
        .map_err(|e| format!("Save token to keychain: {}", e))?;

    let mut next = settings;
    next.account_mode = AccountMode::Cloud;
    // Point default provider at GlassRouter so new sessions use it
    // automatically. We don't override existing sessions — users who set up
    // a specific provider per session keep that.
    next.default_provider = Some(ProviderSettings {
        provider_type: "glasswork_pro".to_string(),
        model: "glassrouter/auto".to_string(),
        base_url: Some(format!("{}/v1", base)),
    });
    settings_store::save_settings(&app, &next)
        .await
        .map_err(|e| format!("Save settings: {}", e))?;

    Ok(account)
}

/// Clear the stored token and mark the account signed out. Does NOT revoke the
/// token on the server — users can revoke via the account dashboard.
#[tauri::command]
pub async fn cloud_sign_out(app: AppHandle) -> Result<(), String> {
    // A token that is still stored keeps the account signed in, so a failed
    // delete stops here and leaves the account mode as it was.
    keychain::delete_api_key(KEYCHAIN_TOKEN_KEY)
        .map_err(|e| format!("Delete sign-in token: {}", e))?;

    let settings = settings_store::get_settings(&app)
        .await
        .map_err(|e| format!("Read settings: {}", e))?;
    let mut next = settings;
    next.account_mode = AccountMode::Local;
    // If the default provider was the Pro one, clear it so the user picks
    // something else on next session. If they had their own default, leave it.
    if next
        .default_provider
        .as_ref()
        .map(|p| crate::llm::is_managed_provider(&p.provider_type))
        .unwrap_or(false)
    {
        next.default_provider = None;
    }
    settings_store::save_settings(&app, &next)
        .await
        .map_err(|e| format!("Save settings: {}", e))?;

    Ok(())
}

/// Fetch the current account identity for the Settings → Account panel.
#[tauri::command]
pub async fn cloud_get_account(app: AppHandle) -> Result<CloudAccount, String> {
    let token = get_token()?;
    let settings = settings_store::get_settings(&app)
        .await
        .map_err(|e| format!("Read settings: {}", e))?;
    let base = resolve_api_base(&settings);
    let client = cloud_client().await?;
    fetch_account_with_token(&client, &base, &token).await
}

// ── Shared internals ───────────────────────────────────────────────

async fn fetch_account_with_token(
    client: &reqwest::Client,
    api_base: &str,
    token: &str,
) -> Result<CloudAccount, String> {
    let resp = client
        .get(format!("{}/api/account", api_base))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| format!("Account request: {}", e))?;

    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "Account HTTP {}: {}",
            status.as_u16(),
            extract_error(&text)
        ));
    }

    serde_json::from_str::<CloudAccount>(&text)
        .map_err(|e| format!("Parse account response: {}", e))
}

/// Extract a human message from a cloud error JSON body (shape:
/// `{"error":{"message":"..."}}`). Falls back to the raw text.
fn extract_error(raw: &str) -> String {
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(raw) {
        if let Some(msg) = json.get("message").and_then(|m| m.as_str()) {
            return msg.to_string();
        }
        if let Some(msg) = json
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
        {
            return msg.to_string();
        }
    }
    raw.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::settings::AppSettings;

    #[test]
    fn resolve_api_base_uses_default_when_unset() {
        let s = AppSettings::default();
        assert_eq!(resolve_api_base(&s), "https://api.glasswork.app");
    }

    #[test]
    fn resolve_api_base_trims_trailing_slash() {
        let s = AppSettings {
            cloud_api_base: Some("http://localhost:3000/".to_string()),
            ..Default::default()
        };
        assert_eq!(resolve_api_base(&s), "http://localhost:3000");
    }

    #[test]
    fn resolve_api_base_honors_override() {
        let s = AppSettings {
            cloud_api_base: Some("https://staging.glasswork.app".to_string()),
            ..Default::default()
        };
        assert_eq!(resolve_api_base(&s), "https://staging.glasswork.app");
    }

    #[test]
    fn extract_error_parses_standard_shape() {
        let raw = r#"{"error":{"message":"Not signed in."}}"#;
        assert_eq!(extract_error(raw), "Not signed in.");
    }

    #[test]
    fn extract_error_falls_back_to_raw() {
        let raw = "plain text error";
        assert_eq!(extract_error(raw), "plain text error");
    }

    #[test]
    fn extract_error_truncates_very_long_bodies() {
        let raw = "x".repeat(1000);
        let out = extract_error(&raw);
        assert!(out.len() <= 300);
    }
}
