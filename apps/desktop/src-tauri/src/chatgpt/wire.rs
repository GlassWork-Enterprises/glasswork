//! What GlassWork assumes about OpenAI's "Sign in with ChatGPT" preview.
//!
//! Every value and shape that only a real sign-in can confirm is here, so a
//! correction after the proof (`chatgpt::proof`) is one small edit:
//! endpoints, scopes, the sign-in and refresh forms, the tool namespace, the
//! replayed `function_call`, the refused request fields and the error codes.
//! Checked against OpenAI's guide on 2026-12-29:
//! https://developers.openai.com/siwc/token-sharing-open-source

use serde::Deserialize;
use serde_json::{json, Value};

/// The `iss` of every ID token, whatever server answered.
pub(crate) const ISSUER: &str = "https://auth.openai.com";
/// The one place a ChatGPT plan request goes. Also the sign-in's `resource`.
pub(crate) const API_BASE: &str = "https://api.openai.com/v1";

const AUTHORIZE_PATH: &str = "/api/accounts/authorize";
const TOKEN_PATH: &str = "/api/accounts/oauth/token";
const DISCOVERY_PATH: &str = "/.well-known/openid-configuration";
/// Must match exactly. The port may differ between sign-ins.
pub(super) const CALLBACK_PATH: &str = "/auth/callback";

/// Sent as the client id by a device that has none yet. Never saved: the
/// callback carries the id OpenAI issued.
pub(super) const FIRST_CLIENT_ID: &str = "dynamic_agent_client";
const AGENT_NAME: &str = "GlassWork";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// The scope that lets requests count against the person's plan.
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
/// Used only when a token answer carries no `expires_in`.
const ACCESS_TOKEN_SECS: i64 = 3_600;

/// The namespace every GlassWork tool travels in: this route takes function
/// tools only inside one. Tool names inside the app never carry it.
pub(crate) const TOOL_NAMESPACE: &str = "glasswork";

/// Request fields this route refuses. The body lock test reads this list.
#[cfg(test)]
pub(crate) const REFUSED_FIELDS: &[&str] = &[
    "background",
    "conversation",
    "max_output_tokens",
    "max_tool_calls",
    "metadata",
    "moderation",
    "multi_agent",
    "previous_response_id",
    "prompt",
    "prompt_cache_retention",
    "safety_identifier",
    "temperature",
    "top_logprobs",
    "top_p",
    "truncation",
    "user",
];

/// Where the sign-in and the plan's requests go. Only a test builds another.
#[derive(Clone, Debug)]
pub(crate) struct Endpoints {
    pub(super) auth: String,
    pub(crate) api: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            auth: ISSUER.to_string(),
            api: API_BASE.to_string(),
        }
    }
}

impl Endpoints {
    pub(super) fn token(&self) -> String {
        format!("{}{TOKEN_PATH}", self.auth)
    }

    pub(super) fn discovery(&self) -> String {
        format!("{}{DISCOVERY_PATH}", self.auth)
    }

    /// An address OpenAI's discovery document names, taken only when it is on
    /// the sign-in server itself: the revocation address receives the refresh
    /// token, and the key address decides which ID tokens are genuine.
    pub(super) fn on_auth_server(&self, address: &str) -> Option<String> {
        let (named, own) = (
            url::Url::parse(address).ok()?,
            url::Url::parse(&self.auth).ok()?,
        );
        (named.scheme() == own.scheme()
            && named.host_str() == own.host_str()
            && named.port_or_known_default() == own.port_or_known_default()
            && named.username().is_empty()
            && named.password().is_none())
        .then(|| named.to_string())
    }
}

/// The parts of one sign-in attempt that go into the browser's address.
pub(super) struct Authorization<'a> {
    /// The client id an earlier sign-in was issued; `None` the first time.
    pub(super) client_id: Option<&'a str>,
    pub(super) host_id: &'a str,
    pub(super) redirect_uri: &'a str,
    pub(super) state: &'a str,
    pub(super) nonce: &'a str,
    pub(super) challenge: &'a str,
    /// Ask again for a permission the person declined before.
    pub(super) reconsent: bool,
}

pub(super) fn authorize_url(endpoints: &Endpoints, request: &Authorization<'_>) -> String {
    let query = {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", request.client_id.unwrap_or(FIRST_CLIENT_ID))
            .append_pair("redirect_uri", request.redirect_uri)
            .append_pair("scope", SCOPES)
            .append_pair("resource", API_BASE)
            .append_pair("state", request.state)
            .append_pair("nonce", request.nonce)
            .append_pair("code_challenge", request.challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("ext_agent_host_id", request.host_id);
        if request.client_id.is_none() {
            query.append_pair("agent_name_hint", AGENT_NAME);
        }
        if request.reconsent {
            query.append_pair("prompt", "consent");
        }
        query.finish()
    };
    format!("{}{AUTHORIZE_PATH}?{query}", endpoints.auth)
}

pub(super) fn code_form<'a>(
    client_id: &'a str,
    code: &'a str,
    verifier: &'a str,
    redirect_uri: &'a str,
) -> Vec<(&'static str, &'a str)> {
    vec![
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
        ("resource", API_BASE),
    ]
}

/// No `scope`: the guide asks for it to be left out.
pub(super) fn refresh_form<'a>(
    client_id: &'a str,
    refresh_token: &'a str,
) -> Vec<(&'static str, &'a str)> {
    vec![
        ("grant_type", "refresh_token"),
        ("client_id", client_id),
        ("refresh_token", refresh_token),
        ("resource", API_BASE),
    ]
}

pub(super) fn revoke_form<'a>(
    client_id: &'a str,
    refresh_token: &'a str,
) -> Vec<(&'static str, &'a str)> {
    vec![
        ("token", refresh_token),
        ("token_type_hint", "refresh_token"),
        ("client_id", client_id),
    ]
}

/// The answer to a code exchange or a refresh. No `Debug`: it holds tokens.
#[derive(Deserialize)]
pub(super) struct TokenAnswer {
    pub(super) access_token: String,
    #[serde(default)]
    pub(super) refresh_token: Option<String>,
    #[serde(default)]
    pub(super) id_token: Option<String>,
    #[serde(default)]
    token_type: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    scope: Option<String>,
}

impl TokenAnswer {
    /// `None` for anything but a usable bearer token.
    pub(super) fn parse(body: &[u8]) -> Option<Self> {
        let answer: Self = serde_json::from_slice(body).ok()?;
        let bearer = answer
            .token_type
            .as_deref()
            .is_none_or(|kind| kind.eq_ignore_ascii_case("bearer"));
        (bearer && !answer.access_token.trim().is_empty()).then_some(answer)
    }

    pub(super) fn expires_at(&self, now: i64) -> i64 {
        now.saturating_add(self.expires_in.unwrap_or(ACCESS_TOKEN_SECS))
    }

    /// Whether plan use was granted; `None` when the answer names no scopes.
    pub(super) fn plan_granted(&self) -> Option<bool> {
        self.scope
            .as_deref()
            .map(|scopes| scopes.split_whitespace().any(|scope| scope == PLAN_SCOPE))
    }
}

/// The refresh token can never work again: only a new sign-in helps.
const ENDED_CODES: &[&str] = &[
    "invalid_grant",
    "invalid_refresh_token",
    "token_expired",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
];
const OTHER_AUTH_CODES: &[&str] = &[
    "access_denied",
    "invalid_client",
    "invalid_request",
    "invalid_scope",
    "invalid_target",
    "login_required",
    "server_error",
    "temporarily_unavailable",
    "unauthorized_client",
    "unsupported_grant_type",
];
const UNKNOWN_AUTH_CODE: &str = "unrecognized error";

pub(super) fn ends_the_sign_in(code: &str) -> bool {
    ENDED_CODES.contains(&code)
}

/// One of OpenAI's documented sign-in codes, or a fixed word. Never text
/// from the answer: it may echo a code or a token.
pub(super) fn known_auth_code(code: &str) -> &'static str {
    ENDED_CODES
        .iter()
        .chain(OTHER_AUTH_CODES)
        .copied()
        .find(|known| *known == code)
        .unwrap_or(UNKNOWN_AUTH_CODE)
}

/// The code of a refused token request: `{"error":"…"}` or
/// `{"error":{"code":"…"}}`.
pub(super) fn auth_error_code(body: &[u8]) -> &'static str {
    let body: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let error = &body["error"];
    error
        .as_str()
        .or_else(|| error["code"].as_str())
        .or_else(|| error["type"].as_str())
        .map_or(UNKNOWN_AUTH_CODE, known_auth_code)
}

/// Turn the Responses body the OpenAI key route sends into the one this
/// route takes: no output cap, every function tool inside [`TOOL_NAMESPACE`],
/// and each replayed `function_call` naming the namespace it came from.
pub(crate) fn plan_body(mut body: Value) -> Value {
    let Some(fields) = body.as_object_mut() else {
        return body;
    };
    fields.remove("max_output_tokens");
    if let Some(Value::Array(tools)) = fields.remove("tools") {
        if !tools.is_empty() {
            fields.insert(
                "tools".to_string(),
                json!([{
                    "type": "namespace",
                    "name": TOOL_NAMESPACE,
                    "description": "Tools GlassWork runs on this computer for the person you are helping.",
                    "tools": tools,
                }]),
            );
        }
    }
    if let Some(input) = fields.get_mut("input").and_then(Value::as_array_mut) {
        for item in input {
            if item["type"] == "function_call" {
                item["namespace"] = json!(TOOL_NAMESPACE);
            }
        }
    }
    body
}

/// One model of the person's plan: its `slug` goes into requests, its
/// `display_name` into the picker.
#[derive(Clone, Debug, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanModel {
    pub(crate) slug: String,
    pub(crate) display_name: String,
}

/// The models to offer from a `GET /v1/models` answer, in OpenAI's order;
/// `None` when the answer has no model list.
pub(super) fn listed_models(body: &[u8]) -> Option<Vec<PlanModel>> {
    let body: Value = serde_json::from_slice(body).ok()?;
    Some(
        body["models"]
            .as_array()?
            .iter()
            .filter(|model| model["visibility"] == "list")
            .filter_map(|model| {
                let slug = model["slug"].as_str().filter(|slug| !slug.is_empty())?;
                Some(PlanModel {
                    slug: slug.to_string(),
                    display_name: model["display_name"]
                        .as_str()
                        .filter(|name| !name.is_empty())
                        .unwrap_or(slug)
                        .to_string(),
                })
            })
            .collect(),
    )
}

/// OpenAI's id for a request, kept for a report to OpenAI.
pub(crate) fn request_id(headers: &reqwest::header::HeaderMap) -> Option<String> {
    headers
        .get("x-request-id")?
        .to_str()
        .ok()
        .filter(|id| {
            (1..=100).contains(&id.len())
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        })
        .map(str::to_string)
}
