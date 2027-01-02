mod anthropic;
pub(crate) mod budgeted;
pub mod key_check;
pub mod local_embeddings;
pub mod native_embeddings;
mod ollama;
pub mod openai_compat;
pub mod openai_responses;
#[cfg(test)]
mod provider_contract_tests;
pub mod providers;
pub mod redact;
pub(crate) mod request_tokens;
mod spending_tariff;
mod sse;
mod tool_schema;
mod traits;
mod transport_error;

/// One owner for the Ollama endpoint: the chat adapter, the runtime
/// status/pull commands, and the local embedding client all resolve
/// through this so `OLLAMA_HOST` cannot split them across two servers.
pub use ollama::ollama_base_url;

#[cfg(test)]
pub(crate) use tool_schema::untyped_nodes;
pub(crate) use traits::ModelInfo;
#[cfg(test)]
pub use traits::ToolCallFunction;
pub use traits::{
    is_managed_provider, ChatClient, ChatResponse, ImageContent, Message, MessageRole,
    ModelFallback, ModelTarget, StreamDelta, ToolCall, ToolDefinition, Usage,
};

use std::collections::HashMap;

use serde_json::Value;

/// Parse a tool call's arguments. Providers return arguments as a JSON
/// object, as unparseable text (kept as a string for the tool's error
/// path), or double-encoded — a JSON string whose CONTENTS are the JSON
/// object. Unwrap that one level, or `.get("param")` returns None forever
/// and the tool fails every retry identically.
pub(crate) fn parse_tool_arguments(raw: &str) -> serde_json::Value {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(serde_json::Value::String(inner)) => {
            match serde_json::from_str::<serde_json::Value>(&inner) {
                Ok(object @ serde_json::Value::Object(_)) => object,
                _ => serde_json::Value::String(inner),
            }
        }
        Ok(value) => value,
        Err(_) => serde_json::Value::String(raw.to_string()),
    }
}

/// A provider stopped before producing a usable final turn. Keep any draft
/// separately, so ordinary diagnostics never log assistant text and the host
/// can retain a labelled handoff without running tools or replaying the turn.
#[derive(Debug, thiserror::Error)]
#[error("{reason}")]
pub(crate) struct IncompleteReply {
    reason: String,
    pub(crate) partial: String,
}

impl IncompleteReply {
    /// Keep a displayed draft on a transport failure. Before any answer
    /// arrived the normal bounded transport recovery still applies.
    fn stream_read_error(
        provider: &str,
        detail: String,
        partial: &mut String,
    ) -> Box<dyn std::error::Error + Send + Sync> {
        if partial.is_empty() {
            detail.into()
        } else {
            Self::new(provider, &detail, std::mem::take(partial)).into()
        }
    }

    fn new(provider: &str, reason: &str, partial: String) -> Self {
        Self {
            reason: format!("{provider} response incomplete: {reason}."),
            partial,
        }
    }
}

/// Provider terminal decisions and the run's spending boundary also apply to
/// alternate-model retries by standalone callers such as history compaction.
pub(crate) fn blocks_model_fallback(error: &(dyn std::error::Error + 'static)) -> bool {
    error.is::<IncompleteReply>()
        || error.is::<crate::chatgpt::LimitReached>()
        || error.is::<openai_compat::ProviderRetryStopped>()
        || error.is::<crate::spending::SpendingDenied>()
}

/// Extract a human-readable message from a provider error body. Most
/// providers use {"error":{"message":"..."}}; Google wraps it in an array.
/// An account-action error keeps its code as a leading `code:` marker so the
/// host's text check ([`is_permanent_billing_error`]) reaches the same answer
/// as the structured one. Falls back to the raw text; the active credential
/// never survives either way.
fn extract_error_message(raw: &str, api_key: Option<&str>) -> String {
    let extracted = match parse_structured(raw) {
        Some(body) => {
            let message = error_message(&body);
            match account_action_code(&body) {
                Some(code) => format!(
                    "{code}: {}",
                    message.unwrap_or("The provider account is out of credit.")
                ),
                None => normalize_provider_error_message(message.unwrap_or(raw), api_key),
            }
        }
        None => normalize_provider_error_message(raw, api_key),
    };
    redact::scrub_key(&extracted, api_key)
}

/// GlassWork's lead for an explicit zero quota allocation. The provider's
/// decisive `limit: 0` line can fall past the bounded detail, so the host's
/// text check ([`is_permanent_billing_error`]) classifies on this marker. The
/// action to take belongs to the stop reason that carries the detail.
const ZERO_QUOTA_MARKER: &str = "The provider quota limit is zero.";

fn normalize_provider_error_message(message: &str, api_key: Option<&str>) -> String {
    if names_zero_quota_limit(message) {
        return format!(
            "{ZERO_QUOTA_MARKER} Provider detail: {}",
            redact::bounded(message, api_key, 600)
        );
    }
    if is_transient_provider_overload(message) {
        return "The selected model is temporarily unavailable because the provider is overloaded. GlassWork retried the request; try again in a moment or choose another model.".to_string();
    }
    if message.contains("RESOURCE_EXHAUSTED") || message.contains("exceeded your current quota") {
        // Generic exhaustion does not identify an account tier, balance,
        // or reset time. Retain the provider's actual reason/retry hint,
        // scrubbed and bounded, and leave retry policy alone.
        const MAX_QUOTA_DETAIL_CHARS: usize = 600;
        let detail = redact::bounded(message, api_key, MAX_QUOTA_DETAIL_CHARS);
        return format!(
            "Provider quota or rate limit reached. Check the provider's quota and usage limits. Provider detail: {detail}"
        );
    }
    message.to_string()
}

pub fn is_transient_provider_overload(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("temporarily unavailable")
        || lower.contains("currently unavailable")
        || lower.contains("unavailable")
        || lower.contains("high demand")
        || lower.contains("overloaded")
        || lower.contains("try again later")
}

/// Structured error codes meaning the provider account must change — fund
/// it, raise a spend limit — before ANY retry can succeed: OpenAI's
/// `insufficient_quota` (HTTP 429) and spend/usage limits, Moonshot/Kimi's
/// `exceeded_current_quota_error` (HTTP 429), Anthropic's `billing_error`
/// (HTTP 402) and tier spend cap `enforced_spend_limit_reached` (HTTP 429),
/// OpenRouter's spent key, workspace or guardrail budget (HTTP 403),
/// GlassRouter's `insufficient_credits`. [`account_action_code`] says
/// which field carries each.
const ACCOUNT_ACTION_CODES: &[&str] = &[
    "insufficient_quota",
    "credit_balance_exhausted",
    "organization_spend_limit_exceeded",
    "project_spend_limit_exceeded",
    "organization_usage_limit_exceeded",
    "exceeded_current_quota_error",
    "billing_error",
    "enforced_spend_limit_reached",
    "openrouter_key_limit",
    "openrouter_workspace_budget",
    "openrouter_guardrail_budget",
    "insufficient_credits",
    "insufficient_balance",
];

/// Natural-language phrases for providers that report an unfunded account
/// under a generic code or none: DeepSeek's HTTP 402 "Insufficient Balance"
/// (code `invalid_request_error`), Anthropic's HTTP 400 "Your credit balance
/// is too low" and "You have reached your specified (workspace) API usage
/// limits" for a spend limit the user set (both `invalid_request_error`),
/// Moonshot's "账户余额不足" (account balance insufficient), HTTP status
/// text. Phrases only: a code-like token quoted in prose ("Example
/// insufficient_quota error") never classifies.
const ACCOUNT_ACTION_PHRASES: &[&str] = &[
    "insufficient balance",
    "insufficient credits",
    "insufficient quota",
    "credit balance is too low",
    "reached your specified api usage limits",
    "reached your specified workspace api usage limits",
    "余额不足",
    "billing hard limit",
    "payment required",
];

/// Why a provider refused a request outright. No retry can succeed until
/// the user acts, and each cause asks for a different action, so the stop
/// copy names it (`openai_compat::RequestSurface::refusal_reason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProviderRefusal {
    /// Out of credit or quota, or over a spend limit: add credit or check
    /// billing at the provider.
    Billing,
    /// The provider did not accept the API key.
    InvalidKey,
    /// The provider refused the key this request: its model, feature or
    /// region, or the provider's own policy. The provider's reason leads the
    /// stop copy.
    Permission,
}

impl ProviderRefusal {
    /// Billing decides first, whatever the status: OpenAI sends
    /// `insufficient_quota` and Anthropic its tier spend cap as a 429,
    /// Anthropic a spend limit the user set as a 400, OpenRouter a spent
    /// budget as a 403. HTTP 402 Payment Required is billing
    /// whatever its body says (OpenRouter, Anthropic, DeepSeek). Google
    /// reports a bad key as a 400 whose details name `API_KEY_INVALID`.
    pub(crate) fn classify(status: reqwest::StatusCode, body: &str) -> Option<Self> {
        use reqwest::StatusCode;
        if status == StatusCode::PAYMENT_REQUIRED || is_permanent_billing_error(body) {
            Some(Self::Billing)
        } else if status == StatusCode::UNAUTHORIZED || names_invalid_api_key(body) {
            Some(Self::InvalidKey)
        } else if status == StatusCode::FORBIDDEN {
            Some(Self::Permission)
        } else {
            None
        }
    }
}

/// Google's bad-key reason, carried in the error's `details`.
fn names_invalid_api_key(body: &str) -> bool {
    parse_structured(body).is_some_and(|body| {
        error_envelope(&body)
            .get("details")
            .and_then(Value::as_array)
            .is_some_and(|details| {
                details.iter().any(|detail| {
                    detail.get("reason").and_then(Value::as_str) == Some("API_KEY_INVALID")
                })
            })
    })
}

/// A provider error's code: a non-blank `code`, else `type`. Nullable or
/// blank codes must not hide a typed error; a real code takes precedence.
pub(super) fn provider_error_code(event: &Value) -> Option<&str> {
    let error = error_envelope(event);
    let field = |name| {
        error
            .get(name)
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
    };
    field("code").or_else(|| field("type"))
}

/// The account-action code a provider error carries, if any: its own code
/// ([`provider_error_code`]), Anthropic's `details.error_code` (the tier
/// spend cap rides a `rate_limit_error`), or OpenRouter's
/// `metadata.limit_source` (a spent budget rides a numeric 403 code).
fn account_action_code(event: &Value) -> Option<&str> {
    let error = error_envelope(event);
    [
        provider_error_code(event),
        error.pointer("/details/error_code").and_then(Value::as_str),
        error
            .pointer("/metadata/limit_source")
            .and_then(Value::as_str),
    ]
    .into_iter()
    .flatten()
    .find(|code| ACCOUNT_ACTION_CODES.contains(code))
}

/// The error object of a body or stream event: Google's array form, the
/// usual `{"error":{…}}`, or the event itself.
fn error_envelope(value: &Value) -> &Value {
    let value = value
        .as_array()
        .and_then(|items| items.iter().find(|item| item.get("error").is_some()))
        .unwrap_or(value);
    value
        .get("error")
        .filter(|error| error.is_object())
        .unwrap_or(value)
}

/// The human-readable text of a parsed error body: its `message`, else the
/// `detail` string FastAPI-style providers send instead (Mistral's
/// `{"detail":"Invalid API Key"}` otherwise reached the user as raw JSON).
fn error_message(body: &Value) -> Option<&str> {
    let error = error_envelope(body);
    ["message", "detail"]
        .into_iter()
        .find_map(|field| error.get(field).and_then(Value::as_str))
}

fn parse_structured(text: &str) -> Option<Value> {
    serde_json::from_str::<Value>(text)
        .ok()
        .filter(|value| value.is_object() || value.is_array())
}

fn names_account_action_phrase(text: &str) -> bool {
    let lower = text.to_lowercase();
    ACCOUNT_ACTION_PHRASES
        .iter()
        .any(|phrase| lower.contains(phrase))
        || names_zero_quota_limit(text)
}

/// An explicit zero allocation cannot recover after a rate-limit wait.
/// Require the quota metric's own limit, not its current usage or a generic
/// RESOURCE_EXHAUSTED message; nonzero consumed allocations stay retryable.
fn names_zero_quota_limit(text: &str) -> bool {
    text.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        let Some((_, metric)) = lower.split_once("quota exceeded for metric:") else {
            return false;
        };
        metric.split(',').skip(1).any(|field| {
            field
                .trim()
                .strip_prefix("limit:")
                .is_some_and(|limit| limit.trim() == "0")
        })
    })
}

/// The one classifier for a parsed provider error (HTTP body or stream
/// event): an account-action code decides first — a real `code` outranks
/// `type` — and otherwise only a documented phrase in the error object can.
pub(super) fn requires_account_action(event: &Value) -> bool {
    account_action_code(event).is_some()
        || names_account_action_phrase(&error_envelope(event).to_string())
}

/// Permanent account/billing failures: retrying cannot succeed until the
/// user funds the account, so retry loops must fail fast and the run must
/// end with a message naming the provider account. Distinct from
/// [`is_transient_provider_overload`] (retry) and from per-minute rate limits
/// (retry with backoff).
///
/// Accepts a raw provider body, which [`requires_account_action`] classifies,
/// or an extracted error string. There GlassWork's own words count only as
/// the two markers [`extract_error_message`] writes: an account code's
/// leading `code:` and [`ZERO_QUOTA_MARKER`] — so the host's text check and
/// the adapters' structured check give one answer per body.
pub fn is_permanent_billing_error(text: &str) -> bool {
    if let Some(body) = parse_structured(text) {
        return requires_account_action(&body);
    }
    let lower = text.to_lowercase();
    ACCOUNT_ACTION_CODES
        .iter()
        .any(|code| lower.contains(&format!("{code}:")))
        || text.contains(ZERO_QUOTA_MARKER)
        || names_account_action_phrase(text)
}

/// A single request larger than the provider's per-minute (or per-request)
/// token ceiling: waiting cannot fix it, and resending the identical payload
/// is guaranteed to fail again. Distinct from a transient rolling-window
/// exhaustion (Requested <= Limit, e.g. "Limit 30000, Used 29500,
/// Requested 800"), which stays retryable with backoff. The caller's repair
/// path shrinks the payload instead of retrying it verbatim.
pub fn is_oversized_request_error(message: &str) -> bool {
    let lower = message.to_lowercase();
    let rate_wording = lower.contains("tokens per min")
        || lower.contains("tokens per minute")
        || lower.contains("request too large");
    if !rate_wording {
        return false;
    }
    match parse_rate_limit_numbers(&lower) {
        (Some(limit), Some(requested)) => requested > limit,
        // "Request too large" wording without parseable numbers still names
        // the payload itself as the problem.
        _ => lower.contains("request too large"),
    }
}

/// The "Limit N ... Requested M" numbers OpenAI-style rate-limit bodies
/// carry, as (limit, requested). Each keyword only counts when a number
/// follows directly (after spaces/colons) — "for limit gpt-5.5-long-context"
/// must not parse the 5 out of the model name.
pub fn parse_rate_limit_numbers(message: &str) -> (Option<u64>, Option<u64>) {
    let lower = message.to_lowercase();
    (
        number_directly_after(&lower, "limit"),
        number_directly_after(&lower, "requested"),
    )
}

fn number_directly_after(lower: &str, keyword: &str) -> Option<u64> {
    let mut search_from = 0;
    while let Some(pos) = lower[search_from..].find(keyword) {
        let after = search_from + pos + keyword.len();
        let rest = lower[after..].trim_start_matches(|c: char| c == ':' || c.is_whitespace());
        let digits: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == ',')
            .filter(|c| c.is_ascii_digit())
            .collect();
        if !digits.is_empty() {
            return digits.parse().ok();
        }
        search_from = after;
    }
    None
}

/// Models the catalog says to try on the same key when this one is overloaded.
fn transient_fallback_models(provider: &str, model: &str) -> Vec<String> {
    crate::model_catalog::model_facts(provider, model)
        .map(|facts| facts.fallback_model_ids)
        .unwrap_or_default()
}

fn messages_have_images(messages: &[Message]) -> bool {
    messages
        .iter()
        .any(|m| m.images.as_deref().is_some_and(|images| !images.is_empty()))
}

/// Cache of live vision-capability lookups keyed by "provider/model".
/// `Some(bool)` when the provider reported modalities; `None` when it did
/// not say (or the fetch failed) — treated like an unknown model.
type VisionCache = tokio::sync::Mutex<HashMap<String, Option<bool>>>;

/// Consult (and populate) the vision cache. On a miss, run `fetch` once and
/// cache every model it returns; the queried model caches `None` when the
/// fetch fails or omits it, so a chat is never blocked on a failed models
/// fetch and never refetches for the same model.
async fn cached_vision_lookup<F, Fut>(
    cache: &VisionCache,
    provider: &str,
    model: &str,
    fetch: F,
) -> Option<bool>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<
        Output = Result<HashMap<String, Option<bool>>, Box<dyn std::error::Error + Send + Sync>>,
    >,
{
    let key = format!("{provider}/{model}");
    let mut cache = cache.lock().await;
    if let Some(cached) = cache.get(&key) {
        return *cached;
    }

    let fetched = fetch().await.unwrap_or_else(|error| {
        tracing::warn!(provider, model, %error, "vision-capability lookup failed");
        HashMap::new()
    });
    for (id, supports_vision) in fetched {
        cache.insert(format!("{provider}/{id}"), supports_vision);
    }

    let result = cache.get(&key).copied().unwrap_or(None);
    cache.insert(key, result);
    result
}

/// When the catalog says the model cannot see images (`Some(false)`), drop
/// them and annotate each affected message so the model knows something was
/// omitted. `Some(true)` and `None` (unknown model) pass through untouched.
fn strip_images_if_unsupported(
    messages: Vec<Message>,
    supported: Option<bool>,
    model: &str,
) -> Vec<Message> {
    if supported != Some(false) {
        return messages;
    }
    messages
        .into_iter()
        .map(|mut message| {
            if let Some(images) = message.images.take() {
                if !images.is_empty() {
                    message.content.push_str(&format!(
                        "\n[{} image(s) omitted: model {} does not support vision]",
                        images.len(),
                        model
                    ));
                }
            }
            message
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::providers::known_supports_vision;
    use super::{
        cached_vision_lookup, extract_error_message, openai_request_surface,
        strip_images_if_unsupported, transient_fallback_models, ImageContent, Message,
        OpenAiRequestSurface,
    };
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn png_image() -> ImageContent {
        ImageContent {
            media_type: "image/png".to_string(),
            data: "aGVsbG8=".to_string(),
        }
    }

    #[test]
    fn openai_request_surface_is_provider_and_model_bounded() {
        assert_eq!(
            openai_request_surface("openai", "gpt-6-astra"),
            OpenAiRequestSurface::Responses
        );
        assert_eq!(
            openai_request_surface("openai", "gpt-5.6-sol"),
            OpenAiRequestSurface::Responses
        );
        assert_eq!(
            openai_request_surface("openai", "gpt-6-sol"),
            OpenAiRequestSurface::Responses
        );
        assert_eq!(
            openai_request_surface("openai", "gpt-5.5"),
            OpenAiRequestSurface::Responses
        );
        assert_eq!(
            openai_request_surface("openai", "gpt-4o"),
            OpenAiRequestSurface::ChatCompletions
        );
        for provider in ["azure", "custom", "openrouter", "together"] {
            assert_eq!(
                openai_request_surface(provider, "gpt-6-astra"),
                OpenAiRequestSurface::ChatCompletions,
                "{provider} must not inherit OpenAI-only routing"
            );
        }
    }

    #[tokio::test]
    async fn run_managers_keep_vision_discoveries_local() {
        let manager = super::LlmManager::new();
        manager
            .vision_cache
            .lock()
            .await
            .insert("custom/model".into(), Some(false));
        let first = manager.clone_for_run();
        assert!(first.vision_cache.lock().await.is_empty());
        first
            .vision_cache
            .lock()
            .await
            .insert("custom/model".into(), Some(true));
        assert_eq!(
            first.clone().vision_cache.lock().await.get("custom/model"),
            Some(&Some(true))
        );
        assert_eq!(
            manager.vision_cache.lock().await.get("custom/model"),
            Some(&Some(false))
        );
        assert!(manager.clone_for_run().vision_cache.lock().await.is_empty());
    }

    /// A real local HTTP/1.1 server keeps sockets alive so this test can count
    /// handshakes instead of relying on a timing threshold or provider access.
    #[tokio::test]
    async fn run_managers_reuse_connections_with_current_request_credentials() {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel();
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let mut connections = 0;
            let mut handlers = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    accepted = listener.accept() => {
                        let (socket, _) = accepted.unwrap();
                        connections += 1;
                        let requests_tx = requests_tx.clone();
                        handlers.spawn(async move {
                            let mut reader = BufReader::new(socket);
                            loop {
                                let mut request = String::new();
                                let mut content_length = 0;
                                loop {
                                    let mut line = String::new();
                                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                                        return;
                                    }
                                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                                        content_length = value.trim().parse::<usize>().unwrap();
                                    }
                                    request.push_str(&line);
                                    if line == "\r\n" {
                                        break;
                                    }
                                }
                                let mut body = vec![0; content_length];
                                if reader.read_exact(&mut body).await.is_err() {
                                    return;
                                }
                                request.push_str(&String::from_utf8(body).unwrap());
                                requests_tx.send(request).unwrap();
                                let body = r#"{"model":"test-model","choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#;
                                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                                if reader.get_mut().write_all(response.as_bytes()).await.is_err() {
                                    return;
                                }
                            }
                        });
                    }
                }
            }
            handlers.shutdown().await;
            connections
        });
        let manager = super::LlmManager::new();
        for (key, model) in [("first-key", "first-model"), ("second-key", "second-model")] {
            let run = manager.clone_for_run();
            let response = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                run.chat(
                    "custom",
                    model,
                    Some(key),
                    Some(&base_url),
                    vec![Message::user("hello")],
                    None,
                ),
            )
            .await
            .expect("local request timed out")
            .expect("local request failed");
            assert_eq!(response.content, "ok");
            let request = requests_rx.recv().await.unwrap();
            assert!(
                request.contains(&format!("authorization: Bearer {key}\r\n")),
                "{request}"
            );
            let body: serde_json::Value =
                serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            assert_eq!(body["model"], model);
        }
        // A changed endpoint must also take effect on the next run.
        let alternate_response = super::test_http::response("200 OK", &[("Content-Type", "application/json")],
            br#"{"model":"other-model","choices":[{"message":{"role":"assistant","content":"other endpoint"},"finish_reason":"stop"}]}"#);
        let (alternate, alternate_requests) = super::test_http::serve(vec![alternate_response]);
        let response = manager
            .clone_for_run()
            .chat(
                "custom",
                "other-model",
                Some("other-key"),
                Some(&format!("http://{alternate}/v1")),
                vec![Message::user("hello")],
                None,
            )
            .await
            .unwrap();
        assert_eq!(response.content, "other endpoint");
        assert!(alternate_requests
            .recv()
            .unwrap()
            .contains("authorization: Bearer other-key\r\n"));
        stop_tx.send(()).unwrap();
        assert_eq!(
            server.await.unwrap(),
            1,
            "two successive runs should share one live connection"
        );
    }

    #[tokio::test]
    async fn gpt_6_responses_tool_round_trip_preserves_call_id_and_reasoning_state() {
        use super::traits::ToolDefinition;

        let first_response = super::test_http::response(
            "200 OK",
            &[("Content-Type", "application/json")],
            br#"{
                "id":"resp_tool",
                "model":"gpt-6-astra",
                "status":"completed",
                "output":[
                    {
                        "id":"rs_tool",
                        "type":"reasoning",
                        "encrypted_content":"encrypted-tool-state",
                        "summary":[]
                    },
                    {
                        "id":"fc_tool",
                        "type":"function_call",
                        "call_id":"call_weather_1",
                        "name":"get_weather",
                        "arguments":"{\"city\":\"New York\"}",
                        "status":"completed"
                    }
                ]
            }"#,
        );
        let final_response = super::test_http::response(
            "200 OK",
            &[("Content-Type", "application/json")],
            br#"{
                "id":"resp_final",
                "model":"gpt-6-astra",
                "status":"completed",
                "output":[{
                    "id":"msg_final",
                    "type":"message",
                    "role":"assistant",
                    "status":"completed",
                    "content":[{"type":"output_text","text":"It is 72 F."}]
                }]
            }"#,
        );
        let (address, requests) = super::test_http::serve(vec![first_response, final_response]);
        let base_url = format!("http://{address}/v1");
        let manager = super::LlmManager::new();
        let tool = ToolDefinition {
            name: "get_weather".to_string(),
            description: "Get the weather for a city".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {"city": {"type": "string"}},
                "required": ["city"],
                "additionalProperties": false
            }),
        };

        let first = manager
            .chat(
                "openai",
                "gpt-6-astra",
                Some("test-key"),
                Some(&base_url),
                vec![Message::user("What is the weather in New York?")],
                Some(std::slice::from_ref(&tool)),
            )
            .await
            .expect("first Responses request should succeed");
        let tool_calls = first.tool_calls.clone().expect("tool call response");
        assert_eq!(tool_calls.len(), 1);
        assert_eq!(tool_calls[0].id, "call_weather_1");
        let reasoning_details = first
            .reasoning_details
            .clone()
            .expect("encrypted reasoning continuation state");

        let second = manager
            .chat(
                "openai",
                "gpt-6-astra",
                Some("test-key"),
                Some(&base_url),
                vec![
                    Message::user("What is the weather in New York?"),
                    Message::assistant_with_tool_calls("", tool_calls)
                        .with_reasoning_details(reasoning_details),
                    Message::tool_result("call_weather_1", r#"{"temperature":72,"unit":"F"}"#),
                ],
                Some(std::slice::from_ref(&tool)),
            )
            .await
            .expect("tool-result continuation should succeed");
        assert_eq!(second.content, "It is 72 F.");

        let first_request = requests.recv().unwrap();
        assert!(first_request.starts_with("POST /v1/responses HTTP/1.1"));
        let first_body: serde_json::Value =
            serde_json::from_str(first_request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(first_body["model"], "gpt-6-astra");
        assert_eq!(first_body["store"], false);
        assert_eq!(first_body["stream"], false);

        let second_request = requests.recv().unwrap();
        assert!(second_request.starts_with("POST /v1/responses HTTP/1.1"));
        let second_body: serde_json::Value =
            serde_json::from_str(second_request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(second_body["store"], false);
        assert_eq!(second_body["stream"], false);
        let input = second_body["input"].as_array().unwrap();
        assert!(input.iter().any(|item| {
            item["type"] == "reasoning" && item["encrypted_content"] == "encrypted-tool-state"
        }));
        assert!(input.iter().any(|item| {
            item["type"] == "function_call" && item["call_id"] == "call_weather_1"
        }));
        assert!(input.iter().any(|item| {
            item["type"] == "function_call_output"
                && item["call_id"] == "call_weather_1"
                && item["output"] == r#"{"temperature":72,"unit":"F"}"#
        }));
    }

    #[tokio::test]
    async fn streaming_gpt_6_uses_responses_endpoint() {
        use super::traits::{ChatClient, ModelTarget, StreamDelta};

        let response = super::test_http::response(
            "200 OK",
            &[("Content-Type", "text/event-stream")],
            br#"data: {"type":"response.output_text.delta","delta":"streamed"}

data: {"type":"response.completed","response":{"id":"resp_stream","model":"gpt-6-astra","status":"completed","output":[]}}

"#,
        );
        let (address, requests) = super::test_http::serve(vec![response]);
        let base_url = format!("http://{address}/v1");
        let mut deltas = Vec::new();
        let mut on_delta = |delta: StreamDelta<'_>| {
            if let StreamDelta::Answer(text) = delta {
                deltas.push(text.to_string());
            }
        };

        let result = super::LlmManager::new()
            .chat_streamed(
                ModelTarget::new("openai", "gpt-6-astra", Some("test-key"), Some(&base_url)),
                vec![Message::user("stream")],
                None,
                &mut on_delta,
            )
            .await
            .expect("streaming Responses request should succeed");

        assert_eq!(result.content, "streamed");
        assert_eq!(deltas, vec!["streamed"]);
        let request = requests.recv().unwrap();
        assert!(request.starts_with("POST /v1/responses HTTP/1.1"));
        let body: serde_json::Value =
            serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body["stream"], true);
        assert_eq!(body["store"], false);
    }

    /// Each wire API has its own place for the level, and a level the model
    /// does not take must not reach the provider at all.
    #[tokio::test]
    async fn the_chosen_effort_reaches_each_provider_in_its_own_field() {
        use super::traits::{ChatClient, ModelTarget};
        use crate::model_catalog::ReasoningEffort::{self, High, Max, Minimal};
        use serde_json::{json, Value};

        async fn body(provider: &str, model: &str, effort: Option<ReasoningEffort>) -> Value {
            let refused = super::test_http::response(
                "400 Bad Request",
                &[("Content-Type", "application/json")],
                br#"{"error":{"message":"captured"}}"#,
            );
            let (address, requests) = super::test_http::serve(vec![refused]);
            let base_url = format!("http://{address}");
            let target = ModelTarget::new(provider, model, Some("test-key"), Some(&base_url));
            let result = super::LlmManager::new()
                .chat_streamed(
                    target.with_effort(effort),
                    vec![Message::user("hi")],
                    None,
                    &mut |_| {},
                )
                .await;
            assert!(result.is_err());
            let request = requests.recv().unwrap();
            serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
        }

        let claude = body("anthropic", "claude-opus-5-6", Some(Max)).await;
        assert_eq!(claude["output_config"], json!({ "effort": "max" }));
        assert_eq!(claude["max_tokens"], 65_536);
        let gpt = body("openai", "gpt-5.6-sol", Some(High)).await;
        assert_eq!(gpt["reasoning"]["effort"], "high");
        assert_eq!(gpt["max_output_tokens"], 32_768);
        let routed = body("openrouter", "openai/gpt-5.6-sol", Some(High)).await;
        assert_eq!(routed["reasoning_effort"], "high");

        // No choice, a level the model refuses, a model that takes none, and
        // a custom endpoint all send what they sent before.
        for (provider, model, effort) in [
            ("anthropic", "claude-opus-5-6", None),
            ("anthropic", "claude-opus-5-6", Some(Minimal)),
            ("anthropic", "claude-haiku-4-5", Some(High)),
            ("openai", "gpt-4o", Some(High)),
            ("custom", "gpt-5.6-sol", Some(High)),
        ] {
            let sent = body(provider, model, effort).await;
            assert!(sent.get("output_config").is_none(), "{provider}/{model}");
            assert!(sent.get("reasoning_effort").is_none(), "{provider}/{model}");
        }
        let gpt = body("openai", "gpt-5.5", None).await;
        assert_eq!(gpt["reasoning"]["effort"], "medium");
    }

    #[tokio::test]
    async fn supported_legacy_openai_model_stays_on_chat_completions() {
        let response = super::test_http::response(
            "200 OK",
            &[("Content-Type", "application/json")],
            br#"{
                "model":"gpt-4o",
                "choices":[{
                    "message":{"role":"assistant","content":"legacy route"},
                    "finish_reason":"stop"
                }]
            }"#,
        );
        let (address, requests) = super::test_http::serve(vec![response]);
        let base_url = format!("http://{address}/v1");

        let result = super::LlmManager::new()
            .chat(
                "openai",
                "gpt-4o",
                Some("test-key"),
                Some(&base_url),
                vec![Message::user("legacy")],
                None,
            )
            .await
            .expect("legacy Chat Completions request should succeed");

        assert_eq!(result.content, "legacy route");
        let request = requests.recv().unwrap();
        assert!(request.starts_with("POST /v1/chat/completions HTTP/1.1"));
    }

    #[test]
    fn known_supports_vision_uses_catalog() {
        assert_eq!(
            known_supports_vision("anthropic", "claude-sonnet-4-5-20250929"),
            Some(true)
        );
        assert_eq!(
            known_supports_vision("google", "gemini-3.7-flash"),
            Some(true)
        );
        assert_eq!(
            known_supports_vision("groq", "llama-3.3-70b-versatile"),
            Some(false)
        );
        assert_eq!(known_supports_vision("openrouter", "unknown-model"), None);
        assert_eq!(known_supports_vision("ollama", "llava"), None);
    }

    #[test]
    fn strip_images_annotates_when_model_lacks_vision() {
        let messages = vec![
            Message::user("look at this").with_images(vec![png_image(), png_image()]),
            Message::assistant("ok"),
        ];
        let stripped = strip_images_if_unsupported(messages, Some(false), "llama-3.1-8b-instant");

        assert!(stripped[0].images.is_none());
        assert_eq!(
            stripped[0].content,
            "look at this\n[2 image(s) omitted: model llama-3.1-8b-instant does not support vision]"
        );
        assert_eq!(stripped[1].content, "ok");
    }

    #[test]
    fn strip_images_passes_through_when_supported_or_unknown() {
        for supported in [Some(true), None] {
            let messages = vec![Message::user("look").with_images(vec![png_image()])];
            let result = strip_images_if_unsupported(messages, supported, "any-model");
            assert_eq!(result[0].content, "look");
            assert_eq!(result[0].images.as_ref().map(Vec::len), Some(1));
        }
    }

    #[test]
    fn extracts_google_array_error_without_raw_json() {
        let raw = r#"[{"error":{"code":503,"message":"This model is currently experiencing high demand. Spikes in demand are usually temporary. Please try again later.","status":"UNAVAILABLE"}}]"#;
        assert_eq!(
            extract_error_message(raw, None),
            "The selected model is temporarily unavailable because the provider is overloaded. GlassWork retried the request; try again in a moment or choose another model."
        );
    }

    #[test]
    fn classifies_permanent_billing_errors_apart_from_overloads() {
        use super::{is_permanent_billing_error, is_transient_provider_overload};
        for message in [
            "DeepSeek API error: Insufficient Balance",
            "insufficient_quota: You exceeded your current quota, please check your plan and billing details.",
            "insufficient_credits: The provider account is out of credit.",
            "402 Payment Required",
            // Anthropic's unfunded account: HTTP 400, generic type, raw
            // body and the adapter's extracted form.
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits."}}"#,
            "Anthropic API error: Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits.",
            // Moonshot/Kimi quota exhaustion: raw retry-path body (type as
            // substring), extracted form, and a bare Chinese balance message.
            r#"{"error":{"type":"exceeded_current_quota_error","message":"您的账户余额不足，请充值后重试"}}"#,
            "exceeded_current_quota_error: Your account balance is insufficient, please top up",
            "Moonshot AI API error: 账户余额不足，请检查账户余额",
        ] {
            assert!(is_permanent_billing_error(message), "billing: {message}");
            assert!(
                !is_transient_provider_overload(message),
                "billing errors must not classify as transient: {message}"
            );
        }
        for message in [
            "The model is overloaded. Please try again later.",
            "Rate limit reached for requests",
            "Rate limit reached for gpt-4o in organization org-x on tokens per min (TPM): Limit 30000, Used 29500, Requested 800.",
            r#"{"error":{"type":"rate_limit_reached_error","message":"Your account reached max request concurrency, please try again after 1 second"}}"#,
            "model returned an empty response at iteration 2",
        ] {
            assert!(
                !is_permanent_billing_error(message),
                "not billing: {message}"
            );
        }
    }

    #[test]
    fn insufficient_quota_keeps_its_marker_through_extraction() {
        let raw = r#"{"error":{"type":"insufficient_quota","message":"You exceeded your current quota, please check your plan and billing details."}}"#;
        let extracted = extract_error_message(raw, None);
        assert!(
            extracted.starts_with("insufficient_quota: "),
            "marker survives so retry loops classify it: {extracted}"
        );
        assert!(super::is_permanent_billing_error(&extracted));
    }

    #[test]
    fn moonshot_quota_exhaustion_keeps_its_marker_through_extraction() {
        // Moonshot/Kimi reports an out-of-credit account as HTTP 429 with
        // type "exceeded_current_quota_error"; the message is often Chinese.
        // The type must survive extraction so the run host fails fast
        // instead of retrying an unfundable request.
        for raw in [
            r#"{"error":{"type":"exceeded_current_quota_error","message":"您的账户余额不足，请充值后重试"}}"#,
            r#"{"error":{"type":"exceeded_current_quota_error","message":"Your account balance is insufficient, please top up"}}"#,
        ] {
            let extracted = extract_error_message(raw, None);
            assert!(
                extracted.starts_with("exceeded_current_quota_error: "),
                "marker survives so retry loops classify it: {extracted}"
            );
            assert!(super::is_permanent_billing_error(&extracted));
        }
    }

    #[test]
    fn openai_rate_limits_stay_retryable_after_extraction() {
        // A genuine OpenAI per-minute rate limit (type "rate_limit_exceeded")
        // must not classify as a permanent billing failure.
        let raw = r#"{"error":{"type":"rate_limit_exceeded","message":"Rate limit reached for gpt-4o in organization org-x on tokens per min (TPM): Limit 30000, Used 29500, Requested 800."}}"#;
        let extracted = extract_error_message(raw, None);
        assert!(extracted.starts_with("Rate limit reached for gpt-4o"));
        assert!(!super::is_permanent_billing_error(&extracted));
        assert!(!super::is_permanent_billing_error(raw));
    }

    /// One request over the per-minute ceiling (Requested > Limit) is
    /// unshrinkable-by-waiting; a rolling-window exhaustion (Requested well
    /// under Limit) is not. The parser must never read a model name as a
    /// number ("for limit gpt-5.5-long-context").
    #[test]
    fn oversized_requests_are_distinguished_from_transient_rate_limits() {
        let fevr = "OpenAI API error: Request too large for gpt-5.5 (for limit \
                    gpt-5.5-long-context) in organization org-6GYeprHTNe7YTHxZv1NktGYF \
                    on tokens per min (TPM): Limit 400000, Requested 500713. The input \
                    or output tokens must be reduced in order to run successfully.";
        assert!(super::is_oversized_request_error(fevr));
        assert_eq!(
            super::parse_rate_limit_numbers(fevr),
            (Some(400_000), Some(500_713))
        );

        let transient = "Rate limit reached for gpt-4o in organization org-x on tokens \
                         per min (TPM): Limit 30000, Used 29500, Requested 800.";
        assert!(!super::is_oversized_request_error(transient));

        // "Request too large" wording counts even without parseable numbers…
        assert!(super::is_oversized_request_error(
            "Request too large for this model"
        ));
        // …but plain transient failures and billing errors never classify.
        assert!(!super::is_oversized_request_error(
            "503 Service Unavailable"
        ));
        assert!(!super::is_oversized_request_error(
            "insufficient_quota: please add credits"
        ));

        // The keyword must be followed directly by a number.
        assert_eq!(
            super::parse_rate_limit_numbers("for limit gpt-5.5-long-context, Requested 10"),
            (None, Some(10))
        );
        // Thousands separators parse.
        assert_eq!(
            super::parse_rate_limit_numbers("Limit 1,000,000, Requested 1,250,000"),
            (Some(1_000_000), Some(1_250_000))
        );
    }

    #[test]
    fn normalizes_resource_exhausted_quota_errors() {
        let raw = r#"{"error":{"message":"RESOURCE_EXHAUSTED: exceeded your current quota"}}"#;
        let normalized = extract_error_message(raw, None);
        assert!(normalized.starts_with("Provider quota or rate limit reached."));
        assert!(normalized.contains("Check the provider's quota and usage limits"));
        assert!(normalized.ends_with("RESOURCE_EXHAUSTED: exceeded your current quota"));
        assert!(!normalized.contains("free tier"));
        assert!(!normalized.contains("Wait a minute"));
        assert!(!super::is_permanent_billing_error(&normalized));

        let provider_hint =
            "RESOURCE_EXHAUSTED: per-minute request limit exceeded. Please retry in 12.5s.";
        assert!(
            super::normalize_provider_error_message(provider_hint, None).ends_with(provider_hint)
        );
        let bare = super::normalize_provider_error_message("RESOURCE_EXHAUSTED", None);
        assert!(!bare.contains("retry"));
        assert!(!bare.contains("minute"));

        let long = format!(
            "RESOURCE_EXHAUSTED: Authorization: Bearer secret-test-credential {}",
            "é".repeat(900)
        );
        let bounded = super::normalize_provider_error_message(&long, None);
        assert!(!bounded.contains("secret-test-credential"));
        assert!(bounded.ends_with('…'));
        assert!(bounded.chars().count() < 750);
    }

    #[tokio::test]
    async fn cached_vision_lookup_fetches_once_and_caches_misses() {
        let cache = tokio::sync::Mutex::new(HashMap::new());
        let calls = AtomicUsize::new(0);
        let fetch = || {
            calls.fetch_add(1, Ordering::SeqCst);
            async {
                Ok(HashMap::from([
                    ("vision-model".to_string(), Some(true)),
                    ("no-arch-model".to_string(), None),
                ]))
            }
        };

        // Miss fetches once and populates every returned model.
        assert_eq!(
            cached_vision_lookup(&cache, "openrouter", "vision-model", fetch).await,
            Some(true)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Another model from the same listing hits the cache — no refetch,
        // and a modality-less entry stays unknown (pass through).
        assert_eq!(
            cached_vision_lookup(&cache, "openrouter", "no-arch-model", fetch).await,
            None
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // A failed fetch caches None for the queried model and never retries.
        let failing_fetch = || {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Err("network down".into()) }
        };
        assert_eq!(
            cached_vision_lookup(&cache, "custom", "mystery-model", failing_fetch).await,
            None
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            cached_vision_lookup(&cache, "custom", "mystery-model", failing_fetch).await,
            None
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn transient_fallbacks_come_from_the_catalog() {
        assert_eq!(
            transient_fallback_models("google", "gemini-3.8-flash"),
            vec!["gemini-3.5-flash-lite"]
        );
        assert!(transient_fallback_models("google", "gemini-3.5-flash-lite").is_empty());
        assert!(transient_fallback_models("google", "gemini-unlisted").is_empty());
        assert!(transient_fallback_models("openai", "gpt-5.5").is_empty());
    }

    /// The active credential may have no recognizable shape, so every
    /// bounded provider diagnostic removes it by exact match — including the
    /// quota detail the error extractor bounds on its own.
    #[test]
    fn exact_active_key_is_scrubbed_from_bounded_quota_detail() {
        let adapter =
            super::openai_compat::OpenAiCompatibleAdapter::new(super::providers::openai_config());
        let key = "ARBITRARY_ACTIVE_KEY_7f3c";
        let body = format!(
            r#"{{"error":{{"message":"RESOURCE_EXHAUSTED: quota exceeded for credential {key}"}}}}"#
        );
        let error = adapter
            .http_error(
                super::openai_compat::RequestSurface::Streamed,
                reqwest::StatusCode::INTERNAL_SERVER_ERROR,
                &body,
                Some(key),
            )
            .to_string();
        assert!(error.contains("RESOURCE_EXHAUSTED"), "{error}");
        assert!(!error.contains(key), "{error}");
    }

    /// "Needs an account change" has ONE answer per provider body, whichever
    /// path asks: the retry policy, the error builder, and the host's text
    /// check on the error either request surface returns — at any status.
    #[test]
    fn account_action_has_one_answer_for_a_body_on_every_path() {
        use super::openai_compat::{OpenAiCompatibleAdapter, ProviderRetryStopped, RequestSurface};
        use reqwest::StatusCode;
        let adapter = OpenAiCompatibleAdapter::new(super::providers::openai_config());
        for (body, account_action) in super::ACCOUNT_ACTION_BODIES {
            assert_eq!(
                super::is_permanent_billing_error(body),
                account_action,
                "raw body: {body}"
            );
            // 401/403/429 never retry a non-billing body either, by design;
            // 503 is the status where only account action stops a retry.
            let unavailable = StatusCode::SERVICE_UNAVAILABLE;
            assert_eq!(
                OpenAiCompatibleAdapter::should_retry_chat_failure(unavailable, body),
                !account_action,
                "retry policy: {body}"
            );
            for surface in [RequestSurface::Streamed, RequestSurface::Plain] {
                assert_eq!(
                    adapter
                        .http_error(surface, unavailable, body, None)
                        .is::<ProviderRetryStopped>(),
                    account_action,
                    "error type: {body}"
                );
                for status in [
                    StatusCode::UNAUTHORIZED,
                    StatusCode::FORBIDDEN,
                    StatusCode::TOO_MANY_REQUESTS,
                    StatusCode::SERVICE_UNAVAILABLE,
                ] {
                    let host_text = adapter.http_error(surface, status, body, None).to_string();
                    assert_eq!(
                        super::is_permanent_billing_error(&host_text),
                        account_action,
                        "{surface:?} {status} host text: {host_text}"
                    );
                    assert_eq!(
                        host_text.contains(super::openai_compat::BILLING_COPY),
                        account_action,
                        "{surface:?} {status} copy: {host_text}"
                    );
                }
            }
        }
    }

    #[test]
    fn explicit_zero_quota_is_permanent_but_consumed_quota_is_not() {
        for (message, permanent) in [
            ("Quota exceeded for metric: requests, limit: 0, model: example-model", true),
            ("RESOURCE_EXHAUSTED\n* Quota exceeded for metric: tokens, limit: 250000, model: example-model\n* Quota exceeded for metric: requests, limit: 0, model: example-model", true),
            ("Quota exceeded for metric: requests, limit: 100, remaining: 0, model: example-model", false),
            ("Quota exceeded for metric: requests, limit: 0.5, model: example-model", false),
            ("RESOURCE_EXHAUSTED: per-minute request limit exceeded. Please retry in 12s.", false),
            ("Rate limit reached. Limit 500000, Used 263517, Requested 276593. Please try again in 4.813s.", false),
        ] {
            let raw = serde_json::json!({ "error": { "code": 429, "message": message, "status": "RESOURCE_EXHAUSTED" } }).to_string();
            assert_eq!(super::is_permanent_billing_error(&raw), permanent, "{message}");
            assert_eq!(super::is_permanent_billing_error(&extract_error_message(&raw, None)), permanent, "{message}");
        }
        // Classification survives bounded user-facing details even when the
        // provider placed the decisive line after a long diagnostic preamble.
        let raw = serde_json::json!({ "error": { "message": format!("{}\nQuota exceeded for metric: requests, limit: 0, model: example-model", "diagnostic ".repeat(100)) } }).to_string();
        let extracted = extract_error_message(&raw, None);
        assert!(!extracted.contains("limit: 0"), "the decisive line is cut");
        assert!(extracted.starts_with(super::ZERO_QUOTA_MARKER));
        assert!(super::is_permanent_billing_error(&extracted));
    }

    /// The zero-quota terminal message names the action once — in the stop
    /// reason — and reads as prose on both request surfaces.
    #[test]
    fn zero_quota_stop_states_the_action_once() {
        use super::openai_compat::{OpenAiCompatibleAdapter, RequestSurface};
        let adapter = OpenAiCompatibleAdapter::new(super::providers::google_config());
        let body = r#"{"error":{"code":429,"message":"Quota exceeded for metric: requests, limit: 0, model: gemini-2.5-pro. Please retry in 33.8s.","status":"RESOURCE_EXHAUSTED"}}"#;
        for surface in [RequestSurface::Streamed, RequestSurface::Plain] {
            let text = adapter
                .http_error(surface, reqwest::StatusCode::TOO_MANY_REQUESTS, body, None)
                .to_string();
            assert!(text.contains(super::ZERO_QUOTA_MARKER), "{text}");
            assert_eq!(
                text.matches(super::openai_compat::BILLING_COPY).count(),
                1,
                "{text}"
            );
            assert!(!text.contains(".."), "{text}");
            assert!(text.ends_with(surface.account_action_reason()), "{text}");
        }
    }

    #[tokio::test]
    async fn permanent_access_and_zero_quota_stop_without_fallback_through_llm_manager() {
        use super::{ChatClient, LlmManager, ModelTarget};
        let manager = LlmManager::new();
        for (provider, model, status, body) in [
            (
                "mistral",
                "mistral-large-latest",
                "401 Unauthorized",
                r#"{"message":"Invalid API key"}"#,
            ),
            (
                "google",
                "gemini-2.5-pro",
                "403 Forbidden",
                r#"{"error":{"message":"This model is currently unavailable for this API key"}}"#,
            ),
            (
                "google",
                "gemini-3.1-pro-preview",
                "429 Too Many Requests",
                r#"{"error":{"message":"Quota exceeded for metric: requests, limit: 0, model: example-model"}}"#,
            ),
        ] {
            for streamed in [false, true] {
                let (address, requests) =
                    super::test_http::serve(vec![super::test_http::response(
                        status,
                        &[("Content-Type", "application/json")],
                        body.as_bytes(),
                    )]);
                let base_url = format!("http://{address}/v1");
                let target = ModelTarget::new(provider, model, Some("test-key"), Some(&base_url));
                let result = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                    if streamed {
                        manager
                            .chat_streamed(target, vec![Message::user("hi")], None, &mut |_| {})
                            .await
                    } else {
                        ChatClient::chat(&manager, target, vec![Message::user("hi")], None).await
                    }
                })
                .await
                .expect("permanent rejection must not enter a retry wait");
                let error = result.unwrap_err();
                assert!(
                    error.is::<super::openai_compat::ProviderRetryStopped>(),
                    "{provider}, streamed={streamed}: {error}"
                );
                assert_eq!(requests.try_iter().count(), 1);
            }
        }
    }

    /// The host's no-fallback rule is a downcast on the error LlmManager
    /// returns. A stringified error would silently restore the plain
    /// fallback, so prove the type survives the production dispatcher.
    #[tokio::test]
    async fn provider_retry_stop_reaches_the_host_as_its_type_through_llm_manager() {
        use super::{ChatClient, LlmManager, ModelTarget};
        let routes = [
            ("openai", "gpt-4o"),
            ("openai", "gpt-5.6-luna"),
            ("custom", "gpt-5.4"),
        ];
        let rejection = super::test_http::response(
            "429 Too Many Requests",
            &[("Retry-After", "600"), ("Content-Type", "application/json")],
            br#"{"error":{"code":"rate_limit_exceeded","message":"Rate limit reached"}}"#,
        );
        let (address, _) = super::test_http::serve(vec![rejection; routes.len()]);
        let base_url = format!("http://{address}/v1");
        let manager = LlmManager::new();
        for (provider, model) in routes {
            let error = manager
                .chat_streamed(
                    ModelTarget::new(provider, model, Some("test-key"), Some(&base_url)),
                    vec![Message::user("hi")],
                    None,
                    &mut |_| {},
                )
                .await
                .unwrap_err();
            assert!(
                error.is::<super::openai_compat::ProviderRetryStopped>(),
                "{provider}/{model}: {error}"
            );
        }
    }

    /// The BYOK refusals a launch user meets, with each provider's own body,
    /// through the production dispatcher on both request surfaces: one
    /// request, a typed stop, and copy that names only its own action — add
    /// credit or check billing, check the key, or check the key's access.
    #[tokio::test]
    async fn byok_refusals_name_billing_the_key_or_its_access() {
        use super::openai_compat::{BILLING_COPY, INVALID_KEY_COPY, PERMISSION_COPY};
        use super::{ChatClient, LlmManager, ModelTarget, ProviderRefusal};
        use ProviderRefusal::{Billing, InvalidKey, Permission};
        let openai_quota = r#"{"error":{"message":"You exceeded your current quota, please check your plan and billing details. For more information on this error, read the docs: https://platform.openai.com/docs/guides/error-codes/api-errors.","type":"insufficient_quota","param":null,"code":"insufficient_quota"}}"#;
        let cases: [(&str, &str, &str, &str, ProviderRefusal); 20] = [
            // OpenAI, on Chat Completions and on Responses.
            (
                "openai",
                "gpt-4o",
                "429 Too Many Requests",
                openai_quota,
                Billing,
            ),
            (
                "openai",
                "gpt-5.6-sol",
                "429 Too Many Requests",
                openai_quota,
                Billing,
            ),
            // The v1.1.13 known issue: insufficient quota at 403.
            ("openai", "gpt-4o", "403 Forbidden", openai_quota, Billing),
            (
                "openai",
                "gpt-4o",
                "401 Unauthorized",
                r#"{"error":{"message":"Incorrect API key provided: sk-proj-****abcd. You can find your API key at https://platform.openai.com/account/api-keys.","type":"invalid_request_error","param":null,"code":"invalid_api_key"}}"#,
                InvalidKey,
            ),
            (
                "openai",
                "gpt-5.6-sol",
                "403 Forbidden",
                r#"{"error":{"code":"unsupported_country_region_territory","message":"Country, region, or territory not supported","param":null,"type":"request_forbidden"}}"#,
                Permission,
            ),
            // Anthropic: an empty prepaid balance is a 400, billing a 402.
            (
                "anthropic",
                "claude-sonnet-5",
                "400 Bad Request",
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits."},"request_id":"req_011CSHoEeqs5C35K2UUqR7Fy"}"#,
                Billing,
            ),
            (
                "anthropic",
                "claude-sonnet-5",
                "402 Payment Required",
                r#"{"type":"error","error":{"type":"billing_error","message":"There's an issue with your billing or payment information."},"request_id":"req_011CSHoEeqs5C35K2UUqR7Fy"}"#,
                Billing,
            ),
            // Anthropic's tier spend cap rides a 429 rate_limit_error, and
            // a spend limit the user set a 400.
            (
                "anthropic",
                "claude-sonnet-5",
                "429 Too Many Requests",
                super::ANTHROPIC_SPEND_CAP,
                Billing,
            ),
            (
                "anthropic",
                "claude-sonnet-5",
                "400 Bad Request",
                super::ANTHROPIC_SPEND_LIMIT,
                Billing,
            ),
            (
                "anthropic",
                "claude-sonnet-5",
                "401 Unauthorized",
                r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"},"request_id":"req_011CSHoEeqs5C35K2UUqR7Fy"}"#,
                InvalidKey,
            ),
            (
                "anthropic",
                "claude-sonnet-5",
                "403 Forbidden",
                r#"{"type":"error","error":{"type":"permission_error","message":"Your API key does not have permission to use the specified resource."},"request_id":"req_011CSHoEeqs5C35K2UUqR7Fy"}"#,
                Permission,
            ),
            // Google: a zero free-tier allocation, a bad key at 400, and an
            // API the key's project has not enabled.
            (
                "google",
                "gemini-2.5-pro",
                "429 Too Many Requests",
                r#"[{"error":{"code":429,"message":"You exceeded your current quota, please check your plan and billing details. For more information on this error, head to: https://ai.google.dev/gemini-api/docs/rate-limits.\n* Quota exceeded for metric: generativelanguage.googleapis.com/generate_content_free_tier_requests, limit: 0, model: gemini-2.5-pro","status":"RESOURCE_EXHAUSTED"}}]"#,
                Billing,
            ),
            (
                "google",
                "gemini-2.5-pro",
                "400 Bad Request",
                r#"[{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"API_KEY_INVALID","domain":"googleapis.com","metadata":{"service":"generativelanguage.googleapis.com"}}]}}]"#,
                InvalidKey,
            ),
            (
                "google",
                "gemini-2.5-pro",
                "403 Forbidden",
                r#"[{"error":{"code":403,"message":"Generative Language API has not been used in project 123456789 before or it is disabled. Enable it by visiting https://console.developers.google.com/apis/api/generativelanguage.googleapis.com/overview?project=123456789 then retry.","status":"PERMISSION_DENIED"}}]"#,
                Permission,
            ),
            // OpenRouter: `code` is the numeric status, and a 402 is billing
            // whatever its message says.
            (
                "openrouter",
                "anthropic/claude-sonnet-5",
                "402 Payment Required",
                r#"{"error":{"code":402,"message":"This request requires more credits, or fewer max_tokens. You requested up to 4096 tokens, but can only afford 1233. To increase, visit https://openrouter.ai/settings/credits and upgrade to a paid account"}}"#,
                Billing,
            ),
            (
                "openrouter",
                "anthropic/claude-sonnet-5",
                "402 Payment Required",
                r#"{"error":{"code":402,"message":"Insufficient credits. Add more using https://openrouter.ai/settings/credits"}}"#,
                Billing,
            ),
            (
                "openrouter",
                "anthropic/claude-sonnet-5",
                "401 Unauthorized",
                r#"{"error":{"code":401,"message":"No auth credentials found"}}"#,
                InvalidKey,
            ),
            // A spent key, workspace or guardrail budget is a 403.
            (
                "openrouter",
                "anthropic/claude-sonnet-5",
                "403 Forbidden",
                super::OPENROUTER_BUDGET,
                Billing,
            ),
            // OpenAI-compatible: DeepSeek's 402 and a custom endpoint's
            // bare status text.
            (
                "deepseek",
                "deepseek-chat",
                "402 Payment Required",
                r#"{"error":{"message":"Insufficient Balance","type":"unknown_error","param":null,"code":"invalid_request_error"}}"#,
                Billing,
            ),
            (
                "custom",
                "local-model",
                "402 Payment Required",
                "Payment Required",
                Billing,
            ),
        ];
        let manager = LlmManager::new();
        for (provider, model, status, body, refusal) in cases {
            for streamed in [false, true] {
                let (address, requests) =
                    super::test_http::serve(vec![super::test_http::response(
                        status,
                        &[("Content-Type", "application/json")],
                        body.as_bytes(),
                    )]);
                let base_url = format!("http://{address}/v1");
                let target = ModelTarget::new(provider, model, Some("test-key"), Some(&base_url));
                let case = format!("{provider}/{model} {status} streamed={streamed}");
                let result = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    if streamed {
                        manager
                            .chat_streamed(target, vec![Message::user("hi")], None, &mut |_| {})
                            .await
                    } else {
                        ChatClient::chat(&manager, target, vec![Message::user("hi")], None).await
                    }
                })
                .await
                .unwrap_or_else(|_| panic!("{case}: a refusal must not enter a retry wait"));
                let error = result.unwrap_err();
                assert!(
                    error.is::<super::openai_compat::ProviderRetryStopped>(),
                    "{case}: {error}"
                );
                assert_eq!(requests.try_iter().count(), 1, "{case}");
                let text = error.to_string();
                for (copy, named) in [
                    (BILLING_COPY, refusal == Billing),
                    (INVALID_KEY_COPY, refusal == InvalidKey),
                    (PERMISSION_COPY, refusal == Permission),
                ] {
                    assert_eq!(text.contains(copy), named, "{case} `{copy}`: {text}");
                }
                // The host's text check agrees, so the loop words a billing
                // stop as billing on the plain path too.
                assert_eq!(
                    super::is_permanent_billing_error(&text),
                    refusal == Billing,
                    "{case}: {text}"
                );
                assert!(text.contains("GlassWork did not retry"), "{case}: {text}");
                assert!(!text.contains("test-key"), "{case}: {text}");
            }
        }
    }
}

/// Provider bodies and whether they need an account change — the table
/// every classifier path must agree on.
#[cfg(test)]
const ACCOUNT_ACTION_BODIES: [(&str, bool); 13] = [
    // A real code keeps precedence over `type`.
    (
        r#"{"error":{"code":"server_error","type":"insufficient_quota"}}"#,
        false,
    ),
    // A code-like token quoted in prose never classifies.
    (
        r#"{"error":{"code":"server_error","message":"Example insufficient_quota error"}}"#,
        false,
    ),
    (
        r#"{"error":{"code":"rate_limit_exceeded","message":"Rate limit reached for requests"}}"#,
        false,
    ),
    (
        r#"{"error":{"type":"insufficient_quota","message":"You exceeded your current quota, please check your plan and billing details."}}"#,
        true,
    ),
    // Moonshot/Kimi: HTTP 429, type only, message often Chinese.
    (
        r#"{"error":{"type":"exceeded_current_quota_error","message":"您的账户余额不足，请充值后重试"}}"#,
        true,
    ),
    // DeepSeek HTTP 402: a generic code; only the phrase names the balance.
    (
        r#"{"error":{"message":"Insufficient Balance","type":"unknown_error","param":null,"code":"invalid_request_error"}}"#,
        true,
    ),
    (
        r#"{"error":{"code":"organization_spend_limit_exceeded","message":"Spend limit reached"}}"#,
        true,
    ),
    // Anthropic HTTP 429: a rate limit, then the tier spend cap, which
    // shares the type and is told apart only by `details.error_code`.
    (
        r#"{"type":"error","error":{"type":"rate_limit_error","message":"This request would exceed your organization's rate limit of 50 requests per minute."},"request_id":"req_011CSHoEeqs5C35K2UUqR7Fy"}"#,
        false,
    ),
    (ANTHROPIC_SPEND_CAP, true),
    // Anthropic HTTP 400: a spend limit the user set, organization-wide or
    // on a workspace.
    (ANTHROPIC_SPEND_LIMIT, true),
    (
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"You have reached your specified workspace API usage limits. You will regain access on 2026-11-01 at 00:00 UTC."},"request_id":"req_011CSHoEeqs5C35K2UUqR7Fy"}"#,
        true,
    ),
    // OpenRouter HTTP 403: a spent budget names its `limit_source`; a
    // guardrail block has none and is a refusal of another kind.
    (OPENROUTER_BUDGET, true),
    (
        r#"{"error":{"code":403,"message":"Request blocked: prompt injection patterns detected","metadata":{"patterns":["ignore all previous instructions"]}}}"#,
        false,
    ),
];

/// Anthropic's tier spend cap (HTTP 429), as its rate-limit docs print it.
#[cfg(test)]
const ANTHROPIC_SPEND_CAP: &str = r#"{"type":"error","error":{"type":"rate_limit_error","message":"You have reached your API usage limits: your organization has crossed its monthly API usage threshold, set based on your organization's API tier. You will regain access on 2026-09-01 at 00:00 UTC.","details":{"error_code":"enforced_spend_limit_reached"}},"request_id":"req_018EeWyXxfu5pfWkrYcMdjWG"}"#;

/// Anthropic's refusal at a spend limit the user set (HTTP 400).
#[cfg(test)]
const ANTHROPIC_SPEND_LIMIT: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"You have reached your specified API usage limits. You will regain access on 2026-11-01 at 00:00 UTC."},"request_id":"req_011CSHoEeqs5C35K2UUqR7Fy"}"#;

/// OpenRouter's refusal at a spent key limit (HTTP 403), as its error docs
/// describe it.
#[cfg(test)]
const OPENROUTER_BUDGET: &str = r#"{"error":{"code":403,"message":"Budget limit exceeded (weekly limit). Contact your org admin. $10.00 of $10.00 used; resets 2026-10-19T00:00:00.000Z.","metadata":{"limit_source":"openrouter_key_limit","scope":"api_key","limit_usd":10,"spend_usd":10,"resets_at":"2026-10-19T00:00:00.000Z"}}}"#;

/// Local HTTP responder for adapter tests: answers each accepted connection
/// with the next canned raw response and reports the request it read.
#[cfg(test)]
pub(crate) mod test_http {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::time::Duration;

    pub fn serve(responses: Vec<Vec<u8>>) -> (SocketAddr, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        (address, serve_on(listener, responses))
    }

    /// [`serve`] on a listener the test bound itself, e.g. on a port that
    /// refused the first connection.
    pub fn serve_on(listener: TcpListener, responses: Vec<Vec<u8>>) -> mpsc::Receiver<String> {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            for response in responses {
                let Ok((mut socket, _)) = listener.accept() else {
                    return;
                };
                let _ = sender.send(read_request(&mut socket));
                let _ = socket.write_all(&response);
            }
        });
        receiver
    }

    /// A local address nothing listens on: connecting to it is refused.
    pub fn refused_address() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        address
    }

    pub fn response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut head = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        let mut bytes = head.into_bytes();
        bytes.extend_from_slice(body);
        bytes
    }

    pub fn read_request(socket: &mut TcpStream) -> String {
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut bytes = Vec::new();
        let mut buffer = [0; 8192];
        loop {
            let read = socket.read(&mut buffer).unwrap_or(0);
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..read]);
            let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if bytes.len() >= end + 4 + length {
                break;
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenAiRequestSurface {
    ChatCompletions,
    Responses,
}

/// Select the wire surface from explicit provider identity and model
/// compatibility. A compatible model name alone must never enable OpenAI-only
/// request semantics for Azure, custom, or another OpenAI-compatible provider.
fn openai_request_surface(provider: &str, model: &str) -> OpenAiRequestSurface {
    #[cfg(feature = "eval-runner")]
    if crate::eval_budget::active()
        && provider == "openai"
        && matches!(model, "gpt-5.4-mini" | "gpt-5.4-mini-2026-03-17")
    {
        return OpenAiRequestSurface::Responses;
    }
    if provider == "openai" && openai_responses::model_uses_responses_surface(model) {
        OpenAiRequestSurface::Responses
    } else {
        OpenAiRequestSurface::ChatCompletions
    }
}

#[derive(Clone)]
pub struct LlmManager {
    openai_compat: HashMap<String, openai_compat::OpenAiCompatibleAdapter>,
    anthropic: anthropic::AnthropicAdapter,
    ollama: ollama::OllamaAdapter,
    chatgpt: openai_responses::ChatGptPlanAdapter,
    /// Live vision-capability results for gateway models the static catalog
    /// does not know. Arc so clones of the manager share one cache.
    vision_cache: std::sync::Arc<VisionCache>,
}

impl LlmManager {
    pub fn new() -> Self {
        let mut openai_compat = HashMap::new();
        for config in providers::all_openai_compatible_configs() {
            let id = config.id.to_string();
            openai_compat.insert(id, openai_compat::OpenAiCompatibleAdapter::new(config));
        }

        Self {
            openai_compat,
            anthropic: anthropic::AnthropicAdapter::new(),
            ollama: ollama::OllamaAdapter::new(),
            chatgpt: openai_responses::ChatGptPlanAdapter::new(crate::chatgpt::shared()),
            vision_cache: std::sync::Arc::new(tokio::sync::Mutex::new(HashMap::new())),
        }
    }

    /// A manager whose ChatGPT plan is another sign-in, on a fake server.
    #[cfg(test)]
    pub(crate) fn with_chatgpt(session: std::sync::Arc<crate::chatgpt::Session>) -> Self {
        Self {
            chatgpt: openai_responses::ChatGptPlanAdapter::new(session),
            ..Self::new()
        }
    }

    /// Reuse the app's HTTP connection pools without carrying one run's live
    /// capability discoveries into another run. Keys, models and base URLs
    /// are supplied per request; the adapters contain no account credentials.
    /// The ChatGPT plan asks its sign-in for a token at each request, and the
    /// run stays on the sign-in it started with.
    pub fn clone_for_run(&self) -> Self {
        Self {
            chatgpt: self.chatgpt.for_run(),
            vision_cache: std::sync::Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            ..self.clone()
        }
    }

    /// The manager to send this target's request with: itself, or a copy whose
    /// adapters ask for the chosen effort level. Azure and custom endpoints
    /// share OpenAI's adapter but list no levels, so they never get one.
    fn with_effort(&self, target: &ModelTarget<'_>) -> std::borrow::Cow<'_, Self> {
        let Some(effort) = target.accepted_effort() else {
            return std::borrow::Cow::Borrowed(self);
        };
        let mut manager = self.clone();
        manager.anthropic.effort = Some(effort);
        if let Some(adapter) = manager.openai_compat.get_mut(target.provider) {
            adapter.effort = Some(effort);
        }
        std::borrow::Cow::Owned(manager)
    }

    /// Live vision-capability lookup for models missing from the static
    /// catalog. Only gateway-style providers get one: OpenRouter's live
    /// catalog is a superset of our defaults, and custom/OpenAI base URLs
    /// ship no defaults at all. Providers with static default models are
    /// already covered, so they skip the network entirely.
    async fn live_vision_support(
        &self,
        provider: &str,
        model: &str,
        api_key: Option<&str>,
        base_url: Option<&str>,
    ) -> Option<bool> {
        let adapter = match provider {
            "azure" | "custom" => self.openai_compat.get("openai"),
            other => self.openai_compat.get(other),
        }?;
        if provider != "openrouter" && adapter.has_default_models() {
            return None;
        }
        cached_vision_lookup(&self.vision_cache, provider, model, || {
            adapter.list_vision_support(api_key, base_url)
        })
        .await
    }

    /// A prompt that will never be sent again — the compaction summariser
    /// is the main caller. Providers that write prompt-cache entries skip
    /// them here: a cache write costs more than an uncached read, and
    /// nothing will ever read this entry back.
    pub async fn chat_one_shot(
        &self,
        provider: &str,
        model: &str,
        api_key: Option<&str>,
        base_url: Option<&str>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        // SL6: scrub secrets from the full payload before anything
        // leaves the machine. The delegated `chat` call scrubs again —
        // redaction is idempotent, and the anthropic branch below
        // dispatches directly, so each entry point scrubs for itself.
        #[cfg(feature = "eval-runner")]
        crate::eval_budget::check_target(provider, model, base_url)?;
        let messages = redact::redact_messages(messages);
        if provider == "anthropic" {
            return self
                .anthropic
                .chat_with_cache(
                    model,
                    api_key,
                    base_url,
                    messages,
                    tools,
                    anthropic::CachePolicy::OneShot,
                )
                .await;
        }
        // No other adapter writes cache entries, so the normal path is
        // already one-shot-safe.
        self.chat(provider, model, api_key, base_url, messages, tools)
            .await
    }

    pub async fn chat(
        &self,
        provider: &str,
        model: &str,
        api_key: Option<&str>,
        base_url: Option<&str>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        // SL6: outbound secret redaction — the one choke point every
        // non-streamed request crosses, whatever surface composed it.
        #[cfg(feature = "eval-runner")]
        crate::eval_budget::check_target(provider, model, base_url)?;
        let messages = redact::redact_messages(messages);
        let mut vision_support = providers::known_supports_vision(provider, model);
        if vision_support.is_none() && messages_have_images(&messages) {
            vision_support = self
                .live_vision_support(provider, model, api_key, base_url)
                .await;
        }
        let messages = strip_images_if_unsupported(messages, vision_support, model);
        match provider {
            "anthropic" => {
                self.anthropic
                    .chat(model, api_key, base_url, messages, tools)
                    .await
            }
            "ollama" => {
                self.ollama
                    .chat(model, api_key, base_url, messages, tools)
                    .await
            }
            crate::chatgpt::PROVIDER_ID => {
                self.chatgpt.chat(model, base_url, messages, tools).await
            }
            // Azure and custom route through OpenAI adapter
            "azure" | "custom" => {
                if let Some(adapter) = self.openai_compat.get("openai") {
                    adapter
                        .chat(model, api_key, base_url, messages, tools)
                        .await
                } else {
                    Err("OpenAI adapter not found".into())
                }
            }
            other => {
                if let Some(adapter) = self.openai_compat.get(other) {
                    // Only explicitly compatible OpenAI BYOK models use
                    // /v1/responses. The Azure/custom arms above and every
                    // other OpenAI-compatible provider stay on their configured
                    // Chat Completions surface.
                    if openai_request_surface(other, model) == OpenAiRequestSurface::Responses {
                        return adapter
                            .chat_responses(model, api_key, base_url, messages, tools)
                            .await;
                    }
                    match adapter
                        .chat(model, api_key, base_url, messages.clone(), tools)
                        .await
                    {
                        Ok(response) => Ok(response),
                        Err(error) => {
                            let original_error = error.to_string();
                            if blocks_model_fallback(error.as_ref())
                                || !is_transient_provider_overload(&original_error)
                            {
                                return Err(error);
                            }

                            let fallback_models = transient_fallback_models(other, model);
                            if fallback_models.is_empty() {
                                return Err(error);
                            }

                            let mut last_error = original_error.clone();
                            for fallback_model in &fallback_models {
                                tracing::warn!(
                                    provider = other,
                                    model,
                                    fallback_model,
                                    error = %last_error,
                                    "retrying transient provider failure with fallback model"
                                );
                                match adapter
                                    .chat(
                                        fallback_model,
                                        api_key,
                                        base_url,
                                        messages.clone(),
                                        tools,
                                    )
                                    .await
                                {
                                    Ok(mut response) => {
                                        response.fallback = Some(ModelFallback {
                                            from_provider_type: other.to_string(),
                                            from_model: model.to_string(),
                                            to_provider_type: other.to_string(),
                                            to_model: fallback_model.to_string(),
                                            reason: original_error,
                                        });
                                        return Ok(response);
                                    }
                                    Err(fallback_error) => {
                                        last_error = fallback_error.to_string();
                                        if blocks_model_fallback(fallback_error.as_ref())
                                            || !is_transient_provider_overload(&last_error)
                                        {
                                            return Err(fallback_error);
                                        }
                                    }
                                }
                            }

                            Err(format!(
                                "{original_error} Fallback model(s) also failed after transient provider errors: {last_error}"
                            )
                            .into())
                        }
                    }
                } else {
                    Err(format!("Unknown provider: {}", other).into())
                }
            }
        }
    }

    pub async fn model_context_length(
        &self,
        provider: &str,
        model: &str,
        base_url: Option<&str>,
    ) -> Result<Option<u32>, Box<dyn std::error::Error + Send + Sync>> {
        if provider == "ollama" {
            self.ollama.model_context_length(model, base_url).await
        } else {
            Ok(crate::agent::context_window::context_window_tokens(
                provider, model,
            ))
        }
    }
}

impl Default for LlmManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Implement the agent-loop's `ChatClient` seam in terms of the production
/// dispatcher. This lets `SimpleLoop` (and any future agent) depend on
/// `Arc<dyn ChatClient>` instead of the concrete `LlmManager`, which is
/// what makes the loop testable against scripted mocks.
#[async_trait::async_trait]
impl ChatClient for LlmManager {
    async fn chat(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        LlmManager::chat(
            &self.with_effort(&target),
            target.provider,
            target.model,
            target.api_key,
            target.base_url,
            messages,
            tools,
        )
        .await
    }

    async fn chat_one_shot(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        LlmManager::chat_one_shot(
            &self.with_effort(&target),
            target.provider,
            target.model,
            target.api_key,
            target.base_url,
            messages,
            tools,
        )
        .await
    }

    async fn chat_streamed(
        &self,
        target: ModelTarget<'_>,
        messages: Vec<Message>,
        tools: Option<&[ToolDefinition]>,
        on_delta: &mut (dyn for<'a> FnMut(StreamDelta<'a>) + Send),
    ) -> Result<ChatResponse, Box<dyn std::error::Error + Send + Sync>> {
        let manager = self.with_effort(&target);
        let ModelTarget {
            provider,
            model,
            api_key,
            base_url,
            ..
        } = target;
        // SL6: the streamed path dispatches to adapters directly, so it
        // scrubs for itself like the other two entry points.
        #[cfg(feature = "eval-runner")]
        crate::eval_budget::check_target(provider, model, base_url)?;
        let messages = redact::redact_messages(messages);
        let mut vision_support = providers::known_supports_vision(provider, model);
        if vision_support.is_none() && messages_have_images(&messages) {
            vision_support = self
                .live_vision_support(provider, model, api_key, base_url)
                .await;
        }
        let messages = strip_images_if_unsupported(messages, vision_support, model);
        match provider {
            "anthropic" => {
                manager
                    .anthropic
                    .chat_streamed(model, api_key, base_url, messages, tools, on_delta)
                    .await
            }
            // The native route buffers the complete reply, including tool calls.
            "ollama" => {
                on_delta(StreamDelta::Progress(
                    "Waiting for Ollama. The answer will appear when the response is complete.",
                ));
                self.ollama
                    .chat(model, api_key, base_url, messages, tools)
                    .await
            }
            crate::chatgpt::PROVIDER_ID => {
                self.chatgpt
                    .chat_streamed(model, base_url, messages, tools, on_delta)
                    .await
            }
            "azure" | "custom" => {
                if let Some(adapter) = manager.openai_compat.get("openai") {
                    adapter
                        .chat_streamed(model, api_key, base_url, messages, tools, on_delta)
                        .await
                } else {
                    Err("OpenAI adapter not found".into())
                }
            }
            other => {
                if let Some(adapter) = manager.openai_compat.get(other) {
                    // Keep streaming on the same explicit provider/model
                    // surface split as the non-streaming path.
                    if openai_request_surface(other, model) == OpenAiRequestSurface::Responses {
                        return adapter
                            .chat_streamed_responses(
                                model, api_key, base_url, messages, tools, on_delta,
                            )
                            .await;
                    }
                    adapter
                        .chat_streamed(model, api_key, base_url, messages, tools, on_delta)
                        .await
                } else {
                    Err(format!("Unknown provider: {}", other).into())
                }
            }
        }
    }
}
